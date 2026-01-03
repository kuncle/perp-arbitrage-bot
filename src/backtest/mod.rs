//! Backtest engine module for historical strategy validation.
//!
//! This module provides functionality for:
//! - Loading historical price data from database
//! - Simulating trades using the same logic as live trading
//! - Calculating performance metrics (PnL, win rate, max drawdown, Sharpe ratio)
//! - Parameter sweep support for optimization
//! - Result persistence

use crate::config::{ArbitrageConfig, RiskConfig};
use crate::storage::PriceSnapshot;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum BacktestError {
    #[error("No price data available for the specified period")]
    NoPriceData,
    
    #[error("Invalid date range: start must be before end")]
    InvalidDateRange,
    
    #[error("Configuration error: {0}")]
    ConfigError(String),
    
    #[error("Calculation error: {0}")]
    CalculationError(String),
}

/// Backtest configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestConfig {
    pub start_date: DateTime<Utc>,
    pub end_date: DateTime<Utc>,
    pub initial_capital: f64,
    pub arbitrage_config: ArbitrageConfig,
    pub risk_config: RiskConfig,
    pub position_size_percent: f64,
    pub fee_percent: f64,
    pub gas_cost_usd: f64,
}

impl BacktestConfig {
    pub fn new(start_date: DateTime<Utc>, end_date: DateTime<Utc>, initial_capital: f64) -> Self {
        Self {
            start_date,
            end_date,
            initial_capital,
            arbitrage_config: ArbitrageConfig::default(),
            risk_config: RiskConfig::default(),
            position_size_percent: 10.0,
            fee_percent: 0.1,
            gas_cost_usd: 5.0,
        }
    }
    
    pub fn validate(&self) -> Result<(), BacktestError> {
        if self.start_date >= self.end_date {
            return Err(BacktestError::InvalidDateRange);
        }
        if self.initial_capital <= 0.0 {
            return Err(BacktestError::ConfigError("Initial capital must be positive".to_string()));
        }
        if self.position_size_percent <= 0.0 || self.position_size_percent > 100.0 {
            return Err(BacktestError::ConfigError("Position size percent must be between 0 and 100".to_string()));
        }
        Ok(())
    }
}

/// A simulated trade in backtest
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestTrade {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub entry_time: DateTime<Utc>,
    pub exit_time: Option<DateTime<Utc>>,
    pub long_entry_price: f64,
    pub short_entry_price: f64,
    pub long_exit_price: Option<f64>,
    pub short_exit_price: Option<f64>,
    pub position_size: f64,
    pub entry_spread: f64,
    pub exit_spread: Option<f64>,
    pub gross_pnl: Option<f64>,
    pub fees: f64,
    pub gas_cost: f64,
    pub net_pnl: Option<f64>,
    pub is_winner: Option<bool>,
    pub duration_secs: Option<i64>,
}

impl BacktestTrade {
    pub fn new_open(
        symbol: impl Into<String>,
        long_exchange: impl Into<String>,
        short_exchange: impl Into<String>,
        entry_time: DateTime<Utc>,
        long_entry_price: f64,
        short_entry_price: f64,
        position_size: f64,
        entry_spread: f64,
        fees: f64,
        gas_cost: f64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            symbol: symbol.into(),
            long_exchange: long_exchange.into(),
            short_exchange: short_exchange.into(),
            entry_time,
            exit_time: None,
            long_entry_price,
            short_entry_price,
            long_exit_price: None,
            short_exit_price: None,
            position_size,
            entry_spread,
            exit_spread: None,
            gross_pnl: None,
            fees,
            gas_cost,
            net_pnl: None,
            is_winner: None,
            duration_secs: None,
        }
    }
}

