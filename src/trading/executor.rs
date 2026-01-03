//! Trade execution module for submitting orders to exchanges.
//!
//! This module provides the `ExchangeAdapter` trait for interacting with different
//! exchanges, and the `TradeExecutor` for coordinating arbitrage trade execution.

use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use thiserror::Error;

use crate::types::{
    ArbitrageOpportunity, ArbitragePosition, OrderSide, OrderStatus, Position, SpreadDirection,
    TradeOrder, TradeResult,
};

// Re-export for use by exchange adapters
pub use TradeError as ExecutorTradeError;

/// Errors that can occur during trade execution
#[derive(Debug, Error)]
pub enum TradeError {
    #[error("Exchange not found: {0}")]
    ExchangeNotFound(String),

    #[error("Order submission failed: {0}")]
    OrderFailed(String),

    #[error("Position not found: {0}")]
    PositionNotFound(String),

    #[error("Insufficient balance: required {required}, available {available}")]
    InsufficientBalance { required: f64, available: f64 },

    #[error("Risk limit exceeded: {0}")]
    RiskLimitExceeded(String),

    #[error("Network error: {0}")]
    NetworkError(String),

    #[error("Authentication error: {0}")]
    AuthError(String),

    #[error("Rate limit exceeded")]
    RateLimitExceeded,

    #[error("Invalid order: {0}")]
    InvalidOrder(String),

    #[error("Partial execution failure: {0}")]
    PartialExecutionFailure(String),
}

/// Trait for exchange adapters to implement
///
/// Each exchange (AZverse, GMX, Binance, etc.) implements this trait
/// to provide a unified interface for trading operations.
#[async_trait]
pub trait ExchangeAdapter: Send + Sync {
    /// Open a new position on the exchange
    async fn open_position(&self, order: &TradeOrder) -> Result<TradeResult, TradeError>;

    /// Close an existing position
    async fn close_position(&self, position_id: &str) -> Result<TradeResult, TradeError>;

    /// Get current position for a symbol
    async fn get_position(&self, symbol: &str) -> Result<Option<Position>, TradeError>;

    /// Get available balance
    async fn get_balance(&self) -> Result<f64, TradeError>;

    /// Get the exchange name
    fn exchange_name(&self) -> &str;
}

/// Result of an arbitrage execution
#[derive(Debug, Clone)]
pub struct ArbitrageExecution {
    pub opportunity_id: uuid::Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub long_result: TradeResult,
    pub short_result: TradeResult,
    pub position: Option<ArbitragePosition>,
    pub success: bool,
}

impl From<ArbitrageExecution> for ArbitragePosition {
    fn from(exec: ArbitrageExecution) -> Self {
        if let Some(pos) = exec.position {
            pos
        } else {
            // Create a position from the execution results
            let long_price = exec.long_result.filled_price.unwrap_or(0.0);
            let short_price = exec.short_result.filled_price.unwrap_or(0.0);
            let size = exec.long_result.filled_size.unwrap_or(0.0);
            let now = chrono::Utc::now();
            
            let long_position = Position::new(
                exec.long_exchange.clone(),
                exec.symbol.clone(),
                OrderSide::Long,
                size,
                long_price,
                now,
            );
            
            let short_position = Position::new(
                exec.short_exchange.clone(),
                exec.symbol.clone(),
                OrderSide::Short,
                size,
                short_price,
                now,
            );
            
            let entry_spread = if long_price > 0.0 && short_price > 0.0 {
                (short_price - long_price).abs() / long_price.min(short_price) * 100.0
            } else {
                0.0
            };
            
            ArbitragePosition::new(exec.symbol, long_position, short_position, entry_spread)
        }
    }
}

/// Result of closing an arbitrage position
#[derive(Debug, Clone)]
pub struct CloseResult {
    pub position_id: uuid::Uuid,
    pub long_close: TradeResult,
    pub short_close: TradeResult,
    pub realized_pnl: f64,
    pub success: bool,
}


/// Determines the trade direction based on price comparison
///
/// According to Requirements 3.2 and 3.3:
/// - If AZverse price < Hedge price: Long on AZverse, Short on Hedge
/// - If AZverse price > Hedge price: Short on AZverse, Long on Hedge
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeDirection {
    pub azverse_side: OrderSide,
    pub hedge_side: OrderSide,
}

