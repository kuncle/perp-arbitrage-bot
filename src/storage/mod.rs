//! Data storage module for MySQL persistence.
//!
//! This module provides functionality for:
//! - MySQL connection pool management
//! - Trade CRUD operations
//! - Price snapshot buffering and batch insertion
//! - Opportunity logging
//! - Connection recovery with in-memory queuing

use crate::config::DatabaseConfig;
use crate::types::{ArbitrageOpportunity, PriceData};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::mysql::{MySqlPool, MySqlPoolOptions};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("Database connection error: {0}")]
    ConnectionError(String),
    
    #[error("Query execution error: {0}")]
    QueryError(String),
    
    #[error("Record not found: {0}")]
    NotFound(String),
    
    #[error("Serialization error: {0}")]
    SerializationError(String),
}

impl From<sqlx::Error> for StorageError {
    fn from(err: sqlx::Error) -> Self {
        StorageError::QueryError(err.to_string())
    }
}

/// Trade status in database
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeStatus {
    Open,
    Closed,
    Failed,
}

impl TradeStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TradeStatus::Open => "open",
            TradeStatus::Closed => "closed",
            TradeStatus::Failed => "failed",
        }
    }
    
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "open" => Some(TradeStatus::Open),
            "closed" => Some(TradeStatus::Closed),
            "failed" => Some(TradeStatus::Failed),
            _ => None,
        }
    }
}

/// Action taken for an opportunity
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpportunityAction {
    Executed,
    Skipped,
    AlertOnly,
}

impl OpportunityAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            OpportunityAction::Executed => "executed",
            OpportunityAction::Skipped => "skipped",
            OpportunityAction::AlertOnly => "alert_only",
        }
    }
}

/// Trade record for database storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeRecord {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub long_entry_price: f64,
    pub short_entry_price: f64,
    pub position_size: f64,
    pub entry_spread: f64,
    pub expected_profit: Option<f64>,
    pub long_close_price: Option<f64>,
    pub short_close_price: Option<f64>,
    pub exit_spread: Option<f64>,
    pub realized_pnl: Option<f64>,
    pub fees_paid: Option<f64>,
    pub gas_cost: Option<f64>,
    pub status: TradeStatus,
    pub opened_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
}

impl TradeRecord {
    /// Create a new open trade record
    pub fn new_open(
        symbol: impl Into<String>,
        long_exchange: impl Into<String>,
        short_exchange: impl Into<String>,
        long_entry_price: f64,
        short_entry_price: f64,
        position_size: f64,
        entry_spread: f64,
        expected_profit: Option<f64>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            symbol: symbol.into(),
            long_exchange: long_exchange.into(),
            short_exchange: short_exchange.into(),
            long_entry_price,
            short_entry_price,
            position_size,
            entry_spread,
            expected_profit,
            long_close_price: None,
            short_close_price: None,
            exit_spread: None,
            realized_pnl: None,
            fees_paid: None,
            gas_cost: None,
            status: TradeStatus::Open,
            opened_at: Utc::now(),
            closed_at: None,
        }
    }
}

/// Data for closing a trade
#[derive(Debug, Clone)]
pub struct CloseData {
    pub long_close_price: f64,
    pub short_close_price: f64,
    pub exit_spread: f64,
    pub realized_pnl: f64,
    pub fees_paid: f64,
    pub gas_cost: f64,
}

/// Price snapshot for historical storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceSnapshot {
    pub exchange: String,
    pub symbol: String,
    pub bid: f64,
    pub ask: f64,
    pub last: f64,
    pub timestamp: DateTime<Utc>,
}

impl From<&PriceData> for PriceSnapshot {
    fn from(price: &PriceData) -> Self {
        Self {
            exchange: price.exchange.clone(),
            symbol: price.symbol.clone(),
            bid: price.bid,
            ask: price.ask,
            last: price.last,
            timestamp: price.timestamp,
        }
    }
}

impl From<PriceData> for PriceSnapshot {
    fn from(price: PriceData) -> Self {
        Self {
            exchange: price.exchange,
            symbol: price.symbol,
            bid: price.bid,
            ask: price.ask,
            last: price.last,
            timestamp: price.timestamp,
        }
    }
}

