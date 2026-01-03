//! Core data types used throughout the arbitrage bot.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Price data from an exchange
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceData {
    pub exchange: String,
    pub symbol: String,
    pub bid: f64,
    pub ask: f64,
    pub last: f64,
    pub timestamp: DateTime<Utc>,
}

impl PriceData {
    /// Create a new PriceData instance
    pub fn new(
        exchange: impl Into<String>,
        symbol: impl Into<String>,
        bid: f64,
        ask: f64,
        last: f64,
        timestamp: DateTime<Utc>,
    ) -> Self {
        Self {
            exchange: exchange.into(),
            symbol: symbol.into(),
            bid,
            ask,
            last,
            timestamp,
        }
    }

    /// Get the mid price (average of bid and ask)
    pub fn mid_price(&self) -> f64 {
        (self.bid + self.ask) / 2.0
    }
}

/// Result of spread calculation
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpreadResult {
    pub spread_percent: f64,
    pub direction: SpreadDirection,
    pub is_profitable: bool,
}

impl SpreadResult {
    /// Create a new SpreadResult
    pub fn new(spread_percent: f64, direction: SpreadDirection, is_profitable: bool) -> Self {
        Self {
            spread_percent,
            direction,
            is_profitable,
        }
    }
}

/// Direction of the spread
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpreadDirection {
    /// AZverse price is lower - open long on AZverse
    AZverseLower,
    /// AZverse price is higher - open short on AZverse
    AZverseHigher,
}

/// Trade order to be submitted
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeOrder {
    pub id: Uuid,
    pub exchange: String,
    pub symbol: String,
    pub side: OrderSide,
    pub size: f64,
    pub order_type: OrderType,
    pub leverage: u32,
}

impl TradeOrder {
    /// Create a new market order
    pub fn market(
        exchange: impl Into<String>,
        symbol: impl Into<String>,
        side: OrderSide,
        size: f64,
        leverage: u32,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            exchange: exchange.into(),
            symbol: symbol.into(),
            side,
            size,
            order_type: OrderType::Market,
            leverage,
        }
    }

    /// Create a new limit order
    pub fn limit(
        exchange: impl Into<String>,
        symbol: impl Into<String>,
        side: OrderSide,
        size: f64,
        price: f64,
        leverage: u32,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            exchange: exchange.into(),
            symbol: symbol.into(),
            side,
            size,
            order_type: OrderType::Limit { price },
            leverage,
        }
    }
}

/// Order side
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderSide {
    Long,
    Short,
}

impl OrderSide {
    /// Get the opposite side
    pub fn opposite(&self) -> Self {
        match self {
            OrderSide::Long => OrderSide::Short,
            OrderSide::Short => OrderSide::Long,
        }
    }

    /// Get the sign multiplier for PnL calculations (Long = 1, Short = -1)
    pub fn sign(&self) -> f64 {
        match self {
            OrderSide::Long => 1.0,
            OrderSide::Short => -1.0,
        }
    }
}

/// Order type
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum OrderType {
    Market,
    Limit { price: f64 },
}

/// Result of a trade execution
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeResult {
    pub order_id: String,
    pub exchange: String,
    pub status: OrderStatus,
    pub filled_price: Option<f64>,
    pub filled_size: Option<f64>,
    pub fees: f64,
    pub tx_hash: Option<String>,
}

impl TradeResult {
    /// Check if the order was successfully filled
    pub fn is_filled(&self) -> bool {
        matches!(self.status, OrderStatus::Filled)
    }

    /// Check if the order failed
    pub fn is_failed(&self) -> bool {
        matches!(self.status, OrderStatus::Failed { .. })
    }
}

/// Order status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderStatus {
    Pending,
    Filled,
    PartiallyFilled,
    Failed { reason: String },
    Cancelled,
}

/// A single position on an exchange
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub id: Uuid,
    pub exchange: String,
    pub symbol: String,
    pub side: OrderSide,
    pub size: f64,
    pub entry_price: f64,
    pub current_price: f64,
    pub unrealized_pnl: f64,
    pub opened_at: DateTime<Utc>,
}

impl Position {
    /// Create a new position
    pub fn new(
        exchange: impl Into<String>,
        symbol: impl Into<String>,
        side: OrderSide,
        size: f64,
        entry_price: f64,
        opened_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            exchange: exchange.into(),
            symbol: symbol.into(),
            side,
            size,
            entry_price,
            current_price: entry_price,
            unrealized_pnl: 0.0,
            opened_at,
        }
    }

    /// Calculate unrealized PnL based on current price
    /// Formula: (current_price - entry_price) * size * side_sign
    pub fn calculate_pnl(&self) -> f64 {
        (self.current_price - self.entry_price) * self.size * self.side.sign()
    }

    /// Update the current price and recalculate PnL
    pub fn update_price(&mut self, new_price: f64) {
        self.current_price = new_price;
        self.unrealized_pnl = self.calculate_pnl();
    }
}

