//! Price monitoring module for real-time exchange price feeds.
//!
//! This module provides WebSocket connection management with automatic reconnection,
//! exponential backoff, and stale price detection.

use crate::config::{ExchangeConfig, ExchangeType};
use crate::types::PriceData;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{mpsc, RwLock};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// Errors that can occur in the price monitor
#[derive(Debug, Error)]
pub enum PriceError {
    #[error("WebSocket connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Connection timeout after {0} seconds")]
    ConnectionTimeout(u64),

    #[error("Failed to parse price data: {0}")]
    ParseError(String),

    #[error("Exchange not found: {0}")]
    ExchangeNotFound(String),

    #[error("WebSocket error: {0}")]
    WebSocketError(String),

    #[error("Channel send error: {0}")]
    ChannelError(String),
}

/// Configuration for exponential backoff reconnection
#[derive(Debug, Clone)]
pub struct BackoffConfig {
    /// Initial delay before first retry (in milliseconds)
    pub base_delay_ms: u64,
    /// Maximum delay between retries (in milliseconds)
    pub max_delay_ms: u64,
    /// Maximum number of retry attempts (None for unlimited)
    pub max_retries: Option<u32>,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            base_delay_ms: 1000,  // 1 second
            max_delay_ms: 60000, // 60 seconds
            max_retries: None,   // Unlimited retries
        }
    }
}

impl BackoffConfig {
    /// Calculate the backoff duration for a given retry attempt
    /// Formula: base_delay * 2^attempt, capped at max_delay
    pub fn calculate_delay(&self, attempt: u32) -> Duration {
        let delay_ms = self.base_delay_ms.saturating_mul(2u64.saturating_pow(attempt));
        let capped_delay_ms = delay_ms.min(self.max_delay_ms);
        Duration::from_millis(capped_delay_ms)
    }
}

/// State of a WebSocket connection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting { attempt: u32 },
}

/// Manages a single WebSocket connection to an exchange
pub struct WebSocketConnection {
    pub exchange_name: String,
    pub exchange_type: ExchangeType,
    pub ws_url: String,
    pub state: ConnectionState,
    pub last_message_time: Option<Instant>,
    pub backoff_config: BackoffConfig,
    pub connection_timeout_secs: u64,
}

impl WebSocketConnection {
    /// Create a new WebSocket connection manager
    pub fn new(config: &ExchangeConfig, backoff: BackoffConfig) -> Self {
        Self {
            exchange_name: config.name.clone(),
            exchange_type: config.exchange_type,
            ws_url: config.ws_url.clone(),
            state: ConnectionState::Disconnected,
            last_message_time: None,
            backoff_config: backoff,
            connection_timeout_secs: 5,
        }
    }

    /// Check if the connection is currently active
    pub fn is_connected(&self) -> bool {
        matches!(self.state, ConnectionState::Connected)
    }

    /// Update the last message time
    pub fn update_last_message_time(&mut self) {
        self.last_message_time = Some(Instant::now());
    }

    /// Get the time since last message (if any)
    pub fn time_since_last_message(&self) -> Option<Duration> {
        self.last_message_time.map(|t| t.elapsed())
    }
}

/// Stale price detection configuration
#[derive(Debug, Clone)]
pub struct StaleConfig {
    /// Threshold in milliseconds after which price data is considered stale
    pub stale_threshold_ms: u64,
}

impl Default for StaleConfig {
    fn default() -> Self {
        Self {
            stale_threshold_ms: 2000, // 2 seconds as per requirements
        }
    }
}

impl StaleConfig {
    /// Check if a timestamp is stale relative to now
    pub fn is_stale(&self, timestamp: DateTime<Utc>) -> bool {
        let now = Utc::now();
        let age = now.signed_duration_since(timestamp);
        age.num_milliseconds() > self.stale_threshold_ms as i64
    }

    /// Check if a duration since last update exceeds the stale threshold
    pub fn is_stale_duration(&self, duration: Duration) -> bool {
        duration.as_millis() > self.stale_threshold_ms as u128
    }
}

/// Tracks the last update time for each exchange
#[derive(Debug, Default)]
pub struct ExchangeTimestamps {
    timestamps: HashMap<String, DateTime<Utc>>,
}

impl ExchangeTimestamps {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update the timestamp for an exchange
    pub fn update(&mut self, exchange: &str, timestamp: DateTime<Utc>) {
        self.timestamps.insert(exchange.to_string(), timestamp);
    }

    /// Get the last timestamp for an exchange
    pub fn get(&self, exchange: &str) -> Option<DateTime<Utc>> {
        self.timestamps.get(exchange).copied()
    }

    /// Check if an exchange's data is stale
    pub fn is_stale(&self, exchange: &str, config: &StaleConfig) -> bool {
        match self.timestamps.get(exchange) {
            Some(timestamp) => config.is_stale(*timestamp),
            None => true, // No data means stale
        }
    }
}

