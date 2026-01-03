//! Risk management module for controlling exposure and losses.
//!
//! This module provides functionality for:
//! - Checking maximum position size per pair
//! - Checking maximum total exposure across all positions
//! - Tracking daily realized PnL
//! - Pausing trading when daily loss limit is exceeded

use crate::config::RiskConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum RiskError {
    #[error("Position size {requested} USD exceeds maximum {max} USD")]
    MaxPositionExceeded { requested: f64, max: f64 },
    
    #[error("Total exposure would be {total} USD, exceeding maximum {max} USD")]
    MaxExposureExceeded { total: f64, max: f64 },
    
    #[error("Daily loss limit reached: {loss} USD exceeds limit {limit} USD")]
    DailyLossLimitReached { loss: f64, limit: f64 },
    
    #[error("Trading is currently paused")]
    TradingPaused,
}

/// Risk manager for enforcing trading limits
pub struct RiskManager {
    config: RiskConfig,
    /// Current total exposure across all positions
    total_exposure: RwLock<f64>,
    /// Daily realized PnL (negative for losses)
    daily_pnl: RwLock<f64>,
    /// Whether trading is paused
    trading_paused: AtomicBool,
}

impl RiskManager {
    /// Create a new RiskManager with the given configuration
    pub fn new(config: RiskConfig) -> Self {
        Self {
            config,
            total_exposure: RwLock::new(0.0),
            daily_pnl: RwLock::new(0.0),
            trading_paused: AtomicBool::new(false),
        }
    }

    /// Check if a new position can be opened
    pub fn can_open_position(&self, position_size_usd: f64) -> Result<(), RiskError> {
        if self.is_trading_paused() {
            return Err(RiskError::TradingPaused);
        }

        if position_size_usd > self.config.max_position_size_usd {
            return Err(RiskError::MaxPositionExceeded {
                requested: position_size_usd,
                max: self.config.max_position_size_usd,
            });
        }

        let current_exposure = *self.total_exposure.read().unwrap();
        let new_total = current_exposure + position_size_usd;
        
        if new_total > self.config.max_total_exposure_usd {
            return Err(RiskError::MaxExposureExceeded {
                total: new_total,
                max: self.config.max_total_exposure_usd,
            });
        }

        Ok(())
    }

    /// Record a new position being opened
    pub fn record_position_opened(&self, position_size_usd: f64) {
        let mut exposure = self.total_exposure.write().unwrap();
        *exposure += position_size_usd;
    }

    /// Record a position being closed
    pub fn record_position_closed(&self, position_size_usd: f64) {
        let mut exposure = self.total_exposure.write().unwrap();
        *exposure = (*exposure - position_size_usd).max(0.0);
    }
}

impl RiskManager {
    /// Record realized PnL from a closed position
    pub fn record_pnl(&self, pnl: f64) {
        let mut daily_pnl = self.daily_pnl.write().unwrap();
        *daily_pnl += pnl;

        if *daily_pnl < 0.0 && (-*daily_pnl) > self.config.daily_loss_limit_usd {
            self.trading_paused.store(true, Ordering::SeqCst);
        }
    }

    /// Check if trading is currently paused
    pub fn is_trading_paused(&self) -> bool {
        self.trading_paused.load(Ordering::SeqCst)
    }

    /// Manually pause trading
    pub fn pause_trading(&self) {
        self.trading_paused.store(true, Ordering::SeqCst);
    }

    /// Resume trading
    pub fn resume_trading(&self) {
        self.trading_paused.store(false, Ordering::SeqCst);
    }

    /// Reset daily PnL
    pub fn reset_daily_pnl(&self) {
        let mut daily_pnl = self.daily_pnl.write().unwrap();
        *daily_pnl = 0.0;
        self.trading_paused.store(false, Ordering::SeqCst);
    }

    /// Get current total exposure
    pub fn get_total_exposure(&self) -> f64 {
        *self.total_exposure.read().unwrap()
    }

    /// Get current daily PnL
    pub fn get_daily_pnl(&self) -> f64 {
        *self.daily_pnl.read().unwrap()
    }

    /// Get the configuration
    pub fn config(&self) -> &RiskConfig {
        &self.config
    }

