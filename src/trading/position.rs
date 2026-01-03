//! Position management module for tracking open positions.
//!
//! This module provides functionality for:
//! - Tracking all open arbitrage positions
//! - Calculating unrealized PnL for each position
//! - Determining when positions should be closed based on various triggers
//! - Real-time price updates and PnL recalculation

use crate::config::RiskConfig;
use crate::types::{ArbitragePosition, OrderSide, PriceData};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Reasons for closing a position
#[derive(Debug, Clone, PartialEq)]
pub enum ClosureReason {
    /// Spread has converged below exit threshold
    SpreadConvergence { current_spread: f64, exit_threshold: f64 },
    /// Position has exceeded maximum duration
    MaxDurationExceeded { duration_secs: i64, max_duration_secs: u64 },
    /// Stop loss has been triggered
    StopLossTriggered { unrealized_pnl: f64, stop_loss_threshold: f64 },
    /// Manual closure requested
    Manual,
}

/// Position with closure reason
#[derive(Debug, Clone)]
pub struct PositionToClose {
    pub position: ArbitragePosition,
    pub reason: ClosureReason,
}

/// Configuration for position closure triggers
#[derive(Debug, Clone)]
pub struct ClosureTriggerConfig {
    /// Exit spread threshold (percentage)
    pub exit_spread_percent: f64,
    /// Maximum position duration in seconds
    pub max_position_duration_secs: u64,
    /// Stop loss percentage (of position value)
    pub stop_loss_percent: f64,
}

impl Default for ClosureTriggerConfig {
    fn default() -> Self {
        Self {
            exit_spread_percent: 0.02,
            max_position_duration_secs: 3600,
            stop_loss_percent: 2.0,
        }
    }
}

impl From<&RiskConfig> for ClosureTriggerConfig {
    fn from(risk: &RiskConfig) -> Self {
        Self {
            exit_spread_percent: 0.02, // Default, should come from ArbitrageConfig
            max_position_duration_secs: risk.max_position_duration_secs,
            stop_loss_percent: risk.stop_loss_percent,
        }
    }
}


/// Calculate unrealized PnL for a single position
///
/// Formula: (current_price - entry_price) * size * side_sign
/// where side_sign is 1 for Long and -1 for Short
///
/// # Arguments
/// * `entry_price` - The price at which the position was opened
/// * `current_price` - The current market price
/// * `size` - The position size
/// * `side` - The position side (Long or Short)
///
/// # Returns
/// The unrealized PnL value
pub fn calculate_position_pnl(
    entry_price: f64,
    current_price: f64,
    size: f64,
    side: OrderSide,
) -> f64 {
    (current_price - entry_price) * size * side.sign()
}

/// Calculate total PnL for an arbitrage position pair
///
/// The total PnL is the sum of the unrealized PnL from both the long and short positions.
///
/// # Arguments
/// * `long_pnl` - Unrealized PnL from the long position
/// * `short_pnl` - Unrealized PnL from the short position
///
/// # Returns
/// The total unrealized PnL
pub fn calculate_total_arbitrage_pnl(long_pnl: f64, short_pnl: f64) -> f64 {
    long_pnl + short_pnl
}

/// Check if spread has converged below exit threshold
///
/// # Arguments
/// * `current_spread` - Current spread percentage
/// * `exit_threshold` - Exit spread threshold percentage
///
/// # Returns
/// true if spread has converged (current_spread < exit_threshold)
pub fn check_spread_convergence(current_spread: f64, exit_threshold: f64) -> bool {
    current_spread < exit_threshold
}

/// Check if position has exceeded maximum duration
///
/// # Arguments
/// * `opened_at` - When the position was opened
/// * `max_duration_secs` - Maximum allowed duration in seconds
/// * `now` - Current timestamp (for testability)
///
/// # Returns
/// true if position duration exceeds max_duration_secs
pub fn check_max_duration_exceeded(
    opened_at: DateTime<Utc>,
    max_duration_secs: u64,
    now: DateTime<Utc>,
) -> bool {
    let duration = now - opened_at;
    duration.num_seconds() > max_duration_secs as i64
}