impl BacktestTrade {
    pub fn close(
        &mut self,
        exit_time: DateTime<Utc>,
        long_exit_price: f64,
        short_exit_price: f64,
        exit_spread: f64,
        exit_fees: f64,
    ) {
        self.exit_time = Some(exit_time);
        self.long_exit_price = Some(long_exit_price);
        self.short_exit_price = Some(short_exit_price);
        self.exit_spread = Some(exit_spread);
        
        let long_pnl = (long_exit_price - self.long_entry_price) * self.position_size;
        let short_pnl = (self.short_entry_price - short_exit_price) * self.position_size;
        
        self.gross_pnl = Some(long_pnl + short_pnl);
        self.fees += exit_fees;
        self.net_pnl = Some(self.gross_pnl.unwrap() - self.fees - self.gas_cost);
        self.is_winner = Some(self.net_pnl.unwrap() > 0.0);
        self.duration_secs = Some((exit_time - self.entry_time).num_seconds());
    }
}

/// Backtest performance metrics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BacktestMetrics {
    pub total_trades: u32,
    pub winning_trades: u32,
    pub losing_trades: u32,
    pub win_rate: f64,
    pub total_pnl: f64,
    pub gross_profit: f64,
    pub gross_loss: f64,
    pub max_drawdown: f64,
    pub max_drawdown_percent: f64,
    pub sharpe_ratio: f64,
    pub profit_factor: f64,
    pub avg_trade_pnl: f64,
    pub avg_winner: f64,
    pub avg_loser: f64,
    pub avg_trade_duration_secs: f64,
    pub final_capital: f64,
    pub return_percent: f64,
}

/// Backtest result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestResult {
    pub id: Uuid,
    pub config: BacktestConfig,
    pub metrics: BacktestMetrics,
    pub trades: Vec<BacktestTrade>,
    pub equity_curve: Vec<(DateTime<Utc>, f64)>,
    pub created_at: DateTime<Utc>,
}

/// Calculate win rate from trades
pub fn calculate_win_rate(winning_trades: u32, total_trades: u32) -> f64 {
    if total_trades == 0 { 0.0 } else { winning_trades as f64 / total_trades as f64 }
}

/// Calculate maximum drawdown from PnL series
pub fn calculate_max_drawdown(pnl_values: &[f64], initial_capital: f64) -> f64 {
    if pnl_values.is_empty() { return 0.0; }
    
    let mut equity = initial_capital;
    let mut peak = initial_capital;
    let mut max_drawdown = 0.0;
    
    for pnl in pnl_values {
        equity += pnl;
        if equity > peak { peak = equity; }
        let drawdown = peak - equity;
        if drawdown > max_drawdown { max_drawdown = drawdown; }
    }
    max_drawdown
}

/// Calculate Sharpe ratio from PnL series
pub fn calculate_sharpe_ratio(pnl_values: &[f64]) -> f64 {
    if pnl_values.len() < 2 { return 0.0; }
    
    let n = pnl_values.len() as f64;
    let mean: f64 = pnl_values.iter().sum::<f64>() / n;
    let variance: f64 = pnl_values.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    let std_dev = variance.sqrt();
    
    if std_dev == 0.0 { return 0.0; }
    mean / std_dev * (252.0_f64).sqrt()
}