    /// Check if stop loss should be triggered for a position
    pub fn check_stop_loss(&self, unrealized_pnl: f64, position_value: f64) -> bool {
        if unrealized_pnl >= 0.0 {
            return false;
        }
        let loss = -unrealized_pnl;
        let threshold = position_value * self.config.stop_loss_percent / 100.0;
        loss > threshold
    }

    /// Check if a position has exceeded maximum duration
    pub fn check_max_duration(&self, duration_secs: u64) -> bool {
        duration_secs > self.config.max_position_duration_secs
    }
}

impl Default for RiskManager {
    fn default() -> Self {
        Self::new(RiskConfig::default())
    }
}

/// Check if a position size exceeds the maximum allowed
pub fn check_position_size_limit(position_size: f64, max_position_size: f64) -> bool {
    position_size <= max_position_size
}

/// Check if adding a new position would exceed total exposure limit
pub fn check_total_exposure_limit(
    current_exposure: f64,
    new_position_size: f64,
    max_total_exposure: f64,
) -> bool {
    current_exposure + new_position_size <= max_total_exposure
}

/// Check if daily loss limit has been exceeded
pub fn check_daily_loss_limit_exceeded(daily_pnl: f64, daily_loss_limit: f64) -> bool {
    if daily_pnl >= 0.0 {
        return false;
    }
    (-daily_pnl) > daily_loss_limit
}

/// Calculate the constrained position size
pub fn constrain_position_size(requested_size: f64, max_size: f64) -> f64 {
    requested_size.min(max_size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // **Feature: perp-arbitrage-bot, Property 12: Exposure Limit Enforcement**
    // **Validates: Requirements 5.3**

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_exposure_limit_rejects_when_exceeded(
            current_exposure in 0.0f64..100_000.0,
            max_exposure in 1000.0f64..100_000.0,
            excess_ratio in 1.01f64..2.0,
        ) {
            let remaining = (max_exposure - current_exposure).max(0.0);
            let new_position_size = remaining * excess_ratio + 1.0;
            
            let result = check_total_exposure_limit(current_exposure, new_position_size, max_exposure);
            let would_exceed = current_exposure + new_position_size > max_exposure;
            prop_assert!(!result == would_exceed);
        }

        #[test]
        fn prop_exposure_limit_accepts_when_within(
            max_exposure in 10_000.0f64..100_000.0,
            exposure_ratio in 0.0f64..0.5,
            position_ratio in 0.0f64..0.4,
        ) {
            let current_exposure = max_exposure * exposure_ratio;
            let new_position_size = max_exposure * position_ratio;
            prop_assume!(current_exposure + new_position_size <= max_exposure);
            
            let result = check_total_exposure_limit(current_exposure, new_position_size, max_exposure);
            prop_assert!(result);
        }
    }
}

#[cfg(test)]
mod tests_risk_manager {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_risk_manager_rejects_excess_exposure(
            max_position in 5000.0f64..20_000.0,
            max_exposure in 10_000.0f64..50_000.0,
            current_exposure_ratio in 0.5f64..0.9,
            excess_ratio in 1.1f64..2.0,
        ) {
            let config = RiskConfig {
                max_position_size_usd: max_position,
                max_total_exposure_usd: max_exposure,
                daily_loss_limit_usd: 10_000.0,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            let current_exposure = max_exposure * current_exposure_ratio;
            manager.record_position_opened(current_exposure);
            
            let remaining = max_exposure - current_exposure;
            let new_position = (remaining * excess_ratio).min(max_position);
            prop_assume!(current_exposure + new_position > max_exposure);
            
            let result = manager.can_open_position(new_position);
            assert!(matches!(result, Err(RiskError::MaxExposureExceeded { .. })));
        }

        #[test]
        fn prop_position_size_constraint(
            requested in 0.0f64..100_000.0,
            max_size in 1.0f64..50_000.0,
        ) {
            let constrained = constrain_position_size(requested, max_size);
            let expected = requested.min(max_size);
            prop_assert!((constrained - expected).abs() < 1e-10);
        }

        #[test]
        fn prop_position_size_limit_check(
            position_size in 0.0f64..100_000.0,
            max_size in 1.0f64..50_000.0,
        ) {
            let result = check_position_size_limit(position_size, max_size);
            let expected = position_size <= max_size;
            prop_assert!(result == expected);
        }
    }
}