/// An arbitrage position pair (long + short)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbitragePosition {
    pub id: Uuid,
    pub symbol: String,
    pub long_position: Position,
    pub short_position: Position,
    pub entry_spread: f64,
    pub current_spread: f64,
    pub total_unrealized_pnl: f64,
    pub opened_at: DateTime<Utc>,
}

impl ArbitragePosition {
    /// Create a new arbitrage position from long and short positions
    pub fn new(
        symbol: impl Into<String>,
        long_position: Position,
        short_position: Position,
        entry_spread: f64,
    ) -> Self {
        let opened_at = long_position.opened_at;
        Self {
            id: Uuid::new_v4(),
            symbol: symbol.into(),
            long_position,
            short_position,
            entry_spread,
            current_spread: entry_spread,
            total_unrealized_pnl: 0.0,
            opened_at,
        }
    }

    /// Calculate total unrealized PnL from both positions
    pub fn calculate_total_pnl(&self) -> f64 {
        self.long_position.unrealized_pnl + self.short_position.unrealized_pnl
    }

    /// Update prices and recalculate PnL
    pub fn update_prices(&mut self, long_price: f64, short_price: f64) {
        self.long_position.update_price(long_price);
        self.short_position.update_price(short_price);
        self.total_unrealized_pnl = self.calculate_total_pnl();
        
        // Recalculate current spread
        let min_price = long_price.min(short_price);
        if min_price > 0.0 {
            self.current_spread = (short_price - long_price).abs() / min_price * 100.0;
        }
    }

    /// Get the duration the position has been open
    pub fn duration(&self) -> chrono::Duration {
        Utc::now() - self.opened_at
    }
}

/// Arbitrage opportunity detected
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbitrageOpportunity {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub long_price: f64,
    pub short_price: f64,
    pub spread_percent: f64,
    pub expected_profit_usd: f64,
    pub fees_usd: f64,
    pub gas_cost_usd: f64,
    pub net_profit_usd: f64,
    pub confidence_score: f64,
    pub detected_at: DateTime<Utc>,
}