/// Calculate backtest metrics from a list of trades
pub fn calculate_metrics(trades: &[BacktestTrade], initial_capital: f64) -> BacktestMetrics {
    if trades.is_empty() {
        return BacktestMetrics { final_capital: initial_capital, ..Default::default() };
    }
    
    let total_trades = trades.len() as u32;
    let mut winning_trades = 0u32;
    let mut losing_trades = 0u32;
    let mut gross_profit = 0.0;
    let mut gross_loss = 0.0;
    let mut total_duration = 0i64;
    let mut pnl_values: Vec<f64> = Vec::new();
    
    for trade in trades {
        if let Some(net_pnl) = trade.net_pnl {
            pnl_values.push(net_pnl);
            if net_pnl > 0.0 { winning_trades += 1; gross_profit += net_pnl; }
            else { losing_trades += 1; gross_loss += net_pnl.abs(); }
        }
        if let Some(duration) = trade.duration_secs { total_duration += duration; }
    }
    
    let total_pnl: f64 = pnl_values.iter().sum();
    let win_rate = calculate_win_rate(winning_trades, total_trades);
    let max_drawdown = calculate_max_drawdown(&pnl_values, initial_capital);
    let max_drawdown_percent = if initial_capital > 0.0 { max_drawdown / initial_capital * 100.0 } else { 0.0 };
    let sharpe_ratio = calculate_sharpe_ratio(&pnl_values);
    let profit_factor = if gross_loss > 0.0 { gross_profit / gross_loss } else if gross_profit > 0.0 { f64::INFINITY } else { 0.0 };
    let avg_trade_pnl = if total_trades > 0 { total_pnl / total_trades as f64 } else { 0.0 };
    let avg_winner = if winning_trades > 0 { gross_profit / winning_trades as f64 } else { 0.0 };
    let avg_loser = if losing_trades > 0 { gross_loss / losing_trades as f64 } else { 0.0 };
    let avg_trade_duration_secs = if total_trades > 0 { total_duration as f64 / total_trades as f64 } else { 0.0 };
    let final_capital = initial_capital + total_pnl;
    let return_percent = if initial_capital > 0.0 { (final_capital - initial_capital) / initial_capital * 100.0 } else { 0.0 };
    
    BacktestMetrics {
        total_trades, winning_trades, losing_trades, win_rate, total_pnl, gross_profit, gross_loss,
        max_drawdown, max_drawdown_percent, sharpe_ratio, profit_factor, avg_trade_pnl,
        avg_winner, avg_loser, avg_trade_duration_secs, final_capital, return_percent,
    }
}

/// Backtest engine for running historical simulations
pub struct BacktestEngine {
    config: BacktestConfig,
}

impl BacktestEngine {
    pub fn new(config: BacktestConfig) -> Result<Self, BacktestError> {
        config.validate()?;
        Ok(Self { config })
    }
    
    /// Run backtest on historical price data
    pub fn run(&self, price_data: &[PriceSnapshot]) -> Result<BacktestResult, BacktestError> {
        if price_data.is_empty() { return Err(BacktestError::NoPriceData); }
        
        let mut trades: Vec<BacktestTrade> = Vec::new();
        let mut open_position: Option<BacktestTrade> = None;
        let mut equity_curve: Vec<(DateTime<Utc>, f64)> = Vec::new();
        let mut current_capital = self.config.initial_capital;
        let fixed_position_size = self.config.initial_capital * self.config.position_size_percent / 100.0;
        
        let mut price_by_time: HashMap<i64, HashMap<String, &PriceSnapshot>> = HashMap::new();
        for snapshot in price_data {
            let ts = snapshot.timestamp.timestamp();
            price_by_time.entry(ts).or_default().insert(snapshot.exchange.clone(), snapshot);
        }
        
        let mut timestamps: Vec<i64> = price_by_time.keys().copied().collect();
        timestamps.sort();
        
        for ts in timestamps {
            let prices = &price_by_time[&ts];
            if prices.len() < 2 { continue; }
            
            let azverse_price = prices.get("AZverse");
            let hedge_prices: Vec<_> = prices.iter().filter(|(k, _)| *k != "AZverse").collect();
            if azverse_price.is_none() || hedge_prices.is_empty() { continue; }
            
            let azverse = azverse_price.unwrap();
            let (hedge_name, hedge) = hedge_prices[0];
            let timestamp = azverse.timestamp;
            
            if let Some(ref mut position) = open_position {
                let current_spread = ((azverse.last - hedge.last).abs() / azverse.last.min(hedge.last) * 100.0).abs();
                let should_exit = current_spread < self.config.arbitrage_config.exit_spread_percent
                    || (timestamp - position.entry_time) > Duration::seconds(self.config.risk_config.max_position_duration_secs as i64);
                
                if should_exit {
                    let exit_fees = position.position_size * self.config.fee_percent / 100.0 * 2.0;
                    position.close(timestamp, azverse.last, hedge.last, current_spread, exit_fees);
                    if let Some(net_pnl) = position.net_pnl { current_capital += net_pnl; }
                    equity_curve.push((timestamp, current_capital));
                    trades.push(position.clone());
                    open_position = None;
                }
            } else {
                let spread = ((azverse.last - hedge.last).abs() / azverse.last.min(hedge.last) * 100.0).abs();
                let fees = fixed_position_size * self.config.fee_percent / 100.0 * 2.0;
                let gas = self.config.gas_cost_usd * 2.0;
                let gross_profit = spread / 100.0 * fixed_position_size;
                let net_profit = gross_profit - fees - gas;
                
                if spread > self.config.arbitrage_config.min_spread_percent && net_profit > 0.0 {
                    let (long_ex, short_ex, long_p, short_p) = if azverse.last < hedge.last {
                        ("AZverse", hedge_name.as_str(), azverse.last, hedge.last)
                    } else { (hedge_name.as_str(), "AZverse", hedge.last, azverse.last) };
                    
                    let trade = BacktestTrade::new_open(&azverse.symbol, long_ex, short_ex, timestamp, long_p, short_p, fixed_position_size, spread, fees, gas);
                    open_position = Some(trade);
                }
            }
        }
        
        let metrics = calculate_metrics(&trades, self.config.initial_capital);
        Ok(BacktestResult { id: Uuid::new_v4(), config: self.config.clone(), metrics, trades, equity_curve, created_at: Utc::now() })
    }
}