impl TradeDirection {
    /// Determine trade direction from spread direction
    pub fn from_spread_direction(direction: SpreadDirection) -> Self {
        match direction {
            SpreadDirection::AZverseLower => TradeDirection {
                azverse_side: OrderSide::Long,
                hedge_side: OrderSide::Short,
            },
            SpreadDirection::AZverseHigher => TradeDirection {
                azverse_side: OrderSide::Short,
                hedge_side: OrderSide::Long,
            },
        }
    }

    /// Determine trade direction from price comparison
    ///
    /// Property 8: Trade Direction Correctness
    /// - If azverse_price < hedge_price: LONG on AZverse, SHORT on hedge
    /// - If azverse_price > hedge_price: SHORT on AZverse, LONG on hedge
    pub fn from_prices(azverse_price: f64, hedge_price: f64) -> Self {
        if azverse_price < hedge_price {
            TradeDirection {
                azverse_side: OrderSide::Long,
                hedge_side: OrderSide::Short,
            }
        } else {
            TradeDirection {
                azverse_side: OrderSide::Short,
                hedge_side: OrderSide::Long,
            }
        }
    }
}

/// Constrains position size to maximum allowed
///
/// Property 9: Position Size Constraint
/// For any requested position size and maximum limit,
/// the actual position size SHALL equal min(requested_size, max_limit).
pub fn constrain_position_size(requested_size: f64, max_size: f64) -> f64 {
    if requested_size <= 0.0 || max_size <= 0.0 {
        return 0.0;
    }
    requested_size.min(max_size)
}

/// Trade executor for managing order submission across exchanges
pub struct TradeExecutor {
    adapters: HashMap<String, Arc<dyn ExchangeAdapter>>,
    max_position_size: f64,
}

impl TradeExecutor {
    /// Create a new TradeExecutor
    pub fn new(max_position_size: f64) -> Self {
        Self {
            adapters: HashMap::new(),
            max_position_size,
        }
    }

    /// Register an exchange adapter
    pub fn register_adapter(&mut self, adapter: Arc<dyn ExchangeAdapter>) {
        let name = adapter.exchange_name().to_string();
        self.adapters.insert(name, adapter);
    }

    /// Get an adapter by exchange name
    pub fn get_adapter(&self, exchange: &str) -> Option<&Arc<dyn ExchangeAdapter>> {
        self.adapters.get(exchange)
    }

