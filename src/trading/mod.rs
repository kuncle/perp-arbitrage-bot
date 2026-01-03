//! Trading module for arbitrage execution and position management.
//!
//! This module contains:
//! - `executor`: Trade execution and exchange adapter trait
//! - `opportunity`: Arbitrage opportunity detection and analysis
//! - `position`: Position tracking and PnL calculation
//! - `volume_farming`: Low-cost volume generation strategy

pub mod executor;
pub mod opportunity;
pub mod position;
pub mod volume_farming;

// Re-export commonly used types
pub use executor::{
    ArbitrageExecution, CloseResult, ExchangeAdapter, TradeDirection, TradeError, TradeExecutor,
};
pub use opportunity::{FeeCalculator, OpportunityDetector, OpportunityError};
pub use position::{ClosureReason, ClosureTriggerConfig, PositionManager, PositionToClose};
pub use volume_farming::{
    CloseReason as FarmingCloseReason, FarmingBacktestResult, FarmingBacktester, FarmingMetrics,
    FarmingPosition, FarmingSignal, FarmingTrade, VolumeFarmingConfig, VolumeFarmingDetector,
};