impl Default for BacktestEngine {
    fn default() -> Self {
        Self { config: BacktestConfig::new(Utc::now() - Duration::days(30), Utc::now(), 10000.0) }
    }
}

/// Parameter sweep configuration
#[derive(Debug, Clone)]
pub struct ParameterSweep {
    pub min_spread_values: Vec<f64>,
    pub exit_spread_values: Vec<f64>,
    pub position_size_values: Vec<f64>,
}

impl ParameterSweep {
    pub fn combinations(&self) -> Vec<(f64, f64, f64)> {
        let mut result = Vec::new();
        for &min_spread in &self.min_spread_values {
            for &exit_spread in &self.exit_spread_values {
                for &position_size in &self.position_size_values {
                    if exit_spread < min_spread { result.push((min_spread, exit_spread, position_size)); }
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // **Feature: perp-arbitrage-bot, Property 15: Backtest Metrics Calculation**
    // **Validates: Requirements 11.4**

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_win_rate_formula(winning in 0u32..100, losing in 0u32..100) {
            let total = winning + losing;
            let win_rate = calculate_win_rate(winning, total);
            if total == 0 { prop_assert!((win_rate - 0.0).abs() < 1e-10); }
            else { prop_assert!((win_rate - winning as f64 / total as f64).abs() < 1e-10); }
        }

        #[test]
        fn prop_win_rate_bounds(winning in 0u32..1000, total in 1u32..1000) {
            let winning = winning.min(total);
            let win_rate = calculate_win_rate(winning, total);
            prop_assert!(win_rate >= 0.0 && win_rate <= 1.0);
        }

        #[test]
        fn prop_max_drawdown_non_negative(
            pnl_values in prop::collection::vec(-1000.0f64..1000.0, 0..50),
            initial_capital in 1000.0f64..100000.0,
        ) {
            let max_dd = calculate_max_drawdown(&pnl_values, initial_capital);
            prop_assert!(max_dd >= 0.0);
        }

        #[test]
        fn prop_max_drawdown_zero_for_increasing(
            gains in prop::collection::vec(0.01f64..100.0, 1..20),
            initial_capital in 1000.0f64..100000.0,
        ) {
            let max_dd = calculate_max_drawdown(&gains, initial_capital);
            prop_assert!(max_dd.abs() < 1e-10);
        }
    }
}

#[cfg(test)]
mod tests_metrics {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        #[test]
        fn prop_metrics_total_trades(num_winners in 0usize..20, num_losers in 0usize..20, initial_capital in 1000.0f64..100000.0) {
            let mut trades = Vec::new();
            for _ in 0..num_winners {
                let mut trade = BacktestTrade::new_open("BTC_USDT", "AZverse", "GMX", Utc::now(), 50000.0, 50100.0, 1000.0, 0.2, 10.0, 5.0);
                trade.close(Utc::now(), 50050.0, 50050.0, 0.0, 10.0);
                trades.push(trade);
            }
            for _ in 0..num_losers {
                let mut trade = BacktestTrade::new_open("BTC_USDT", "AZverse", "GMX", Utc::now(), 50000.0, 50100.0, 1000.0, 0.2, 10.0, 5.0);
                trade.close(Utc::now(), 49900.0, 50200.0, 0.6, 10.0);
                trades.push(trade);
            }
            let metrics = calculate_metrics(&trades, initial_capital);
            prop_assert_eq!(metrics.total_trades as usize, num_winners + num_losers);
        }

        #[test]
        fn prop_final_capital_formula(pnl_values in prop::collection::vec(-500.0f64..500.0, 1..20), initial_capital in 10000.0f64..100000.0) {
            let mut trades = Vec::new();
            for pnl in &pnl_values {
                let mut trade = BacktestTrade::new_open("BTC_USDT", "AZverse", "GMX", Utc::now(), 50000.0, 50100.0, 1000.0, 0.2, 0.0, 0.0);
                trade.net_pnl = Some(*pnl);
                trade.is_winner = Some(*pnl > 0.0);
                trades.push(trade);
            }
            let metrics = calculate_metrics(&trades, initial_capital);
            prop_assert!((metrics.final_capital - (initial_capital + metrics.total_pnl)).abs() < 1e-6);
        }
    }
}

#[cfg(test)]
mod tests_unit {
    use super::*;

    #[test]
    fn test_backtest_config_new() {
        let start = Utc::now() - Duration::days(30);
        let end = Utc::now();
        let config = BacktestConfig::new(start, end, 10000.0);
        assert_eq!(config.initial_capital, 10000.0);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_backtest_config_invalid_date_range() {
        let start = Utc::now();
        let end = Utc::now() - Duration::days(30);
        let config = BacktestConfig::new(start, end, 10000.0);
        assert!(matches!(config.validate(), Err(BacktestError::InvalidDateRange)));
    }

    #[test]
    fn test_backtest_trade_close_winner() {
        let mut trade = BacktestTrade::new_open("BTC_USDT", "AZverse", "GMX", Utc::now(), 50000.0, 50100.0, 1.0, 0.2, 10.0, 5.0);
        trade.close(Utc::now() + Duration::hours(1), 50050.0, 50050.0, 0.0, 10.0);
        assert!((trade.gross_pnl.unwrap() - 100.0).abs() < 1e-10);
        assert!((trade.net_pnl.unwrap() - 75.0).abs() < 1e-10);
        assert_eq!(trade.is_winner, Some(true));
    }

    #[test]
    fn test_calculate_win_rate() {
        assert!((calculate_win_rate(0, 0) - 0.0).abs() < 1e-10);
        assert!((calculate_win_rate(5, 10) - 0.5).abs() < 1e-10);
        assert!((calculate_win_rate(10, 10) - 1.0).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_max_drawdown_with_loss() {
        let pnl = vec![100.0, -200.0, 50.0];
        let max_dd = calculate_max_drawdown(&pnl, 10000.0);
        assert!((max_dd - 200.0).abs() < 1e-10);
    }

    #[test]
    fn test_calculate_sharpe_ratio_positive() {
        let pnl = vec![100.0, 150.0, 120.0, 180.0, 130.0];
        let sharpe = calculate_sharpe_ratio(&pnl);
        assert!(sharpe > 0.0);
    }

    #[test]
    fn test_parameter_sweep_combinations() {
        let sweep = ParameterSweep {
            min_spread_values: vec![0.1, 0.2],
            exit_spread_values: vec![0.02, 0.05],
            position_size_values: vec![5.0, 10.0],
        };
        let combos = sweep.combinations();
        assert_eq!(combos.len(), 8);
        for (min, exit, _) in &combos { assert!(exit < min); }
    }
}
