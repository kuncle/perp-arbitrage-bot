//! Volume farming module for low-cost trading volume generation.
//!
//! This module implements a strategy to generate trading volume on AZverse and Paradex
//! with minimal cost by:
//! - Using limit orders (Maker fees) instead of market orders (Taker fees)
//! - Opening hedged positions on both exchanges simultaneously
//! - Closing positions when spread converges or after a timeout
//!
//! Cost Analysis:
//! - Maker fees: AZverse 0.02% + Paradex 0.02% = 0.04% per leg
//! - Round trip (open + close): 0.04% × 2 = 0.08% total
//! - Break-even spread: ~0.08% (need spread > 0.08% to profit)

use crate::config::ExchangeConfig;
use crate::types::{OrderSide, PriceData, TradeOrder};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Volume farming configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeFarmingConfig {
    /// Minimum spread to open position (should be >= total fees)
    pub min_spread_percent: f64,
    /// Target spread to close position (when spread converges)
    pub exit_spread_percent: f64,
    /// Maximum time to hold a position before forced close (seconds)
    pub max_hold_time_secs: u64,
    /// Position size in USD per trade
    pub position_size_usd: f64,
    /// Use maker orders (limit) instead of taker orders (market)
    pub use_maker_orders: bool,
    /// Price offset for limit orders (percentage from mid price)
    /// Positive = more aggressive (closer to market), Negative = more passive
    pub limit_order_offset_percent: f64,
    /// Maximum number of concurrent positions
    pub max_concurrent_positions: u32,
    /// Cooldown between trades on same symbol (seconds)
    pub trade_cooldown_secs: u64,
    /// Exchanges to farm volume on
    pub target_exchanges: Vec<String>,
}

impl Default for VolumeFarmingConfig {
    fn default() -> Self {
        Self {
            // Break-even is ~0.08% with maker fees, set slightly higher
            min_spread_percent: 0.10,
            exit_spread_percent: 0.02,
            max_hold_time_secs: 300, // 5 minutes
            position_size_usd: 500.0,
            use_maker_orders: true,
            limit_order_offset_percent: 0.01, // 0.01% from mid
            max_concurrent_positions: 3,
            trade_cooldown_secs: 30,
            target_exchanges: vec!["AZverse".to_string(), "Paradex".to_string()],
        }
    }
}

impl VolumeFarmingConfig {
    /// Create config optimized for minimum cost
    pub fn minimum_cost() -> Self {
        Self {
            min_spread_percent: 0.08, // Just above break-even
            exit_spread_percent: 0.01,
            max_hold_time_secs: 600, // 10 minutes - more patient
            position_size_usd: 1000.0,
            use_maker_orders: true,
            limit_order_offset_percent: 0.005, // Very close to mid
            max_concurrent_positions: 2,
            trade_cooldown_secs: 60,
            target_exchanges: vec!["AZverse".to_string(), "Paradex".to_string()],
        }
    }

    /// Create config for aggressive volume generation
    pub fn aggressive_volume() -> Self {
        Self {
            min_spread_percent: 0.05, // Accept some loss for volume
            exit_spread_percent: 0.02,
            max_hold_time_secs: 180, // 3 minutes
            position_size_usd: 500.0,
            use_maker_orders: true,
            limit_order_offset_percent: 0.02, // More aggressive
            max_concurrent_positions: 5,
            trade_cooldown_secs: 15,
            target_exchanges: vec!["AZverse".to_string(), "Paradex".to_string()],
        }
    }

    /// Calculate expected cost per round trip
    pub fn calculate_round_trip_cost(&self, maker_fee_percent: f64) -> f64 {
        // Both exchanges use maker fee, open + close on each
        maker_fee_percent * 4.0
    }
}

/// A volume farming position (hedged pair)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmingPosition {
    pub id: Uuid,
    pub symbol: String,
    /// Exchange where we're long
    pub long_exchange: String,
    /// Exchange where we're short
    pub short_exchange: String,
    pub long_entry_price: f64,
    pub short_entry_price: f64,
    pub position_size_usd: f64,
    pub entry_spread: f64,
    pub opened_at: DateTime<Utc>,
    /// Current prices for PnL calculation
    pub long_current_price: f64,
    pub short_current_price: f64,
    /// Order IDs for tracking
    pub long_order_id: Option<String>,
    pub short_order_id: Option<String>,
    /// Status
    pub status: FarmingPositionStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FarmingPositionStatus {
    /// Waiting for limit orders to fill
    PendingOpen,
    /// Both legs are open
    Open,
    /// Waiting for close orders to fill
    PendingClose,
    /// Position is closed
    Closed,
}