#[cfg(test)]
mod tests_daily_loss {
    use super::*;
    use proptest::prelude::*;

    // **Feature: perp-arbitrage-bot, Property 13: Daily Loss Limit Enforcement**
    // **Validates: Requirements 5.4**

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_daily_loss_pauses_trading(
            daily_loss_limit in 100.0f64..10_000.0,
            excess_ratio in 1.01f64..5.0,
        ) {
            let config = RiskConfig {
                max_position_size_usd: 10_000.0,
                max_total_exposure_usd: 50_000.0,
                daily_loss_limit_usd: daily_loss_limit,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            let loss = daily_loss_limit * excess_ratio;
            manager.record_pnl(-loss);
            
            prop_assert!(manager.is_trading_paused());
        }

        #[test]
        fn prop_daily_loss_within_limit_no_pause(
            daily_loss_limit in 100.0f64..10_000.0,
            loss_ratio in 0.0f64..0.99,
        ) {
            let config = RiskConfig {
                max_position_size_usd: 10_000.0,
                max_total_exposure_usd: 50_000.0,
                daily_loss_limit_usd: daily_loss_limit,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            let loss = daily_loss_limit * loss_ratio;
            manager.record_pnl(-loss);
            
            prop_assert!(!manager.is_trading_paused());
        }

        #[test]
        fn prop_profits_no_pause(
            daily_loss_limit in 100.0f64..10_000.0,
            profit in 0.0f64..100_000.0,
        ) {
            let config = RiskConfig {
                max_position_size_usd: 10_000.0,
                max_total_exposure_usd: 50_000.0,
                daily_loss_limit_usd: daily_loss_limit,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            manager.record_pnl(profit);
            
            prop_assert!(!manager.is_trading_paused());
        }
    }
}

#[cfg(test)]
mod tests_daily_loss_more {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_daily_loss_limit_check(
            daily_pnl in -50_000.0f64..50_000.0,
            daily_loss_limit in 100.0f64..10_000.0,
        ) {
            let result = check_daily_loss_limit_exceeded(daily_pnl, daily_loss_limit);
            let expected = if daily_pnl >= 0.0 { false } else { (-daily_pnl) > daily_loss_limit };
            prop_assert!(result == expected);
        }

        #[test]
        fn prop_cumulative_losses_trigger_pause(
            daily_loss_limit in 500.0f64..5_000.0,
            num_losses in 2usize..10,
        ) {
            let config = RiskConfig {
                max_position_size_usd: 10_000.0,
                max_total_exposure_usd: 50_000.0,
                daily_loss_limit_usd: daily_loss_limit,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            let loss_per_trade = (daily_loss_limit / num_losses as f64) * 1.5;
            
            for _ in 0..num_losses {
                manager.record_pnl(-loss_per_trade);
            }
            
            let total_loss = loss_per_trade * num_losses as f64;
            let should_pause = total_loss > daily_loss_limit;
            prop_assert!(manager.is_trading_paused() == should_pause);
        }

        #[test]
        fn prop_reset_daily_pnl_resumes_trading(
            daily_loss_limit in 100.0f64..10_000.0,
            excess_ratio in 1.01f64..5.0,
        ) {
            let config = RiskConfig {
                max_position_size_usd: 10_000.0,
                max_total_exposure_usd: 50_000.0,
                daily_loss_limit_usd: daily_loss_limit,
                stop_loss_percent: 5.0,
                max_position_duration_secs: 3600,
            };
            
            let manager = RiskManager::new(config);
            let loss = daily_loss_limit * excess_ratio;
            manager.record_pnl(-loss);
            prop_assert!(manager.is_trading_paused());
            
            manager.reset_daily_pnl();
            prop_assert!(!manager.is_trading_paused());
            prop_assert!(manager.get_daily_pnl().abs() < 1e-10);
        }
    }
}

#[cfg(test)]
mod tests_unit {
    use super::*;

    #[test]
    fn test_risk_manager_creation() {
        let config = RiskConfig::default();
        let manager = RiskManager::new(config);
        
        assert!(!manager.is_trading_paused());
        assert!((manager.get_total_exposure() - 0.0).abs() < 1e-10);
        assert!((manager.get_daily_pnl() - 0.0).abs() < 1e-10);
    }

    #[test]
    fn test_can_open_position_within_limits() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 50_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        assert!(manager.can_open_position(5_000.0).is_ok());
    }

    #[test]
    fn test_can_open_position_exceeds_max_size() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 50_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        let result = manager.can_open_position(15_000.0);
        assert!(matches!(result, Err(RiskError::MaxPositionExceeded { .. })));
    }