    /// Execute an arbitrage trade on both exchanges
    ///
    /// Requirements 3.1, 3.5:
    /// - Submit orders to both exchanges within 100ms
    /// - If one leg fails, close the successful leg immediately
    pub async fn execute_arbitrage(
        &self,
        opportunity: &ArbitrageOpportunity,
        requested_size: f64,
    ) -> Result<ArbitrageExecution, TradeError> {
        // Constrain position size
        let position_size = constrain_position_size(requested_size, self.max_position_size);
        if position_size <= 0.0 {
            return Err(TradeError::InvalidOrder(
                "Position size must be positive".to_string(),
            ));
        }

        // Get adapters for both exchanges
        let long_adapter = self
            .adapters
            .get(&opportunity.long_exchange)
            .ok_or_else(|| TradeError::ExchangeNotFound(opportunity.long_exchange.clone()))?;

        let short_adapter = self
            .adapters
            .get(&opportunity.short_exchange)
            .ok_or_else(|| TradeError::ExchangeNotFound(opportunity.short_exchange.clone()))?;

        // Create orders
        let long_order = TradeOrder::market(
            &opportunity.long_exchange,
            &opportunity.symbol,
            OrderSide::Long,
            position_size,
            1, // leverage
        );

        let short_order = TradeOrder::market(
            &opportunity.short_exchange,
            &opportunity.symbol,
            OrderSide::Short,
            position_size,
            1, // leverage
        );

        // Execute both orders concurrently
        let (long_result, short_result) = tokio::join!(
            long_adapter.open_position(&long_order),
            short_adapter.open_position(&short_order)
        );

        // Handle results
        match (long_result, short_result) {
            (Ok(long_res), Ok(short_res)) => {
                // Both succeeded
                let position = self.create_arbitrage_position(
                    opportunity,
                    &long_res,
                    &short_res,
                    position_size,
                );

                Ok(ArbitrageExecution {
                    opportunity_id: opportunity.id,
                    symbol: opportunity.symbol.clone(),
                    long_exchange: opportunity.long_exchange.clone(),
                    short_exchange: opportunity.short_exchange.clone(),
                    long_result: long_res,
                    short_result: short_res,
                    position: Some(position),
                    success: true,
                })
            }
            (Ok(long_res), Err(_short_err)) => {
                // Long succeeded, short failed - close long leg
                let _ = long_adapter.close_position(&long_res.order_id).await;

                Ok(ArbitrageExecution {
                    opportunity_id: opportunity.id,
                    symbol: opportunity.symbol.clone(),
                    long_exchange: opportunity.long_exchange.clone(),
                    short_exchange: opportunity.short_exchange.clone(),
                    long_result: long_res,
                    short_result: TradeResult {
                        order_id: String::new(),
                        exchange: opportunity.short_exchange.clone(),
                        status: OrderStatus::Failed {
                            reason: "Order submission failed".to_string(),
                        },
                        filled_price: None,
                        filled_size: None,
                        fees: 0.0,
                        tx_hash: None,
                    },
                    position: None,
                    success: false,
                })
            }
            (Err(_long_err), Ok(short_res)) => {
                // Short succeeded, long failed - close short leg
                let _ = short_adapter.close_position(&short_res.order_id).await;

                Ok(ArbitrageExecution {
                    opportunity_id: opportunity.id,
                    symbol: opportunity.symbol.clone(),
                    long_exchange: opportunity.long_exchange.clone(),
                    short_exchange: opportunity.short_exchange.clone(),
                    long_result: TradeResult {
                        order_id: String::new(),
                        exchange: opportunity.long_exchange.clone(),
                        status: OrderStatus::Failed {
                            reason: "Order submission failed".to_string(),
                        },
                        filled_price: None,
                        filled_size: None,
                        fees: 0.0,
                        tx_hash: None,
                    },
                    short_result: short_res,
                    position: None,
                    success: false,
                })
            }
            (Err(long_err), Err(_short_err)) => {
                // Both failed
                Err(TradeError::PartialExecutionFailure(format!(
                    "Both legs failed: {}",
                    long_err
                )))
            }
        }
    }

    /// Close an arbitrage position on both exchanges
    pub async fn close_arbitrage_position(
        &self,
        position: &ArbitragePosition,
    ) -> Result<CloseResult, TradeError> {
        let long_adapter = self
            .adapters
            .get(&position.long_position.exchange)
            .ok_or_else(|| {
                TradeError::ExchangeNotFound(position.long_position.exchange.clone())
            })?;

        let short_adapter = self
            .adapters
            .get(&position.short_position.exchange)
            .ok_or_else(|| {
                TradeError::ExchangeNotFound(position.short_position.exchange.clone())
            })?;

        // Close both positions concurrently
        let long_position_id = position.long_position.id.to_string();
        let short_position_id = position.short_position.id.to_string();
        let (long_close, short_close) = tokio::join!(
            long_adapter.close_position(&long_position_id),
            short_adapter.close_position(&short_position_id)
        );

        let long_result = long_close.unwrap_or_else(|e| TradeResult {
            order_id: String::new(),
            exchange: position.long_position.exchange.clone(),
            status: OrderStatus::Failed {
                reason: e.to_string(),
            },
            filled_price: None,
            filled_size: None,
            fees: 0.0,
            tx_hash: None,
        });

        let short_result = short_close.unwrap_or_else(|e| TradeResult {
            order_id: String::new(),
            exchange: position.short_position.exchange.clone(),
            status: OrderStatus::Failed {
                reason: e.to_string(),
            },
            filled_price: None,
            filled_size: None,
            fees: 0.0,
            tx_hash: None,
        });

        let success = long_result.is_filled() && short_result.is_filled();
        let realized_pnl = position.total_unrealized_pnl;

        Ok(CloseResult {
            position_id: position.id,
            long_close: long_result,
            short_close: short_result,
            realized_pnl,
            success,
        })
    }