/// Check if stop loss has been triggered
///
/// Stop loss is triggered when unrealized loss exceeds the threshold.
/// The threshold is calculated as: position_value * stop_loss_percent / 100
///
/// # Arguments
/// * `unrealized_pnl` - Current unrealized PnL (negative for loss)
/// * `position_value` - Total position value in USD
/// * `stop_loss_percent` - Stop loss percentage
///
/// # Returns
/// true if stop loss should be triggered
pub fn check_stop_loss_triggered(
    unrealized_pnl: f64,
    position_value: f64,
    stop_loss_percent: f64,
) -> bool {
    if unrealized_pnl >= 0.0 {
        return false; // No loss, no stop loss
    }
    let loss = -unrealized_pnl;
    let threshold = position_value * stop_loss_percent / 100.0;
    loss > threshold
}


/// Position manager for tracking and managing arbitrage positions
pub struct PositionManager {
    /// All open positions indexed by ID
    positions: Arc<RwLock<HashMap<Uuid, ArbitragePosition>>>,
    /// Configuration for closure triggers
    closure_config: ClosureTriggerConfig,
}

impl PositionManager {
    /// Create a new PositionManager with the given closure trigger configuration
    pub fn new(closure_config: ClosureTriggerConfig) -> Self {
        Self {
            positions: Arc::new(RwLock::new(HashMap::new())),
            closure_config,
        }
    }

    /// Create a new PositionManager with default configuration
    pub fn with_defaults() -> Self {
        Self::new(ClosureTriggerConfig::default())
    }

    /// Add a new arbitrage position to track
    pub fn add_position(&self, position: ArbitragePosition) {
        let mut positions = self.positions.write().unwrap();
        positions.insert(position.id, position);
    }

    /// Remove a position by ID
    pub fn remove_position(&self, id: &Uuid) -> Option<ArbitragePosition> {
        let mut positions = self.positions.write().unwrap();
        positions.remove(id)
    }

    /// Get a position by ID
    pub fn get_position(&self, id: &Uuid) -> Option<ArbitragePosition> {
        let positions = self.positions.read().unwrap();
        positions.get(id).cloned()
    }

    /// Get all open positions
    pub fn get_all_positions(&self) -> Vec<ArbitragePosition> {
        let positions = self.positions.read().unwrap();
        positions.values().cloned().collect()
    }

    /// Get the number of open positions
    pub fn position_count(&self) -> usize {
        let positions = self.positions.read().unwrap();
        positions.len()
    }

    /// Update prices for all positions and recalculate PnL
    ///
    /// # Arguments
    /// * `prices` - Map of exchange -> PriceData
    pub fn update_prices(&self, prices: &HashMap<String, PriceData>) {
        let mut positions = self.positions.write().unwrap();
        
        for position in positions.values_mut() {
            // Get prices for both exchanges
            let long_exchange = &position.long_position.exchange;
            let short_exchange = &position.short_position.exchange;
            
            if let Some(long_price_data) = prices.get(long_exchange) {
                position.long_position.update_price(long_price_data.last);
            }
            
            if let Some(short_price_data) = prices.get(short_exchange) {
                position.short_position.update_price(short_price_data.last);
            }
            
            // Recalculate total PnL
            position.total_unrealized_pnl = position.calculate_total_pnl();
            
            // Recalculate current spread
            let long_price = position.long_position.current_price;
            let short_price = position.short_position.current_price;
            let min_price = long_price.min(short_price);
            if min_price > 0.0 {
                position.current_spread = (short_price - long_price).abs() / min_price * 100.0;
            }
        }
    }

    /// Update prices for a specific position
    pub fn update_position_prices(&self, id: &Uuid, long_price: f64, short_price: f64) {
        let mut positions = self.positions.write().unwrap();
        if let Some(position) = positions.get_mut(id) {
            position.update_prices(long_price, short_price);
        }
    }


    /// Get positions that need to be closed based on closure triggers
    ///
    /// Checks each position against:
    /// 1. Spread convergence below exit threshold
    /// 2. Maximum duration exceeded
    /// 3. Stop loss triggered
    ///
    /// # Returns
    /// Vector of positions that should be closed with their closure reasons
    pub fn get_positions_to_close(&self) -> Vec<PositionToClose> {
        self.get_positions_to_close_at(Utc::now())
    }

