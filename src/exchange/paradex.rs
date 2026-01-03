//! Paradex exchange adapter implementation.
//!
//! This module provides the adapter for interacting with Paradex DEX
//! using their WebSocket API for market data.
//!
//! WebSocket endpoint: wss://ws.api.prod.paradex.trade/v1

use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::types::PriceData;

/// Paradex WebSocket configuration
#[derive(Debug, Clone)]
pub struct ParadexConfig {
    /// WebSocket URL
    pub ws_url: String,
    /// Markets to subscribe to
    pub markets: Vec<String>,
}

impl ParadexConfig {
    /// Create a new Paradex configuration
    pub fn new(markets: Vec<String>) -> Self {
        Self {
            ws_url: "wss://ws.api.prod.paradex.trade/v1?cancel-on-disconnect=false".to_string(),
            markets,
        }
    }

    /// Create with custom WebSocket URL
    pub fn with_url(ws_url: impl Into<String>, markets: Vec<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
            markets,
        }
    }
}

impl Default for ParadexConfig {
    fn default() -> Self {
        Self::new(vec!["BTC-USD-PERP".to_string(), "ETH-USD-PERP".to_string()])
    }
}

// ============================================================================
// JSON-RPC Message Types
// ============================================================================

/// JSON-RPC request for subscribing to channels
#[derive(Debug, Clone, Serialize)]
pub struct ParadexSubscribeRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    pub params: ParadexSubscribeParams,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParadexSubscribeParams {
    pub channel: String,
}

impl ParadexSubscribeRequest {
    /// Create a subscription request for order book
    pub fn order_book(id: u64, market: &str) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: "subscribe".to_string(),
            params: ParadexSubscribeParams {
                channel: format!("order_book.{}.interactive@15@100ms@1", market),
            },
        }
    }

    /// Create a subscription request for BBO (best bid/offer)
    pub fn bbo(id: u64, market: &str) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: "subscribe".to_string(),
            params: ParadexSubscribeParams {
                channel: format!("bbo.{}", market),
            },
        }
    }

    /// Create a subscription request for trades
    pub fn trades(id: u64, market: &str) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: "subscribe".to_string(),
            params: ParadexSubscribeParams {
                channel: format!("trades.{}", market),
            },
        }
    }

    /// Create a subscription request for markets summary
    pub fn markets_summary(id: u64) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: "subscribe".to_string(),
            params: ParadexSubscribeParams {
                channel: "markets_summary".to_string(),
            },
        }
    }
}

// ============================================================================
// Response Types
// ============================================================================