impl FarmingPosition {
    pub fn new(
        symbol: impl Into<String>,
        long_exchange: impl Into<String>,
        short_exchange: impl Into<String>,
        long_price: f64,
        short_price: f64,
        position_size_usd: f64,
    ) -> Self {
        let entry_spread = (short_price - long_price).abs() / long_price.min(short_price) * 100.0;
        Self {
            id: Uuid::new_v4(),
            symbol: symbol.into(),
            long_exchange: long_exchange.into(),
            short_exchange: short_exchange.into(),
            long_entry_price: long_price,
            short_entry_price: short_price,
            position_size_usd,
            entry_spread,
            opened_at: Utc::now(),
            long_current_price: long_price,
            short_current_price: short_price,
            long_order_id: None,
            short_order_id: None,
            status: FarmingPositionStatus::PendingOpen,
        }
    }

    /// Calculate current spread
    pub fn current_spread(&self) -> f64 {
        let min_price = self.long_current_price.min(self.short_current_price);
        if min_price > 0.0 {
            (self.short_current_price - self.long_current_price).abs() / min_price * 100.0
        } else {
            0.0
        }
    }

    /// Calculate unrealized PnL (before fees)
    pub fn unrealized_pnl(&self) -> f64 {
        let size = self.position_size_usd / self.long_entry_price;
        let long_pnl = (self.long_current_price - self.long_entry_price) * size;
        let short_pnl = (self.short_entry_price - self.short_current_price) * size;
        long_pnl + short_pnl
    }

    /// Update current prices
    pub fn update_prices(&mut self, long_price: f64, short_price: f64) {
        self.long_current_price = long_price;
        self.short_current_price = short_price;
    }

    /// Get position duration
    pub fn duration(&self) -> Duration {
        Utc::now() - self.opened_at
    }

    /// Check if position should be closed
    pub fn should_close(&self, config: &VolumeFarmingConfig) -> Option<CloseReason> {
        // Check spread convergence
        if self.current_spread() <= config.exit_spread_percent {
            return Some(CloseReason::SpreadConverged);
        }

        // Check timeout
        if self.duration().num_seconds() >= config.max_hold_time_secs as i64 {
            return Some(CloseReason::Timeout);
        }

        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseReason {
    SpreadConverged,
    Timeout,
    Manual,
    StopLoss,
}

/// Volume farming signal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmingSignal {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub long_price: f64,
    pub short_price: f64,
    pub spread_percent: f64,
    pub expected_cost_percent: f64,
    pub expected_profit_percent: f64,
    pub detected_at: DateTime<Utc>,
}

impl FarmingSignal {
    /// Check if signal is profitable after costs
    pub fn is_profitable(&self) -> bool {
        self.expected_profit_percent > 0.0
    }
}

/// Volume farming detector
pub struct VolumeFarmingDetector {
    config: VolumeFarmingConfig,
    /// Exchange fee info (exchange_name -> maker_fee_percent)
    exchange_fees: HashMap<String, f64>,
    /// Last trade time per symbol (for cooldown)
    last_trade_time: HashMap<String, DateTime<Utc>>,
    /// Current open positions
    open_positions: Vec<FarmingPosition>,
}

impl VolumeFarmingDetector {
    pub fn new(config: VolumeFarmingConfig) -> Self {
        Self {
            config,
            exchange_fees: HashMap::new(),
            last_trade_time: HashMap::new(),
            open_positions: Vec::new(),
        }
    }

    /// Create with exchange configs
    pub fn with_exchanges(config: VolumeFarmingConfig, exchanges: &[ExchangeConfig]) -> Self {
        let mut exchange_fees = HashMap::new();
        for ex in exchanges {
            exchange_fees.insert(ex.name.clone(), ex.maker_fee_percent);
        }
        Self {
            config,
            exchange_fees,
            last_trade_time: HashMap::new(),
            open_positions: Vec::new(),
        }
    }

