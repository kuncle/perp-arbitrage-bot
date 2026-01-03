//! Configuration module for loading and validating settings from environment variables.

use serde::{Deserialize, Serialize};
use std::env;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("Missing required environment variable: {0}")]
    MissingEnvVar(String),
    
    #[error("Invalid value for {field}: {message}")]
    InvalidValue { field: String, message: String },
    
    #[error("Failed to parse {field}: {message}")]
    ParseError { field: String, message: String },
}

/// Main configuration struct
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub exchanges: Vec<ExchangeConfig>,
    pub risk: RiskConfig,
    pub database: DatabaseConfig,
    pub alerts: AlertConfig,
    pub arbitrage: ArbitrageConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExchangeType {
    AZverse,
    GMX,
    Vertex,
    BinanceFutures,
    OKX,
    Bybit,
    Hyperliquid,
    Paradex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeConfig {
    pub name: String,
    pub exchange_type: ExchangeType,
    pub ws_url: String,
    pub api_url: Option<String>,
    pub api_key: Option<String>,
    pub api_secret: Option<String>,
    pub contract_address: Option<String>,
    pub enabled: bool,
    /// Maker fee percentage (e.g., 0.02 for 0.02%)
    pub maker_fee_percent: f64,
    /// Taker fee percentage (e.g., 0.04 for 0.04%)
    pub taker_fee_percent: f64,
    /// Whether this exchange is on-chain (requires gas)
    pub is_on_chain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskConfig {
    pub max_position_size_usd: f64,
    pub max_total_exposure_usd: f64,
    pub daily_loss_limit_usd: f64,
    pub stop_loss_percent: f64,
    pub max_position_duration_secs: u64,
}

impl Default for RiskConfig {
    fn default() -> Self {
        RiskConfig {
            max_position_size_usd: 10000.0,
            max_total_exposure_usd: 50000.0,
            daily_loss_limit_usd: 1000.0,
            stop_loss_percent: 2.0,
            max_position_duration_secs: 3600,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArbitrageConfig {
    pub min_spread_percent: f64,
    pub exit_spread_percent: f64,
    pub alert_spread_percent: f64,
    pub trading_pairs: Vec<String>,
    /// Expected slippage percentage (e.g., 0.02 for 0.02%)
    pub slippage_percent: f64,
    /// Gas price in gwei (for on-chain DEX)
    pub gas_price_gwei: f64,
    /// Estimated gas units per trade
    pub gas_units: u64,
    /// ETH price in USD (for gas cost calculation)
    pub eth_price_usd: f64,
}

impl Default for ArbitrageConfig {
    fn default() -> Self {
        ArbitrageConfig {
            min_spread_percent: 0.1,
            exit_spread_percent: 0.02,
            alert_spread_percent: 0.05,
            trading_pairs: vec!["BTC_USDT".to_string(), "ETH_USDT".to_string()],
            slippage_percent: 0.02,
            gas_price_gwei: 0.1,
            gas_units: 500_000,
            eth_price_usd: 3500.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub database: String,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        DatabaseConfig {
            host: "localhost".to_string(),
            port: 3306,
            username: "root".to_string(),
            password: "".to_string(),
            database: "arbitrage_bot".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertConfig {
    pub telegram_bot_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub discord_webhook_url: Option<String>,
    pub rate_limit_per_minute: u32,
}

impl Default for AlertConfig {
    fn default() -> Self {
        AlertConfig {
            telegram_bot_token: None,
            telegram_chat_id: None,
            discord_webhook_url: None,
            rate_limit_per_minute: 10,
        }
    }
}

/// Trait for loading configuration
pub trait ConfigLoader {
    fn load() -> Result<Config, ConfigError>;
    fn validate(&self) -> Result<(), ConfigError>;
}

impl Config {
    /// Create a new Config from components (useful for testing)
    pub fn new(
        exchanges: Vec<ExchangeConfig>,
        risk: RiskConfig,
        database: DatabaseConfig,
        alerts: AlertConfig,
        arbitrage: ArbitrageConfig,
    ) -> Self {
        Config {
            exchanges,
            risk,
            database,
            alerts,
            arbitrage,
        }
    }
    
    /// Load configuration from environment variables
    pub fn from_env() -> Result<Self, ConfigError> {
        let config = Config {
            exchanges: Self::load_exchanges()?,
            risk: Self::load_risk_config()?,
            database: Self::load_database_config()?,
            alerts: Self::load_alert_config()?,
            arbitrage: Self::load_arbitrage_config()?,
        };
        
        config.validate()?;
        Ok(config)
    }
    
    fn load_exchanges() -> Result<Vec<ExchangeConfig>, ConfigError> {
        let mut exchanges = Vec::new();
        
        // AZverse (required)
        exchanges.push(ExchangeConfig {
            name: "AZverse".to_string(),
            exchange_type: ExchangeType::AZverse,
            ws_url: get_env("AZVERSE_WS_URL")?,
            api_url: Some(get_env("AZVERSE_API_URL")?),
            api_key: env::var("AZVERSE_TOKEN").ok(),
            api_secret: env::var("AZVERSE_SESSION_ID").ok(),
            contract_address: None,
            enabled: true,
            maker_fee_percent: parse_env_f64("AZVERSE_MAKER_FEE", 0.02)?,
            taker_fee_percent: parse_env_f64("AZVERSE_TAKER_FEE", 0.05)?,
            is_on_chain: false,
        });
        
        // Optional hedge exchanges
        if let Ok(ws_url) = env::var("GMX_WS_URL") {
            exchanges.push(ExchangeConfig {
                name: "GMX".to_string(),
                exchange_type: ExchangeType::GMX,
                ws_url,
                api_url: None,
                api_key: None,
                api_secret: None,
                contract_address: env::var("GMX_CONTRACT_ADDRESS").ok(),
                enabled: env::var("GMX_ENABLED").map(|v| v == "true").unwrap_or(true),
                maker_fee_percent: parse_env_f64("GMX_MAKER_FEE", 0.05)?,
                taker_fee_percent: parse_env_f64("GMX_TAKER_FEE", 0.1)?,
                is_on_chain: true,
            });
        }
        
        if let Ok(ws_url) = env::var("BINANCE_WS_URL") {
            exchanges.push(ExchangeConfig {
                name: "BinanceFutures".to_string(),
                exchange_type: ExchangeType::BinanceFutures,
                ws_url,
                api_url: env::var("BINANCE_API_URL").ok(),
                api_key: env::var("BINANCE_API_KEY").ok(),
                api_secret: env::var("BINANCE_API_SECRET").ok(),
                contract_address: None,
                enabled: env::var("BINANCE_ENABLED").map(|v| v == "true").unwrap_or(true),
                maker_fee_percent: parse_env_f64("BINANCE_MAKER_FEE", 0.02)?,
                taker_fee_percent: parse_env_f64("BINANCE_TAKER_FEE", 0.04)?,
                is_on_chain: false,
            });
        }
        
        // Paradex (optional hedge exchange)
        if let Ok(ws_url) = env::var("PARADEX_WS_URL") {
            exchanges.push(ExchangeConfig {
                name: "Paradex".to_string(),
                exchange_type: ExchangeType::Paradex,
                ws_url,
                api_url: env::var("PARADEX_API_URL").ok(),
                api_key: env::var("PARADEX_API_KEY").ok(),
                api_secret: env::var("PARADEX_API_SECRET").ok(),
                contract_address: None,
                enabled: env::var("PARADEX_ENABLED").map(|v| v == "true").unwrap_or(true),
                maker_fee_percent: parse_env_f64("PARADEX_MAKER_FEE", 0.02)?,
                taker_fee_percent: parse_env_f64("PARADEX_TAKER_FEE", 0.05)?,
                is_on_chain: false,
            });
        }
        
        Ok(exchanges)
    }
    
    fn load_risk_config() -> Result<RiskConfig, ConfigError> {
        Ok(RiskConfig {
            max_position_size_usd: parse_env_f64("MAX_POSITION_SIZE_USD", 10000.0)?,
            max_total_exposure_usd: parse_env_f64("MAX_TOTAL_EXPOSURE_USD", 50000.0)?,
            daily_loss_limit_usd: parse_env_f64("DAILY_LOSS_LIMIT_USD", 1000.0)?,
            stop_loss_percent: parse_env_f64("STOP_LOSS_PERCENT", 2.0)?,
            max_position_duration_secs: parse_env_u64("MAX_POSITION_DURATION_SECS", 3600)?,
        })
    }
    
    fn load_arbitrage_config() -> Result<ArbitrageConfig, ConfigError> {
        let pairs_str = env::var("TRADING_PAIRS").unwrap_or_else(|_| "BTC_USDT,ETH_USDT".to_string());
        let trading_pairs: Vec<String> = pairs_str.split(',').map(|s| s.trim().to_string()).collect();
        
        Ok(ArbitrageConfig {
            min_spread_percent: parse_env_f64("MIN_SPREAD_PERCENT", 0.1)?,
            exit_spread_percent: parse_env_f64("EXIT_SPREAD_PERCENT", 0.02)?,
            alert_spread_percent: parse_env_f64("ALERT_SPREAD_PERCENT", 0.05)?,
            trading_pairs,
            slippage_percent: parse_env_f64("SLIPPAGE_PERCENT", 0.02)?,
            gas_price_gwei: parse_env_f64("GAS_PRICE_GWEI", 0.1)?,
            gas_units: parse_env_u64("GAS_UNITS", 500_000)?,
            eth_price_usd: parse_env_f64("ETH_PRICE_USD", 3500.0)?,
        })
    }
    
    fn load_database_config() -> Result<DatabaseConfig, ConfigError> {
        Ok(DatabaseConfig {
            host: get_env("DB_HOST")?,
            port: parse_env_u16("DB_PORT", 3306)?,
            username: get_env("DB_USERNAME")?,
            password: get_env("DB_PASSWORD")?,
            database: get_env("DB_DATABASE")?,
        })
    }
    
    fn load_alert_config() -> Result<AlertConfig, ConfigError> {
        Ok(AlertConfig {
            telegram_bot_token: env::var("TELEGRAM_BOT_TOKEN").ok(),
            telegram_chat_id: env::var("TELEGRAM_CHAT_ID").ok(),
            discord_webhook_url: env::var("DISCORD_WEBHOOK_URL").ok(),
            rate_limit_per_minute: parse_env_u32("ALERT_RATE_LIMIT", 10)?,
        })
    }
}

impl ConfigLoader for Config {
    fn load() -> Result<Config, ConfigError> {
        Config::from_env()
    }
    
    fn validate(&self) -> Result<(), ConfigError> {
        self.validate_risk_config()?;
        self.validate_arbitrage_config()?;
        self.validate_exchanges()?;
        self.validate_database_config()?;
        self.validate_alert_config()?;
        Ok(())
    }
}

impl Config {
    /// Validate risk configuration parameters
    fn validate_risk_config(&self) -> Result<(), ConfigError> {
        if self.risk.max_position_size_usd <= 0.0 {
            return Err(ConfigError::InvalidValue {
                field: "max_position_size_usd".to_string(),
                message: "must be positive".to_string(),
            });
        }
        
        if self.risk.max_total_exposure_usd <= 0.0 {
            return Err(ConfigError::InvalidValue {
                field: "max_total_exposure_usd".to_string(),
                message: "must be positive".to_string(),
            });
        }
        
        if self.risk.daily_loss_limit_usd <= 0.0 {
            return Err(ConfigError::InvalidValue {
                field: "daily_loss_limit_usd".to_string(),
                message: "must be positive".to_string(),
            });
        }
        
        if self.risk.stop_loss_percent <= 0.0 || self.risk.stop_loss_percent > 100.0 {
            return Err(ConfigError::InvalidValue {
                field: "stop_loss_percent".to_string(),
                message: "must be between 0 and 100".to_string(),
            });
        }
        
        // max_position_size should not exceed max_total_exposure
        if self.risk.max_position_size_usd > self.risk.max_total_exposure_usd {
            return Err(ConfigError::InvalidValue {
                field: "max_position_size_usd".to_string(),
                message: "cannot exceed max_total_exposure_usd".to_string(),
            });
        }
        
        // max_position_duration must be positive
        if self.risk.max_position_duration_secs == 0 {
            return Err(ConfigError::InvalidValue {
                field: "max_position_duration_secs".to_string(),
                message: "must be positive".to_string(),
            });
        }
        
        Ok(())
    }
    
    /// Validate arbitrage configuration parameters
    fn validate_arbitrage_config(&self) -> Result<(), ConfigError> {
        if self.arbitrage.min_spread_percent <= 0.0 || self.arbitrage.min_spread_percent > 100.0 {
            return Err(ConfigError::InvalidValue {
                field: "min_spread_percent".to_string(),
                message: "must be between 0 and 100".to_string(),
            });
        }
        
        if self.arbitrage.exit_spread_percent < 0.0 || self.arbitrage.exit_spread_percent > 100.0 {
            return Err(ConfigError::InvalidValue {
                field: "exit_spread_percent".to_string(),
                message: "must be between 0 and 100".to_string(),
            });
        }
        
        if self.arbitrage.alert_spread_percent < 0.0 || self.arbitrage.alert_spread_percent > 100.0 {
            return Err(ConfigError::InvalidValue {
                field: "alert_spread_percent".to_string(),
                message: "must be between 0 and 100".to_string(),
            });
        }
        
        // exit_spread should be less than min_spread (we exit when spread converges)
        if self.arbitrage.exit_spread_percent >= self.arbitrage.min_spread_percent {
            return Err(ConfigError::InvalidValue {
                field: "exit_spread_percent".to_string(),
                message: "must be less than min_spread_percent".to_string(),
            });
        }
        
        if self.arbitrage.trading_pairs.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "trading_pairs".to_string(),
                message: "must have at least one trading pair".to_string(),
            });
        }
        
        // Validate trading pair format (should contain underscore)
        for pair in &self.arbitrage.trading_pairs {
            if pair.is_empty() || !pair.contains('_') {
                return Err(ConfigError::InvalidValue {
                    field: "trading_pairs".to_string(),
                    message: format!("invalid trading pair format: '{}', expected format like 'BTC_USDT'", pair),
                });
            }
        }
        
        Ok(())
    }
    
    /// Validate exchange configurations
    fn validate_exchanges(&self) -> Result<(), ConfigError> {
        if self.exchanges.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "exchanges".to_string(),
                message: "must have at least one exchange configured".to_string(),
            });
        }
        
        // Validate each exchange config
        for exchange in &self.exchanges {
            if exchange.name.is_empty() {
                return Err(ConfigError::InvalidValue {
                    field: "exchange.name".to_string(),
                    message: "exchange name cannot be empty".to_string(),
                });
            }
            
            if exchange.ws_url.is_empty() {
                return Err(ConfigError::InvalidValue {
                    field: format!("exchange.{}.ws_url", exchange.name),
                    message: "WebSocket URL cannot be empty".to_string(),
                });
            }
            
            // Validate WebSocket URL format
            if !exchange.ws_url.starts_with("wss://") && !exchange.ws_url.starts_with("ws://") {
                return Err(ConfigError::InvalidValue {
                    field: format!("exchange.{}.ws_url", exchange.name),
                    message: "WebSocket URL must start with ws:// or wss://".to_string(),
                });
            }
        }
        
        // Ensure AZverse is configured (required)
        let has_azverse = self.exchanges.iter().any(|e| e.exchange_type == ExchangeType::AZverse);
        if !has_azverse {
            return Err(ConfigError::InvalidValue {
                field: "exchanges".to_string(),
                message: "AZverse exchange must be configured".to_string(),
            });
        }
        
        Ok(())
    }
    
    /// Validate database configuration
    fn validate_database_config(&self) -> Result<(), ConfigError> {
        if self.database.host.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "database.host".to_string(),
                message: "database host cannot be empty".to_string(),
            });
        }
        
        if self.database.username.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "database.username".to_string(),
                message: "database username cannot be empty".to_string(),
            });
        }
        
        if self.database.database.is_empty() {
            return Err(ConfigError::InvalidValue {
                field: "database.database".to_string(),
                message: "database name cannot be empty".to_string(),
            });
        }
        
        // Port validation (valid port range)
        if self.database.port == 0 {
            return Err(ConfigError::InvalidValue {
                field: "database.port".to_string(),
                message: "database port must be positive".to_string(),
            });
        }
        
        Ok(())
    }
    
    /// Validate alert configuration
    fn validate_alert_config(&self) -> Result<(), ConfigError> {
        // Rate limit must be positive
        if self.alerts.rate_limit_per_minute == 0 {
            return Err(ConfigError::InvalidValue {
                field: "alerts.rate_limit_per_minute".to_string(),
                message: "alert rate limit must be positive".to_string(),
            });
        }
        
        // If telegram bot token is set, chat_id should also be set
        if self.alerts.telegram_bot_token.is_some() && self.alerts.telegram_chat_id.is_none() {
            return Err(ConfigError::InvalidValue {
                field: "alerts.telegram_chat_id".to_string(),
                message: "telegram_chat_id is required when telegram_bot_token is set".to_string(),
            });
        }
        
        Ok(())
    }
}

