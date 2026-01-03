//! Binance Futures exchange adapter implementation.
//!
//! This module provides the adapter for interacting with Binance Futures
//! using their REST API and WebSocket for market data.
//!
//! REST API: https://fapi.binance.com
//! WebSocket: wss://fstream.binance.com/ws

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use hmac::{Hmac, Mac};
use reqwest::{header, Client};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::trading::executor::{ExchangeAdapter, TradeError};
use crate::types::{OrderSide, OrderStatus, OrderType, Position, PriceData, TradeOrder, TradeResult};

type HmacSha256 = Hmac<Sha256>;

/// Binance Futures API configuration
#[derive(Debug, Clone)]
pub struct BinanceConfig {
    /// REST API base URL
    pub api_url: String,
    /// WebSocket URL
    pub ws_url: String,
    /// API Key
    pub api_key: String,
    /// API Secret
    pub api_secret: String,
}

impl BinanceConfig {
    /// Create a new Binance configuration
    pub fn new(
        api_url: impl Into<String>,
        ws_url: impl Into<String>,
        api_key: impl Into<String>,
        api_secret: impl Into<String>,
    ) -> Self {
        Self {
            api_url: api_url.into(),
            ws_url: ws_url.into(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
        }
    }

    /// Create with default URLs
    pub fn with_keys(api_key: impl Into<String>, api_secret: impl Into<String>) -> Self {
        Self {
            api_url: "https://fapi.binance.com".to_string(),
            ws_url: "wss://fstream.binance.com/ws".to_string(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
        }
    }
}

impl Default for BinanceConfig {
    fn default() -> Self {
        Self {
            api_url: "https://fapi.binance.com".to_string(),
            ws_url: "wss://fstream.binance.com/ws".to_string(),
            api_key: String::new(),
            api_secret: String::new(),
        }
    }
}


// ============================================================================
// Request/Response Types
// ============================================================================

/// Binance order request
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BinanceOrderRequest {
    pub symbol: String,
    pub side: String,
    pub position_side: String,
    #[serde(rename = "type")]
    pub order_type: String,
    pub quantity: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_in_force: Option<String>,
    pub timestamp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recv_window: Option<i64>,
}

impl BinanceOrderRequest {
    /// Create from TradeOrder
    pub fn from_trade_order(order: &TradeOrder) -> Self {
        let (side, position_side) = match order.side {
            OrderSide::Long => ("BUY", "LONG"),
            OrderSide::Short => ("SELL", "SHORT"),
        };

        let (order_type, price, time_in_force) = match order.order_type {
            OrderType::Market => ("MARKET", None, None),
            OrderType::Limit { price } => ("LIMIT", Some(price), Some("GTC".to_string())),
        };

        Self {
            symbol: normalize_symbol(&order.symbol),
            side: side.to_string(),
            position_side: position_side.to_string(),
            order_type: order_type.to_string(),
            quantity: order.size,
            price,
            time_in_force,
            timestamp: Utc::now().timestamp_millis(),
            recv_window: Some(5000),
        }
    }

    /// Convert to query string for signing
    pub fn to_query_string(&self) -> String {
        let mut params = vec![
            format!("symbol={}", self.symbol),
            format!("side={}", self.side),
            format!("positionSide={}", self.position_side),
            format!("type={}", self.order_type),
            format!("quantity={}", self.quantity),
            format!("timestamp={}", self.timestamp),
        ];

        if let Some(price) = self.price {
            params.push(format!("price={}", price));
        }
        if let Some(ref tif) = self.time_in_force {
            params.push(format!("timeInForce={}", tif));
        }
        if let Some(recv_window) = self.recv_window {
            params.push(format!("recvWindow={}", recv_window));
        }

        params.join("&")
    }
}

/// Binance API response wrapper
#[derive(Debug, Clone, Deserialize)]
pub struct BinanceResponse<T> {
    #[serde(flatten)]
    pub data: Option<T>,
    pub code: Option<i32>,
    pub msg: Option<String>,
}

/// Binance order response
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinanceOrderResponse {
    pub order_id: Option<i64>,
    pub client_order_id: Option<String>,
    pub symbol: Option<String>,
    pub status: Option<String>,
    pub executed_qty: Option<String>,
    pub avg_price: Option<String>,
    pub cum_quote: Option<String>,
    pub orig_qty: Option<String>,
    pub price: Option<String>,
    pub side: Option<String>,
    pub position_side: Option<String>,
    #[serde(rename = "type")]
    pub order_type: Option<String>,
}

/// Binance position info
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinancePosition {
    pub symbol: String,
    pub position_side: String,
    pub position_amt: String,
    pub entry_price: String,
    pub mark_price: String,
    pub unrealized_profit: String,
    pub leverage: String,
    pub margin_type: String,
}

/// Binance account balance
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinanceBalance {
    pub asset: String,
    pub wallet_balance: String,
    pub available_balance: String,
    pub cross_wallet_balance: String,
}

/// Binance account info
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinanceAccountInfo {
    pub total_wallet_balance: String,
    pub available_balance: String,
    pub positions: Vec<BinancePosition>,
    pub assets: Vec<BinanceBalance>,
}


// ============================================================================
// WebSocket Types
// ============================================================================

/// Binance WebSocket subscription message
#[derive(Debug, Clone, Serialize)]
pub struct BinanceSubscribeRequest {
    pub method: String,
    pub params: Vec<String>,
    pub id: u64,
}

impl BinanceSubscribeRequest {
    /// Subscribe to book ticker stream
    pub fn book_ticker(id: u64, symbols: &[&str]) -> Self {
        let params: Vec<String> = symbols
            .iter()
            .map(|s| format!("{}@bookTicker", s.to_lowercase()))
            .collect();
        Self {
            method: "SUBSCRIBE".to_string(),
            params,
            id,
        }
    }

    /// Subscribe to mark price stream
    pub fn mark_price(id: u64, symbols: &[&str]) -> Self {
        let params: Vec<String> = symbols
            .iter()
            .map(|s| format!("{}@markPrice", s.to_lowercase()))
            .collect();
        Self {
            method: "SUBSCRIBE".to_string(),
            params,
            id,
        }
    }

    /// Subscribe to aggregate trade stream
    pub fn agg_trade(id: u64, symbols: &[&str]) -> Self {
        let params: Vec<String> = symbols
            .iter()
            .map(|s| format!("{}@aggTrade", s.to_lowercase()))
            .collect();
        Self {
            method: "SUBSCRIBE".to_string(),
            params,
            id,
        }
    }
}

/// Binance book ticker data
#[derive(Debug, Clone, Deserialize)]
pub struct BinanceBookTicker {
    #[serde(rename = "e")]
    pub event_type: Option<String>,
    #[serde(rename = "E")]
    pub event_time: Option<i64>,
    #[serde(rename = "s")]
    pub symbol: String,
    #[serde(rename = "b")]
    pub best_bid_price: String,
    #[serde(rename = "B")]
    pub best_bid_qty: String,
    #[serde(rename = "a")]
    pub best_ask_price: String,
    #[serde(rename = "A")]
    pub best_ask_qty: String,
    #[serde(rename = "T")]
    pub transaction_time: Option<i64>,
}

/// Binance mark price data
#[derive(Debug, Clone, Deserialize)]
pub struct BinanceMarkPrice {
    #[serde(rename = "e")]
    pub event_type: String,
    #[serde(rename = "E")]
    pub event_time: i64,
    #[serde(rename = "s")]
    pub symbol: String,
    #[serde(rename = "p")]
    pub mark_price: String,
    #[serde(rename = "i")]
    pub index_price: String,
    #[serde(rename = "r")]
    pub funding_rate: String,
    #[serde(rename = "T")]
    pub next_funding_time: i64,
}

/// Binance aggregate trade data
#[derive(Debug, Clone, Deserialize)]
pub struct BinanceAggTrade {
    #[serde(rename = "e")]
    pub event_type: String,
    #[serde(rename = "E")]
    pub event_time: i64,
    #[serde(rename = "s")]
    pub symbol: String,
    #[serde(rename = "a")]
    pub agg_trade_id: i64,
    #[serde(rename = "p")]
    pub price: String,
    #[serde(rename = "q")]
    pub quantity: String,
    #[serde(rename = "f")]
    pub first_trade_id: i64,
    #[serde(rename = "l")]
    pub last_trade_id: i64,
    #[serde(rename = "T")]
    pub trade_time: i64,
    #[serde(rename = "m")]
    pub is_buyer_maker: bool,
}

/// Parsed Binance WebSocket message
#[derive(Debug, Clone)]
pub enum BinanceMessage {
    BookTicker(BinanceBookTicker),
    MarkPrice(BinanceMarkPrice),
    AggTrade(BinanceAggTrade),
    SubscriptionResult { id: u64, result: Option<serde_json::Value> },
    Unknown(String),
}

/// Parse a Binance WebSocket message
pub fn parse_binance_message(msg: &str) -> Result<BinanceMessage, String> {
    // Try to parse as subscription result first
    if let Ok(result) = serde_json::from_str::<serde_json::Value>(msg) {
        if result.get("id").is_some() {
            let id = result["id"].as_u64().unwrap_or(0);
            return Ok(BinanceMessage::SubscriptionResult {
                id,
                result: result.get("result").cloned(),
            });
        }

        // Check event type
        if let Some(event_type) = result.get("e").and_then(|e| e.as_str()) {
            match event_type {
                "bookTicker" => {
                    let data: BinanceBookTicker = serde_json::from_str(msg)
                        .map_err(|e| format!("Failed to parse book ticker: {}", e))?;
                    return Ok(BinanceMessage::BookTicker(data));
                }
                "markPriceUpdate" => {
                    let data: BinanceMarkPrice = serde_json::from_str(msg)
                        .map_err(|e| format!("Failed to parse mark price: {}", e))?;
                    return Ok(BinanceMessage::MarkPrice(data));
                }
                "aggTrade" => {
                    let data: BinanceAggTrade = serde_json::from_str(msg)
                        .map_err(|e| format!("Failed to parse agg trade: {}", e))?;
                    return Ok(BinanceMessage::AggTrade(data));
                }
                _ => {}
            }
        }

        // Try book ticker without event type (stream format)
        if result.get("b").is_some() && result.get("a").is_some() && result.get("s").is_some() {
            let data: BinanceBookTicker = serde_json::from_str(msg)
                .map_err(|e| format!("Failed to parse book ticker: {}", e))?;
            return Ok(BinanceMessage::BookTicker(data));
        }
    }

    Ok(BinanceMessage::Unknown(msg.to_string()))
}


// ============================================================================
// Price Data Conversion
// ============================================================================

/// Convert Binance book ticker to PriceData
pub fn book_ticker_to_price_data(data: &BinanceBookTicker) -> Option<PriceData> {
    let bid: f64 = data.best_bid_price.parse().ok()?;
    let ask: f64 = data.best_ask_price.parse().ok()?;
    let last = (bid + ask) / 2.0;

    let timestamp = data
        .event_time
        .or(data.transaction_time)
        .and_then(|t| Utc.timestamp_millis_opt(t).single())
        .unwrap_or_else(Utc::now);

    // Convert symbol format: BTCUSDT -> BTC_USDT
    let symbol = convert_symbol_to_internal(&data.symbol);

    Some(PriceData::new(
        "BinanceFutures",
        symbol,
        bid,
        ask,
        last,
        timestamp,
    ))
}

/// Convert Binance mark price to PriceData
pub fn mark_price_to_price_data(data: &BinanceMarkPrice) -> Option<PriceData> {
    let price: f64 = data.mark_price.parse().ok()?;

    let timestamp = Utc
        .timestamp_millis_opt(data.event_time)
        .single()
        .unwrap_or_else(Utc::now);

    let symbol = convert_symbol_to_internal(&data.symbol);

    Some(PriceData::new(
        "BinanceFutures",
        symbol,
        price,
        price,
        price,
        timestamp,
    ))
}

/// Convert Binance agg trade to PriceData
pub fn agg_trade_to_price_data(data: &BinanceAggTrade) -> Option<PriceData> {
    let price: f64 = data.price.parse().ok()?;

    let timestamp = Utc
        .timestamp_millis_opt(data.trade_time)
        .single()
        .unwrap_or_else(Utc::now);

    let symbol = convert_symbol_to_internal(&data.symbol);

    Some(PriceData::new(
        "BinanceFutures",
        symbol,
        price,
        price,
        price,
        timestamp,
    ))
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Normalize symbol for Binance API (BTC_USDT -> BTCUSDT, BTC/USDT -> BTCUSDT)
fn normalize_symbol(symbol: &str) -> String {
    symbol
        .to_uppercase()
        .replace('_', "")
        .replace('/', "")
}

/// Convert Binance symbol to internal format (BTCUSDT -> BTC_USDT)
fn convert_symbol_to_internal(symbol: &str) -> String {
    let symbol = symbol.to_uppercase();
    
    // Common quote currencies
    let quotes = ["USDT", "BUSD", "USD", "USDC"];
    
    for quote in quotes {
        if symbol.ends_with(quote) {
            let base = &symbol[..symbol.len() - quote.len()];
            return format!("{}_{}", base, quote);
        }
    }
    
    symbol
}

/// Sign a request with HMAC-SHA256
fn sign_request(secret: &str, query_string: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .expect("HMAC can take key of any size");
    mac.update(query_string.as_bytes());
    let result = mac.finalize();
    hex::encode(result.into_bytes())
}


// ============================================================================
// Binance Adapter Implementation
// ============================================================================

/// Binance Futures exchange adapter
pub struct BinanceAdapter {
    config: BinanceConfig,
    client: Client,
}

impl BinanceAdapter {
    /// Create a new Binance adapter
    pub fn new(config: BinanceConfig) -> Result<Self, TradeError> {
        let client = Client::builder()
            .build()
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        Ok(Self { config, client })
    }

    /// Build headers with API key
    fn build_headers(&self) -> Result<header::HeaderMap, TradeError> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "X-MBX-APIKEY",
            header::HeaderValue::from_str(&self.config.api_key)
                .map_err(|e| TradeError::AuthError(e.to_string()))?,
        );
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        Ok(headers)
    }

    /// Create a new order
    async fn create_order(&self, request: &BinanceOrderRequest) -> Result<TradeResult, TradeError> {
        let query_string = request.to_query_string();
        let signature = sign_request(&self.config.api_secret, &query_string);
        let signed_query = format!("{}&signature={}", query_string, signature);

        let url = format!("{}/fapi/v1/order?{}", self.config.api_url, signed_query);
        let headers = self.build_headers()?;

        let response = self
            .client
            .post(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !status.is_success() {
            // Try to parse error message
            if let Ok(error) = serde_json::from_str::<serde_json::Value>(&body) {
                let msg = error["msg"].as_str().unwrap_or("Unknown error");
                let code = error["code"].as_i64().unwrap_or(-1);
                return Err(TradeError::OrderFailed(format!(
                    "Binance error {}: {}",
                    code, msg
                )));
            }
            return Err(TradeError::OrderFailed(format!("HTTP error: {}", status)));
        }

        let order_response: BinanceOrderResponse = serde_json::from_str(&body)
            .map_err(|e| TradeError::NetworkError(format!("Failed to parse response: {}", e)))?;

        let order_status = match order_response.status.as_deref() {
            Some("FILLED") => OrderStatus::Filled,
            Some("PARTIALLY_FILLED") => OrderStatus::PartiallyFilled,
            Some("CANCELED") | Some("CANCELLED") => OrderStatus::Cancelled,
            Some("NEW") | Some("PENDING_NEW") => OrderStatus::Pending,
            Some("REJECTED") => OrderStatus::Failed {
                reason: "Order rejected".to_string(),
            },
            _ => OrderStatus::Pending,
        };

        let filled_price = order_response
            .avg_price
            .as_ref()
            .and_then(|p| p.parse().ok())
            .filter(|&p: &f64| p > 0.0);

        let filled_size = order_response
            .executed_qty
            .as_ref()
            .and_then(|q| q.parse().ok());

        Ok(TradeResult {
            order_id: order_response
                .order_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            exchange: "BinanceFutures".to_string(),
            status: order_status,
            filled_price,
            filled_size,
            fees: 0.0, // Fees are calculated separately
            tx_hash: None,
        })
    }

    /// Close a position by symbol
    async fn close_position_by_symbol(
        &self,
        symbol: &str,
        position_side: &str,
    ) -> Result<TradeResult, TradeError> {
        // First get the position to know the size
        let positions = self.get_positions().await?;
        let position = positions
            .into_iter()
            .find(|p| {
                p.symbol == normalize_symbol(symbol)
                    && p.position_side == position_side
                    && p.position_amt.parse::<f64>().unwrap_or(0.0).abs() > 0.0
            });

        let position = match position {
            Some(p) => p,
            None => {
                return Ok(TradeResult {
                    order_id: String::new(),
                    exchange: "BinanceFutures".to_string(),
                    status: OrderStatus::Filled,
                    filled_price: None,
                    filled_size: None,
                    fees: 0.0,
                    tx_hash: None,
                });
            }
        };

        let position_amt: f64 = position.position_amt.parse().unwrap_or(0.0);
        if position_amt.abs() < 0.0001 {
            return Ok(TradeResult {
                order_id: String::new(),
                exchange: "BinanceFutures".to_string(),
                status: OrderStatus::Filled,
                filled_price: None,
                filled_size: None,
                fees: 0.0,
                tx_hash: None,
            });
        }

        // Create close order (opposite side)
        let (side, close_position_side) = if position_side == "LONG" {
            ("SELL", "LONG")
        } else {
            ("BUY", "SHORT")
        };

        let timestamp = Utc::now().timestamp_millis();
        let query_string = format!(
            "symbol={}&side={}&positionSide={}&type=MARKET&quantity={}&timestamp={}&recvWindow=5000",
            normalize_symbol(symbol),
            side,
            close_position_side,
            position_amt.abs(),
            timestamp
        );

        let signature = sign_request(&self.config.api_secret, &query_string);
        let signed_query = format!("{}&signature={}", query_string, signature);

        let url = format!("{}/fapi/v1/order?{}", self.config.api_url, signed_query);
        let headers = self.build_headers()?;

        let response = self
            .client
            .post(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !status.is_success() {
            if let Ok(error) = serde_json::from_str::<serde_json::Value>(&body) {
                let msg = error["msg"].as_str().unwrap_or("Unknown error");
                return Err(TradeError::OrderFailed(format!("Close failed: {}", msg)));
            }
            return Err(TradeError::OrderFailed(format!("HTTP error: {}", status)));
        }

        let order_response: BinanceOrderResponse = serde_json::from_str(&body)
            .map_err(|e| TradeError::NetworkError(format!("Failed to parse response: {}", e)))?;

        Ok(TradeResult {
            order_id: order_response
                .order_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            exchange: "BinanceFutures".to_string(),
            status: OrderStatus::Filled,
            filled_price: order_response.avg_price.as_ref().and_then(|p| p.parse().ok()),
            filled_size: order_response.executed_qty.as_ref().and_then(|q| q.parse().ok()),
            fees: 0.0,
            tx_hash: None,
        })
    }

    /// Get all positions
    async fn get_positions(&self) -> Result<Vec<BinancePosition>, TradeError> {
        let timestamp = Utc::now().timestamp_millis();
        let query_string = format!("timestamp={}&recvWindow=5000", timestamp);
        let signature = sign_request(&self.config.api_secret, &query_string);
        let signed_query = format!("{}&signature={}", query_string, signature);

        let url = format!(
            "{}/fapi/v2/positionRisk?{}",
            self.config.api_url, signed_query
        );
        let headers = self.build_headers()?;

        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::NetworkError(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let positions: Vec<BinancePosition> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        Ok(positions)
    }

    /// Get account balance
    async fn get_account_balance(&self) -> Result<f64, TradeError> {
        let timestamp = Utc::now().timestamp_millis();
        let query_string = format!("timestamp={}&recvWindow=5000", timestamp);
        let signature = sign_request(&self.config.api_secret, &query_string);
        let signed_query = format!("{}&signature={}", query_string, signature);

        let url = format!("{}/fapi/v2/balance?{}", self.config.api_url, signed_query);
        let headers = self.build_headers()?;

        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::NetworkError(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let balances: Vec<BinanceBalance> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        // Find USDT balance
        let usdt_balance = balances
            .iter()
            .find(|b| b.asset == "USDT")
            .map(|b| b.available_balance.parse().unwrap_or(0.0))
            .unwrap_or(0.0);

        Ok(usdt_balance)
    }
}


#[async_trait]
impl ExchangeAdapter for BinanceAdapter {
    /// Open a new position on Binance Futures
    async fn open_position(&self, order: &TradeOrder) -> Result<TradeResult, TradeError> {
        let request = BinanceOrderRequest::from_trade_order(order);
        self.create_order(&request).await
    }

    /// Close an existing position
    /// position_id format: "SYMBOL:POSITION_SIDE" (e.g., "BTCUSDT:LONG")
    async fn close_position(&self, position_id: &str) -> Result<TradeResult, TradeError> {
        // Parse position_id to get symbol and side
        let parts: Vec<&str> = position_id.split(':').collect();
        let (symbol, position_side) = if parts.len() >= 2 {
            (parts[0], parts[1])
        } else {
            // Assume it's just a symbol, try to close both sides
            (position_id, "LONG")
        };

        self.close_position_by_symbol(symbol, position_side).await
    }

    /// Get current position for a symbol
    async fn get_position(&self, symbol: &str) -> Result<Option<Position>, TradeError> {
        let positions = self.get_positions().await?;
        let normalized_symbol = normalize_symbol(symbol);

        let bn_position = positions.into_iter().find(|p| {
            p.symbol == normalized_symbol && p.position_amt.parse::<f64>().unwrap_or(0.0).abs() > 0.0
        });

        match bn_position {
            Some(pos) => {
                let side = if pos.position_side == "LONG" {
                    OrderSide::Long
                } else {
                    OrderSide::Short
                };

                let entry_price: f64 = pos.entry_price.parse().unwrap_or(0.0);
                let mark_price: f64 = pos.mark_price.parse().unwrap_or(0.0);
                let position_amt: f64 = pos.position_amt.parse().unwrap_or(0.0);

                let mut position = Position::new(
                    "BinanceFutures",
                    symbol,
                    side,
                    position_amt.abs(),
                    entry_price,
                    chrono::Utc::now(),
                );
                position.update_price(mark_price);

                Ok(Some(position))
            }
            None => Ok(None),
        }
    }

    /// Get available USDT balance
    async fn get_balance(&self) -> Result<f64, TradeError> {
        self.get_account_balance().await
    }

    fn exchange_name(&self) -> &str {
        "BinanceFutures"
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_binance_config_default() {
        let config = BinanceConfig::default();
        assert!(config.api_url.contains("fapi.binance.com"));
        assert!(config.ws_url.contains("fstream.binance.com"));
    }

    #[test]
    fn test_binance_config_with_keys() {
        let config = BinanceConfig::with_keys("api_key", "api_secret");
        assert_eq!(config.api_key, "api_key");
        assert_eq!(config.api_secret, "api_secret");
    }

    #[test]
    fn test_normalize_symbol() {
        assert_eq!(normalize_symbol("BTC_USDT"), "BTCUSDT");
        assert_eq!(normalize_symbol("BTC/USDT"), "BTCUSDT");
        assert_eq!(normalize_symbol("btc_usdt"), "BTCUSDT");
        assert_eq!(normalize_symbol("BTCUSDT"), "BTCUSDT");
    }

    #[test]
    fn test_convert_symbol_to_internal() {
        assert_eq!(convert_symbol_to_internal("BTCUSDT"), "BTC_USDT");
        assert_eq!(convert_symbol_to_internal("ETHUSDT"), "ETH_USDT");
        assert_eq!(convert_symbol_to_internal("BTCBUSD"), "BTC_BUSD");
        assert_eq!(convert_symbol_to_internal("SOLUSD"), "SOL_USD");
    }

    #[test]
    fn test_order_request_market_long() {
        let order = TradeOrder::market("BinanceFutures", "BTC_USDT", OrderSide::Long, 0.1, 10);
        let request = BinanceOrderRequest::from_trade_order(&order);

        assert_eq!(request.symbol, "BTCUSDT");
        assert_eq!(request.side, "BUY");
        assert_eq!(request.position_side, "LONG");
        assert_eq!(request.order_type, "MARKET");
        assert_eq!(request.quantity, 0.1);
        assert!(request.price.is_none());
    }

    #[test]
    fn test_order_request_limit_short() {
        let order = TradeOrder::limit("BinanceFutures", "ETH_USDT", OrderSide::Short, 1.0, 3500.0, 5);
        let request = BinanceOrderRequest::from_trade_order(&order);

        assert_eq!(request.symbol, "ETHUSDT");
        assert_eq!(request.side, "SELL");
        assert_eq!(request.position_side, "SHORT");
        assert_eq!(request.order_type, "LIMIT");
        assert_eq!(request.quantity, 1.0);
        assert_eq!(request.price, Some(3500.0));
        assert_eq!(request.time_in_force, Some("GTC".to_string()));
    }

    #[test]
    fn test_order_request_to_query_string() {
        let order = TradeOrder::market("BinanceFutures", "BTC_USDT", OrderSide::Long, 0.1, 10);
        let mut request = BinanceOrderRequest::from_trade_order(&order);
        request.timestamp = 1234567890000;

        let query = request.to_query_string();
        assert!(query.contains("symbol=BTCUSDT"));
        assert!(query.contains("side=BUY"));
        assert!(query.contains("positionSide=LONG"));
        assert!(query.contains("type=MARKET"));
        assert!(query.contains("quantity=0.1"));
        assert!(query.contains("timestamp=1234567890000"));
    }

    #[test]
    fn test_subscribe_request_book_ticker() {
        let req = BinanceSubscribeRequest::book_ticker(1, &["BTCUSDT", "ETHUSDT"]);
        assert_eq!(req.method, "SUBSCRIBE");
        assert_eq!(req.id, 1);
        assert!(req.params.contains(&"btcusdt@bookTicker".to_string()));
        assert!(req.params.contains(&"ethusdt@bookTicker".to_string()));
    }

    #[test]
    fn test_parse_book_ticker_message() {
        let msg = r#"{
            "e": "bookTicker",
            "E": 1672531200000,
            "s": "BTCUSDT",
            "b": "50000.00",
            "B": "1.5",
            "a": "50001.00",
            "A": "2.0",
            "T": 1672531200000
        }"#;

        let result = parse_binance_message(msg).unwrap();
        match result {
            BinanceMessage::BookTicker(data) => {
                assert_eq!(data.symbol, "BTCUSDT");
                assert_eq!(data.best_bid_price, "50000.00");
                assert_eq!(data.best_ask_price, "50001.00");
            }
            _ => panic!("Expected BookTicker"),
        }
    }

    #[test]
    fn test_parse_book_ticker_stream_format() {
        // Stream format without event type
        let msg = r#"{
            "s": "BTCUSDT",
            "b": "50000.00",
            "B": "1.5",
            "a": "50001.00",
            "A": "2.0"
        }"#;

        let result = parse_binance_message(msg).unwrap();
        match result {
            BinanceMessage::BookTicker(data) => {
                assert_eq!(data.symbol, "BTCUSDT");
            }
            _ => panic!("Expected BookTicker"),
        }
    }

    #[test]
    fn test_book_ticker_to_price_data() {
        let ticker = BinanceBookTicker {
            event_type: Some("bookTicker".to_string()),
            event_time: Some(1672531200000),
            symbol: "BTCUSDT".to_string(),
            best_bid_price: "50000.00".to_string(),
            best_bid_qty: "1.5".to_string(),
            best_ask_price: "50001.00".to_string(),
            best_ask_qty: "2.0".to_string(),
            transaction_time: None,
        };

        let price_data = book_ticker_to_price_data(&ticker).unwrap();
        assert_eq!(price_data.exchange, "BinanceFutures");
        assert_eq!(price_data.symbol, "BTC_USDT");
        assert!((price_data.bid - 50000.0).abs() < 0.01);
        assert!((price_data.ask - 50001.0).abs() < 0.01);
    }

    #[test]
    fn test_sign_request() {
        // Test vector from Binance documentation
        let secret = "NhqPtmdSJYdKjVHjA7PZj4Mge3R5YNiP1e3UZjInClVN65XAbvqqM6A7H5fATj0j";
        let query = "symbol=LTCBTC&side=BUY&type=LIMIT&timeInForce=GTC&quantity=1&price=0.1&recvWindow=5000&timestamp=1499827319559";
        
        let signature = sign_request(secret, query);
        assert_eq!(
            signature,
            "c8db56825ae71d6d79447849e617115f4a920fa2acdcab2b053c4b2838bd6b71"
        );
    }
}