    fn create_arbitrage_position(
        &self,
        opportunity: &ArbitrageOpportunity,
        long_result: &TradeResult,
        short_result: &TradeResult,
        size: f64,
    ) -> ArbitragePosition {
        let now = chrono::Utc::now();

        let long_position = Position::new(
            &opportunity.long_exchange,
            &opportunity.symbol,
            OrderSide::Long,
            size,
            long_result.filled_price.unwrap_or(opportunity.long_price),
            now,
        );

        let short_position = Position::new(
            &opportunity.short_exchange,
            &opportunity.symbol,
            OrderSide::Short,
            size,
            short_result.filled_price.unwrap_or(opportunity.short_price),
            now,
        );

        ArbitragePosition::new(
            &opportunity.symbol,
            long_position,
            short_position,
            opportunity.spread_percent,
        )
    }
}

impl Default for TradeExecutor {
    fn default() -> Self {
        Self::new(10000.0) // Default max position size
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArbitrageOpportunity, SpreadDirection};
    use proptest::prelude::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    // ============================================================================
    // Mock Exchange Adapter for Testing
    // ============================================================================

    /// Mock adapter that can be configured to succeed or fail
    struct MockExchangeAdapter {
        name: String,
        should_fail: AtomicBool,
        close_called: AtomicBool,
    }

    impl MockExchangeAdapter {
        fn new(name: &str, should_fail: bool) -> Self {
            Self {
                name: name.to_string(),
                should_fail: AtomicBool::new(should_fail),
                close_called: AtomicBool::new(false),
            }
        }

        fn was_close_called(&self) -> bool {
            self.close_called.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ExchangeAdapter for MockExchangeAdapter {
        async fn open_position(&self, order: &TradeOrder) -> Result<TradeResult, TradeError> {
            if self.should_fail.load(Ordering::SeqCst) {
                return Err(TradeError::OrderFailed("Mock failure".to_string()));
            }

            Ok(TradeResult {
                order_id: format!("mock_order_{}", uuid::Uuid::new_v4()),
                exchange: self.name.clone(),
                status: OrderStatus::Filled,
                filled_price: Some(50000.0),
                filled_size: Some(order.size),
                fees: 5.0,
                tx_hash: None,
            })
        }

        async fn close_position(&self, _position_id: &str) -> Result<TradeResult, TradeError> {
            self.close_called.store(true, Ordering::SeqCst);
            Ok(TradeResult {
                order_id: "close_order".to_string(),
                exchange: self.name.clone(),
                status: OrderStatus::Filled,
                filled_price: Some(50000.0),
                filled_size: Some(1.0),
                fees: 5.0,
                tx_hash: None,
            })
        }

        async fn get_position(&self, _symbol: &str) -> Result<Option<Position>, TradeError> {
            Ok(None)
        }

        async fn get_balance(&self) -> Result<f64, TradeError> {
            Ok(10000.0)
        }

        fn exchange_name(&self) -> &str {
            &self.name
        }
    }

    fn create_test_opportunity() -> ArbitrageOpportunity {
        ArbitrageOpportunity::new(
            "BTC/USDT",
            "AZverse",
            "GMX",
            50000.0,
            50100.0,
            0.2,
            100.0,
            10.0,
            5.0,
            0.9,
        )
    }

    // ============================================================================
    // Unit Tests
    // ============================================================================

    #[tokio::test]
    async fn test_execute_arbitrage_both_succeed() {
        let mut executor = TradeExecutor::new(10000.0);
        
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", false));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", false));
        
        executor.register_adapter(azverse_adapter);
        executor.register_adapter(gmx_adapter);
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await;
        
        assert!(result.is_ok());
        let execution = result.unwrap();
        assert!(execution.success);
        assert!(execution.position.is_some());
        assert!(execution.long_result.is_filled());
        assert!(execution.short_result.is_filled());
    }