impl ArbitrageOpportunity {
    /// Create a new arbitrage opportunity
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        symbol: impl Into<String>,
        long_exchange: impl Into<String>,
        short_exchange: impl Into<String>,
        long_price: f64,
        short_price: f64,
        spread_percent: f64,
        expected_profit_usd: f64,
        fees_usd: f64,
        gas_cost_usd: f64,
        confidence_score: f64,
    ) -> Self {
        let net_profit_usd = expected_profit_usd - fees_usd - gas_cost_usd;
        Self {
            id: Uuid::new_v4(),
            symbol: symbol.into(),
            long_exchange: long_exchange.into(),
            short_exchange: short_exchange.into(),
            long_price,
            short_price,
            spread_percent,
            expected_profit_usd,
            fees_usd,
            gas_cost_usd,
            net_profit_usd,
            confidence_score,
            detected_at: Utc::now(),
        }
    }

    /// Check if the opportunity is profitable after all costs
    pub fn is_profitable(&self) -> bool {
        self.net_profit_usd > 0.0
    }

    /// Calculate profit-to-risk ratio (used for ranking)
    pub fn profit_to_risk_ratio(&self) -> f64 {
        if self.fees_usd + self.gas_cost_usd > 0.0 {
            self.net_profit_usd / (self.fees_usd + self.gas_cost_usd)
        } else {
            self.net_profit_usd
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_price_data_serialization() {
        let price = PriceData::new(
            "AZverse",
            "BTC/USDT",
            50000.0,
            50010.0,
            50005.0,
            Utc::now(),
        );
        
        let json = serde_json::to_string(&price).unwrap();
        let deserialized: PriceData = serde_json::from_str(&json).unwrap();
        
        assert_eq!(price.exchange, deserialized.exchange);
        assert_eq!(price.symbol, deserialized.symbol);
        assert_eq!(price.bid, deserialized.bid);
        assert_eq!(price.ask, deserialized.ask);
        assert_eq!(price.last, deserialized.last);
    }

    #[test]
    fn test_price_data_mid_price() {
        let price = PriceData::new(
            "AZverse",
            "BTC/USDT",
            50000.0,
            50010.0,
            50005.0,
            Utc::now(),
        );
        
        assert_eq!(price.mid_price(), 50005.0);
    }

    #[test]
    fn test_spread_result_serialization() {
        let spread = SpreadResult::new(0.5, SpreadDirection::AZverseLower, true);
        
        let json = serde_json::to_string(&spread).unwrap();
        let deserialized: SpreadResult = serde_json::from_str(&json).unwrap();
        
        assert_eq!(spread, deserialized);
    }

    #[test]
    fn test_spread_direction_serialization() {
        let direction = SpreadDirection::AZverseLower;
        let json = serde_json::to_string(&direction).unwrap();
        let deserialized: SpreadDirection = serde_json::from_str(&json).unwrap();
        
        assert_eq!(direction, deserialized);
    }
}

#[cfg(test)]
mod tests_order {
    use super::*;

    #[test]
    fn test_order_side_opposite() {
        assert_eq!(OrderSide::Long.opposite(), OrderSide::Short);
        assert_eq!(OrderSide::Short.opposite(), OrderSide::Long);
    }

    #[test]
    fn test_order_side_sign() {
        assert_eq!(OrderSide::Long.sign(), 1.0);
        assert_eq!(OrderSide::Short.sign(), -1.0);
    }

    #[test]
    fn test_trade_order_market() {
        let order = TradeOrder::market("AZverse", "BTC/USDT", OrderSide::Long, 1.0, 10);
        
        assert_eq!(order.exchange, "AZverse");
        assert_eq!(order.symbol, "BTC/USDT");
        assert_eq!(order.side, OrderSide::Long);
        assert_eq!(order.size, 1.0);
        assert_eq!(order.order_type, OrderType::Market);
        assert_eq!(order.leverage, 10);
    }

    #[test]
    fn test_trade_order_limit() {
        let order = TradeOrder::limit("AZverse", "BTC/USDT", OrderSide::Short, 1.0, 50000.0, 5);
        
        assert_eq!(order.exchange, "AZverse");
        assert_eq!(order.side, OrderSide::Short);
        assert_eq!(order.order_type, OrderType::Limit { price: 50000.0 });
    }

    #[test]
    fn test_trade_result_status_checks() {
        let filled = TradeResult {
            order_id: "123".to_string(),
            exchange: "AZverse".to_string(),
            status: OrderStatus::Filled,
            filled_price: Some(50000.0),
            filled_size: Some(1.0),
            fees: 5.0,
            tx_hash: None,
        };
        
        assert!(filled.is_filled());
        assert!(!filled.is_failed());
        
        let failed = TradeResult {
            order_id: "456".to_string(),
            exchange: "AZverse".to_string(),
            status: OrderStatus::Failed { reason: "Insufficient balance".to_string() },
            filled_price: None,
            filled_size: None,
            fees: 0.0,
            tx_hash: None,
        };
        
        assert!(!failed.is_filled());
        assert!(failed.is_failed());
    }
}

#[cfg(test)]
mod tests_position {
    use super::*;

    #[test]
    fn test_position_pnl_calculation() {
        let mut position = Position::new(
            "AZverse",
            "BTC/USDT",
            OrderSide::Long,
            1.0,
            50000.0,
            Utc::now(),
        );
        
        // Long position: profit when price goes up
        position.update_price(51000.0);
        assert_eq!(position.unrealized_pnl, 1000.0);
        
        // Long position: loss when price goes down
        position.update_price(49000.0);
        assert_eq!(position.unrealized_pnl, -1000.0);
    }

    #[test]
    fn test_position_pnl_short() {
        let mut position = Position::new(
            "GMX",
            "BTC/USDT",
            OrderSide::Short,
            1.0,
            50000.0,
            Utc::now(),
        );
        
        // Short position: profit when price goes down
        position.update_price(49000.0);
        assert_eq!(position.unrealized_pnl, 1000.0);
        
        // Short position: loss when price goes up
        position.update_price(51000.0);
        assert_eq!(position.unrealized_pnl, -1000.0);
    }

    #[test]
    fn test_arbitrage_position_total_pnl() {
        let long_pos = Position::new(
            "AZverse",
            "BTC/USDT",
            OrderSide::Long,
            1.0,
            50000.0,
            Utc::now(),
        );
        
        let short_pos = Position::new(
            "GMX",
            "BTC/USDT",
            OrderSide::Short,
            1.0,
            50100.0,
            Utc::now(),
        );
        
        let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.2);
        
        // Prices converge - both positions profit
        arb_pos.update_prices(50050.0, 50050.0);
        
        // Long: (50050 - 50000) * 1 * 1 = 50
        // Short: (50050 - 50100) * 1 * -1 = 50
        // Total: 100
        assert_eq!(arb_pos.total_unrealized_pnl, 100.0);
    }
}

#[cfg(test)]
mod tests_opportunity {
    use super::*;

    #[test]
    fn test_arbitrage_opportunity_profitability() {
        let profitable = ArbitrageOpportunity::new(
            "BTC/USDT",
            "AZverse",
            "GMX",
            50000.0,
            50100.0,
            0.2,
            100.0,  // expected profit
            10.0,   // fees
            5.0,    // gas
            0.9,    // confidence
        );
        
        assert!(profitable.is_profitable());
        assert_eq!(profitable.net_profit_usd, 85.0);
        
        let unprofitable = ArbitrageOpportunity::new(
            "BTC/USDT",
            "AZverse",
            "GMX",
            50000.0,
            50010.0,
            0.02,
            10.0,   // expected profit
            10.0,   // fees
            5.0,    // gas
            0.5,    // confidence
        );
        
        assert!(!unprofitable.is_profitable());
        assert_eq!(unprofitable.net_profit_usd, -5.0);
    }

    #[test]
    fn test_arbitrage_opportunity_profit_ratio() {
        let opp = ArbitrageOpportunity::new(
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
        );
        
        // net_profit = 85, costs = 15, ratio = 85/15 ≈ 5.67
        let ratio = opp.profit_to_risk_ratio();
        assert!((ratio - 5.666666666666667).abs() < 0.0001);
    }
}