    /// Get positions that need to be closed at a specific time (for testing)
    pub fn get_positions_to_close_at(&self, now: DateTime<Utc>) -> Vec<PositionToClose> {
        let positions = self.positions.read().unwrap();
        let mut to_close = Vec::new();

        for position in positions.values() {
            if let Some(reason) = self.check_closure_triggers(position, now) {
                to_close.push(PositionToClose {
                    position: position.clone(),
                    reason,
                });
            }
        }

        to_close
    }

    /// Check all closure triggers for a position
    fn check_closure_triggers(
        &self,
        position: &ArbitragePosition,
        now: DateTime<Utc>,
    ) -> Option<ClosureReason> {
        // Check spread convergence first (most common exit)
        if check_spread_convergence(position.current_spread, self.closure_config.exit_spread_percent) {
            return Some(ClosureReason::SpreadConvergence {
                current_spread: position.current_spread,
                exit_threshold: self.closure_config.exit_spread_percent,
            });
        }

        // Check max duration
        if check_max_duration_exceeded(
            position.opened_at,
            self.closure_config.max_position_duration_secs,
            now,
        ) {
            let duration = now - position.opened_at;
            return Some(ClosureReason::MaxDurationExceeded {
                duration_secs: duration.num_seconds(),
                max_duration_secs: self.closure_config.max_position_duration_secs,
            });
        }

        // Check stop loss
        let position_value = position.long_position.size * position.long_position.entry_price
            + position.short_position.size * position.short_position.entry_price;
        
        if check_stop_loss_triggered(
            position.total_unrealized_pnl,
            position_value,
            self.closure_config.stop_loss_percent,
        ) {
            let threshold = position_value * self.closure_config.stop_loss_percent / 100.0;
            return Some(ClosureReason::StopLossTriggered {
                unrealized_pnl: position.total_unrealized_pnl,
                stop_loss_threshold: -threshold,
            });
        }

        None
    }

    /// Get total exposure across all positions (sum of position values)
    pub fn get_total_exposure(&self) -> f64 {
        let positions = self.positions.read().unwrap();
        positions.values().map(|p| {
            p.long_position.size * p.long_position.entry_price
                + p.short_position.size * p.short_position.entry_price
        }).sum()
    }

    /// Get total unrealized PnL across all positions
    pub fn get_total_unrealized_pnl(&self) -> f64 {
        let positions = self.positions.read().unwrap();
        positions.values().map(|p| p.total_unrealized_pnl).sum()
    }

    /// Get positions for a specific symbol
    pub fn get_positions_by_symbol(&self, symbol: &str) -> Vec<ArbitragePosition> {
        let positions = self.positions.read().unwrap();
        positions
            .values()
            .filter(|p| p.symbol == symbol)
            .cloned()
            .collect()
    }
}

impl Default for PositionManager {
    fn default() -> Self {
        Self::with_defaults()
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OrderSide, Position};
    use proptest::prelude::*;

    // ============================================================================
    // Property-Based Tests
    // ============================================================================

    // **Feature: perp-arbitrage-bot, Property 10: PnL Calculation Accuracy**
    // **Validates: Requirements 4.1**
    //
    // For any position with entry_price, current_price, size, and side (long=1, short=-1),
    // the unrealized PnL SHALL equal (current_price - entry_price) * size * side.

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// Property 10a: PnL calculation for Long positions
        /// PnL = (current_price - entry_price) * size * 1
        #[test]
        fn prop_pnl_calculation_long(
            entry_price in 0.01f64..100_000.0,
            current_price in 0.01f64..100_000.0,
            size in 0.001f64..1000.0,
        ) {
            let expected_pnl = (current_price - entry_price) * size * 1.0;
            let actual_pnl = calculate_position_pnl(entry_price, current_price, size, OrderSide::Long);
            
            prop_assert!(
                (actual_pnl - expected_pnl).abs() < 1e-10,
                "Long PnL mismatch: expected {}, got {} for entry={}, current={}, size={}",
                expected_pnl, actual_pnl, entry_price, current_price, size
            );
        }

        /// Property 10b: PnL calculation for Short positions
        /// PnL = (current_price - entry_price) * size * -1
        #[test]
        fn prop_pnl_calculation_short(
            entry_price in 0.01f64..100_000.0,
            current_price in 0.01f64..100_000.0,
            size in 0.001f64..1000.0,
        ) {
            let expected_pnl = (current_price - entry_price) * size * -1.0;
            let actual_pnl = calculate_position_pnl(entry_price, current_price, size, OrderSide::Short);
            
            prop_assert!(
                (actual_pnl - expected_pnl).abs() < 1e-10,
                "Short PnL mismatch: expected {}, got {} for entry={}, current={}, size={}",
                expected_pnl, actual_pnl, entry_price, current_price, size
            );
        }