    #[tokio::test]
    async fn test_execute_arbitrage_long_fails_closes_short() {
        let mut executor = TradeExecutor::new(10000.0);
        
        // AZverse (long) fails, GMX (short) succeeds
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", true));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", false));
        
        executor.register_adapter(azverse_adapter);
        executor.register_adapter(gmx_adapter.clone());
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await;
        
        assert!(result.is_ok());
        let execution = result.unwrap();
        assert!(!execution.success);
        assert!(execution.position.is_none());
        // Short leg should have been closed
        assert!(gmx_adapter.was_close_called());
    }

    #[tokio::test]
    async fn test_execute_arbitrage_short_fails_closes_long() {
        let mut executor = TradeExecutor::new(10000.0);
        
        // AZverse (long) succeeds, GMX (short) fails
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", false));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", true));
        
        executor.register_adapter(azverse_adapter.clone());
        executor.register_adapter(gmx_adapter);
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await;
        
        assert!(result.is_ok());
        let execution = result.unwrap();
        assert!(!execution.success);
        assert!(execution.position.is_none());
        // Long leg should have been closed
        assert!(azverse_adapter.was_close_called());
    }

    #[tokio::test]
    async fn test_execute_arbitrage_both_fail() {
        let mut executor = TradeExecutor::new(10000.0);
        
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", true));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", true));
        
        executor.register_adapter(azverse_adapter);
        executor.register_adapter(gmx_adapter);
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await;
        
        assert!(result.is_err());
        match result {
            Err(TradeError::PartialExecutionFailure(_)) => {}
            _ => panic!("Expected PartialExecutionFailure error"),
        }
    }

    #[tokio::test]
    async fn test_execute_arbitrage_exchange_not_found() {
        let executor = TradeExecutor::new(10000.0);
        // No adapters registered
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await;
        
        assert!(result.is_err());
        match result {
            Err(TradeError::ExchangeNotFound(_)) => {}
            _ => panic!("Expected ExchangeNotFound error"),
        }
    }

    #[tokio::test]
    async fn test_execute_arbitrage_zero_size_rejected() {
        let mut executor = TradeExecutor::new(10000.0);
        
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", false));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", false));
        
        executor.register_adapter(azverse_adapter);
        executor.register_adapter(gmx_adapter);
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 0.0).await;
        
        assert!(result.is_err());
        match result {
            Err(TradeError::InvalidOrder(_)) => {}
            _ => panic!("Expected InvalidOrder error"),
        }
    }

    #[tokio::test]
    async fn test_execute_arbitrage_size_constrained() {
        let mut executor = TradeExecutor::new(500.0); // Max 500
        
        let azverse_adapter = Arc::new(MockExchangeAdapter::new("AZverse", false));
        let gmx_adapter = Arc::new(MockExchangeAdapter::new("GMX", false));
        
        executor.register_adapter(azverse_adapter);
        executor.register_adapter(gmx_adapter);
        
        let opportunity = create_test_opportunity();
        let result = executor.execute_arbitrage(&opportunity, 1000.0).await; // Request 1000
        
        assert!(result.is_ok());
        let execution = result.unwrap();
        assert!(execution.success);
        // Position should be created with constrained size
        let position = execution.position.unwrap();
        assert_eq!(position.long_position.size, 500.0);
        assert_eq!(position.short_position.size, 500.0);
    }

    #[test]
    fn test_trade_direction_from_spread_azverse_lower() {
        let direction = TradeDirection::from_spread_direction(SpreadDirection::AZverseLower);
        assert_eq!(direction.azverse_side, OrderSide::Long);
        assert_eq!(direction.hedge_side, OrderSide::Short);
    }

    #[test]
    fn test_trade_direction_from_spread_azverse_higher() {
        let direction = TradeDirection::from_spread_direction(SpreadDirection::AZverseHigher);
        assert_eq!(direction.azverse_side, OrderSide::Short);
        assert_eq!(direction.hedge_side, OrderSide::Long);
    }

    #[test]
    fn test_trade_direction_from_prices_azverse_lower() {
        let direction = TradeDirection::from_prices(50000.0, 50100.0);
        assert_eq!(direction.azverse_side, OrderSide::Long);
        assert_eq!(direction.hedge_side, OrderSide::Short);
    }

    #[test]
    fn test_trade_direction_from_prices_azverse_higher() {
        let direction = TradeDirection::from_prices(50100.0, 50000.0);
        assert_eq!(direction.azverse_side, OrderSide::Short);
        assert_eq!(direction.hedge_side, OrderSide::Long);
    }

    #[test]
    fn test_trade_direction_equal_prices() {
        // When prices are equal, azverse is not lower, so short on azverse
        let direction = TradeDirection::from_prices(50000.0, 50000.0);
        assert_eq!(direction.azverse_side, OrderSide::Short);
        assert_eq!(direction.hedge_side, OrderSide::Long);
    }

    #[test]
    fn test_constrain_position_size_under_limit() {
        let result = constrain_position_size(5000.0, 10000.0);
        assert_eq!(result, 5000.0);
    }

    #[test]
    fn test_constrain_position_size_over_limit() {
        let result = constrain_position_size(15000.0, 10000.0);
        assert_eq!(result, 10000.0);
    }

    #[test]
    fn test_constrain_position_size_at_limit() {
        let result = constrain_position_size(10000.0, 10000.0);
        assert_eq!(result, 10000.0);
    }

    #[test]
    fn test_constrain_position_size_zero_requested() {
        let result = constrain_position_size(0.0, 10000.0);
        assert_eq!(result, 0.0);
    }

    #[test]
    fn test_constrain_position_size_negative_requested() {
        let result = constrain_position_size(-100.0, 10000.0);
        assert_eq!(result, 0.0);
    }

    #[test]
    fn test_constrain_position_size_zero_max() {
        let result = constrain_position_size(5000.0, 0.0);
        assert_eq!(result, 0.0);
    }

    #[test]
    fn test_trade_executor_default() {
        let executor = TradeExecutor::default();
        assert_eq!(executor.max_position_size, 10000.0);
        assert!(executor.adapters.is_empty());
    }

    // ============================================================================
    // Property-Based Tests
    // ============================================================================

    // **Feature: perp-arbitrage-bot, Property 8: Trade Direction Correctness**
    // **Validates: Requirements 3.2, 3.3**
    //
    // For any price pair (azverse_price, hedge_price):
    // - If azverse_price < hedge_price, the system SHALL open LONG on AZverse and SHORT on hedge
    // - If azverse_price > hedge_price, the system SHALL open SHORT on AZverse and LONG on hedge

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// Property 8a: When AZverse price is lower, open LONG on AZverse and SHORT on hedge
        #[test]
        fn prop_trade_direction_azverse_lower(
            azverse_price in 1.0f64..1_000_000.0,
            price_diff in 0.01f64..10_000.0,
        ) {
            let hedge_price = azverse_price + price_diff;
            let direction = TradeDirection::from_prices(azverse_price, hedge_price);
            
            prop_assert_eq!(direction.azverse_side, OrderSide::Long,
                "When AZverse price ({}) < hedge price ({}), should LONG on AZverse",
                azverse_price, hedge_price);
            prop_assert_eq!(direction.hedge_side, OrderSide::Short,
                "When AZverse price ({}) < hedge price ({}), should SHORT on hedge",
                azverse_price, hedge_price);
        }

        /// Property 8b: When AZverse price is higher, open SHORT on AZverse and LONG on hedge
        #[test]
        fn prop_trade_direction_azverse_higher(
            hedge_price in 1.0f64..1_000_000.0,
            price_diff in 0.01f64..10_000.0,
        ) {
            let azverse_price = hedge_price + price_diff;
            let direction = TradeDirection::from_prices(azverse_price, hedge_price);
            
            prop_assert_eq!(direction.azverse_side, OrderSide::Short,
                "When AZverse price ({}) > hedge price ({}), should SHORT on AZverse",
                azverse_price, hedge_price);
            prop_assert_eq!(direction.hedge_side, OrderSide::Long,
                "When AZverse price ({}) > hedge price ({}), should LONG on hedge",
                azverse_price, hedge_price);
        }

        /// Property 8c: Trade direction sides are always opposite
        #[test]
        fn prop_trade_direction_sides_opposite(
            azverse_price in 1.0f64..1_000_000.0,
            hedge_price in 1.0f64..1_000_000.0,
        ) {
            let direction = TradeDirection::from_prices(azverse_price, hedge_price);
            
            prop_assert_ne!(direction.azverse_side, direction.hedge_side,
                "AZverse side and hedge side must always be opposite");
        }

        /// Property 8d: Trade direction from SpreadDirection is consistent with from_prices
        #[test]
        fn prop_trade_direction_consistency(
            azverse_price in 1.0f64..1_000_000.0,
            hedge_price in 1.0f64..1_000_000.0,
        ) {
            // Skip equal prices as SpreadDirection doesn't have an "equal" variant
            prop_assume!(azverse_price != hedge_price);
            
            let from_prices = TradeDirection::from_prices(azverse_price, hedge_price);
            
            let spread_direction = if azverse_price < hedge_price {
                SpreadDirection::AZverseLower
            } else {
                SpreadDirection::AZverseHigher
            };
            let from_spread = TradeDirection::from_spread_direction(spread_direction);
            
            prop_assert_eq!(from_prices.azverse_side, from_spread.azverse_side,
                "Trade direction from prices should match direction from spread");
            prop_assert_eq!(from_prices.hedge_side, from_spread.hedge_side,
                "Trade direction from prices should match direction from spread");
        }
    }

    // **Feature: perp-arbitrage-bot, Property 9: Position Size Constraint**
    // **Validates: Requirements 3.4, 5.2**
    //
    // For any requested position size and maximum limit,
    // the actual position size SHALL equal min(requested_size, max_limit).

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// Property 9a: Position size is always <= max_size
        #[test]
        fn prop_position_size_never_exceeds_max(
            requested in 0.01f64..1_000_000.0,
            max_size in 0.01f64..1_000_000.0,
        ) {
            let result = constrain_position_size(requested, max_size);
            prop_assert!(result <= max_size,
                "Constrained size {} should never exceed max {}",
                result, max_size);
        }

        /// Property 9b: Position size equals min(requested, max)
        #[test]
        fn prop_position_size_equals_min(
            requested in 0.01f64..1_000_000.0,
            max_size in 0.01f64..1_000_000.0,
        ) {
            let result = constrain_position_size(requested, max_size);
            let expected = requested.min(max_size);
            
            prop_assert!((result - expected).abs() < f64::EPSILON,
                "Constrained size {} should equal min({}, {}) = {}",
                result, requested, max_size, expected);
        }

        /// Property 9c: When requested <= max, result equals requested
        #[test]
        fn prop_position_size_preserves_small_requests(
            max_size in 100.0f64..1_000_000.0,
            ratio in 0.01f64..1.0,
        ) {
            let requested = max_size * ratio;
            let result = constrain_position_size(requested, max_size);
            
            prop_assert!((result - requested).abs() < f64::EPSILON,
                "When requested ({}) <= max ({}), result should equal requested",
                requested, max_size);
        }

        /// Property 9d: When requested > max, result equals max
        #[test]
        fn prop_position_size_caps_large_requests(
            max_size in 1.0f64..100_000.0,
            excess_ratio in 1.01f64..10.0,
        ) {
            let requested = max_size * excess_ratio;
            let result = constrain_position_size(requested, max_size);
            
            prop_assert!((result - max_size).abs() < f64::EPSILON,
                "When requested ({}) > max ({}), result should equal max",
                requested, max_size);
        }

        /// Property 9e: Zero or negative inputs return zero
        #[test]
        fn prop_position_size_handles_invalid_inputs(
            invalid_requested in -1_000_000.0f64..=0.0,
            max_size in 0.01f64..1_000_000.0,
        ) {
            let result = constrain_position_size(invalid_requested, max_size);
            prop_assert_eq!(result, 0.0,
                "Invalid requested size {} should result in 0",
                invalid_requested);
        }

        /// Property 9f: Zero or negative max returns zero
        #[test]
        fn prop_position_size_handles_invalid_max(
            requested in 0.01f64..1_000_000.0,
            invalid_max in -1_000_000.0f64..=0.0,
        ) {
            let result = constrain_position_size(requested, invalid_max);
            prop_assert_eq!(result, 0.0,
                "Invalid max size {} should result in 0",
                invalid_max);
        }

        /// Property 9g: Result is always non-negative
        #[test]
        fn prop_position_size_always_non_negative(
            requested in prop::num::f64::ANY,
            max_size in prop::num::f64::ANY,
        ) {
            prop_assume!(requested.is_finite() && max_size.is_finite());
            let result = constrain_position_size(requested, max_size);
            prop_assert!(result >= 0.0,
                "Result {} should always be non-negative",
                result);
        }
    }
}