    #[test]
    fn test_can_open_position_exceeds_total_exposure() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 20_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        manager.record_position_opened(15_000.0);
        
        let result = manager.can_open_position(10_000.0);
        assert!(matches!(result, Err(RiskError::MaxExposureExceeded { .. })));
    }
}

#[cfg(test)]
mod tests_unit_more {
    use super::*;

    #[test]
    fn test_trading_paused_rejects_positions() {
        let config = RiskConfig::default();
        let manager = RiskManager::new(config);
        manager.pause_trading();
        
        let result = manager.can_open_position(1_000.0);
        assert!(matches!(result, Err(RiskError::TradingPaused)));
    }

    #[test]
    fn test_record_pnl_pauses_on_loss_limit() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 50_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        manager.record_pnl(-1_500.0);
        
        assert!(manager.is_trading_paused());
        assert!((manager.get_daily_pnl() - (-1_500.0)).abs() < 1e-10);
    }

    #[test]
    fn test_record_position_opened_and_closed() {
        let config = RiskConfig::default();
        let manager = RiskManager::new(config);
        
        manager.record_position_opened(10_000.0);
        assert!((manager.get_total_exposure() - 10_000.0).abs() < 1e-10);
        
        manager.record_position_opened(5_000.0);
        assert!((manager.get_total_exposure() - 15_000.0).abs() < 1e-10);
        
        manager.record_position_closed(10_000.0);
        assert!((manager.get_total_exposure() - 5_000.0).abs() < 1e-10);
    }

    #[test]
    fn test_check_stop_loss() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 50_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        assert!(manager.check_stop_loss(-300.0, 10_000.0));
        assert!(!manager.check_stop_loss(-100.0, 10_000.0));
        assert!(!manager.check_stop_loss(500.0, 10_000.0));
    }

    #[test]
    fn test_check_max_duration() {
        let config = RiskConfig {
            max_position_size_usd: 10_000.0,
            max_total_exposure_usd: 50_000.0,
            daily_loss_limit_usd: 1_000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        };
        
        let manager = RiskManager::new(config);
        assert!(manager.check_max_duration(7200));
        assert!(!manager.check_max_duration(1800));
    }
}

#[cfg(test)]
mod tests_standalone {
    use super::*;

    #[test]
    fn test_check_total_exposure_limit() {
        assert!(check_total_exposure_limit(10_000.0, 5_000.0, 20_000.0));
        assert!(check_total_exposure_limit(10_000.0, 10_000.0, 20_000.0));
        assert!(!check_total_exposure_limit(10_000.0, 15_000.0, 20_000.0));
    }

    #[test]
    fn test_check_daily_loss_limit_exceeded() {
        assert!(!check_daily_loss_limit_exceeded(0.0, 1_000.0));
        assert!(!check_daily_loss_limit_exceeded(500.0, 1_000.0));
        assert!(!check_daily_loss_limit_exceeded(-500.0, 1_000.0));
        assert!(!check_daily_loss_limit_exceeded(-1_000.0, 1_000.0));
        assert!(check_daily_loss_limit_exceeded(-1_500.0, 1_000.0));
    }

    #[test]
    fn test_constrain_position_size() {
        assert!((constrain_position_size(5_000.0, 10_000.0) - 5_000.0).abs() < 1e-10);
        assert!((constrain_position_size(15_000.0, 10_000.0) - 10_000.0).abs() < 1e-10);
        assert!((constrain_position_size(10_000.0, 10_000.0) - 10_000.0).abs() < 1e-10);
    }
}
