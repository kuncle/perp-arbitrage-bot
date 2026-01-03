//! Exchange adapters module.
//!
//! This module contains adapters for interacting with different exchanges:
//! - AZverse DEX (REST API with Cookie authentication)
//! - Paradex DEX (WebSocket API for market data)
//! - Binance Futures (REST/WebSocket API)

pub mod azverse;
pub mod binance;
pub mod paradex;

// Re-export commonly used types
pub use azverse::{AZverseAdapter, AZverseConfig};
pub use binance::{
    BinanceAdapter, BinanceConfig, BinanceBookTicker, BinanceMarkPrice, BinanceAggTrade,
    BinanceMessage, BinanceSubscribeRequest, parse_binance_message,
    book_ticker_to_price_data, mark_price_to_price_data, agg_trade_to_price_data,
};
pub use paradex::{
    ParadexConfig, ParadexMessage, ParadexOrderBookData, ParadexBBOData, ParadexTradeData,
    ParadexSubscribeRequest, parse_paradex_message, order_book_to_price_data,
    bbo_to_price_data, trade_to_price_data,
};
