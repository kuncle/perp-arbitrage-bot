//! Monitoring module for price feeds and alerts.
//!
//! This module contains:
//! - `price_monitor`: Real-time price monitoring via WebSocket
//! - `alert`: Alert service for notifications

pub mod alert;
pub mod price_monitor;

// Re-export commonly used types
pub use alert::{Alert, AlertChannel, AlertError, AlertLevel, AlertService, RateLimiter};
pub use price_monitor::{
    BackoffConfig, ConnectionState, ExchangeTimestamps, PriceError, PriceMonitor, StaleConfig,
    WebSocketConnection,
};
