//! Perpetual Arbitrage Bot
//!
//! A cross-DEX perpetual contract arbitrage bot running on Arbitrum.
//! Monitors price differences between AZverse and hedge exchanges,
//! automatically executing arbitrage trades when profitable opportunities arise.

// ===========================================
// Core Types & Configuration
// ===========================================
pub mod config;
pub mod types;

// ===========================================
// Exchange Adapters
// ===========================================
pub mod exchange;

// ===========================================
// Trading Logic
// ===========================================
pub mod trading;

// ===========================================
// Monitoring (Price & Alerts)
// ===========================================
pub mod monitoring;

// ===========================================
// Risk Management
// ===========================================
pub mod risk;

// ===========================================
// Data Storage & Analysis
// ===========================================
pub mod storage;
pub mod backtest;

// Re-export commonly used types for convenience
pub use config::Config;
pub use types::{ArbitrageOpportunity, PriceData};

// Re-export from submodules
pub use exchange::{AZverseAdapter, AZverseConfig};
pub use monitoring::{AlertService, PriceMonitor};
pub use trading::{OpportunityDetector, PositionManager, TradeExecutor};
pub use risk::RiskManager;
pub use storage::DataStore;