/// Generic JSON-RPC response
#[derive(Debug, Clone, Deserialize)]
pub struct ParadexResponse {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub result: Option<ParadexResult>,
    #[serde(default)]
    pub params: Option<ParadexSubscriptionParams>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParadexResult {
    pub channel: String,
}

/// Subscription notification params
#[derive(Debug, Clone, Deserialize)]
pub struct ParadexSubscriptionParams {
    pub channel: String,
    pub data: serde_json::Value,
}

// ============================================================================
// Order Book Types
// ============================================================================

/// Order book update data
#[derive(Debug, Clone, Deserialize)]
pub struct ParadexOrderBookData {
    pub seq_no: u64,
    pub market: String,
    pub last_updated_at: i64,
    pub update_type: String,
    #[serde(default)]
    pub inserts: Vec<ParadexOrderBookEntry>,
    #[serde(default)]
    pub updates: Vec<ParadexOrderBookEntry>,
    #[serde(default)]
    pub deletes: Vec<ParadexOrderBookEntry>,
    #[serde(default)]
    pub best_ask_api: Option<ParadexBestPrice>,
    #[serde(default)]
    pub best_bid_api: Option<ParadexBestPrice>,
    #[serde(default)]
    pub relative_spread: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParadexOrderBookEntry {
    pub side: String,
    pub price: String,
    pub size: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParadexBestPrice {
    pub side: String,
    pub price: String,
    pub size: String,
}

// ============================================================================
// BBO Types
// ============================================================================

/// Best Bid/Offer data
#[derive(Debug, Clone, Deserialize)]
pub struct ParadexBBOData {
    pub market: String,
    pub best_bid: ParadexBBOEntry,
    pub best_ask: ParadexBBOEntry,
    pub last_updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParadexBBOEntry {
    pub price: String,
    pub size: String,
}

// ============================================================================
// Trade Types
// ============================================================================

/// Trade data
#[derive(Debug, Clone, Deserialize)]
pub struct ParadexTradeData {
    pub id: String,
    pub market: String,
    pub side: String,
    pub size: String,
    pub price: String,
    pub created_at: i64,
    #[serde(default)]
    pub trade_type: Option<String>,
}

// ============================================================================
// Message Parsing
// ============================================================================

/// Parsed Paradex message
#[derive(Debug, Clone)]
pub enum ParadexMessage {
    /// Subscription confirmation
    SubscriptionConfirm { id: u64, channel: String },
    /// Order book update
    OrderBook(ParadexOrderBookData),
    /// BBO update
    BBO(ParadexBBOData),
    /// Trade update
    Trade(ParadexTradeData),
    /// Unknown message
    Unknown(String),
}

/// Parse a Paradex WebSocket message
pub fn parse_paradex_message(msg: &str) -> Result<ParadexMessage, String> {
    let response: ParadexResponse = serde_json::from_str(msg)
        .map_err(|e| format!("Failed to parse JSON: {}", e))?;

    // Check if it's a subscription confirmation
    if let Some(result) = response.result {
        if let Some(id) = response.id {
            return Ok(ParadexMessage::SubscriptionConfirm {
                id,
                channel: result.channel,
            });
        }
    }

    // Check if it's a subscription notification
    if response.method.as_deref() == Some("subscription") {
        if let Some(params) = response.params {
            let channel = &params.channel;
            
            if channel.starts_with("order_book.") {
                let data: ParadexOrderBookData = serde_json::from_value(params.data)
                    .map_err(|e| format!("Failed to parse order book: {}", e))?;
                return Ok(ParadexMessage::OrderBook(data));
            }
            
            if channel.starts_with("bbo.") {
                let data: ParadexBBOData = serde_json::from_value(params.data)
                    .map_err(|e| format!("Failed to parse BBO: {}", e))?;
                return Ok(ParadexMessage::BBO(data));
            }
            
            if channel.starts_with("trades.") {
                let data: ParadexTradeData = serde_json::from_value(params.data)
                    .map_err(|e| format!("Failed to parse trade: {}", e))?;
                return Ok(ParadexMessage::Trade(data));
            }
        }
    }

    Ok(ParadexMessage::Unknown(msg.to_string()))
}

/// Convert Paradex order book data to PriceData
pub fn order_book_to_price_data(data: &ParadexOrderBookData) -> Option<PriceData> {
    let best_bid = data.best_bid_api.as_ref()?;
    let best_ask = data.best_ask_api.as_ref()?;
    
    let bid: f64 = best_bid.price.parse().ok()?;
    let ask: f64 = best_ask.price.parse().ok()?;
    let last = (bid + ask) / 2.0; // Use mid price as last
    
    let timestamp = Utc.timestamp_millis_opt(data.last_updated_at)
        .single()
        .unwrap_or_else(Utc::now);
    
    // Convert market format: BTC-USD-PERP -> BTC/USD
    let symbol = convert_market_to_symbol(&data.market);
    
    Some(PriceData::new(
        "Paradex",
        symbol,
        bid,
        ask,
        last,
        timestamp,
    ))
}

/// Convert Paradex BBO data to PriceData
pub fn bbo_to_price_data(data: &ParadexBBOData) -> Option<PriceData> {
    let bid: f64 = data.best_bid.price.parse().ok()?;
    let ask: f64 = data.best_ask.price.parse().ok()?;
    let last = (bid + ask) / 2.0;
    
    let timestamp = Utc.timestamp_millis_opt(data.last_updated_at)
        .single()
        .unwrap_or_else(Utc::now);
    
    let symbol = convert_market_to_symbol(&data.market);
    
    Some(PriceData::new(
        "Paradex",
        symbol,
        bid,
        ask,
        last,
        timestamp,
    ))
}

/// Convert Paradex trade data to PriceData
pub fn trade_to_price_data(data: &ParadexTradeData) -> Option<PriceData> {
    let price: f64 = data.price.parse().ok()?;
    
    let timestamp = Utc.timestamp_millis_opt(data.created_at)
        .single()
        .unwrap_or_else(Utc::now);
    
    let symbol = convert_market_to_symbol(&data.market);
    
    // For trades, bid/ask are approximated from trade price
    Some(PriceData::new(
        "Paradex",
        symbol,
        price,  // bid approximation
        price,  // ask approximation
        price,
        timestamp,
    ))
}

/// Convert market format: BTC-USD-PERP -> BTC/USD
fn convert_market_to_symbol(market: &str) -> String {
    market
        .replace("-PERP", "")
        .replace('-', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paradex_config_default() {
        let config = ParadexConfig::default();
        assert!(config.ws_url.contains("ws.api.prod.paradex.trade"));
        assert!(config.markets.contains(&"BTC-USD-PERP".to_string()));
    }

    #[test]
    fn test_paradex_config_new() {
        let config = ParadexConfig::new(vec!["ETH-USD-PERP".to_string()]);
        assert_eq!(config.markets.len(), 1);
        assert_eq!(config.markets[0], "ETH-USD-PERP");
    }

    #[test]
    fn test_subscribe_request_order_book() {
        let req = ParadexSubscribeRequest::order_book(1, "BTC-USD-PERP");
        assert_eq!(req.jsonrpc, "2.0");
        assert_eq!(req.id, 1);
        assert_eq!(req.method, "subscribe");
        assert!(req.params.channel.contains("order_book.BTC-USD-PERP"));
    }

    #[test]
    fn test_subscribe_request_bbo() {
        let req = ParadexSubscribeRequest::bbo(2, "ETH-USD-PERP");
        assert_eq!(req.params.channel, "bbo.ETH-USD-PERP");
    }

    #[test]
    fn test_subscribe_request_trades() {
        let req = ParadexSubscribeRequest::trades(3, "BTC-USD-PERP");
        assert_eq!(req.params.channel, "trades.BTC-USD-PERP");
    }

    #[test]
    fn test_subscribe_request_markets_summary() {
        let req = ParadexSubscribeRequest::markets_summary(0);
        assert_eq!(req.params.channel, "markets_summary");
    }

    #[test]
    fn test_convert_market_to_symbol() {
        assert_eq!(convert_market_to_symbol("BTC-USD-PERP"), "BTC/USD");
        assert_eq!(convert_market_to_symbol("ETH-USD-PERP"), "ETH/USD");
        assert_eq!(convert_market_to_symbol("SOL-USD-PERP"), "SOL/USD");
    }
}

#[cfg(test)]
mod tests_parsing {
    use super::*;

    #[test]
    fn test_parse_subscription_confirm() {
        let msg = r#"{"jsonrpc":"2.0","id":1,"result":{"channel":"order_book.BTC-USD-PERP.interactive@15@100ms@1"}}"#;
        let result = parse_paradex_message(msg).unwrap();
        
        match result {
            ParadexMessage::SubscriptionConfirm { id, channel } => {
                assert_eq!(id, 1);
                assert!(channel.contains("order_book.BTC-USD-PERP"));
            }
            _ => panic!("Expected SubscriptionConfirm"),
        }
    }

    #[test]
    fn test_parse_order_book() {
        let msg = r#"{
            "jsonrpc":"2.0",
            "method":"subscription",
            "params":{
                "channel":"order_book.BTC-USD-PERP.interactive@15@100ms@1",
                "data":{
                    "seq_no":5110031973,
                    "market":"BTC-USD-PERP",
                    "last_updated_at":1767438530747,
                    "update_type":"s",
                    "inserts":[
                        {"side":"BUY","price":"89648","size":"0.43678"},
                        {"side":"SELL","price":"89654","size":"0.03345"}
                    ],
                    "updates":[],
                    "deletes":[],
                    "best_ask_api":{"side":"SELL","price":"89654.4","size":"0.02546"},
                    "best_bid_api":{"side":"BUY","price":"89648.6","size":"0.34102"},
                    "relative_spread":"0.0000568871676493"
                }
            }
        }"#;
        
        let result = parse_paradex_message(msg).unwrap();
        
        match result {
            ParadexMessage::OrderBook(data) => {
                assert_eq!(data.market, "BTC-USD-PERP");
                assert_eq!(data.seq_no, 5110031973);
                assert!(!data.inserts.is_empty());
                assert!(data.best_bid_api.is_some());
                assert!(data.best_ask_api.is_some());
            }
            _ => panic!("Expected OrderBook"),
        }
    }

    #[test]
    fn test_parse_trade() {
        let msg = r#"{
            "jsonrpc":"2.0",
            "method":"subscription",
            "params":{
                "channel":"trades.BTC-USD-PERP",
                "data":{
                    "id":"1767438530770201709239260001",
                    "market":"BTC-USD-PERP",
                    "side":"BUY",
                    "size":"0.03345",
                    "price":"89653.7",
                    "created_at":1767438530778,
                    "trade_type":"RPI"
                }
            }
        }"#;
        
        let result = parse_paradex_message(msg).unwrap();
        
        match result {
            ParadexMessage::Trade(data) => {
                assert_eq!(data.market, "BTC-USD-PERP");
                assert_eq!(data.side, "BUY");
                assert_eq!(data.price, "89653.7");
            }
            _ => panic!("Expected Trade"),
        }
    }
}

#[cfg(test)]
mod tests_conversion {
    use super::*;

    #[test]
    fn test_order_book_to_price_data() {
        let data = ParadexOrderBookData {
            seq_no: 123,
            market: "BTC-USD-PERP".to_string(),
            last_updated_at: 1767438530747,
            update_type: "s".to_string(),
            inserts: vec![],
            updates: vec![],
            deletes: vec![],
            best_bid_api: Some(ParadexBestPrice {
                side: "BUY".to_string(),
                price: "89648.6".to_string(),
                size: "0.34102".to_string(),
            }),
            best_ask_api: Some(ParadexBestPrice {
                side: "SELL".to_string(),
                price: "89654.4".to_string(),
                size: "0.02546".to_string(),
            }),
            relative_spread: Some("0.0000568871676493".to_string()),
        };

        let price_data = order_book_to_price_data(&data).unwrap();
        
        assert_eq!(price_data.exchange, "Paradex");
        assert_eq!(price_data.symbol, "BTC/USD");
        assert!((price_data.bid - 89648.6).abs() < 0.01);
        assert!((price_data.ask - 89654.4).abs() < 0.01);
    }

    #[test]
    fn test_order_book_to_price_data_missing_best() {
        let data = ParadexOrderBookData {
            seq_no: 123,
            market: "BTC-USD-PERP".to_string(),
            last_updated_at: 1767438530747,
            update_type: "s".to_string(),
            inserts: vec![],
            updates: vec![],
            deletes: vec![],
            best_bid_api: None,
            best_ask_api: None,
            relative_spread: None,
        };

        let price_data = order_book_to_price_data(&data);
        assert!(price_data.is_none());
    }

    #[test]
    fn test_trade_to_price_data() {
        let data = ParadexTradeData {
            id: "123".to_string(),
            market: "ETH-USD-PERP".to_string(),
            side: "BUY".to_string(),
            size: "1.0".to_string(),
            price: "3500.50".to_string(),
            created_at: 1767438530778,
            trade_type: Some("RPI".to_string()),
        };

        let price_data = trade_to_price_data(&data).unwrap();
        
        assert_eq!(price_data.exchange, "Paradex");
        assert_eq!(price_data.symbol, "ETH/USD");
        assert!((price_data.last - 3500.50).abs() < 0.01);
    }
}