/// Opportunity record for logging
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpportunityRecord {
    pub id: Uuid,
    pub symbol: String,
    pub long_exchange: String,
    pub short_exchange: String,
    pub spread_percent: f64,
    pub expected_profit: f64,
    pub action_taken: OpportunityAction,
    pub skip_reason: Option<String>,
    pub detected_at: DateTime<Utc>,
}

impl OpportunityRecord {
    pub fn from_opportunity(
        opp: &ArbitrageOpportunity,
        action: OpportunityAction,
        skip_reason: Option<String>,
    ) -> Self {
        Self {
            id: opp.id,
            symbol: opp.symbol.clone(),
            long_exchange: opp.long_exchange.clone(),
            short_exchange: opp.short_exchange.clone(),
            spread_percent: opp.spread_percent,
            expected_profit: opp.net_profit_usd,
            action_taken: action,
            skip_reason,
            detected_at: opp.detected_at,
        }
    }
}

/// Backtest result for storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestResultRecord {
    pub id: Uuid,
    pub config: serde_json::Value,
    pub total_trades: i32,
    pub win_rate: f64,
    pub total_pnl: f64,
    pub max_drawdown: f64,
    pub sharpe_ratio: f64,
    pub created_at: DateTime<Utc>,
}

/// Queued record for retry on connection recovery
#[derive(Debug, Clone)]
enum QueuedRecord {
    Trade(TradeRecord),
    PriceSnapshots(Vec<PriceSnapshot>),
    Opportunity(OpportunityRecord),
}

/// Data store for persisting trades and price data
pub struct DataStore {
    pool: Option<MySqlPool>,
    config: DatabaseConfig,
    /// Buffer for price snapshots before batch insert
    price_buffer: Arc<Mutex<Vec<PriceSnapshot>>>,
    /// Queue for records when connection is lost
    retry_queue: Arc<Mutex<VecDeque<QueuedRecord>>>,
}