// Helper functions
fn get_env(key: &str) -> Result<String, ConfigError> {
    env::var(key).map_err(|_| ConfigError::MissingEnvVar(key.to_string()))
}

fn parse_env_f64(key: &str, default: f64) -> Result<f64, ConfigError> {
    match env::var(key) {
        Ok(val) => val.parse().map_err(|_| ConfigError::ParseError {
            field: key.to_string(),
            message: "expected a number".to_string(),
        }),
        Err(_) => Ok(default),
    }
}

fn parse_env_u64(key: &str, default: u64) -> Result<u64, ConfigError> {
    match env::var(key) {
        Ok(val) => val.parse().map_err(|_| ConfigError::ParseError {
            field: key.to_string(),
            message: "expected a positive integer".to_string(),
        }),
        Err(_) => Ok(default),
    }
}

fn parse_env_u32(key: &str, default: u32) -> Result<u32, ConfigError> {
    match env::var(key) {
        Ok(val) => val.parse().map_err(|_| ConfigError::ParseError {
            field: key.to_string(),
            message: "expected a positive integer".to_string(),
        }),
        Err(_) => Ok(default),
    }
}

fn parse_env_u16(key: &str, default: u16) -> Result<u16, ConfigError> {
    match env::var(key) {
        Ok(val) => val.parse().map_err(|_| ConfigError::ParseError {
            field: key.to_string(),
            message: "expected a port number".to_string(),
        }),
        Err(_) => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use temp_env::with_vars;
    use proptest::prelude::*;

    // Helper function to create a valid base config for testing
    fn create_valid_config() -> Config {
        Config::new(
            vec![ExchangeConfig {
                name: "AZverse".to_string(),
                exchange_type: ExchangeType::AZverse,
                ws_url: "wss://fstream.azverse.xyz/ws/market".to_string(),
                api_url: Some("https://app.azverse.xyz/fapi".to_string()),
                api_key: None,
                api_secret: None,
                contract_address: None,
                enabled: true,
                maker_fee_percent: 0.02,
                taker_fee_percent: 0.05,
                is_on_chain: false,
            }],
            RiskConfig::default(),
            DatabaseConfig::default(),
            AlertConfig::default(),
            ArbitrageConfig::default(),
        )
    }

    #[test]
    fn test_missing_required_env_var_fails() {
        // Clear all env vars and test that missing required vars fail
        with_vars(
            [
                ("AZVERSE_WS_URL", None::<&str>),
                ("AZVERSE_API_URL", None),
                ("DB_HOST", None),
                ("DB_USERNAME", None),
                ("DB_PASSWORD", None),
                ("DB_DATABASE", None),
            ],
            || {
                let result = Config::from_env();
                assert!(result.is_err());
                match result {
                    Err(ConfigError::MissingEnvVar(var)) => {
                        assert!(
                            var == "AZVERSE_WS_URL" || var == "AZVERSE_API_URL",
                            "Expected missing AZVERSE var, got: {}",
                            var
                        );
                    }
                    _ => panic!("Expected MissingEnvVar error"),
                }
            },
        );
    }

    #[test]
    fn test_valid_env_loads_correctly() {
        with_vars(
            [
                ("AZVERSE_WS_URL", Some("wss://fstream.azverse.xyz/ws/market?type=SYMBOL")),
                ("AZVERSE_API_URL", Some("https://app.azverse.xyz/fapi")),
                ("DB_HOST", Some("localhost")),
                ("DB_PORT", Some("3306")),
                ("DB_USERNAME", Some("root")),
                ("DB_PASSWORD", Some("password")),
                ("DB_DATABASE", Some("arbitrage")),
                ("MAX_POSITION_SIZE_USD", Some("10000")),
                ("MAX_TOTAL_EXPOSURE_USD", Some("50000")),
                ("DAILY_LOSS_LIMIT_USD", Some("1000")),
                ("STOP_LOSS_PERCENT", Some("2.0")),
                ("MIN_SPREAD_PERCENT", Some("0.1")),
                ("EXIT_SPREAD_PERCENT", Some("0.02")),
                ("TRADING_PAIRS", Some("BTC_USDT,ETH_USDT")),
            ],
            || {
                let config = Config::from_env().expect("Config should load successfully");
                
                assert!(!config.exchanges.is_empty());
                assert_eq!(config.exchanges[0].name, "AZverse");
                assert_eq!(config.risk.max_position_size_usd, 10000.0);
                assert_eq!(config.risk.daily_loss_limit_usd, 1000.0);
                assert_eq!(config.arbitrage.min_spread_percent, 0.1);
                assert_eq!(config.arbitrage.trading_pairs.len(), 2);
                assert_eq!(config.database.host, "localhost");
            },
        );
    }

    #[test]
    fn test_invalid_risk_config_fails_validation() {
        with_vars(
            [
                ("AZVERSE_WS_URL", Some("wss://test.com")),
                ("AZVERSE_API_URL", Some("https://test.com")),
                ("DB_HOST", Some("localhost")),
                ("DB_USERNAME", Some("root")),
                ("DB_PASSWORD", Some("password")),
                ("DB_DATABASE", Some("test")),
                ("MAX_POSITION_SIZE_USD", Some("-100")), // Invalid negative value
            ],
            || {
                let result = Config::from_env();
                assert!(result.is_err());
                match result {
                    Err(ConfigError::InvalidValue { field, .. }) => {
                        assert_eq!(field, "max_position_size_usd");
                    }
                    _ => panic!("Expected InvalidValue error"),
                }
            },
        );
    }

    #[test]
    fn test_invalid_stop_loss_percent_fails() {
        with_vars(
            [
                ("AZVERSE_WS_URL", Some("wss://test.com")),
                ("AZVERSE_API_URL", Some("https://test.com")),
                ("DB_HOST", Some("localhost")),
                ("DB_USERNAME", Some("root")),
                ("DB_PASSWORD", Some("password")),
                ("DB_DATABASE", Some("test")),
                ("STOP_LOSS_PERCENT", Some("150")), // Invalid > 100
            ],
            || {
                let result = Config::from_env();
                assert!(result.is_err());
                match result {
                    Err(ConfigError::InvalidValue { field, .. }) => {
                        assert_eq!(field, "stop_loss_percent");
                    }
                    _ => panic!("Expected InvalidValue error"),
                }
            },
        );
    }

    // ============================================================================
    // Additional Unit Tests for Config Validation
    // ============================================================================

    #[test]
    fn test_valid_config_passes_validation() {
        let config = create_valid_config();
        assert!(config.validate().is_ok(), "Valid config should pass validation");
    }

    #[test]
    fn test_invalid_trading_pair_format_rejected() {
        let mut config = create_valid_config();
        config.arbitrage.trading_pairs = vec!["BTCUSDT".to_string()]; // Missing underscore
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, message }) => {
                assert_eq!(field, "trading_pairs");
                assert!(message.contains("invalid trading pair format"));
            }
            _ => panic!("Expected InvalidValue error for trading_pairs"),
        }
    }

    #[test]
    fn test_invalid_websocket_url_rejected() {
        let mut config = create_valid_config();
        config.exchanges[0].ws_url = "https://invalid.com".to_string(); // Not ws:// or wss://
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { message, .. }) => {
                assert!(message.contains("WebSocket URL must start with"));
            }
            _ => panic!("Expected InvalidValue error for ws_url"),
        }
    }

    #[test]
    fn test_missing_azverse_exchange_rejected() {
        let mut config = create_valid_config();
        config.exchanges[0].exchange_type = ExchangeType::GMX; // Change to non-AZverse
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, message }) => {
                assert_eq!(field, "exchanges");
                assert!(message.contains("AZverse exchange must be configured"));
            }
            _ => panic!("Expected InvalidValue error for missing AZverse"),
        }
    }

    #[test]
    fn test_empty_database_host_rejected() {
        let mut config = create_valid_config();
        config.database.host = "".to_string();
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, .. }) => {
                assert_eq!(field, "database.host");
            }
            _ => panic!("Expected InvalidValue error for database.host"),
        }
    }

    #[test]
    fn test_telegram_token_without_chat_id_rejected() {
        let mut config = create_valid_config();
        config.alerts.telegram_bot_token = Some("bot_token".to_string());
        config.alerts.telegram_chat_id = None;
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, .. }) => {
                assert_eq!(field, "alerts.telegram_chat_id");
            }
            _ => panic!("Expected InvalidValue error for telegram_chat_id"),
        }
    }

    #[test]
    fn test_position_size_exceeding_total_exposure_rejected() {
        let mut config = create_valid_config();
        config.risk.max_position_size_usd = 100000.0;
        config.risk.max_total_exposure_usd = 50000.0;
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, message }) => {
                assert_eq!(field, "max_position_size_usd");
                assert!(message.contains("cannot exceed"));
            }
            _ => panic!("Expected InvalidValue error for position size exceeding exposure"),
        }
    }

    #[test]
    fn test_exit_spread_gte_min_spread_rejected() {
        let mut config = create_valid_config();
        config.arbitrage.min_spread_percent = 0.1;
        config.arbitrage.exit_spread_percent = 0.2; // Greater than min_spread
        
        let result = config.validate();
        assert!(result.is_err());
        match result {
            Err(ConfigError::InvalidValue { field, message }) => {
                assert_eq!(field, "exit_spread_percent");
                assert!(message.contains("must be less than min_spread_percent"));
            }
            _ => panic!("Expected InvalidValue error for exit_spread >= min_spread"),
        }
    }

    #[test]
    fn test_default_configs_are_valid() {
        // Test that default configs have valid values
        let risk = RiskConfig::default();
        assert!(risk.max_position_size_usd > 0.0);
        assert!(risk.max_total_exposure_usd > 0.0);
        assert!(risk.daily_loss_limit_usd > 0.0);
        assert!(risk.stop_loss_percent > 0.0 && risk.stop_loss_percent <= 100.0);
        assert!(risk.max_position_duration_secs > 0);
        
        let arb = ArbitrageConfig::default();
        assert!(arb.min_spread_percent > 0.0 && arb.min_spread_percent <= 100.0);
        assert!(arb.exit_spread_percent >= 0.0 && arb.exit_spread_percent < arb.min_spread_percent);
        assert!(!arb.trading_pairs.is_empty());
        
        let alert = AlertConfig::default();
        assert!(alert.rate_limit_per_minute > 0);
    }

    // ============================================================================
    // Property-Based Tests
    // ============================================================================

    // **Feature: perp-arbitrage-bot, Property 14: Configuration Validation**
    // **Validates: Requirements 5.5, 8.3, 8.4**
    //
    // For any configuration object, validation SHALL fail if any required field
    // is missing OR any numeric value is outside its valid range (e.g., negative
    // position sizes, percentages > 100).

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// Property 14a: Negative position sizes must be rejected
        #[test]
        fn prop_negative_position_size_rejected(
            position_size in prop::num::f64::ANY.prop_filter("negative", |&x| x <= 0.0 && x.is_finite())
        ) {
            let mut config = create_valid_config();
            config.risk.max_position_size_usd = position_size;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Negative position size {} should be rejected", position_size);
        }

        /// Property 14b: Negative total exposure must be rejected
        #[test]
        fn prop_negative_total_exposure_rejected(
            exposure in prop::num::f64::ANY.prop_filter("negative", |&x| x <= 0.0 && x.is_finite())
        ) {
            let mut config = create_valid_config();
            config.risk.max_total_exposure_usd = exposure;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Negative total exposure {} should be rejected", exposure);
        }

        /// Property 14c: Negative daily loss limit must be rejected
        #[test]
        fn prop_negative_daily_loss_limit_rejected(
            loss_limit in prop::num::f64::ANY.prop_filter("negative", |&x| x <= 0.0 && x.is_finite())
        ) {
            let mut config = create_valid_config();
            config.risk.daily_loss_limit_usd = loss_limit;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Negative daily loss limit {} should be rejected", loss_limit);
        }

        /// Property 14d: Stop loss percent outside 0-100 range must be rejected
        #[test]
        fn prop_invalid_stop_loss_percent_rejected(
            stop_loss in prop::num::f64::ANY.prop_filter("out of range", |&x| x.is_finite() && (x <= 0.0 || x > 100.0))
        ) {
            let mut config = create_valid_config();
            config.risk.stop_loss_percent = stop_loss;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Stop loss percent {} outside 0-100 should be rejected", stop_loss);
        }

        /// Property 14e: Min spread percent outside 0-100 range must be rejected
        #[test]
        fn prop_invalid_min_spread_percent_rejected(
            min_spread in prop::num::f64::ANY.prop_filter("out of range", |&x| x.is_finite() && (x <= 0.0 || x > 100.0))
        ) {
            let mut config = create_valid_config();
            config.arbitrage.min_spread_percent = min_spread;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Min spread percent {} outside 0-100 should be rejected", min_spread);
        }

        /// Property 14f: Exit spread percent outside 0-100 range must be rejected
        #[test]
        fn prop_invalid_exit_spread_percent_rejected(
            exit_spread in prop::num::f64::ANY.prop_filter("out of range", |&x| x.is_finite() && (x < 0.0 || x > 100.0))
        ) {
            let mut config = create_valid_config();
            config.arbitrage.exit_spread_percent = exit_spread;
            // Ensure min_spread is higher to avoid that validation error
            config.arbitrage.min_spread_percent = 50.0;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Exit spread percent {} outside 0-100 should be rejected", exit_spread);
        }

        /// Property 14g: Valid configuration values within range must pass validation
        #[test]
        fn prop_valid_config_passes_validation(
            position_size in 1.0f64..1_000_000.0,
            total_exposure in 1.0f64..10_000_000.0,
            daily_loss in 1.0f64..100_000.0,
            stop_loss in 0.01f64..100.0,
            min_spread in 0.01f64..50.0,
            exit_spread_ratio in 0.01f64..0.99, // exit_spread as ratio of min_spread
            alert_spread in 0.0f64..100.0,
            duration_secs in 1u64..86400,
            rate_limit in 1u32..1000,
        ) {
            let mut config = create_valid_config();
            
            // Ensure position_size <= total_exposure
            let actual_position_size = position_size.min(total_exposure);
            
            config.risk.max_position_size_usd = actual_position_size;
            config.risk.max_total_exposure_usd = total_exposure;
            config.risk.daily_loss_limit_usd = daily_loss;
            config.risk.stop_loss_percent = stop_loss;
            config.risk.max_position_duration_secs = duration_secs;
            
            config.arbitrage.min_spread_percent = min_spread;
            // exit_spread must be less than min_spread
            config.arbitrage.exit_spread_percent = min_spread * exit_spread_ratio;
            config.arbitrage.alert_spread_percent = alert_spread;
            
            config.alerts.rate_limit_per_minute = rate_limit;
            
            let result = config.validate();
            prop_assert!(result.is_ok(), "Valid config should pass validation: {:?}", result);
        }

        /// Property 14h: Position size exceeding total exposure must be rejected
        #[test]
        fn prop_position_size_exceeding_exposure_rejected(
            total_exposure in 1.0f64..100_000.0,
            excess in 0.01f64..100_000.0,
        ) {
            let mut config = create_valid_config();
            config.risk.max_total_exposure_usd = total_exposure;
            config.risk.max_position_size_usd = total_exposure + excess;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Position size {} exceeding total exposure {} should be rejected", 
                config.risk.max_position_size_usd, total_exposure);
        }

        /// Property 14i: Exit spread >= min spread must be rejected
        #[test]
        fn prop_exit_spread_gte_min_spread_rejected(
            min_spread in 0.01f64..50.0,
            excess in 0.0f64..50.0,
        ) {
            let mut config = create_valid_config();
            config.arbitrage.min_spread_percent = min_spread;
            config.arbitrage.exit_spread_percent = min_spread + excess;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Exit spread {} >= min spread {} should be rejected",
                config.arbitrage.exit_spread_percent, min_spread);
        }

        /// Property 14j: Zero position duration must be rejected
        #[test]
        fn prop_zero_position_duration_rejected(_dummy in 0..1i32) {
            let mut config = create_valid_config();
            config.risk.max_position_duration_secs = 0;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Zero position duration should be rejected");
        }

        /// Property 14k: Zero alert rate limit must be rejected
        #[test]
        fn prop_zero_alert_rate_limit_rejected(_dummy in 0..1i32) {
            let mut config = create_valid_config();
            config.alerts.rate_limit_per_minute = 0;
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Zero alert rate limit should be rejected");
        }

        /// Property 14l: Empty trading pairs must be rejected
        #[test]
        fn prop_empty_trading_pairs_rejected(_dummy in 0..1i32) {
            let mut config = create_valid_config();
            config.arbitrage.trading_pairs = vec![];
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Empty trading pairs should be rejected");
        }

        /// Property 14m: Empty exchanges must be rejected
        #[test]
        fn prop_empty_exchanges_rejected(_dummy in 0..1i32) {
            let mut config = create_valid_config();
            config.exchanges = vec![];
            
            let result = config.validate();
            prop_assert!(result.is_err(), "Empty exchanges should be rejected");
        }
    }
}