    /// Get maker fee for an exchange
    fn get_maker_fee(&self, exchange: &str) -> f64 {
        self.exchange_fees.get(exchange).copied().unwrap_or(0.02)
    }

    /// Check if we can open a new position for this symbol
    fn can_open_position(&self, symbol: &str) -> bool {
        // Check max concurrent positions
        if self.open_positions.len() >= self.config.max_concurrent_positions as usize {
            return false;
        }

        // Check cooldown
        if let Some(last_time) = self.last_trade_time.get(symbol) {
            let elapsed = (Utc::now() - *last_time).num_seconds();
            if elapsed < self.config.trade_cooldown_secs as i64 {
                return false;
            }
        }

        // Check if we already have a position for this symbol
        if self.open_positions.iter().any(|p| p.symbol == symbol) {
            return false;
        }

        true
    }

    /// Detect farming opportunities from price data
    pub fn detect_signals(&self, prices: &[PriceData]) -> Vec<FarmingSignal> {
        let mut signals = Vec::new();

        // Group prices by symbol
        let mut prices_by_symbol: HashMap<&str, Vec<&PriceData>> = HashMap::new();
        for price in prices {
            if self.config.target_exchanges.contains(&price.exchange) {
                prices_by_symbol
                    .entry(&price.symbol)
                    .or_default()
                    .push(price);
            }
        }

        // Find opportunities for each symbol
        for (symbol, symbol_prices) in prices_by_symbol {
            if !self.can_open_position(symbol) {
                continue;
            }

            // Need at least 2 exchanges
            if symbol_prices.len() < 2 {
                continue;
            }

            // Compare all pairs of exchanges
            for i in 0..symbol_prices.len() {
                for j in (i + 1)..symbol_prices.len() {
                    let price_a = symbol_prices[i];
                    let price_b = symbol_prices[j];

                    let mid_a = price_a.mid_price();
                    let mid_b = price_b.mid_price();

                    // Calculate spread
                    let spread = (mid_a - mid_b).abs() / mid_a.min(mid_b) * 100.0;

                    // Skip if spread is below threshold
                    if spread < self.config.min_spread_percent {
                        continue;
                    }

                    // Determine long/short exchanges
                    let (long_ex, short_ex, long_price, short_price) = if mid_a < mid_b {
                        (&price_a.exchange, &price_b.exchange, mid_a, mid_b)
                    } else {
                        (&price_b.exchange, &price_a.exchange, mid_b, mid_a)
                    };

                    // Calculate expected costs
                    let long_fee = self.get_maker_fee(long_ex);
                    let short_fee = self.get_maker_fee(short_ex);
                    let total_cost = (long_fee + short_fee) * 2.0; // Open + close

                    // Calculate expected profit
                    let expected_profit = spread - total_cost;

                    signals.push(FarmingSignal {
                        id: Uuid::new_v4(),
                        symbol: symbol.to_string(),
                        long_exchange: long_ex.clone(),
                        short_exchange: short_ex.clone(),
                        long_price,
                        short_price,
                        spread_percent: spread,
                        expected_cost_percent: total_cost,
                        expected_profit_percent: expected_profit,
                        detected_at: Utc::now(),
                    });
                }
            }
        }

        // Sort by expected profit (descending)
        signals.sort_by(|a, b| {
            b.expected_profit_percent
                .partial_cmp(&a.expected_profit_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        signals
    }

    /// Create limit orders for a farming signal
    pub fn create_orders(&self, signal: &FarmingSignal) -> (TradeOrder, TradeOrder) {
        let offset = self.config.limit_order_offset_percent / 100.0;

        // Long order: buy slightly below mid price
        let long_limit_price = signal.long_price * (1.0 - offset);
        let long_order = TradeOrder::limit(
            &signal.long_exchange,
            &signal.symbol,
            OrderSide::Long,
            self.config.position_size_usd / signal.long_price,
            long_limit_price,
            1,
        );

        // Short order: sell slightly above mid price
        let short_limit_price = signal.short_price * (1.0 + offset);
        let short_order = TradeOrder::limit(
            &signal.short_exchange,
            &signal.symbol,
            OrderSide::Short,
            self.config.position_size_usd / signal.short_price,
            short_limit_price,
            1,
        );

        (long_order, short_order)
    }

    /// Open a new farming position
    pub fn open_position(&mut self, signal: &FarmingSignal) -> FarmingPosition {
        let position = FarmingPosition::new(
            &signal.symbol,
            &signal.long_exchange,
            &signal.short_exchange,
            signal.long_price,
            signal.short_price,
            self.config.position_size_usd,
        );

        self.last_trade_time
            .insert(signal.symbol.clone(), Utc::now());
        self.open_positions.push(position.clone());

        position
    }

    /// Update position status to open
    pub fn mark_position_open(&mut self, position_id: Uuid) {
        if let Some(pos) = self.open_positions.iter_mut().find(|p| p.id == position_id) {
            pos.status = FarmingPositionStatus::Open;
        }
    }

    /// Close a position
    pub fn close_position(&mut self, position_id: Uuid) -> Option<FarmingPosition> {
        if let Some(idx) = self.open_positions.iter().position(|p| p.id == position_id) {
            let mut pos = self.open_positions.remove(idx);
            pos.status = FarmingPositionStatus::Closed;
            Some(pos)
        } else {
            None
        }
    }

    /// Get positions that should be closed
    pub fn get_positions_to_close(&self) -> Vec<(Uuid, CloseReason)> {
        self.open_positions
            .iter()
            .filter(|p| p.status == FarmingPositionStatus::Open)
            .filter_map(|p| p.should_close(&self.config).map(|reason| (p.id, reason)))
            .collect()
    }

    /// Update prices for all open positions
    pub fn update_prices(&mut self, prices: &HashMap<String, PriceData>) {
        for pos in &mut self.open_positions {
            let long_key = format!("{}:{}", pos.long_exchange, pos.symbol);
            let short_key = format!("{}:{}", pos.short_exchange, pos.symbol);

            if let (Some(long_price), Some(short_price)) =
                (prices.get(&long_key), prices.get(&short_key))
            {
                pos.update_prices(long_price.mid_price(), short_price.mid_price());
            }
        }
    }

    /// Get current open positions
    pub fn get_open_positions(&self) -> &[FarmingPosition] {
        &self.open_positions
    }

    /// Get config
    pub fn config(&self) -> &VolumeFarmingConfig {
        &self.config
    }
}

impl Default for VolumeFarmingDetector {
    fn default() -> Self {
        Self::new(VolumeFarmingConfig::default())
    }
}


/// Volume farming backtest result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmingBacktestResult {
    pub id: Uuid,
    pub config: VolumeFarmingConfig,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
    pub metrics: FarmingMetrics,
    pub trades: Vec<FarmingTrade>,
}

/// Metrics for volume farming backtest
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FarmingMetrics {
    /// Total number of trades executed
    pub total_trades: u32,
    /// Total volume generated (USD)
    pub total_volume_usd: f64,
    /// Total fees paid (USD)
    pub total_fees_usd: f64,
    /// Total PnL from spread capture (USD)
    pub total_spread_pnl_usd: f64,
    /// Net PnL after fees (USD)
    pub net_pnl_usd: f64,
    /// Average spread captured (%)
    pub avg_spread_captured: f64,
    /// Average hold time (seconds)
    pub avg_hold_time_secs: f64,
    /// Win rate (trades with positive PnL)
    pub win_rate: f64,
    /// Cost per $1000 volume
    pub cost_per_1000_volume: f64,
    /// Trades closed by spread convergence
    pub spread_closes: u32,
    /// Trades closed by timeout
    pub timeout_closes: u32,
}

/// A single farming trade in backtest
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmingTrade {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub entry_time: DateTime<Utc>,
    pub exit_time: DateTime<Utc>,
    pub long_entry_price: f64,
    pub short_entry_price: f64,
    pub long_exit_price: f64,
    pub short_exit_price: f64,
    pub position_size_usd: f64,
    pub entry_spread: f64,
    pub exit_spread: f64,
    pub gross_pnl: f64,
    pub fees: f64,
    pub net_pnl: f64,
    pub close_reason: CloseReason,
    pub hold_time_secs: i64,
}

/// Volume farming backtester
pub struct FarmingBacktester {
    config: VolumeFarmingConfig,
    exchange_fees: HashMap<String, f64>,
}

impl FarmingBacktester {
    pub fn new(config: VolumeFarmingConfig) -> Self {
        Self {
            config,
            exchange_fees: HashMap::new(),
        }
    }

    pub fn with_exchanges(config: VolumeFarmingConfig, exchanges: &[ExchangeConfig]) -> Self {
        let mut exchange_fees = HashMap::new();
        for ex in exchanges {
            exchange_fees.insert(ex.name.clone(), ex.maker_fee_percent);
        }
        Self {
            config,
            exchange_fees,
        }
    }

    fn get_maker_fee(&self, exchange: &str) -> f64 {
        self.exchange_fees.get(exchange).copied().unwrap_or(0.02)
    }

    /// Run backtest on historical price data
    pub fn run(&self, price_data: &[PriceData]) -> FarmingBacktestResult {
        let mut trades: Vec<FarmingTrade> = Vec::new();
        let mut open_position: Option<SimPosition> = None;
        let mut last_trade_time: Option<DateTime<Utc>> = None;

        // Sort price data by timestamp
        let mut sorted_prices = price_data.to_vec();
        sorted_prices.sort_by_key(|p| p.timestamp);

        if sorted_prices.is_empty() {
            return FarmingBacktestResult {
                id: Uuid::new_v4(),
                config: self.config.clone(),
                start_time: Utc::now(),
                end_time: Utc::now(),
                metrics: FarmingMetrics::default(),
                trades: vec![],
            };
        }

        let start_time = sorted_prices.first().unwrap().timestamp;
        let end_time = sorted_prices.last().unwrap().timestamp;

        // Group prices by timestamp
        let mut prices_by_time: HashMap<i64, Vec<&PriceData>> = HashMap::new();
        for price in &sorted_prices {
            prices_by_time
                .entry(price.timestamp.timestamp())
                .or_default()
                .push(price);
        }

        let mut timestamps: Vec<i64> = prices_by_time.keys().copied().collect();
        timestamps.sort();

        for ts in timestamps {
            let current_prices = &prices_by_time[&ts];
            let current_time = DateTime::from_timestamp(ts, 0).unwrap_or(Utc::now());

            // Check if we should close existing position
            if let Some(ref mut pos) = open_position {
                // Update prices
                for price in current_prices {
                    if price.exchange == pos.long_exchange && price.symbol == pos.symbol {
                        pos.long_current_price = price.mid_price();
                    }
                    if price.exchange == pos.short_exchange && price.symbol == pos.symbol {
                        pos.short_current_price = price.mid_price();
                    }
                }

                let current_spread = pos.current_spread();
                let hold_time = (current_time - pos.entry_time).num_seconds();

                let close_reason = if current_spread <= self.config.exit_spread_percent {
                    Some(CloseReason::SpreadConverged)
                } else if hold_time >= self.config.max_hold_time_secs as i64 {
                    Some(CloseReason::Timeout)
                } else {
                    None
                };

                if let Some(reason) = close_reason {
                    // Close position
                    let trade = self.close_sim_position(pos, current_time, reason);
                    trades.push(trade);
                    open_position = None;
                }
            }

            // Try to open new position if none open
            if open_position.is_none() {
                // Check cooldown
                let can_trade = last_trade_time
                    .map(|t| (current_time - t).num_seconds() >= self.config.trade_cooldown_secs as i64)
                    .unwrap_or(true);

                if can_trade {
                    // Find best opportunity
                    if let Some(signal) = self.find_best_signal(current_prices) {
                        open_position = Some(SimPosition {
                            symbol: signal.symbol,
                            long_exchange: signal.long_exchange,
                            short_exchange: signal.short_exchange,
                            long_entry_price: signal.long_price,
                            short_entry_price: signal.short_price,
                            long_current_price: signal.long_price,
                            short_current_price: signal.short_price,
                            position_size_usd: self.config.position_size_usd,
                            entry_spread: signal.spread_percent,
                            entry_time: current_time,
                        });
                        last_trade_time = Some(current_time);
                    }
                }
            }
        }

        // Close any remaining position at end
        if let Some(ref pos) = open_position {
            let trade = self.close_sim_position(pos, end_time, CloseReason::Timeout);
            trades.push(trade);
        }

        // Calculate metrics
        let metrics = self.calculate_metrics(&trades);

        FarmingBacktestResult {
            id: Uuid::new_v4(),
            config: self.config.clone(),
            start_time,
            end_time,
            metrics,
            trades,
        }
    }

    fn find_best_signal(&self, prices: &[&PriceData]) -> Option<FarmingSignal> {
        let mut best_signal: Option<FarmingSignal> = None;
        let mut best_profit = f64::NEG_INFINITY;

        // Filter to target exchanges
        let filtered: Vec<_> = prices
            .iter()
            .filter(|p| self.config.target_exchanges.contains(&p.exchange))
            .collect();

        for i in 0..filtered.len() {
            for j in (i + 1)..filtered.len() {
                let price_a = filtered[i];
                let price_b = filtered[j];

                // Check if symbols match (handle different formats)
                // AZverse: BTC_USDT, Paradex: BTC/USD
                if !symbols_match(&price_a.symbol, &price_b.symbol) {
                    continue;
                }

                let mid_a = price_a.mid_price();
                let mid_b = price_b.mid_price();
                let spread = (mid_a - mid_b).abs() / mid_a.min(mid_b) * 100.0;

                if spread < self.config.min_spread_percent {
                    continue;
                }

                let (long_ex, short_ex, long_price, short_price) = if mid_a < mid_b {
                    (&price_a.exchange, &price_b.exchange, mid_a, mid_b)
                } else {
                    (&price_b.exchange, &price_a.exchange, mid_b, mid_a)
                };

                let long_fee = self.get_maker_fee(long_ex);
                let short_fee = self.get_maker_fee(short_ex);
                let total_cost = (long_fee + short_fee) * 2.0;
                let expected_profit = spread - total_cost;

                if expected_profit > best_profit {
                    best_profit = expected_profit;
                    best_signal = Some(FarmingSignal {
                        id: Uuid::new_v4(),
                        symbol: price_a.symbol.clone(),
                        long_exchange: long_ex.clone(),
                        short_exchange: short_ex.clone(),
                        long_price,
                        short_price,
                        spread_percent: spread,
                        expected_cost_percent: total_cost,
                        expected_profit_percent: expected_profit,
                        detected_at: price_a.timestamp,
                    });
                }
            }
        }

        best_signal
    }

    fn close_sim_position(
        &self,
        pos: &SimPosition,
        exit_time: DateTime<Utc>,
        reason: CloseReason,
    ) -> FarmingTrade {
        let size = pos.position_size_usd / pos.long_entry_price;
        let long_pnl = (pos.long_current_price - pos.long_entry_price) * size;
        let short_pnl = (pos.short_entry_price - pos.short_current_price) * size;
        let gross_pnl = long_pnl + short_pnl;

        let long_fee = self.get_maker_fee(&pos.long_exchange);
        let short_fee = self.get_maker_fee(&pos.short_exchange);
        let fees = pos.position_size_usd * (long_fee + short_fee) * 2.0 / 100.0;

        let net_pnl = gross_pnl - fees;
        let exit_spread = pos.current_spread();
        let hold_time = (exit_time - pos.entry_time).num_seconds();

        FarmingTrade {
            id: Uuid::new_v4(),
            symbol: pos.symbol.clone(),
            long_exchange: pos.long_exchange.clone(),
            short_exchange: pos.short_exchange.clone(),
            entry_time: pos.entry_time,
            exit_time,
            long_entry_price: pos.long_entry_price,
            short_entry_price: pos.short_entry_price,
            long_exit_price: pos.long_current_price,
            short_exit_price: pos.short_current_price,
            position_size_usd: pos.position_size_usd,
            entry_spread: pos.entry_spread,
            exit_spread,
            gross_pnl,
            fees,
            net_pnl,
            close_reason: reason,
            hold_time_secs: hold_time,
        }
    }

    fn calculate_metrics(&self, trades: &[FarmingTrade]) -> FarmingMetrics {
        if trades.is_empty() {
            return FarmingMetrics::default();
        }

        let total_trades = trades.len() as u32;
        let total_volume_usd: f64 = trades.iter().map(|t| t.position_size_usd * 2.0).sum(); // Both legs
        let total_fees_usd: f64 = trades.iter().map(|t| t.fees).sum();
        let total_spread_pnl_usd: f64 = trades.iter().map(|t| t.gross_pnl).sum();
        let net_pnl_usd: f64 = trades.iter().map(|t| t.net_pnl).sum();

        let winning_trades = trades.iter().filter(|t| t.net_pnl > 0.0).count() as u32;
        let win_rate = winning_trades as f64 / total_trades as f64;

        let avg_spread_captured: f64 = trades.iter().map(|t| t.entry_spread - t.exit_spread).sum::<f64>()
            / total_trades as f64;

        let avg_hold_time_secs: f64 =
            trades.iter().map(|t| t.hold_time_secs as f64).sum::<f64>() / total_trades as f64;

        let spread_closes = trades
            .iter()
            .filter(|t| t.close_reason == CloseReason::SpreadConverged)
            .count() as u32;
        let timeout_closes = trades
            .iter()
            .filter(|t| t.close_reason == CloseReason::Timeout)
            .count() as u32;

        let cost_per_1000_volume = if total_volume_usd > 0.0 {
            (total_fees_usd - net_pnl_usd) / total_volume_usd * 1000.0
        } else {
            0.0
        };

        FarmingMetrics {
            total_trades,
            total_volume_usd,
            total_fees_usd,
            total_spread_pnl_usd,
            net_pnl_usd,
            avg_spread_captured,
            avg_hold_time_secs,
            win_rate,
            cost_per_1000_volume,
            spread_closes,
            timeout_closes,
        }
    }
}

/// Check if two symbols match (handles different formats)
/// AZverse: BTC_USDT, Paradex: BTC/USD
fn symbols_match(symbol_a: &str, symbol_b: &str) -> bool {
    if symbol_a == symbol_b {
        return true;
    }
    
    // Normalize symbols for comparison
    let normalize = |s: &str| -> String {
        s.to_uppercase()
            .replace('/', "_")
            .replace("-", "_")
            .replace("USDT", "USD")
            .replace("_USD", "")
    };
    
    normalize(symbol_a) == normalize(symbol_b)
}

/// Internal simulation position
struct SimPosition {
    symbol: String,
    long_exchange: String,
    short_exchange: String,
    long_entry_price: f64,
    short_entry_price: f64,
    long_current_price: f64,
    short_current_price: f64,
    position_size_usd: f64,
    entry_spread: f64,
    entry_time: DateTime<Utc>,
}

impl SimPosition {
    fn current_spread(&self) -> f64 {
        let min_price = self.long_current_price.min(self.short_current_price);
        if min_price > 0.0 {
            (self.short_current_price - self.long_current_price).abs() / min_price * 100.0
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbols_match() {
        assert!(symbols_match("BTC_USDT", "BTC/USD"));
        assert!(symbols_match("ETH_USDT", "ETH/USD"));
        assert!(symbols_match("BTC_USDT", "BTC_USDT"));
        assert!(!symbols_match("BTC_USDT", "ETH_USDT"));
    }

    #[test]
    fn test_volume_farming_config_default() {
        let config = VolumeFarmingConfig::default();
        assert_eq!(config.min_spread_percent, 0.10);
        assert!(config.use_maker_orders);
        assert!(config.target_exchanges.contains(&"AZverse".to_string()));
        assert!(config.target_exchanges.contains(&"Paradex".to_string()));
    }

    #[test]
    fn test_volume_farming_config_minimum_cost() {
        let config = VolumeFarmingConfig::minimum_cost();
        assert_eq!(config.min_spread_percent, 0.08);
        assert_eq!(config.max_hold_time_secs, 600);
    }

    #[test]
    fn test_farming_position_spread_calculation() {
        let pos = FarmingPosition::new("BTC_USDT", "AZverse", "Paradex", 50000.0, 50100.0, 1000.0);
        let spread = pos.current_spread();
        // (50100 - 50000) / 50000 * 100 = 0.2%
        assert!((spread - 0.2).abs() < 0.001);
    }

    #[test]
    fn test_farming_position_unrealized_pnl() {
        let mut pos = FarmingPosition::new("BTC_USDT", "AZverse", "Paradex", 50000.0, 50100.0, 1000.0);
        // Spread converges - both positions profit
        pos.update_prices(50050.0, 50050.0);
        let pnl = pos.unrealized_pnl();
        // Long: (50050 - 50000) / 50000 * 1000 = 1.0
        // Short: (50100 - 50050) / 50000 * 1000 = 1.0
        // Total: 2.0
        assert!((pnl - 2.0).abs() < 0.01);
    }

    #[test]
    fn test_farming_signal_profitability() {
        let signal = FarmingSignal {
            id: Uuid::new_v4(),
            symbol: "BTC_USDT".to_string(),
            long_exchange: "AZverse".to_string(),
            short_exchange: "Paradex".to_string(),
            long_price: 50000.0,
            short_price: 50100.0,
            spread_percent: 0.2,
            expected_cost_percent: 0.08,
            expected_profit_percent: 0.12,
            detected_at: Utc::now(),
        };
        assert!(signal.is_profitable());

        let unprofitable = FarmingSignal {
            expected_profit_percent: -0.02,
            ..signal
        };
        assert!(!unprofitable.is_profitable());
    }

    #[test]
    fn test_detector_detect_signals() {
        let config = VolumeFarmingConfig {
            min_spread_percent: 0.1,
            target_exchanges: vec!["AZverse".to_string(), "Paradex".to_string()],
            ..Default::default()
        };
        let detector = VolumeFarmingDetector::new(config);

        let prices = vec![
            PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now()),
            PriceData::new("Paradex", "BTC_USDT", 50100.0, 50110.0, 50105.0, Utc::now()),
        ];

        let signals = detector.detect_signals(&prices);
        assert!(!signals.is_empty());
        assert_eq!(signals[0].symbol, "BTC_USDT");
        assert!(signals[0].spread_percent > 0.1);
    }

    #[test]
    fn test_detector_respects_cooldown() {
        let config = VolumeFarmingConfig {
            trade_cooldown_secs: 60,
            ..Default::default()
        };
        let mut detector = VolumeFarmingDetector::new(config);

        // Simulate a recent trade
        detector
            .last_trade_time
            .insert("BTC_USDT".to_string(), Utc::now());

        assert!(!detector.can_open_position("BTC_USDT"));
    }

    #[test]
    fn test_backtester_empty_data() {
        let config = VolumeFarmingConfig::default();
        let backtester = FarmingBacktester::new(config);
        let result = backtester.run(&[]);
        assert_eq!(result.metrics.total_trades, 0);
    }

    #[test]
    fn test_backtester_with_opportunity() {
        let config = VolumeFarmingConfig {
            min_spread_percent: 0.1,
            exit_spread_percent: 0.02,
            max_hold_time_secs: 60,
            position_size_usd: 1000.0,
            target_exchanges: vec!["AZverse".to_string(), "Paradex".to_string()],
            ..Default::default()
        };

        let mut exchange_fees = HashMap::new();
        exchange_fees.insert("AZverse".to_string(), 0.02);
        exchange_fees.insert("Paradex".to_string(), 0.02);

        let backtester = FarmingBacktester {
            config,
            exchange_fees,
        };

        let now = Utc::now();
        let prices = vec![
            // T=0: Spread = 0.2%
            PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, now),
            PriceData::new("Paradex", "BTC_USDT", 50100.0, 50110.0, 50105.0, now),
            // T=1: Spread converges to 0.01%
            PriceData::new(
                "AZverse",
                "BTC_USDT",
                50050.0,
                50060.0,
                50055.0,
                now + Duration::seconds(10),
            ),
            PriceData::new(
                "Paradex",
                "BTC_USDT",
                50055.0,
                50065.0,
                50060.0,
                now + Duration::seconds(10),
            ),
        ];

        let result = backtester.run(&prices);
        assert_eq!(result.metrics.total_trades, 1);
        assert_eq!(result.metrics.spread_closes, 1);
    }
}