impl DataStore {
    /// Create a new DataStore (not connected)
    pub fn new(config: DatabaseConfig) -> Self {
        Self {
            pool: None,
            config,
            price_buffer: Arc::new(Mutex::new(Vec::new())),
            retry_queue: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Connect to the database
    pub async fn connect(&mut self) -> Result<(), StorageError> {
        let connection_string = format!(
            "mysql://{}:{}@{}:{}/{}",
            self.config.username,
            self.config.password,
            self.config.host,
            self.config.port,
            self.config.database
        );

        let pool = MySqlPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(Duration::from_secs(5))
            .connect(&connection_string)
            .await
            .map_err(|e| StorageError::ConnectionError(e.to_string()))?;

        self.pool = Some(pool);
        self.process_retry_queue().await?;
        Ok(())
    }

    /// Check if connected to database
    pub fn is_connected(&self) -> bool {
        self.pool.is_some()
    }

    /// Get the connection pool
    fn pool(&self) -> Result<&MySqlPool, StorageError> {
        self.pool.as_ref().ok_or_else(|| {
            StorageError::ConnectionError("Not connected to database".to_string())
        })
    }
}

impl DataStore {
    /// Insert a new trade record
    pub async fn insert_trade(&self, trade: &TradeRecord) -> Result<(), StorageError> {
        let pool = match self.pool() {
            Ok(p) => p,
            Err(_) => {
                let mut queue = self.retry_queue.lock().unwrap();
                queue.push_back(QueuedRecord::Trade(trade.clone()));
                return Ok(());
            }
        };

        sqlx::query(
            r#"
            INSERT INTO trades (
                id, symbol, long_exchange, short_exchange,
                long_entry_price, short_entry_price, position_size,
                entry_spread, expected_profit, status, opened_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#
        )
        .bind(trade.id.to_string())
        .bind(&trade.symbol)
        .bind(&trade.long_exchange)
        .bind(&trade.short_exchange)
        .bind(trade.long_entry_price)
        .bind(trade.short_entry_price)
        .bind(trade.position_size)
        .bind(trade.entry_spread)
        .bind(trade.expected_profit)
        .bind(trade.status.as_str())
        .bind(trade.opened_at)
        .execute(pool)
        .await?;

        Ok(())
    }

    /// Update a trade with close data
    pub async fn update_trade_close(
        &self,
        trade_id: Uuid,
        close_data: &CloseData,
    ) -> Result<(), StorageError> {
        let pool = self.pool()?;

        let result = sqlx::query(
            r#"
            UPDATE trades SET
                long_close_price = ?, short_close_price = ?, exit_spread = ?,
                realized_pnl = ?, fees_paid = ?, gas_cost = ?,
                status = 'closed', closed_at = ?
            WHERE id = ?
            "#
        )
        .bind(close_data.long_close_price)
        .bind(close_data.short_close_price)
        .bind(close_data.exit_spread)
        .bind(close_data.realized_pnl)
        .bind(close_data.fees_paid)
        .bind(close_data.gas_cost)
        .bind(Utc::now())
        .bind(trade_id.to_string())
        .execute(pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound(format!("Trade {} not found", trade_id)));
        }
        Ok(())
    }
}

impl DataStore {
    /// Mark a trade as failed
    pub async fn mark_trade_failed(&self, trade_id: Uuid) -> Result<(), StorageError> {
        let pool = self.pool()?;
        sqlx::query("UPDATE trades SET status = 'failed' WHERE id = ?")
            .bind(trade_id.to_string())
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Get a trade by ID
    pub async fn get_trade(&self, trade_id: Uuid) -> Result<Option<TradeRecord>, StorageError> {
        let pool = self.pool()?;
        let row = sqlx::query(
            r#"
            SELECT id, symbol, long_exchange, short_exchange,
                   long_entry_price, short_entry_price, position_size, entry_spread,
                   expected_profit, long_close_price, short_close_price, exit_spread,
                   realized_pnl, fees_paid, gas_cost, status, opened_at, closed_at
            FROM trades WHERE id = ?
            "#
        )
        .bind(trade_id.to_string())
        .fetch_optional(pool)
        .await?;

        Ok(row.map(|r| {
            use sqlx::Row;
            TradeRecord {
                id: Uuid::parse_str(r.get::<String, _>("id").as_str()).unwrap_or(trade_id),
                symbol: r.get("symbol"),
                long_exchange: r.get("long_exchange"),
                short_exchange: r.get("short_exchange"),
                long_entry_price: r.get("long_entry_price"),
                short_entry_price: r.get("short_entry_price"),
                position_size: r.get("position_size"),
                entry_spread: r.get("entry_spread"),
                expected_profit: r.get("expected_profit"),
                long_close_price: r.get("long_close_price"),
                short_close_price: r.get("short_close_price"),
                exit_spread: r.get("exit_spread"),
                realized_pnl: r.get("realized_pnl"),
                fees_paid: r.get("fees_paid"),
                gas_cost: r.get("gas_cost"),
                status: TradeStatus::from_str(r.get::<String, _>("status").as_str()).unwrap_or(TradeStatus::Open),
                opened_at: r.get("opened_at"),
                closed_at: r.get("closed_at"),
            }
        }))
    }
}

impl DataStore {
    /// Get all open trades
    pub async fn get_open_trades(&self) -> Result<Vec<TradeRecord>, StorageError> {
        let pool = self.pool()?;
        let rows = sqlx::query(
            r#"
            SELECT id, symbol, long_exchange, short_exchange,
                   long_entry_price, short_entry_price, position_size, entry_spread,
                   expected_profit, long_close_price, short_close_price, exit_spread,
                   realized_pnl, fees_paid, gas_cost, status, opened_at, closed_at
            FROM trades WHERE status = 'open' ORDER BY opened_at DESC
            "#
        )
        .fetch_all(pool)
        .await?;

        Ok(rows.into_iter().map(|r| {
            use sqlx::Row;
            TradeRecord {
                id: Uuid::parse_str(r.get::<String, _>("id").as_str()).unwrap_or_else(|_| Uuid::new_v4()),
                symbol: r.get("symbol"),
                long_exchange: r.get("long_exchange"),
                short_exchange: r.get("short_exchange"),
                long_entry_price: r.get("long_entry_price"),
                short_entry_price: r.get("short_entry_price"),
                position_size: r.get("position_size"),
                entry_spread: r.get("entry_spread"),
                expected_profit: r.get("expected_profit"),
                long_close_price: r.get("long_close_price"),
                short_close_price: r.get("short_close_price"),
                exit_spread: r.get("exit_spread"),
                realized_pnl: r.get("realized_pnl"),
                fees_paid: r.get("fees_paid"),
                gas_cost: r.get("gas_cost"),
                status: TradeStatus::from_str(r.get::<String, _>("status").as_str()).unwrap_or(TradeStatus::Open),
                opened_at: r.get("opened_at"),
                closed_at: r.get("closed_at"),
            }
        }).collect())
    }

    /// Buffer a price snapshot for batch insertion
    pub fn buffer_price(&self, price: &PriceData) {
        let snapshot = PriceSnapshot::from(price);
        let mut buffer = self.price_buffer.lock().unwrap();
        buffer.push(snapshot);
    }

    /// Get current buffer size
    pub fn buffer_size(&self) -> usize {
        self.price_buffer.lock().unwrap().len()
    }
}

impl DataStore {
    /// Flush price buffer to database
    pub async fn flush_prices(&self) -> Result<usize, StorageError> {
        let snapshots: Vec<PriceSnapshot> = {
            let mut buffer = self.price_buffer.lock().unwrap();
            std::mem::take(&mut *buffer)
        };

        if snapshots.is_empty() { return Ok(0); }
        let count = snapshots.len();

        let pool = match self.pool() {
            Ok(p) => p,
            Err(_) => {
                let mut queue = self.retry_queue.lock().unwrap();
                queue.push_back(QueuedRecord::PriceSnapshots(snapshots));
                return Ok(0);
            }
        };

        for chunk in snapshots.chunks(100) {
            let mut query = String::from(
                "INSERT INTO price_snapshots (exchange, symbol, bid, ask, last, timestamp) VALUES "
            );
            let values: Vec<String> = chunk.iter().map(|_| "(?, ?, ?, ?, ?, ?)".to_string()).collect();
            query.push_str(&values.join(", "));

            let mut q = sqlx::query(&query);
            for snapshot in chunk {
                q = q.bind(&snapshot.exchange)
                    .bind(&snapshot.symbol)
                    .bind(snapshot.bid)
                    .bind(snapshot.ask)
                    .bind(snapshot.last)
                    .bind(snapshot.timestamp);
            }
            q.execute(pool).await?;
        }
        Ok(count)
    }

    /// Get price history for a symbol/exchange
    pub async fn get_price_history(
        &self,
        symbol: &str,
        exchange: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<PriceSnapshot>, StorageError> {
        let pool = self.pool()?;
        let rows = sqlx::query_as::<_, (String, String, f64, f64, f64, DateTime<Utc>)>(
            r#"
            SELECT exchange, symbol, bid, ask, last, timestamp
            FROM price_snapshots
            WHERE symbol = ? AND exchange = ? AND timestamp BETWEEN ? AND ?
            ORDER BY timestamp ASC
            "#
        )
        .bind(symbol).bind(exchange).bind(start).bind(end)
        .fetch_all(pool).await?;

        Ok(rows.into_iter().map(|r| PriceSnapshot {
            exchange: r.0, symbol: r.1, bid: r.2, ask: r.3, last: r.4, timestamp: r.5,
        }).collect())
    }
}

impl DataStore {
    /// Log an opportunity
    pub async fn log_opportunity(&self, record: &OpportunityRecord) -> Result<(), StorageError> {
        let pool = match self.pool() {
            Ok(p) => p,
            Err(_) => {
                let mut queue = self.retry_queue.lock().unwrap();
                queue.push_back(QueuedRecord::Opportunity(record.clone()));
                return Ok(());
            }
        };

        sqlx::query(
            r#"
            INSERT INTO opportunities (
                id, symbol, long_exchange, short_exchange,
                spread_percent, expected_profit, action_taken,
                skip_reason, detected_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#
        )
        .bind(record.id.to_string())
        .bind(&record.symbol)
        .bind(&record.long_exchange)
        .bind(&record.short_exchange)
        .bind(record.spread_percent)
        .bind(record.expected_profit)
        .bind(record.action_taken.as_str())
        .bind(&record.skip_reason)
        .bind(record.detected_at)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Log an opportunity that was skipped
    pub async fn log_opportunity_skipped(
        &self,
        opportunity: &ArbitrageOpportunity,
        reason: &str,
    ) -> Result<(), StorageError> {
        let record = OpportunityRecord::from_opportunity(
            opportunity, OpportunityAction::Skipped, Some(reason.to_string()),
        );
        self.log_opportunity(&record).await
    }

    /// Log an opportunity that was executed
    pub async fn log_opportunity_executed(
        &self,
        opportunity: &ArbitrageOpportunity,
    ) -> Result<(), StorageError> {
        let record = OpportunityRecord::from_opportunity(
            opportunity, OpportunityAction::Executed, None,
        );
        self.log_opportunity(&record).await
    }
}

impl DataStore {
    /// Save backtest result
    pub async fn save_backtest_result(&self, result: &BacktestResultRecord) -> Result<(), StorageError> {
        let pool = self.pool()?;
        let config_json = serde_json::to_string(&result.config)
            .map_err(|e| StorageError::SerializationError(e.to_string()))?;

        sqlx::query(
            r#"
            INSERT INTO backtest_results (
                id, config, total_trades, win_rate,
                total_pnl, max_drawdown, sharpe_ratio, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#
        )
        .bind(result.id.to_string())
        .bind(config_json)
        .bind(result.total_trades)
        .bind(result.win_rate)
        .bind(result.total_pnl)
        .bind(result.max_drawdown)
        .bind(result.sharpe_ratio)
        .bind(result.created_at)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Process queued records after reconnection
    async fn process_retry_queue(&self) -> Result<(), StorageError> {
        let records: Vec<QueuedRecord> = {
            let mut queue = self.retry_queue.lock().unwrap();
            std::mem::take(&mut *queue).into_iter().collect()
        };

        for record in records {
            match record {
                QueuedRecord::Trade(trade) => {
                    if let Err(e) = self.insert_trade(&trade).await {
                        tracing::warn!("Failed to insert queued trade: {}", e);
                    }
                }
                QueuedRecord::PriceSnapshots(snapshots) => {
                    {
                        let mut buffer = self.price_buffer.lock().unwrap();
                        buffer.extend(snapshots);
                    }
                    if let Err(e) = self.flush_prices().await {
                        tracing::warn!("Failed to flush queued prices: {}", e);
                    }
                }
                QueuedRecord::Opportunity(opp) => {
                    if let Err(e) = self.log_opportunity(&opp).await {
                        tracing::warn!("Failed to insert queued opportunity: {}", e);
                    }
                }
            }
        }
        Ok(())
    }

    /// Get retry queue size
    pub fn retry_queue_size(&self) -> usize {
        self.retry_queue.lock().unwrap().len()
    }
}

impl Default for DataStore {
    fn default() -> Self {
        Self::new(DatabaseConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trade_status_as_str() {
        assert_eq!(TradeStatus::Open.as_str(), "open");
        assert_eq!(TradeStatus::Closed.as_str(), "closed");
        assert_eq!(TradeStatus::Failed.as_str(), "failed");
    }

    #[test]
    fn test_trade_status_from_str() {
        assert_eq!(TradeStatus::from_str("open"), Some(TradeStatus::Open));
        assert_eq!(TradeStatus::from_str("OPEN"), Some(TradeStatus::Open));
        assert_eq!(TradeStatus::from_str("closed"), Some(TradeStatus::Closed));
        assert_eq!(TradeStatus::from_str("failed"), Some(TradeStatus::Failed));
        assert_eq!(TradeStatus::from_str("invalid"), None);
    }

    #[test]
    fn test_opportunity_action_as_str() {
        assert_eq!(OpportunityAction::Executed.as_str(), "executed");
        assert_eq!(OpportunityAction::Skipped.as_str(), "skipped");
        assert_eq!(OpportunityAction::AlertOnly.as_str(), "alert_only");
    }

    #[test]
    fn test_trade_record_new_open() {
        let trade = TradeRecord::new_open(
            "BTC_USDT", "AZverse", "GMX",
            50000.0, 50100.0, 1.0, 0.2, Some(100.0),
        );
        assert_eq!(trade.symbol, "BTC_USDT");
        assert_eq!(trade.status, TradeStatus::Open);
        assert!(trade.closed_at.is_none());
    }

    #[test]
    fn test_price_snapshot_from_price_data() {
        let price = PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now());
        let snapshot = PriceSnapshot::from(&price);
        assert_eq!(snapshot.exchange, "AZverse");
        assert_eq!(snapshot.bid, 50000.0);
    }

    #[test]
    fn test_data_store_new() {
        let config = DatabaseConfig::default();
        let store = DataStore::new(config);
        assert!(!store.is_connected());
        assert_eq!(store.buffer_size(), 0);
    }

    #[test]
    fn test_data_store_buffer_price() {
        let config = DatabaseConfig::default();
        let store = DataStore::new(config);
        let price = PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now());
        store.buffer_price(&price);
        assert_eq!(store.buffer_size(), 1);
    }
}