        /// Property 10c: Total arbitrage PnL is sum of long and short PnL
        #[test]
        fn prop_total_arbitrage_pnl_is_sum(
            long_pnl in -100_000.0f64..100_000.0,
            short_pnl in -100_000.0f64..100_000.0,
        ) {
            let expected_total = long_pnl + short_pnl;
            let actual_total = calculate_total_arbitrage_pnl(long_pnl, short_pnl);
            
            prop_assert!(
                (actual_total - expected_total).abs() < 1e-10,
                "Total PnL mismatch: expected {}, got {} for long={}, short={}",
                expected_total, actual_total, long_pnl, short_pnl
            );
        }

        /// Property 10d: Position struct PnL calculation matches standalone function
        #[test]
        fn prop_position_pnl_matches_function(
            entry_price in 0.01f64..100_000.0,
            current_price in 0.01f64..100_000.0,
            size in 0.001f64..1000.0,
            is_long in proptest::bool::ANY,
        ) {
            let side = if is_long { OrderSide::Long } else { OrderSide::Short };
            
            let mut position = Position::new(
                "TestExchange",
                "BTC/USDT",
                side,
                size,
                entry_price,
                Utc::now(),
            );
            position.update_price(current_price);
            
            let expected_pnl = calculate_position_pnl(entry_price, current_price, size, side);
            
            prop_assert!(
                (position.unrealized_pnl - expected_pnl).abs() < 1e-10,
                "Position PnL {} doesn't match function PnL {} for entry={}, current={}, size={}, side={:?}",
                position.unrealized_pnl, expected_pnl, entry_price, current_price, size, side
            );
        }

        /// Property 10e: ArbitragePosition total PnL equals sum of individual position PnLs
        #[test]
        fn prop_arbitrage_position_total_pnl(
            long_entry in 0.01f64..100_000.0,
            short_entry in 0.01f64..100_000.0,
            long_current in 0.01f64..100_000.0,
            short_current in 0.01f64..100_000.0,
            size in 0.001f64..1000.0,
        ) {
            let mut long_pos = Position::new(
                "AZverse",
                "BTC/USDT",
                OrderSide::Long,
                size,
                long_entry,
                Utc::now(),
            );
            long_pos.update_price(long_current);
            
            let mut short_pos = Position::new(
                "GMX",
                "BTC/USDT",
                OrderSide::Short,
                size,
                short_entry,
                Utc::now(),
            );
            short_pos.update_price(short_current);
            
            let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos.clone(), short_pos.clone(), 0.1);
            arb_pos.update_prices(long_current, short_current);
            
            let expected_total = long_pos.unrealized_pnl + short_pos.unrealized_pnl;
            