/// AZverse WebSocket depth update message format
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AZverseDepthMessage {
    pub topic: Option<String>,
    pub event: Option<String>,
    pub data: Option<AZverseDepthData>,
    pub ts: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AZverseDepthData {
    #[serde(rename = "s")]
    pub symbol: String,
    /// Asks (sell orders) - array of [price, quantity]
    #[serde(rename = "a")]
    pub asks: Vec<Vec<String>>,
    /// Bids (buy orders) - array of [price, quantity]
    #[serde(rename = "b")]
    pub bids: Vec<Vec<String>>,
    /// Timestamp
    #[serde(rename = "t")]
    pub timestamp: Option<i64>,
}

/// Parse AZverse WebSocket depth message into PriceData
pub fn parse_azverse_message(msg: &str) -> Result<PriceData, PriceError> {
    let parsed: AZverseDepthMessage =
        serde_json::from_str(msg).map_err(|e| PriceError::ParseError(e.to_string()))?;

    let data = parsed
        .data
        .ok_or_else(|| PriceError::ParseError("Missing data field".to_string()))?;

    // Convert symbol from eth_usdt to ETH_USDT format
    let symbol = data.symbol.to_uppercase();

    // Get best bid (highest buy price) - first non-zero quantity bid
    let bid: f64 = data.bids.iter()
        .find(|b| b.len() >= 2 && b[1] != "0")
        .and_then(|b| b[0].parse().ok())
        .ok_or_else(|| PriceError::ParseError("No valid bid found".to_string()))?;

    // Get best ask (lowest sell price) - first non-zero quantity ask
    let ask: f64 = data.asks.iter()
        .find(|a| a.len() >= 2 && a[1] != "0")
        .and_then(|a| a[0].parse().ok())
        .ok_or_else(|| PriceError::ParseError("No valid ask found".to_string()))?;

    // Use mid price as last price
    let last = (bid + ask) / 2.0;

    let timestamp = data.timestamp
        .or(parsed.ts)
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_else(Utc::now);

    Ok(PriceData::new("AZverse", symbol, bid, ask, last, timestamp))
}

/// Binance Futures WebSocket message format (combined stream)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinanceStreamMessage {
    pub stream: String,
    pub data: BinanceBookTicker,
}

/// Binance bookTicker data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinanceBookTicker {
    #[serde(rename = "s")]
    pub symbol: String,
    #[serde(rename = "b")]
    pub bid_price: String,
    #[serde(rename = "B")]
    pub bid_qty: String,
    #[serde(rename = "a")]
    pub ask_price: String,
    #[serde(rename = "A")]
    pub ask_qty: String,
    #[serde(rename = "T")]
    pub transaction_time: Option<i64>,
    #[serde(rename = "E")]
    pub event_time: Option<i64>,
}

/// Parse Binance Futures WebSocket message into PriceData
pub fn parse_binance_message(msg: &str) -> Result<PriceData, PriceError> {
    let parsed: BinanceStreamMessage =
        serde_json::from_str(msg).map_err(|e| PriceError::ParseError(e.to_string()))?;

    let data = &parsed.data;
    
    // Convert symbol from BTCUSDT to BTC_USDT format
    let symbol = convert_binance_symbol(&data.symbol);

    let bid: f64 = data.bid_price.parse()
        .map_err(|e| PriceError::ParseError(format!("Invalid bid: {}", e)))?;

    let ask: f64 = data.ask_price.parse()
        .map_err(|e| PriceError::ParseError(format!("Invalid ask: {}", e)))?;

    // Use mid price as last price (bookTicker doesn't have last trade price)
    let last = (bid + ask) / 2.0;

    let timestamp = data.transaction_time
        .or(data.event_time)
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_else(Utc::now);

    Ok(PriceData::new("BinanceFutures", symbol, bid, ask, last, timestamp))
}

/// Convert Binance symbol format (BTCUSDT) to standard format (BTC_USDT)
fn convert_binance_symbol(symbol: &str) -> String {
    // Common quote currencies
    let quotes = ["USDT", "BUSD", "USDC", "USD"];
    
    for quote in quotes {
        if symbol.ends_with(quote) {
            let base = &symbol[..symbol.len() - quote.len()];
            return format!("{}_{}", base, quote);
        }
    }
    
    symbol.to_string()
}

/// Parse Paradex WebSocket message into PriceData
pub fn parse_paradex_ws_message(msg: &str) -> Result<PriceData, PriceError> {
    use crate::exchange::paradex::{parse_paradex_message, ParadexMessage, order_book_to_price_data, bbo_to_price_data, trade_to_price_data};
    
    let parsed = parse_paradex_message(msg)
        .map_err(|e| PriceError::ParseError(e))?;
    
    match parsed {
        ParadexMessage::OrderBook(data) => {
            order_book_to_price_data(&data)
                .ok_or_else(|| PriceError::ParseError("Missing best bid/ask in order book".to_string()))
        }
        ParadexMessage::BBO(data) => {
            bbo_to_price_data(&data)
                .ok_or_else(|| PriceError::ParseError("Failed to parse BBO data".to_string()))
        }
        ParadexMessage::Trade(data) => {
            trade_to_price_data(&data)
                .ok_or_else(|| PriceError::ParseError("Failed to parse trade data".to_string()))
        }
        ParadexMessage::SubscriptionConfirm { channel, .. } => {
            Err(PriceError::ParseError(format!("Subscription confirm for {}, not price data", channel)))
        }
        ParadexMessage::Unknown(_) => {
            Err(PriceError::ParseError("Unknown Paradex message type".to_string()))
        }
    }
}

/// Price monitor for tracking prices across multiple exchanges
pub struct PriceMonitor {
    prices: Arc<RwLock<HashMap<String, PriceData>>>,
    timestamps: Arc<RwLock<ExchangeTimestamps>>,
    connections: Arc<RwLock<HashMap<String, WebSocketConnection>>>,
    stale_config: StaleConfig,
    backoff_config: BackoffConfig,
}

impl PriceMonitor {
    /// Create a new PriceMonitor
    pub fn new() -> Self {
        Self {
            prices: Arc::new(RwLock::new(HashMap::new())),
            timestamps: Arc::new(RwLock::new(ExchangeTimestamps::new())),
            connections: Arc::new(RwLock::new(HashMap::new())),
            stale_config: StaleConfig::default(),
            backoff_config: BackoffConfig::default(),
        }
    }

    /// Create a new PriceMonitor with custom configuration
    pub fn with_config(stale_config: StaleConfig, backoff_config: BackoffConfig) -> Self {
        Self {
            prices: Arc::new(RwLock::new(HashMap::new())),
            timestamps: Arc::new(RwLock::new(ExchangeTimestamps::new())),
            connections: Arc::new(RwLock::new(HashMap::new())),
            stale_config,
            backoff_config,
        }
    }

    /// Get the current price for an exchange and symbol
    pub async fn get_price(&self, exchange: &str, symbol: &str) -> Option<PriceData> {
        let prices = self.prices.read().await;
        let key = format!("{}:{}", exchange, symbol);
        prices.get(&key).cloned()
    }

    /// Get all prices for a symbol across all exchanges
    pub async fn get_all_prices(&self, symbol: &str) -> Vec<PriceData> {
        let prices = self.prices.read().await;
        prices
            .values()
            .filter(|p| p.symbol == symbol)
            .cloned()
            .collect()
    }

    /// Check if an exchange's data is stale
    pub async fn is_stale(&self, exchange: &str) -> bool {
        let timestamps = self.timestamps.read().await;
        timestamps.is_stale(exchange, &self.stale_config)
    }

    /// Update price data for an exchange
    pub async fn update_price(&self, price: PriceData) {
        let key = format!("{}:{}", price.exchange, price.symbol);
        
        // Update timestamps
        {
            let mut timestamps = self.timestamps.write().await;
            timestamps.update(&price.exchange, price.timestamp);
        }
        
        // Update prices
        {
            let mut prices = self.prices.write().await;
            prices.insert(key, price);
        }
    }

    /// Add a new exchange connection
    pub async fn add_exchange(&self, config: ExchangeConfig) -> Result<(), PriceError> {
        let connection = WebSocketConnection::new(&config, self.backoff_config.clone());
        let mut connections = self.connections.write().await;
        connections.insert(config.name.clone(), connection);
        Ok(())
    }

    /// Get the number of configured exchanges
    pub async fn exchange_count(&self) -> usize {
        let connections = self.connections.read().await;
        connections.len()
    }

    /// Get connection state for an exchange
    pub async fn get_connection_state(&self, exchange: &str) -> Option<ConnectionState> {
        let connections = self.connections.read().await;
        connections.get(exchange).map(|c| c.state)
    }

    /// Start monitoring prices from all configured exchanges
    pub async fn start(&self, price_tx: mpsc::Sender<PriceData>) -> Result<(), PriceError> {
        let connections = self.connections.read().await;
        
        for (name, conn) in connections.iter() {
            let ws_url = conn.ws_url.clone();
            let exchange_name = name.clone();
            let exchange_type = conn.exchange_type;
            let backoff = conn.backoff_config.clone();
            let timeout_secs = conn.connection_timeout_secs;
            let tx = price_tx.clone();
            let prices = self.prices.clone();
            let timestamps = self.timestamps.clone();
            let connections_ref = self.connections.clone();

            tokio::spawn(async move {
                run_exchange_connection(
                    exchange_name,
                    exchange_type,
                    ws_url,
                    backoff,
                    timeout_secs,
                    tx,
                    prices,
                    timestamps,
                    connections_ref,
                )
                .await;
            });
        }

        Ok(())
    }
}

impl Default for PriceMonitor {
    fn default() -> Self {
        Self::new()
    }
}