            prop_assert!(
                (arb_pos.total_unrealized_pnl - expected_total).abs() < 1e-10,
                "ArbitragePosition total PnL {} doesn't match sum {} for long_pnl={}, short_pnl={}",
                arb_pos.total_unrealized_pnl, expected_total, long_pos.unrealized_pnl, short_pos.unrealized_pnl
            );
        }

        /// Property 10f: Long position profits when price increases
        #[test]
        fn prop_long_profits_on_price_increase(
            entry_price in 0.01f64..100_000.0,
            price_increase in 0.01f64..10_000.0,
            size in 0.001f64..1000.0,
        ) {
            let current_price = entry_price + price_increase;
            let pnl = calculate_position_pnl(entry_price, current_price, size, OrderSide::Long);
            
            prop_assert!(
                pnl > 0.0,
                "Long position should profit when price increases: entry={}, current={}, pnl={}",
                entry_price, current_price, pnl
            );
        }

        /// Property 10g: Short position profits when price decreases
        #[test]
        fn prop_short_profits_on_price_decrease(
            entry_price in 1.0f64..100_000.0,
            price_decrease in 0.01f64..0.99,
            size in 0.001f64..1000.0,
        ) {
            let current_price = entry_price * price_decrease; // Decrease price
            let pnl = calculate_position_pnl(entry_price, current_price, size, OrderSide::Short);
            
            prop_assert!(
                pnl > 0.0,
                "Short position should profit when price decreases: entry={}, current={}, pnl={}",
                entry_price, current_price, pnl
            );
        }

        /// Property 10h: PnL is zero when current price equals entry price
        #[test]
        fn prop_pnl_zero_when_prices_equal(
            price in 0.01f64..100_000.0,
            size in 0.001f64..1000.0,
            is_long in proptest::bool::ANY,
        ) {
            let side = if is_long { OrderSide::Long } else { OrderSide::Short };
            let pnl = calculate_position_pnl(price, price, size, side);
            
            prop_assert!(
                pnl.abs() < 1e-10,
                "PnL should be zero when entry equals current: price={}, pnl={}",
                price, pnl
            );
        }
    }

    // ============================================================================
    // Unit Tests
    // ============================================================================

    #[test]
    fn test_calculate_position_pnl_long_profit() {
        // Long position: entry 50000, current 51000, size 1
        // PnL = (51000 - 50000) * 1 * 1 = 1000
        let pnl = calculate_position_pnl(50000.0, 51000.0, 1.0, OrderSide::Long);
        assert!((pnl - 1000.0).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_position_pnl_long_loss() {
        // Long position: entry 50000, current 49000, size 1
        // PnL = (49000 - 50000) * 1 * 1 = -1000
        let pnl = calculate_position_pnl(50000.0, 49000.0, 1.0, OrderSide::Long);
        assert!((pnl - (-1000.0)).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_position_pnl_short_profit() {
        // Short position: entry 50000, current 49000, size 1
        // PnL = (49000 - 50000) * 1 * -1 = 1000
        let pnl = calculate_position_pnl(50000.0, 49000.0, 1.0, OrderSide::Short);
        assert!((pnl - 1000.0).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_position_pnl_short_loss() {
        // Short position: entry 50000, current 51000, size 1
        // PnL = (51000 - 50000) * 1 * -1 = -1000
        let pnl = calculate_position_pnl(50000.0, 51000.0, 1.0, OrderSide::Short);
        assert!((pnl - (-1000.0)).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_total_arbitrage_pnl() {
        // Long PnL: 500, Short PnL: 300
        // Total: 800
        let total = calculate_total_arbitrage_pnl(500.0, 300.0);
        assert!((total - 800.0).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_total_arbitrage_pnl_mixed() {
        // Long PnL: 500, Short PnL: -200
        // Total: 300
        let total = calculate_total_arbitrage_pnl(500.0, -200.0);
        assert!((total - 300.0).abs() < 1e-10);
    }

    // ============================================================================
    // Property-Based Tests for Closure Triggers (Property 11)
    // ============================================================================

    // **Feature: perp-arbitrage-bot, Property 11: Position Closure Triggers**
    // **Validates: Requirements 4.2, 4.4, 4.5**
    //
    // For any open position, closure SHALL be triggered if ANY of the following conditions is true:
    // - current_spread < exit_threshold
    // - position_duration > max_duration
    // - unrealized_loss > stop_loss_threshold

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// Property 11a: Spread convergence triggers closure when current_spread < exit_threshold
        #[test]
        fn prop_spread_convergence_triggers_closure(
            exit_threshold in 0.01f64..10.0,
            spread_below_threshold in 0.0f64..0.99,
        ) {
            let current_spread = exit_threshold * spread_below_threshold;
            let result = check_spread_convergence(current_spread, exit_threshold);
            
            prop_assert!(
                result,
                "Spread convergence should trigger when current_spread {} < exit_threshold {}",
                current_spread, exit_threshold
            );
        }

        /// Property 11b: Spread convergence does NOT trigger when current_spread >= exit_threshold
        #[test]
        fn prop_spread_convergence_no_trigger_when_above(
            exit_threshold in 0.01f64..10.0,
            spread_above_threshold in 1.0f64..10.0,
        ) {
            let current_spread = exit_threshold * spread_above_threshold;
            let result = check_spread_convergence(current_spread, exit_threshold);
            
            prop_assert!(
                !result,
                "Spread convergence should NOT trigger when current_spread {} >= exit_threshold {}",
                current_spread, exit_threshold
            );
        }

        /// Property 11c: Max duration triggers closure when duration > max_duration
        #[test]
        fn prop_max_duration_triggers_closure(
            max_duration_secs in 1u64..86400,
            extra_seconds in 1i64..3600,
        ) {
            let opened_at = Utc::now() - chrono::Duration::seconds(max_duration_secs as i64 + extra_seconds);
            let now = Utc::now();
            let result = check_max_duration_exceeded(opened_at, max_duration_secs, now);
            
            prop_assert!(
                result,
                "Max duration should trigger when position open for {} secs > max {} secs",
                max_duration_secs as i64 + extra_seconds, max_duration_secs
            );
        }

        /// Property 11d: Max duration does NOT trigger when duration <= max_duration
        #[test]
        fn prop_max_duration_no_trigger_when_within(
            max_duration_secs in 10u64..86400,
            duration_ratio in 0.0f64..0.99,
        ) {
            let actual_duration = (max_duration_secs as f64 * duration_ratio) as i64;
            let opened_at = Utc::now() - chrono::Duration::seconds(actual_duration);
            let now = Utc::now();
            let result = check_max_duration_exceeded(opened_at, max_duration_secs, now);
            
            prop_assert!(
                !result,
                "Max duration should NOT trigger when position open for {} secs <= max {} secs",
                actual_duration, max_duration_secs
            );
        }

        /// Property 11e: Stop loss triggers when unrealized loss > threshold
        #[test]
        fn prop_stop_loss_triggers_when_loss_exceeds_threshold(
            position_value in 1000.0f64..100_000.0,
            stop_loss_percent in 0.1f64..10.0,
            excess_ratio in 1.01f64..5.0,
        ) {
            let threshold = position_value * stop_loss_percent / 100.0;
            let unrealized_pnl = -threshold * excess_ratio; // Loss exceeds threshold
            
            let result = check_stop_loss_triggered(unrealized_pnl, position_value, stop_loss_percent);
            
            prop_assert!(
                result,
                "Stop loss should trigger when loss {} > threshold {} ({}% of {})",
                -unrealized_pnl, threshold, stop_loss_percent, position_value
            );
        }

        /// Property 11f: Stop loss does NOT trigger when loss <= threshold
        #[test]
        fn prop_stop_loss_no_trigger_when_within_threshold(
            position_value in 1000.0f64..100_000.0,
            stop_loss_percent in 0.1f64..10.0,
            loss_ratio in 0.0f64..0.99,
        ) {
            let threshold = position_value * stop_loss_percent / 100.0;
            let unrealized_pnl = -threshold * loss_ratio; // Loss within threshold
            
            let result = check_stop_loss_triggered(unrealized_pnl, position_value, stop_loss_percent);
            
            prop_assert!(
                !result,
                "Stop loss should NOT trigger when loss {} <= threshold {} ({}% of {})",
                -unrealized_pnl, threshold, stop_loss_percent, position_value
            );
        }

        /// Property 11g: Stop loss does NOT trigger when PnL is positive (profit)
        #[test]
        fn prop_stop_loss_no_trigger_when_profitable(
            position_value in 1000.0f64..100_000.0,
            stop_loss_percent in 0.1f64..10.0,
            profit in 0.0f64..10_000.0,
        ) {
            let result = check_stop_loss_triggered(profit, position_value, stop_loss_percent);
            
            prop_assert!(
                !result,
                "Stop loss should NOT trigger when profitable: pnl={}, position_value={}, stop_loss={}%",
                profit, position_value, stop_loss_percent
            );
        }

        /// Property 11h: PositionManager correctly identifies positions to close due to spread convergence
        #[test]
        fn prop_position_manager_detects_spread_convergence(
            exit_threshold in 0.01f64..5.0,
            current_spread_ratio in 0.0f64..0.99,
            entry_price in 1000.0f64..100_000.0,
            size in 0.01f64..10.0,
        ) {
            let current_spread = exit_threshold * current_spread_ratio;
            
            let config = ClosureTriggerConfig {
                exit_spread_percent: exit_threshold,
                max_position_duration_secs: 86400, // 24 hours - won't trigger
                stop_loss_percent: 100.0, // 100% - won't trigger
            };
            
            let manager = PositionManager::new(config);
            
            let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, size, entry_price, Utc::now());
            let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, size, entry_price, Utc::now());
            
            let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.5);
            arb_pos.current_spread = current_spread;
            
            manager.add_position(arb_pos);
            
            let to_close = manager.get_positions_to_close();
            
            prop_assert!(
                to_close.len() == 1,
                "Should detect 1 position to close due to spread convergence: spread={}, threshold={}",
                current_spread, exit_threshold
            );
            
            prop_assert!(
                matches!(to_close[0].reason, ClosureReason::SpreadConvergence { .. }),
                "Closure reason should be SpreadConvergence"
            );
        }

        /// Property 11i: PositionManager correctly identifies positions to close due to max duration
        #[test]
        fn prop_position_manager_detects_max_duration(
            max_duration_secs in 60u64..3600,
            extra_seconds in 1i64..3600,
            entry_price in 1000.0f64..100_000.0,
            size in 0.01f64..10.0,
        ) {
            let config = ClosureTriggerConfig {
                exit_spread_percent: 0.0, // Won't trigger (spread is always >= 0)
                max_position_duration_secs: max_duration_secs,
                stop_loss_percent: 100.0, // 100% - won't trigger
            };
            
            let manager = PositionManager::new(config);
            
            let opened_at = Utc::now() - chrono::Duration::seconds(max_duration_secs as i64 + extra_seconds);
            let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, size, entry_price, opened_at);
            let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, size, entry_price, opened_at);
            
            let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.5);
            arb_pos.current_spread = 1.0; // Above exit threshold
            arb_pos.opened_at = opened_at;
            
            manager.add_position(arb_pos);
            
            let to_close = manager.get_positions_to_close();
            
            prop_assert!(
                to_close.len() == 1,
                "Should detect 1 position to close due to max duration exceeded"
            );
            
            prop_assert!(
                matches!(to_close[0].reason, ClosureReason::MaxDurationExceeded { .. }),
                "Closure reason should be MaxDurationExceeded"
            );
        }

        /// Property 11j: PositionManager correctly identifies positions to close due to stop loss
        #[test]
        fn prop_position_manager_detects_stop_loss(
            stop_loss_percent in 1.0f64..10.0,
            entry_price in 1000.0f64..100_000.0,
            size in 0.01f64..10.0,
            loss_multiplier in 1.1f64..5.0,
        ) {
            let config = ClosureTriggerConfig {
                exit_spread_percent: 0.0, // Won't trigger
                max_position_duration_secs: 86400, // 24 hours - won't trigger
                stop_loss_percent,
            };
            
            let manager = PositionManager::new(config);
            
            let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, size, entry_price, Utc::now());
            let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, size, entry_price, Utc::now());
            
            let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.5);
            arb_pos.current_spread = 1.0; // Above exit threshold
            
            // Calculate loss that exceeds stop loss threshold
            let position_value = size * entry_price * 2.0; // Both positions
            let threshold = position_value * stop_loss_percent / 100.0;
            arb_pos.total_unrealized_pnl = -threshold * loss_multiplier;
            
            manager.add_position(arb_pos);
            
            let to_close = manager.get_positions_to_close();
            
            prop_assert!(
                to_close.len() == 1,
                "Should detect 1 position to close due to stop loss"
            );
            
            prop_assert!(
                matches!(to_close[0].reason, ClosureReason::StopLossTriggered { .. }),
                "Closure reason should be StopLossTriggered"
            );
        }

        /// Property 11k: No closure when all conditions are within limits
        #[test]
        fn prop_no_closure_when_within_limits(
            exit_threshold in 0.01f64..5.0,
            spread_above_ratio in 1.1f64..10.0,
            max_duration_secs in 3600u64..86400,
            duration_ratio in 0.0f64..0.5,
            stop_loss_percent in 1.0f64..10.0,
            entry_price in 1000.0f64..100_000.0,
            size in 0.01f64..10.0,
        ) {
            let config = ClosureTriggerConfig {
                exit_spread_percent: exit_threshold,
                max_position_duration_secs: max_duration_secs,
                stop_loss_percent,
            };
            
            let manager = PositionManager::new(config);
            
            let actual_duration = (max_duration_secs as f64 * duration_ratio) as i64;
            let opened_at = Utc::now() - chrono::Duration::seconds(actual_duration);
            
            let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, size, entry_price, opened_at);
            let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, size, entry_price, opened_at);
            
            let mut arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.5);
            arb_pos.current_spread = exit_threshold * spread_above_ratio; // Above exit threshold
            arb_pos.opened_at = opened_at;
            arb_pos.total_unrealized_pnl = 100.0; // Profitable, no stop loss
            
            manager.add_position(arb_pos);
            
            let to_close = manager.get_positions_to_close();
            
            prop_assert!(
                to_close.is_empty(),
                "Should NOT detect any positions to close when all conditions are within limits"
            );
        }
    }

    // ============================================================================
    // Unit Tests for Closure Triggers
    // ============================================================================

    #[test]
    fn test_spread_convergence_triggers() {
        assert!(check_spread_convergence(0.01, 0.02)); // 0.01 < 0.02
        assert!(!check_spread_convergence(0.02, 0.02)); // 0.02 == 0.02
        assert!(!check_spread_convergence(0.03, 0.02)); // 0.03 > 0.02
    }

    #[test]
    fn test_max_duration_exceeded() {
        let now = Utc::now();
        let max_duration = 3600u64; // 1 hour
        
        // Position opened 2 hours ago - should trigger
        let opened_2h_ago = now - chrono::Duration::hours(2);
        assert!(check_max_duration_exceeded(opened_2h_ago, max_duration, now));
        
        // Position opened 30 minutes ago - should not trigger
        let opened_30m_ago = now - chrono::Duration::minutes(30);
        assert!(!check_max_duration_exceeded(opened_30m_ago, max_duration, now));
        
        // Position opened exactly at max duration - should not trigger (> not >=)
        let opened_exactly = now - chrono::Duration::seconds(max_duration as i64);
        assert!(!check_max_duration_exceeded(opened_exactly, max_duration, now));
    }

    #[test]
    fn test_stop_loss_triggered() {
        let position_value = 10000.0;
        let stop_loss_percent = 2.0; // 2% = $200 threshold
        
        // Loss of $300 (3%) - should trigger
        assert!(check_stop_loss_triggered(-300.0, position_value, stop_loss_percent));
        
        // Loss of $100 (1%) - should not trigger
        assert!(!check_stop_loss_triggered(-100.0, position_value, stop_loss_percent));
        
        // Profit of $500 - should not trigger
        assert!(!check_stop_loss_triggered(500.0, position_value, stop_loss_percent));
        
        // Exactly at threshold - should not trigger (> not >=)
        assert!(!check_stop_loss_triggered(-200.0, position_value, stop_loss_percent));
    }

    #[test]
    fn test_position_manager_add_and_get() {
        let manager = PositionManager::with_defaults();
        
        let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, 1.0, 50000.0, Utc::now());
        let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, 1.0, 50100.0, Utc::now());
        let arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.2);
        let id = arb_pos.id;
        
        manager.add_position(arb_pos);
        
        assert_eq!(manager.position_count(), 1);
        assert!(manager.get_position(&id).is_some());
    }

    #[test]
    fn test_position_manager_remove() {
        let manager = PositionManager::with_defaults();
        
        let long_pos = Position::new("AZverse", "BTC/USDT", OrderSide::Long, 1.0, 50000.0, Utc::now());
        let short_pos = Position::new("GMX", "BTC/USDT", OrderSide::Short, 1.0, 50100.0, Utc::now());
        let arb_pos = ArbitragePosition::new("BTC/USDT", long_pos, short_pos, 0.2);
        let id = arb_pos.id;
        
        manager.add_position(arb_pos);
        assert_eq!(manager.position_count(), 1);
        
        let removed = manager.remove_position(&id);
        assert!(removed.is_some());
        assert_eq!(manager.position_count(), 0);
    }

    #[test]
    fn test_position_manager_total_exposure() {
        let manager = PositionManager::with_defaults();
        
        // Position 1: size=1, entry=50000 for both legs = 100000 total
        let long_pos1 = Position::new("AZverse", "BTC/USDT", OrderSide::Long, 1.0, 50000.0, Utc::now());
        let short_pos1 = Position::new("GMX", "BTC/USDT", OrderSide::Short, 1.0, 50000.0, Utc::now());
        let arb_pos1 = ArbitragePosition::new("BTC/USDT", long_pos1, short_pos1, 0.2);
        
        manager.add_position(arb_pos1);
        
        let exposure = manager.get_total_exposure();
        assert!((exposure - 100000.0).abs() < 1e-10);
    }
}