/// Run a WebSocket connection with automatic reconnection
async fn run_exchange_connection(
    exchange_name: String,
    exchange_type: ExchangeType,
    ws_url: String,
    backoff: BackoffConfig,
    timeout_secs: u64,
    tx: mpsc::Sender<PriceData>,
    prices: Arc<RwLock<HashMap<String, PriceData>>>,
    timestamps: Arc<RwLock<ExchangeTimestamps>>,
    connections: Arc<RwLock<HashMap<String, WebSocketConnection>>>,
) {
    let mut attempt: u32 = 0;

    loop {
        // Update connection state
        {
            let mut conns = connections.write().await;
            if let Some(conn) = conns.get_mut(&exchange_name) {
                conn.state = if attempt == 0 {
                    ConnectionState::Connecting
                } else {
                    ConnectionState::Reconnecting { attempt }
                };
            }
        }

        tracing::info!("🔌 {} connecting to WebSocket (attempt {})...", exchange_name, attempt + 1);

        // Attempt connection with timeout
        let connect_result = timeout(
            Duration::from_secs(timeout_secs),
            connect_async(&ws_url),
        )
        .await;

        match connect_result {
            Ok(Ok((ws_stream, _))) => {
                // Connection successful
                tracing::info!("✅ {} WebSocket connected successfully", exchange_name);
                attempt = 0;
                
                {
                    let mut conns = connections.write().await;
                    if let Some(conn) = conns.get_mut(&exchange_name) {
                        conn.state = ConnectionState::Connected;
                        conn.update_last_message_time();
                    }
                }

                let (mut write, mut read) = ws_stream.split();

                // Send subscription message for AZverse
                if exchange_type == ExchangeType::AZverse {
                    // Subscribe to BTC and ETH depth updates
                    let subscribe_msg = r#"{"method":"subscribe","params":["depth_update@btc_usdt","depth_update@eth_usdt"]}"#;
                    if let Err(e) = write.send(Message::Text(subscribe_msg.to_string())).await {
                        tracing::error!("{} failed to send subscribe message: {}", exchange_name, e);
                    } else {
                        tracing::info!("{} subscribed to btc_usdt and eth_usdt depth", exchange_name);
                    }
                }
                
                // Send subscription message for Paradex
                if exchange_type == ExchangeType::Paradex {
                    use crate::exchange::paradex::ParadexSubscribeRequest;
                    
                    // Subscribe to BTC and ETH order books
                    let markets = ["BTC-USD-PERP", "ETH-USD-PERP"];
                    for (i, market) in markets.iter().enumerate() {
                        let req = ParadexSubscribeRequest::order_book(i as u64, market);
                        if let Ok(msg) = serde_json::to_string(&req) {
                            if let Err(e) = write.send(Message::Text(msg)).await {
                                tracing::error!("{} failed to subscribe to {}: {}", exchange_name, market, e);
                            } else {
                                tracing::info!("{} subscribed to {} order book", exchange_name, market);
                            }
                        }
                    }
                }

                // Handle incoming messages
                while let Some(msg_result) = read.next().await {
                    match msg_result {
                        Ok(Message::Text(text)) => {
                            tracing::trace!("{} received: {}", exchange_name, &text[..text.len().min(100)]);
                            // Update last message time
                            {
                                let mut conns = connections.write().await;
                                if let Some(conn) = conns.get_mut(&exchange_name) {
                                    conn.update_last_message_time();
                                }
                            }

                            // Parse message based on exchange type
                            let price_result = match exchange_type {
                                ExchangeType::AZverse => parse_azverse_message(&text),
                                ExchangeType::BinanceFutures => parse_binance_message(&text),
                                ExchangeType::Paradex => parse_paradex_ws_message(&text),
                                _ => {
                                    // Generic parsing for other exchanges (to be implemented)
                                    tracing::debug!("{} received message (parser not implemented)", exchange_name);
                                    continue;
                                }
                            };

                            match price_result {
                                Ok(price) => {
                                    // Update internal state
                                    let key = format!("{}:{}", price.exchange, price.symbol);
                                    {
                                        let mut ts = timestamps.write().await;
                                        ts.update(&price.exchange, price.timestamp);
                                    }
                                    {
                                        let mut p = prices.write().await;
                                        p.insert(key, price.clone());
                                    }

                                    // Send to channel
                                    let _ = tx.send(price).await;
                                }
                                Err(e) => {
                                    tracing::debug!("{} parse error: {} | msg: {}", exchange_name, e, &text[..text.len().min(200)]);
                                }
                            }
                        }
                        Ok(Message::Ping(data)) => {
                            let _ = write.send(Message::Pong(data)).await;
                        }
                        Ok(Message::Close(_)) => {
                            break;
                        }
                        Err(_) => {
                            break;
                        }
                        _ => {}
                    }
                }

                // Connection closed, will reconnect
                tracing::warn!("⚠️ {} WebSocket connection closed, will reconnect...", exchange_name);
                {
                    let mut conns = connections.write().await;
                    if let Some(conn) = conns.get_mut(&exchange_name) {
                        conn.state = ConnectionState::Disconnected;
                    }
                }
            }
            Ok(Err(e)) => {
                // Connection failed
                tracing::error!("❌ {} WebSocket connection failed: {}", exchange_name, e);
                {
                    let mut conns = connections.write().await;
                    if let Some(conn) = conns.get_mut(&exchange_name) {
                        conn.state = ConnectionState::Disconnected;
                    }
                }
            }
            Err(_) => {
                // Connection timed out
                tracing::error!("❌ {} WebSocket connection timed out after {}s", exchange_name, timeout_secs);
                {
                    let mut conns = connections.write().await;
                    if let Some(conn) = conns.get_mut(&exchange_name) {
                        conn.state = ConnectionState::Disconnected;
                    }
                }
            }
        }

        // Check if we should stop retrying
        if let Some(max) = backoff.max_retries {
            if attempt >= max {
                tracing::error!("❌ {} max retries ({}) reached, giving up", exchange_name, max);
                break;
            }
        }

        // Calculate backoff delay and wait
        let delay = backoff.calculate_delay(attempt);
        tracing::info!("🔄 {} will retry in {:?}...", exchange_name, delay);
        tokio::time::sleep(delay).await;
        attempt = attempt.saturating_add(1);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // ============================================================================
    // Unit Tests
    // ============================================================================

    #[test]
    fn test_backoff_config_default() {
        let config = BackoffConfig::default();
        assert_eq!(config.base_delay_ms, 1000);
        assert_eq!(config.max_delay_ms, 60000);
        assert!(config.max_retries.is_none());
    }

    #[test]
    fn test_backoff_calculation_basic() {
        let config = BackoffConfig {
            base_delay_ms: 1000,
            max_delay_ms: 60000,
            max_retries: None,
        };

        // attempt 0: 1000 * 2^0 = 1000ms
        assert_eq!(config.calculate_delay(0), Duration::from_millis(1000));
        // attempt 1: 1000 * 2^1 = 2000ms
        assert_eq!(config.calculate_delay(1), Duration::from_millis(2000));
        // attempt 2: 1000 * 2^2 = 4000ms
        assert_eq!(config.calculate_delay(2), Duration::from_millis(4000));
        // attempt 3: 1000 * 2^3 = 8000ms
        assert_eq!(config.calculate_delay(3), Duration::from_millis(8000));
    }

    #[test]
    fn test_backoff_calculation_capped() {
        let config = BackoffConfig {
            base_delay_ms: 1000,
            max_delay_ms: 10000,
            max_retries: None,
        };

        // attempt 4: 1000 * 2^4 = 16000ms, capped to 10000ms
        assert_eq!(config.calculate_delay(4), Duration::from_millis(10000));
        // attempt 10: would be huge, capped to 10000ms
        assert_eq!(config.calculate_delay(10), Duration::from_millis(10000));
    }

    #[test]
    fn test_stale_config_default() {
        let config = StaleConfig::default();
        assert_eq!(config.stale_threshold_ms, 2000);
    }

    #[test]
    fn test_stale_detection_fresh() {
        let config = StaleConfig {
            stale_threshold_ms: 2000,
        };
        let now = Utc::now();
        assert!(!config.is_stale(now));
    }

    #[test]
    fn test_stale_detection_old() {
        let config = StaleConfig {
            stale_threshold_ms: 2000,
        };
        let old = Utc::now() - chrono::Duration::seconds(3);
        assert!(config.is_stale(old));
    }

    #[test]
    fn test_stale_duration_fresh() {
        let config = StaleConfig {
            stale_threshold_ms: 2000,
        };
        assert!(!config.is_stale_duration(Duration::from_millis(1000)));
    }

    #[test]
    fn test_stale_duration_old() {
        let config = StaleConfig {
            stale_threshold_ms: 2000,
        };
        assert!(config.is_stale_duration(Duration::from_millis(3000)));
    }

    #[test]
    fn test_exchange_timestamps_update_and_get() {
        let mut timestamps = ExchangeTimestamps::new();
        let now = Utc::now();
        
        timestamps.update("AZverse", now);
        assert_eq!(timestamps.get("AZverse"), Some(now));
        assert_eq!(timestamps.get("GMX"), None);
    }

    #[test]
    fn test_exchange_timestamps_is_stale_no_data() {
        let timestamps = ExchangeTimestamps::new();
        let config = StaleConfig::default();
        
        // No data means stale
        assert!(timestamps.is_stale("AZverse", &config));
    }

    #[test]
    fn test_connection_state() {
        let config = ExchangeConfig {
            name: "AZverse".to_string(),
            exchange_type: ExchangeType::AZverse,
            ws_url: "wss://test.com".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.02,
            taker_fee_percent: 0.05,
            is_on_chain: false,
        };
        
        let conn = WebSocketConnection::new(&config, BackoffConfig::default());
        assert_eq!(conn.state, ConnectionState::Disconnected);
        assert!(!conn.is_connected());
    }

    #[test]
    fn test_parse_azverse_message_valid() {
        // Use the actual depth_update format that AZverse sends
        let msg = r#"{
            "topic": "depth_update@btc_usdt",
            "event": "depth_update",
            "data": {
                "s": "btc_usdt",
                "b": [["50000.50", "1.5"], ["49999.00", "2.0"]],
                "a": [["50001.00", "1.0"], ["50002.00", "0.5"]],
                "t": 1704067200000
            },
            "ts": 1704067200000
        }"#;

        let result = parse_azverse_message(msg);
        assert!(result.is_ok(), "Parse failed: {:?}", result.err());
        
        let price = result.unwrap();
        assert_eq!(price.exchange, "AZverse");
        assert_eq!(price.symbol, "BTC_USDT");
        assert!((price.bid - 50000.50).abs() < 0.01);
        assert!((price.ask - 50001.00).abs() < 0.01);
    }

    #[test]
    fn test_parse_azverse_message_missing_data() {
        let msg = r#"{"type": "ticker", "symbol": "BTC_USDT"}"#;
        let result = parse_azverse_message(msg);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_azverse_message_invalid_json() {
        let msg = "not valid json";
        let result = parse_azverse_message(msg);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_price_monitor_new() {
        let monitor = PriceMonitor::new();
        assert_eq!(monitor.exchange_count().await, 0);
    }

    #[tokio::test]
    async fn test_price_monitor_add_exchange() {
        let monitor = PriceMonitor::new();
        let config = ExchangeConfig {
            name: "AZverse".to_string(),
            exchange_type: ExchangeType::AZverse,
            ws_url: "wss://test.com".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.02,
            taker_fee_percent: 0.05,
            is_on_chain: false,
        };

        monitor.add_exchange(config).await.unwrap();
        assert_eq!(monitor.exchange_count().await, 1);
    }

    #[tokio::test]
    async fn test_price_monitor_update_and_get_price() {
        let monitor = PriceMonitor::new();
        let price = PriceData::new(
            "AZverse",
            "BTC_USDT",
            50000.0,
            50010.0,
            50005.0,
            Utc::now(),
        );

        monitor.update_price(price.clone()).await;
        
        let retrieved = monitor.get_price("AZverse", "BTC_USDT").await;
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().bid, 50000.0);
    }

    #[tokio::test]
    async fn test_price_monitor_get_all_prices() {
        let monitor = PriceMonitor::new();
        
        let price1 = PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now());
        let price2 = PriceData::new("GMX", "BTC_USDT", 50005.0, 50015.0, 50010.0, Utc::now());
        let price3 = PriceData::new("AZverse", "ETH_USDT", 3000.0, 3001.0, 3000.5, Utc::now());

        monitor.update_price(price1).await;
        monitor.update_price(price2).await;
        monitor.update_price(price3).await;

        let btc_prices = monitor.get_all_prices("BTC_USDT").await;
        assert_eq!(btc_prices.len(), 2);
    }

    #[tokio::test]
    async fn test_price_monitor_is_stale_no_data() {
        let monitor = PriceMonitor::new();
        assert!(monitor.is_stale("AZverse").await);
    }

    #[tokio::test]
    async fn test_price_monitor_is_stale_fresh_data() {
        let monitor = PriceMonitor::new();
        let price = PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now());
        monitor.update_price(price).await;
        
        assert!(!monitor.is_stale("AZverse").await);
    }

    #[tokio::test]
    async fn test_price_monitor_supports_10_plus_exchanges() {
        // Requirement 1.7: Support at least 10 concurrent exchange connections
        let monitor = PriceMonitor::new();
        
        let exchange_types = [
            ExchangeType::AZverse,
            ExchangeType::GMX,
            ExchangeType::Vertex,
            ExchangeType::BinanceFutures,
            ExchangeType::OKX,
            ExchangeType::Bybit,
            ExchangeType::Hyperliquid,
            ExchangeType::Paradex,
        ];
        
        // Add 12 exchanges to verify 10+ support
        for i in 0..12 {
            let config = ExchangeConfig {
                name: format!("Exchange_{}", i),
                exchange_type: exchange_types[i % exchange_types.len()],
                ws_url: format!("wss://exchange{}.test.com", i),
                api_url: None,
                api_key: None,
                api_secret: None,
                contract_address: None,
                enabled: true,
                maker_fee_percent: 0.02,
                taker_fee_percent: 0.05,
                is_on_chain: false,
            };
            monitor.add_exchange(config).await.unwrap();
        }
        
        assert_eq!(monitor.exchange_count().await, 12);
        
        // Verify we can get connection state for all exchanges
        for i in 0..12 {
            let state = monitor.get_connection_state(&format!("Exchange_{}", i)).await;
            assert!(state.is_some(), "Exchange_{} should have connection state", i);
        }
    }

    #[tokio::test]
    async fn test_price_monitor_dynamic_exchange_addition() {
        // Requirement 1.6: Dynamic exchange addition without restart
        let monitor = PriceMonitor::new();
        
        // Start with one exchange
        let config1 = ExchangeConfig {
            name: "AZverse".to_string(),
            exchange_type: ExchangeType::AZverse,
            ws_url: "wss://azverse.test.com".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.02,
            taker_fee_percent: 0.05,
            is_on_chain: false,
        };
        monitor.add_exchange(config1).await.unwrap();
        assert_eq!(monitor.exchange_count().await, 1);
        
        // Dynamically add another exchange
        let config2 = ExchangeConfig {
            name: "GMX".to_string(),
            exchange_type: ExchangeType::GMX,
            ws_url: "wss://gmx.test.com".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.05,
            taker_fee_percent: 0.1,
            is_on_chain: true,
        };
        monitor.add_exchange(config2).await.unwrap();
        assert_eq!(monitor.exchange_count().await, 2);
        
        // Verify both exchanges are tracked
        assert!(monitor.get_connection_state("AZverse").await.is_some());
        assert!(monitor.get_connection_state("GMX").await.is_some());
    }

    // ============================================================================
    // Property-Based Tests
    // ============================================================================

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        // **Feature: perp-arbitrage-bot, Property 3: Exponential Backoff Calculation**
        // **Validates: Requirements 1.3**
        //
        // For any retry attempt number n (n >= 0), the backoff duration SHALL equal
        // base_delay * 2^n, capped at max_delay.

        /// Property 3a: Backoff follows exponential formula before cap
        #[test]
        fn prop_backoff_exponential_formula(
            base_delay_ms in 100u64..10000,
            max_delay_ms in 10000u64..120000,
            attempt in 0u32..10,
        ) {
            prop_assume!(max_delay_ms > base_delay_ms);
            
            let config = BackoffConfig {
                base_delay_ms,
                max_delay_ms,
                max_retries: None,
            };

            let delay = config.calculate_delay(attempt);
            let expected_uncapped = base_delay_ms.saturating_mul(2u64.saturating_pow(attempt));
            let expected = expected_uncapped.min(max_delay_ms);

            prop_assert_eq!(
                delay.as_millis() as u64,
                expected,
                "Backoff for attempt {} with base={}, max={} should be {}",
                attempt, base_delay_ms, max_delay_ms, expected
            );
        }

        /// Property 3b: Backoff is always capped at max_delay
        #[test]
        fn prop_backoff_never_exceeds_max(
            base_delay_ms in 1u64..10000,
            max_delay_ms in 1u64..120000,
            attempt in 0u32..100,
        ) {
            let config = BackoffConfig {
                base_delay_ms,
                max_delay_ms,
                max_retries: None,
            };

            let delay = config.calculate_delay(attempt);
            prop_assert!(
                delay.as_millis() as u64 <= max_delay_ms,
                "Backoff {} should not exceed max {}",
                delay.as_millis(),
                max_delay_ms
            );
        }

        /// Property 3c: Backoff is monotonically non-decreasing until cap
        #[test]
        fn prop_backoff_monotonic(
            base_delay_ms in 100u64..10000,
            max_delay_ms in 10000u64..120000,
        ) {
            prop_assume!(max_delay_ms > base_delay_ms);
            
            let config = BackoffConfig {
                base_delay_ms,
                max_delay_ms,
                max_retries: None,
            };

            let mut prev_delay = Duration::ZERO;
            for attempt in 0..20 {
                let delay = config.calculate_delay(attempt);
                prop_assert!(
                    delay >= prev_delay,
                    "Backoff should be monotonically non-decreasing: {} < {}",
                    delay.as_millis(),
                    prev_delay.as_millis()
                );
                prev_delay = delay;
            }
        }

        /// Property 3d: First attempt uses base delay
        #[test]
        fn prop_backoff_first_attempt_is_base(
            base_delay_ms in 1u64..100000,
            max_delay_ms in 1u64..1000000,
        ) {
            prop_assume!(max_delay_ms >= base_delay_ms);
            
            let config = BackoffConfig {
                base_delay_ms,
                max_delay_ms,
                max_retries: None,
            };

            let delay = config.calculate_delay(0);
            let expected = base_delay_ms.min(max_delay_ms);
            prop_assert_eq!(
                delay.as_millis() as u64,
                expected,
                "First attempt should use base delay (or max if base > max)"
            );
        }

        // **Feature: perp-arbitrage-bot, Property 1: Price Data Parsing Consistency**
        // **Validates: Requirements 1.2**
        //
        // For any valid price message from any exchange, parsing the message SHALL
        // produce a PriceData struct with all fields correctly populated, and the
        // timestamp SHALL be preserved exactly.

        /// Property 1a: Valid AZverse messages parse correctly with preserved values
        #[test]
        fn prop_azverse_parsing_preserves_values(
            symbol in "[a-z]{3,5}_usdt",
            bid in 0.01f64..1000000.0,
            ask in 0.01f64..1000000.0,
            timestamp_ms in 1000000000000i64..2000000000000i64,
        ) {
            // Use the actual depth_update format
            let msg = format!(
                r#"{{"topic":"depth_update@{}","event":"depth_update","data":{{"s":"{}","b":[["{}","1.0"]],"a":[["{}","1.0"]],"t":{}}},"ts":{}}}"#,
                symbol, symbol, bid, ask, timestamp_ms, timestamp_ms
            );

            let result = parse_azverse_message(&msg);
            prop_assert!(result.is_ok(), "Valid message should parse successfully");

            let price = result.unwrap();
            prop_assert_eq!(price.exchange, "AZverse");
            prop_assert_eq!(price.symbol, symbol.to_uppercase());
            
            // Check values are preserved (within floating point tolerance)
            prop_assert!((price.bid - bid).abs() < 0.0001, "Bid should be preserved");
            prop_assert!((price.ask - ask).abs() < 0.0001, "Ask should be preserved");
            
            // Check timestamp is preserved
            let expected_ts = DateTime::from_timestamp_millis(timestamp_ms).unwrap();
            prop_assert_eq!(price.timestamp, expected_ts, "Timestamp should be preserved exactly");
        }

        /// Property 1b: Parsing produces consistent results for same input
        #[test]
        fn prop_azverse_parsing_deterministic(
            symbol in "[a-z]{3,5}_usdt",
            bid in 0.01f64..1000000.0,
            ask in 0.01f64..1000000.0,
            timestamp_ms in 1000000000000i64..2000000000000i64,
        ) {
            // Use the actual depth_update format
            let msg = format!(
                r#"{{"topic":"depth_update@{}","event":"depth_update","data":{{"s":"{}","b":[["{}","1.0"]],"a":[["{}","1.0"]],"t":{}}},"ts":{}}}"#,
                symbol, symbol, bid, ask, timestamp_ms, timestamp_ms
            );

            let result1 = parse_azverse_message(&msg);
            let result2 = parse_azverse_message(&msg);

            prop_assert!(result1.is_ok() && result2.is_ok());
            
            let price1 = result1.unwrap();
            let price2 = result2.unwrap();
            
            prop_assert_eq!(price1.exchange, price2.exchange);
            prop_assert_eq!(price1.symbol, price2.symbol);
            prop_assert_eq!(price1.bid, price2.bid);
            prop_assert_eq!(price1.ask, price2.ask);
            prop_assert_eq!(price1.last, price2.last);
            prop_assert_eq!(price1.timestamp, price2.timestamp);
        }

        // **Feature: perp-arbitrage-bot, Property 2: Stale Price Detection**
        // **Validates: Requirements 1.5**
        //
        // For any PriceData with a timestamp, the is_stale function SHALL return
        // true if and only if the timestamp is older than the configured stale
        // threshold (2 seconds).

        /// Property 2a: Fresh data (within threshold) is not stale
        #[test]
        fn prop_fresh_data_not_stale(
            threshold_ms in 1000u64..10000,
            age_ratio in 0.0f64..0.99, // age as ratio of threshold
        ) {
            let config = StaleConfig {
                stale_threshold_ms: threshold_ms,
            };
            
            let age_ms = (threshold_ms as f64 * age_ratio) as i64;
            let timestamp = Utc::now() - chrono::Duration::milliseconds(age_ms);
            
            prop_assert!(
                !config.is_stale(timestamp),
                "Data {} ms old should not be stale with threshold {} ms",
                age_ms, threshold_ms
            );
        }

        /// Property 2b: Old data (beyond threshold) is stale
        #[test]
        fn prop_old_data_is_stale(
            threshold_ms in 1000u64..10000,
            excess_ms in 100i64..10000,
        ) {
            let config = StaleConfig {
                stale_threshold_ms: threshold_ms,
            };
            
            let age_ms = threshold_ms as i64 + excess_ms;
            let timestamp = Utc::now() - chrono::Duration::milliseconds(age_ms);
            
            prop_assert!(
                config.is_stale(timestamp),
                "Data {} ms old should be stale with threshold {} ms",
                age_ms, threshold_ms
            );
        }

        /// Property 2c: Stale detection is consistent with duration-based check
        #[test]
        fn prop_stale_duration_consistent(
            threshold_ms in 1000u64..10000,
            duration_ms in 0u64..20000,
        ) {
            let config = StaleConfig {
                stale_threshold_ms: threshold_ms,
            };
            
            let duration = Duration::from_millis(duration_ms);
            let is_stale = config.is_stale_duration(duration);
            
            // Should be stale if duration > threshold
            let expected_stale = duration_ms > threshold_ms;
            prop_assert_eq!(
                is_stale, expected_stale,
                "Duration {} ms with threshold {} ms: expected stale={}, got={}",
                duration_ms, threshold_ms, expected_stale, is_stale
            );
        }

        /// Property 2d: Default threshold is 2 seconds as per requirements
        #[test]
        fn prop_default_threshold_is_2_seconds(_dummy in 0..1i32) {
            let config = StaleConfig::default();
            prop_assert_eq!(config.stale_threshold_ms, 2000, "Default threshold should be 2000ms (2 seconds)");
        }
    }
}
