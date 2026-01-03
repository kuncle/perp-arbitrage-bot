//! Opportunity detection module for identifying arbitrage opportunities.
//!
//! This module provides functionality for:
//! - Calculating price spreads between exchanges
//! - Estimating trading fees and gas costs
//! - Calculating net profit for arbitrage opportunities
//! - Generating arbitrage signals when conditions are met
//! - Ranking and selecting the best opportunities

use crate::config::ArbitrageConfig;
use crate::types::{ArbitrageOpportunity, PriceData, SpreadDirection, SpreadResult};
use chrono::Utc;
use thiserror::Error;
use uuid::Uuid;

/// Errors that can occur in opportunity detection
#[derive(Debug, Error)]
pub enum OpportunityError {
    #[error("Invalid price data: {0}")]
    InvalidPriceData(String),

    #[error("No prices available for symbol: {0}")]
    NoPricesAvailable(String),

    #[error("Calculation error: {0}")]
    CalculationError(String),
}

/// Fee configuration for an exchange
#[derive(Debug, Clone)]
pub struct ExchangeFees {
    /// Trading fee as a percentage (e.g., 0.1 for 0.1%)
    pub trading_fee_percent: f64,
    /// Whether this exchange requires on-chain transactions
    pub is_on_chain: bool,
}

impl Default for ExchangeFees {
    fn default() -> Self {
        Self {
            trading_fee_percent: 0.1,
            is_on_chain: false,
        }
    }
}

/// Fee calculator for estimating trading costs
#[derive(Debug, Clone)]
pub struct FeeCalculator {
    /// Gas price in gwei
    pub gas_price_gwei: f64,
    /// Estimated gas units for a trade
    pub gas_units: u64,
    /// ETH price in USD (for gas cost calculation)
    pub eth_price_usd: f64,
    /// Default slippage percentage
    pub default_slippage_percent: f64,
}

impl Default for FeeCalculator {
    fn default() -> Self {
        Self {
            gas_price_gwei: 0.1,        // Arbitrum typically has low gas
            gas_units: 500_000,         // Estimated gas for a perp trade
            eth_price_usd: 3500.0,
            default_slippage_percent: 0.02,
        }
    }
}

impl FeeCalculator {
    /// Create a new FeeCalculator with custom parameters
    pub fn new(
        gas_price_gwei: f64,
        gas_units: u64,
        eth_price_usd: f64,
        default_slippage_percent: f64,
    ) -> Self {
        Self {
            gas_price_gwei,
            gas_units,
            eth_price_usd,
            default_slippage_percent,
        }
    }

    /// Create a FeeCalculator from ArbitrageConfig
    pub fn from_config(config: &crate::config::ArbitrageConfig) -> Self {
        Self {
            gas_price_gwei: config.gas_price_gwei,
            gas_units: config.gas_units,
            eth_price_usd: config.eth_price_usd,
            default_slippage_percent: config.slippage_percent,
        }
    }

    /// Calculate trading fees for a position on two exchanges
    /// Returns the total fee in USD for both legs of the trade (open + close on each exchange)
    pub fn calculate_trading_fees(&self, position_size_usd: f64, long_fee_percent: f64, short_fee_percent: f64) -> f64 {
        // Fee for opening and closing on long exchange
        let long_fees = position_size_usd * (long_fee_percent / 100.0) * 2.0;
        // Fee for opening and closing on short exchange
        let short_fees = position_size_usd * (short_fee_percent / 100.0) * 2.0;
        long_fees + short_fees
    }

    /// Calculate gas cost for on-chain transactions
    /// Returns the gas cost in USD
    pub fn calculate_gas_cost(&self, num_on_chain_txs: u32) -> f64 {
        if num_on_chain_txs == 0 {
            return 0.0;
        }
        // Gas cost = gas_units * gas_price_gwei * 1e-9 * eth_price_usd * num_txs
        let gas_cost_eth = (self.gas_units as f64) * self.gas_price_gwei * 1e-9;
        gas_cost_eth * self.eth_price_usd * (num_on_chain_txs as f64)
    }

    /// Calculate expected slippage cost
    /// Returns the slippage cost in USD
    pub fn calculate_slippage(&self, position_size_usd: f64, slippage_percent: f64) -> f64 {
        // Slippage on both entry and exit
        position_size_usd * (slippage_percent / 100.0) * 2.0
    }

    /// Calculate total costs for an arbitrage trade
    pub fn calculate_total_costs(
        &self,
        position_size_usd: f64,
        long_fee_percent: f64,
        short_fee_percent: f64,
        num_on_chain_txs: u32,
        slippage_percent: f64,
    ) -> (f64, f64, f64) {
        let fees = self.calculate_trading_fees(position_size_usd, long_fee_percent, short_fee_percent);
        let gas = self.calculate_gas_cost(num_on_chain_txs);
        let slippage = self.calculate_slippage(position_size_usd, slippage_percent);
        (fees, gas, slippage)
    }
}

/// Calculate the percentage spread between two prices
///
/// Formula: |price_a - price_b| / min(price_a, price_b) * 100
///
/// # Arguments
/// * `price_a` - First price (must be positive)
/// * `price_b` - Second price (must be positive)
///
/// # Returns
/// The spread as a percentage, or an error if prices are invalid
pub fn calculate_spread_percent(price_a: f64, price_b: f64) -> Result<f64, OpportunityError> {
    if price_a <= 0.0 || price_b <= 0.0 {
        return Err(OpportunityError::InvalidPriceData(
            "Prices must be positive".to_string(),
        ));
    }

    if !price_a.is_finite() || !price_b.is_finite() {
        return Err(OpportunityError::InvalidPriceData(
            "Prices must be finite".to_string(),
        ));
    }

    let min_price = price_a.min(price_b);
    let spread = (price_a - price_b).abs() / min_price * 100.0;
    Ok(spread)
}

/// Determine the spread direction based on AZverse price vs hedge exchange price
///
/// # Arguments
/// * `azverse_price` - Price on AZverse exchange
/// * `hedge_price` - Price on the hedge exchange
///
/// # Returns
/// The spread direction indicating where to open long/short positions
pub fn determine_spread_direction(azverse_price: f64, hedge_price: f64) -> SpreadDirection {
    if azverse_price < hedge_price {
        SpreadDirection::AZverseLower
    } else {
        SpreadDirection::AZverseHigher
    }
}

/// Calculate spread result between AZverse and a hedge exchange
///
/// # Arguments
/// * `azverse_price` - Price data from AZverse
/// * `hedge_price` - Price data from hedge exchange
/// * `min_spread_threshold` - Minimum spread percentage to consider profitable
///
/// # Returns
/// SpreadResult containing spread percentage, direction, and profitability flag
pub fn calculate_spread(
    azverse_price: &PriceData,
    hedge_price: &PriceData,
    min_spread_threshold: f64,
) -> Result<SpreadResult, OpportunityError> {
    // Use mid prices for spread calculation
    let az_mid = azverse_price.mid_price();
    let hedge_mid = hedge_price.mid_price();

    let spread_percent = calculate_spread_percent(az_mid, hedge_mid)?;
    let direction = determine_spread_direction(az_mid, hedge_mid);
    let is_profitable = spread_percent > min_spread_threshold;

    Ok(SpreadResult::new(spread_percent, direction, is_profitable))
}

/// Exchange fee info for cost calculation
#[derive(Debug, Clone)]
pub struct ExchangeFeeInfo {
    pub name: String,
    pub maker_fee_percent: f64,
    pub taker_fee_percent: f64,
    pub is_on_chain: bool,
}

/// Opportunity detector for analyzing price spreads and generating signals
#[derive(Debug, Clone)]
pub struct OpportunityDetector {
    config: ArbitrageConfig,
    fee_calculator: FeeCalculator,
    /// Exchange fee info map (exchange_name -> fee_info)
    exchange_fees: std::collections::HashMap<String, ExchangeFeeInfo>,
    /// Whether to use taker fees (true) or maker fees (false)
    use_taker_fee: bool,
}

impl OpportunityDetector {
    /// Create a new OpportunityDetector with the given configuration
    pub fn new(config: ArbitrageConfig) -> Self {
        let fee_calculator = FeeCalculator::from_config(&config);
        Self {
            config,
            fee_calculator,
            exchange_fees: std::collections::HashMap::new(),
            use_taker_fee: true, // Default to taker fee for arbitrage
        }
    }

    /// Create a new OpportunityDetector with exchange configs
    pub fn with_exchanges(config: ArbitrageConfig, exchanges: &[crate::config::ExchangeConfig]) -> Self {
        let fee_calculator = FeeCalculator::from_config(&config);
        let mut exchange_fees = std::collections::HashMap::new();
        
        for ex in exchanges {
            exchange_fees.insert(ex.name.clone(), ExchangeFeeInfo {
                name: ex.name.clone(),
                maker_fee_percent: ex.maker_fee_percent,
                taker_fee_percent: ex.taker_fee_percent,
                is_on_chain: ex.is_on_chain,
            });
        }
        
        Self {
            config,
            fee_calculator,
            exchange_fees,
            use_taker_fee: true, // Default to taker fee for arbitrage
        }
    }

    /// Create a new OpportunityDetector with custom fee calculator
    pub fn with_fee_calculator(config: ArbitrageConfig, fee_calculator: FeeCalculator) -> Self {
        Self {
            config,
            fee_calculator,
            exchange_fees: std::collections::HashMap::new(),
            use_taker_fee: true,
        }
    }
    
    /// Set whether to use taker fees (true) or maker fees (false)
    pub fn set_use_taker_fee(&mut self, use_taker: bool) {
        self.use_taker_fee = use_taker;
    }
    
    /// Get fee percent for an exchange based on current fee mode
    fn get_exchange_fee(&self, exchange_name: &str) -> f64 {
        self.exchange_fees
            .get(exchange_name)
            .map(|info| {
                if self.use_taker_fee {
                    info.taker_fee_percent
                } else {
                    info.maker_fee_percent
                }
            })
            .unwrap_or(0.05)
    }
    
    /// Check if exchange is on-chain (requires gas)
    fn is_exchange_on_chain(&self, exchange_name: &str) -> bool {
        self.exchange_fees
            .get(exchange_name)
            .map(|info| info.is_on_chain)
            .unwrap_or(false)
    }

    /// Get the minimum spread threshold
    pub fn min_spread_threshold(&self) -> f64 {
        self.config.min_spread_percent
    }    /// Calculate spread between two price data points
    pub fn calculate_spread(
        &self,
        azverse_price: &PriceData,
        hedge_price: &PriceData,
    ) -> Result<SpreadResult, OpportunityError> {
        calculate_spread(azverse_price, hedge_price, self.config.min_spread_percent)
    }

    /// Calculate gross profit from spread
    /// gross_profit = position_size * spread_percent / 100
    pub fn calculate_gross_profit(&self, position_size_usd: f64, spread_percent: f64) -> f64 {
        position_size_usd * spread_percent / 100.0
    }

    /// Calculate net profit after all costs
    /// net_profit = gross_profit - fees - gas - slippage
    pub fn calculate_net_profit(
        &self,
        gross_profit: f64,
        fees: f64,
        gas_cost: f64,
        slippage: f64,
    ) -> f64 {
        gross_profit - fees - gas_cost - slippage
    }

    /// Check if an arbitrage signal should be generated
    /// Signal is generated when: spread > threshold AND net_profit > 0
    pub fn should_generate_signal(&self, spread_percent: f64, net_profit: f64) -> bool {
        spread_percent > self.config.min_spread_percent && net_profit > 0.0
    }

    /// Detect arbitrage opportunities from price data
    ///
    /// # Arguments
    /// * `prices` - List of price data from all exchanges
    /// * `position_size` - Position size in USD
    ///
    /// # Returns
    /// List of detected arbitrage opportunities
    pub fn detect_opportunities(
        &self,
        prices: &[PriceData],
        position_size: f64,
    ) -> Vec<ArbitrageOpportunity> {
        let mut opportunities = Vec::new();

        // Find AZverse prices
        let azverse_prices: Vec<&PriceData> =
            prices.iter().filter(|p| p.exchange == "AZverse").collect();

        // Find hedge exchange prices
        let hedge_prices: Vec<&PriceData> =
            prices.iter().filter(|p| p.exchange != "AZverse").collect();

        for az_price in &azverse_prices {
            for hedge_price in &hedge_prices {
                // Only compare same symbols
                if az_price.symbol != hedge_price.symbol {
                    continue;
                }

                // Calculate spread
                let spread_result = match self.calculate_spread(az_price, hedge_price) {
                    Ok(result) => result,
                    Err(_) => continue,
                };

                // Skip if spread is below threshold
                if !spread_result.is_profitable {
                    continue;
                }

                // Determine long/short exchanges based on direction
                let (long_exchange, short_exchange, long_price, short_price) =
                    match spread_result.direction {
                        SpreadDirection::AZverseLower => (
                            az_price.exchange.clone(),
                            hedge_price.exchange.clone(),
                            az_price.mid_price(),
                            hedge_price.mid_price(),
                        ),
                        SpreadDirection::AZverseHigher => (
                            hedge_price.exchange.clone(),
                            az_price.exchange.clone(),
                            hedge_price.mid_price(),
                            az_price.mid_price(),
                        ),
                    };

                // Get per-exchange fees
                let long_fee = self.get_exchange_fee(&long_exchange);
                let short_fee = self.get_exchange_fee(&short_exchange);
                
                // Count on-chain transactions (only for on-chain exchanges)
                let mut num_on_chain_txs = 0u32;
                if self.is_exchange_on_chain(&long_exchange) {
                    num_on_chain_txs += 2; // open + close
                }
                if self.is_exchange_on_chain(&short_exchange) {
                    num_on_chain_txs += 2; // open + close
                }
                
                // Calculate costs with per-exchange fees
                let (fees, gas, slippage) = self.fee_calculator.calculate_total_costs(
                    position_size,
                    long_fee,
                    short_fee,
                    num_on_chain_txs,
                    self.fee_calculator.default_slippage_percent,
                );

                // Calculate profits
                let gross_profit =
                    self.calculate_gross_profit(position_size, spread_result.spread_percent);
                let net_profit = self.calculate_net_profit(gross_profit, fees, gas, slippage);

                // Only include if signal should be generated
                if !self.should_generate_signal(spread_result.spread_percent, net_profit) {
                    continue;
                }

                // Calculate confidence score based on spread magnitude
                let confidence_score =
                    (spread_result.spread_percent / self.config.min_spread_percent).min(1.0);

                let opportunity = ArbitrageOpportunity {
                    id: Uuid::new_v4(),
                    symbol: az_price.symbol.clone(),
                    long_exchange,
                    short_exchange,
                    long_price,
                    short_price,
                    spread_percent: spread_result.spread_percent,
                    expected_profit_usd: gross_profit,
                    fees_usd: fees,
                    gas_cost_usd: gas,
                    net_profit_usd: net_profit,
                    confidence_score,
                    detected_at: Utc::now(),
                };

                opportunities.push(opportunity);
            }
        }

        opportunities
    }

    /// Rank opportunities by profit-to-risk ratio (descending)
    pub fn rank_opportunities(&self, opportunities: &mut [ArbitrageOpportunity]) {
        opportunities.sort_by(|a, b| {
            b.profit_to_risk_ratio()
                .partial_cmp(&a.profit_to_risk_ratio())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    /// Select the best opportunity (highest net profit)
    pub fn select_best_opportunity<'a>(
        &self,
        opportunities: &'a [ArbitrageOpportunity],
    ) -> Option<&'a ArbitrageOpportunity> {
        opportunities
            .iter()
            .filter(|o| o.is_profitable())
            .max_by(|a, b| {
                a.net_profit_usd
                    .partial_cmp(&b.net_profit_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }
}

impl Default for OpportunityDetector {
    fn default() -> Self {
        Self::new(ArbitrageConfig::default())
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::proptest;

    // ============================================================================
    // Unit Tests
    // ============================================================================

    #[test]
    fn test_calculate_spread_percent_basic() {
        // 50000 vs 50100 = 100/50000 * 100 = 0.2%
        let spread = calculate_spread_percent(50000.0, 50100.0).unwrap();
        assert!((spread - 0.2).abs() < 0.0001);
    }

    #[test]
    fn test_calculate_spread_percent_symmetric() {
        // Order shouldn't matter
        let spread1 = calculate_spread_percent(50000.0, 50100.0).unwrap();
        let spread2 = calculate_spread_percent(50100.0, 50000.0).unwrap();
        assert!((spread1 - spread2).abs() < 0.0001);
    }

    #[test]
    fn test_calculate_spread_percent_zero_price() {
        let result = calculate_spread_percent(0.0, 50000.0);
        assert!(result.is_err());
    }

    #[test]
    fn test_calculate_spread_percent_negative_price() {
        let result = calculate_spread_percent(-100.0, 50000.0);
        assert!(result.is_err());
    }

    #[test]
    fn test_determine_spread_direction_azverse_lower() {
        let direction = determine_spread_direction(50000.0, 50100.0);
        assert_eq!(direction, SpreadDirection::AZverseLower);
    }

    #[test]
    fn test_determine_spread_direction_azverse_higher() {
        let direction = determine_spread_direction(50100.0, 50000.0);
        assert_eq!(direction, SpreadDirection::AZverseHigher);
    }

    #[test]
    fn test_fee_calculator_trading_fees() {
        let calc = FeeCalculator::default();
        // 10000 USD position, 0.1% fee on each exchange, 2 trades each = 10000 * 0.001 * 2 * 2 = 40
        let fees = calc.calculate_trading_fees(10000.0, 0.1, 0.1);
        assert!((fees - 40.0).abs() < 0.01);
    }

    #[test]
    fn test_fee_calculator_gas_cost() {
        let calc = FeeCalculator {
            gas_price_gwei: 0.1,
            gas_units: 500_000,
            eth_price_usd: 2000.0,
            ..Default::default()
        };
        // 500000 * 0.1 * 1e-9 * 2000 * 2 = 0.2 USD
        let gas = calc.calculate_gas_cost(2);
        assert!((gas - 0.2).abs() < 0.01);
    }

    #[test]
    fn test_fee_calculator_slippage() {
        let calc = FeeCalculator::default();
        // 10000 USD, 0.05% slippage, 2 times = 10000 * 0.0005 * 2 = 10
        let slippage = calc.calculate_slippage(10000.0, 0.05);
        assert!((slippage - 10.0).abs() < 0.01);
    }

    #[test]
    fn test_opportunity_detector_calculate_gross_profit() {
        let detector = OpportunityDetector::default();
        // 10000 USD position, 0.2% spread = 20 USD gross profit
        let profit = detector.calculate_gross_profit(10000.0, 0.2);
        assert!((profit - 20.0).abs() < 0.01);
    }

    #[test]
    fn test_opportunity_detector_calculate_net_profit() {
        let detector = OpportunityDetector::default();
        // gross=100, fees=20, gas=5, slippage=10 => net=65
        let net = detector.calculate_net_profit(100.0, 20.0, 5.0, 10.0);
        assert!((net - 65.0).abs() < 0.01);
    }

    #[test]
    fn test_opportunity_detector_should_generate_signal() {
        let config = ArbitrageConfig {
            min_spread_percent: 0.1,
            ..Default::default()
        };
        let detector = OpportunityDetector::new(config);

        // Spread above threshold and positive profit
        assert!(detector.should_generate_signal(0.2, 10.0));

        // Spread below threshold
        assert!(!detector.should_generate_signal(0.05, 10.0));

        // Negative profit
        assert!(!detector.should_generate_signal(0.2, -5.0));

        // Both conditions fail
        assert!(!detector.should_generate_signal(0.05, -5.0));
    }

    #[test]
    fn test_opportunity_detector_detect_opportunities() {
        use crate::config::{ExchangeConfig, ExchangeType};
        
        let config = ArbitrageConfig {
            min_spread_percent: 0.1,
            slippage_percent: 0.01,
            gas_price_gwei: 0.01,
            gas_units: 100_000,
            eth_price_usd: 2000.0,
            ..Default::default()
        };
        
        // Create exchange configs with low fees for testing
        let exchanges = vec![
            ExchangeConfig {
                name: "AZverse".to_string(),
                exchange_type: ExchangeType::AZverse,
                ws_url: "wss://test.com".to_string(),
                api_url: None,
                api_key: None,
                api_secret: None,
                contract_address: None,
                enabled: true,
                maker_fee_percent: 0.005,
                taker_fee_percent: 0.01,
                is_on_chain: false,
            },
            ExchangeConfig {
                name: "GMX".to_string(),
                exchange_type: ExchangeType::GMX,
                ws_url: "wss://test.com".to_string(),
                api_url: None,
                api_key: None,
                api_secret: None,
                contract_address: None,
                enabled: true,
                maker_fee_percent: 0.005,
                taker_fee_percent: 0.01,
                is_on_chain: false,
            },
        ];
        
        let detector = OpportunityDetector::with_exchanges(config, &exchanges);

        let prices = vec![
            PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now()),
            PriceData::new("GMX", "BTC_USDT", 50100.0, 50110.0, 50105.0, Utc::now()),
        ];

        let opportunities = detector.detect_opportunities(&prices, 10000.0);
        assert!(!opportunities.is_empty());

        let opp = &opportunities[0];
        assert_eq!(opp.symbol, "BTC_USDT");
        assert!(opp.spread_percent > 0.1);
    }

    #[test]
    fn test_opportunity_detector_rank_opportunities() {
        let detector = OpportunityDetector::default();

        let mut opportunities = vec![
            ArbitrageOpportunity::new(
                "BTC_USDT", "AZverse", "GMX", 50000.0, 50100.0, 0.2, 20.0, 5.0, 2.0, 0.8,
            ),
            ArbitrageOpportunity::new(
                "ETH_USDT", "AZverse", "Vertex", 3000.0, 3010.0, 0.33, 33.0, 5.0, 2.0, 0.9,
            ),
        ];

        detector.rank_opportunities(&mut opportunities);

        // Higher profit-to-risk ratio should come first
        assert!(opportunities[0].profit_to_risk_ratio() >= opportunities[1].profit_to_risk_ratio());
    }

    #[test]
    fn test_opportunity_detector_select_best() {
        let detector = OpportunityDetector::default();

        let opportunities = vec![
            ArbitrageOpportunity::new(
                "BTC_USDT", "AZverse", "GMX", 50000.0, 50100.0, 0.2, 20.0, 5.0, 2.0, 0.8,
            ),
            ArbitrageOpportunity::new(
                "ETH_USDT", "AZverse", "Vertex", 3000.0, 3010.0, 0.33, 50.0, 5.0, 2.0, 0.9,
            ),
        ];

        let best = detector.select_best_opportunity(&opportunities);
        assert!(best.is_some());
        // ETH opportunity has higher net profit (50-5-2=43 vs 20-5-2=13)
        assert_eq!(best.unwrap().symbol, "ETH_USDT");
    }

    #[test]
    fn test_opportunity_detector_select_best_empty() {
        let detector = OpportunityDetector::default();
        let opportunities: Vec<ArbitrageOpportunity> = vec![];
        let best = detector.select_best_opportunity(&opportunities);
        assert!(best.is_none());
    }

    #[test]
    fn test_calculate_spread_with_price_data() {
        let config = ArbitrageConfig {
            min_spread_percent: 0.1,
            ..Default::default()
        };
        let detector = OpportunityDetector::new(config);

        let az_price = PriceData::new("AZverse", "BTC_USDT", 50000.0, 50010.0, 50005.0, Utc::now());
        let hedge_price = PriceData::new("GMX", "BTC_USDT", 50100.0, 50110.0, 50105.0, Utc::now());

        let result = detector.calculate_spread(&az_price, &hedge_price).unwrap();
        assert!(result.spread_percent > 0.0);
        assert_eq!(result.direction, SpreadDirection::AZverseLower);
        assert!(result.is_profitable);
    }

    // ============================================================================
    // Property-Based Tests
    // ============================================================================

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        // **Feature: perp-arbitrage-bot, Property 4: Spread Calculation Accuracy**
        // **Validates: Requirements 2.1**
        //
        // For any two price values (price_a, price_b) where both are positive,
        // the spread percentage SHALL equal |price_a - price_b| / min(price_a, price_b) * 100.

        /// Property 4a: Spread calculation follows the formula exactly
        #[test]
        fn prop_spread_calculation_formula(
            price_a in 0.01f64..1_000_000.0,
            price_b in 0.01f64..1_000_000.0,
        ) {
            let result = calculate_spread_percent(price_a, price_b);
            prop_assert!(result.is_ok(), "Valid prices should produce valid spread");

            let spread = result.unwrap();
            let expected = (price_a - price_b).abs() / price_a.min(price_b) * 100.0;

            prop_assert!(
                (spread - expected).abs() < 1e-10,
                "Spread {} should equal expected {} for prices ({}, {})",
                spread, expected, price_a, price_b
            );
        }

        /// Property 4b: Spread is symmetric (order of prices doesn't matter)
        #[test]
        fn prop_spread_symmetric(
            price_a in 0.01f64..1_000_000.0,
            price_b in 0.01f64..1_000_000.0,
        ) {
            let spread1 = calculate_spread_percent(price_a, price_b).unwrap();
            let spread2 = calculate_spread_percent(price_b, price_a).unwrap();

            prop_assert!(
                (spread1 - spread2).abs() < 1e-10,
                "Spread should be symmetric: {} vs {}",
                spread1, spread2
            );
        }

        /// Property 4c: Spread is always non-negative
        #[test]
        fn prop_spread_non_negative(
            price_a in 0.01f64..1_000_000.0,
            price_b in 0.01f64..1_000_000.0,
        ) {
            let spread = calculate_spread_percent(price_a, price_b).unwrap();
            prop_assert!(spread >= 0.0, "Spread should be non-negative: {}", spread);
        }

        /// Property 4d: Spread is zero when prices are equal
        #[test]
        fn prop_spread_zero_when_equal(
            price in 0.01f64..1_000_000.0,
        ) {
            let spread = calculate_spread_percent(price, price).unwrap();
            prop_assert!(
                spread.abs() < 1e-10,
                "Spread should be zero when prices are equal: {}",
                spread
            );
        }

        /// Property 4e: Invalid prices (zero or negative) are rejected
        #[test]
        fn prop_invalid_prices_rejected(
            valid_price in 0.01f64..1_000_000.0,
            invalid_price in prop::num::f64::ANY.prop_filter("non-positive", |&x| x <= 0.0 && x.is_finite()),
        ) {
            let result1 = calculate_spread_percent(invalid_price, valid_price);
            let result2 = calculate_spread_percent(valid_price, invalid_price);

            prop_assert!(result1.is_err(), "Invalid price {} should be rejected", invalid_price);
            prop_assert!(result2.is_err(), "Invalid price {} should be rejected", invalid_price);
        }

        /// Property 4f: Spread direction is correct based on price comparison
        #[test]
        fn prop_spread_direction_correct(
            azverse_price in 0.01f64..1_000_000.0,
            hedge_price in 0.01f64..1_000_000.0,
        ) {
            let direction = determine_spread_direction(azverse_price, hedge_price);

            if azverse_price < hedge_price {
                prop_assert_eq!(
                    direction,
                    SpreadDirection::AZverseLower,
                    "When AZverse price {} < hedge price {}, direction should be AZverseLower",
                    azverse_price, hedge_price
                );
            } else {
                prop_assert_eq!(
                    direction,
                    SpreadDirection::AZverseHigher,
                    "When AZverse price {} >= hedge price {}, direction should be AZverseHigher",
                    azverse_price, hedge_price
                );
            }
        }

        // **Feature: perp-arbitrage-bot, Property 6: Net Profit Calculation**
        // **Validates: Requirements 2.3**
        //
        // For any arbitrage opportunity with gross_profit, fees, gas_cost, and slippage,
        // the net_profit SHALL equal gross_profit - fees - gas_cost - slippage.

        /// Property 6a: Net profit follows the formula exactly
        #[test]
        fn prop_net_profit_formula(
            gross_profit in 0.0f64..100_000.0,
            fees in 0.0f64..10_000.0,
            gas_cost in 0.0f64..1_000.0,
            slippage in 0.0f64..5_000.0,
        ) {
            let detector = OpportunityDetector::default();
            let net_profit = detector.calculate_net_profit(gross_profit, fees, gas_cost, slippage);
            let expected = gross_profit - fees - gas_cost - slippage;

            prop_assert!(
                (net_profit - expected).abs() < 1e-10,
                "Net profit {} should equal expected {} (gross={}, fees={}, gas={}, slippage={})",
                net_profit, expected, gross_profit, fees, gas_cost, slippage
            );
        }

        /// Property 6b: Net profit is negative when costs exceed gross profit
        #[test]
        fn prop_net_profit_negative_when_costs_exceed(
            gross_profit in 0.0f64..1_000.0,
            excess in 0.01f64..10_000.0,
        ) {
            let detector = OpportunityDetector::default();
            let total_costs = gross_profit + excess;
            // Distribute costs across fees, gas, and slippage
            let fees = total_costs * 0.5;
            let gas_cost = total_costs * 0.3;
            let slippage = total_costs * 0.2;

            let net_profit = detector.calculate_net_profit(gross_profit, fees, gas_cost, slippage);

            prop_assert!(
                net_profit < 0.0,
                "Net profit {} should be negative when costs ({}) exceed gross profit ({})",
                net_profit, total_costs, gross_profit
            );
        }

        /// Property 6c: Net profit equals gross profit when all costs are zero
        #[test]
        fn prop_net_profit_equals_gross_when_no_costs(
            gross_profit in 0.0f64..100_000.0,
        ) {
            let detector = OpportunityDetector::default();
            let net_profit = detector.calculate_net_profit(gross_profit, 0.0, 0.0, 0.0);

            prop_assert!(
                (net_profit - gross_profit).abs() < 1e-10,
                "Net profit {} should equal gross profit {} when costs are zero",
                net_profit, gross_profit
            );
        }

        /// Property 6d: Gross profit calculation is correct
        #[test]
        fn prop_gross_profit_formula(
            position_size in 100.0f64..1_000_000.0,
            spread_percent in 0.01f64..10.0,
        ) {
            let detector = OpportunityDetector::default();
            let gross_profit = detector.calculate_gross_profit(position_size, spread_percent);
            let expected = position_size * spread_percent / 100.0;

            prop_assert!(
                (gross_profit - expected).abs() < 1e-10,
                "Gross profit {} should equal expected {} (size={}, spread={}%)",
                gross_profit, expected, position_size, spread_percent
            );
        }

        // **Feature: perp-arbitrage-bot, Property 5: Arbitrage Signal Generation**
        // **Validates: Requirements 2.2, 2.3**
        //
        // For any spread value and configured threshold, an arbitrage signal SHALL be
        // generated if and only if spread > threshold AND expected net profit > 0.

        /// Property 5a: Signal generated when both conditions are met
        #[test]
        fn prop_signal_generated_when_conditions_met(
            threshold in 0.01f64..5.0,
            spread_excess in 0.01f64..5.0,
            net_profit in 0.01f64..10_000.0,
        ) {
            let config = ArbitrageConfig {
                min_spread_percent: threshold,
                ..Default::default()
            };
            let detector = OpportunityDetector::new(config);

            let spread = threshold + spread_excess;
            let should_signal = detector.should_generate_signal(spread, net_profit);

            prop_assert!(
                should_signal,
                "Signal should be generated when spread {} > threshold {} AND net_profit {} > 0",
                spread, threshold, net_profit
            );
        }

        /// Property 5b: No signal when spread is below threshold
        #[test]
        fn prop_no_signal_when_spread_below_threshold(
            threshold in 0.1f64..5.0,
            spread_ratio in 0.0f64..0.99,
            net_profit in 0.01f64..10_000.0,
        ) {
            let config = ArbitrageConfig {
                min_spread_percent: threshold,
                ..Default::default()
            };
            let detector = OpportunityDetector::new(config);

            let spread = threshold * spread_ratio;
            let should_signal = detector.should_generate_signal(spread, net_profit);

            prop_assert!(
                !should_signal,
                "Signal should NOT be generated when spread {} <= threshold {} (even with positive profit {})",
                spread, threshold, net_profit
            );
        }

        /// Property 5c: No signal when net profit is non-positive
        #[test]
        fn prop_no_signal_when_profit_non_positive(
            threshold in 0.01f64..5.0,
            spread_excess in 0.01f64..5.0,
            loss in 0.0f64..10_000.0,
        ) {
            let config = ArbitrageConfig {
                min_spread_percent: threshold,
                ..Default::default()
            };
            let detector = OpportunityDetector::new(config);

            let spread = threshold + spread_excess;
            let net_profit = -loss; // Non-positive profit
            let should_signal = detector.should_generate_signal(spread, net_profit);

            prop_assert!(
                !should_signal,
                "Signal should NOT be generated when net_profit {} <= 0 (even with spread {} > threshold {})",
                net_profit, spread, threshold
            );
        }

        /// Property 5d: Signal generation is deterministic
        #[test]
        fn prop_signal_generation_deterministic(
            threshold in 0.01f64..5.0,
            spread in 0.0f64..10.0,
            net_profit in -5_000.0f64..10_000.0,
        ) {
            let config = ArbitrageConfig {
                min_spread_percent: threshold,
                ..Default::default()
            };
            let detector = OpportunityDetector::new(config);

            let result1 = detector.should_generate_signal(spread, net_profit);
            let result2 = detector.should_generate_signal(spread, net_profit);

            prop_assert_eq!(
                result1, result2,
                "Signal generation should be deterministic for same inputs"
            );
        }

        // **Feature: perp-arbitrage-bot, Property 7: Opportunity Selection Optimality**
        // **Validates: Requirements 2.5**
        //
        // For any non-empty list of profitable arbitrage opportunities, the selected
        // opportunity SHALL have the maximum net_profit among all opportunities in the list.

        /// Property 7a: Selected opportunity has maximum net profit
        #[test]
        fn prop_selected_opportunity_has_max_profit(
            num_opportunities in 1usize..10,
            base_profit in 10.0f64..1000.0,
        ) {
            let detector = OpportunityDetector::default();

            // Generate opportunities with varying net profits
            let opportunities: Vec<ArbitrageOpportunity> = (0..num_opportunities)
                .map(|i| {
                    let profit = base_profit + (i as f64 * 10.0);
                    ArbitrageOpportunity::new(
                        format!("PAIR_{}", i),
                        "AZverse",
                        "GMX",
                        50000.0,
                        50100.0,
                        0.2,
                        profit + 10.0, // expected profit
                        5.0,           // fees
                        2.0,           // gas
                        0.8,
                    )
                })
                .collect();

            let selected = detector.select_best_opportunity(&opportunities);
            prop_assert!(selected.is_some(), "Should select an opportunity from non-empty list");

            let selected = selected.unwrap();
            let max_profit = opportunities
                .iter()
                .filter(|o| o.is_profitable())
                .map(|o| o.net_profit_usd)
                .fold(f64::NEG_INFINITY, f64::max);

            prop_assert!(
                (selected.net_profit_usd - max_profit).abs() < 1e-10,
                "Selected opportunity net profit {} should equal max profit {}",
                selected.net_profit_usd, max_profit
            );
        }

        /// Property 7b: No opportunity selected from empty list
        #[test]
        fn prop_no_selection_from_empty_list(_dummy in 0..1i32) {
            let detector = OpportunityDetector::default();
            let opportunities: Vec<ArbitrageOpportunity> = vec![];

            let selected = detector.select_best_opportunity(&opportunities);
            prop_assert!(selected.is_none(), "Should not select from empty list");
        }

        /// Property 7c: No opportunity selected when all are unprofitable
        #[test]
        fn prop_no_selection_when_all_unprofitable(
            num_opportunities in 1usize..10,
        ) {
            let detector = OpportunityDetector::default();

            // Generate opportunities with negative net profits
            let opportunities: Vec<ArbitrageOpportunity> = (0..num_opportunities)
                .map(|i| {
                    ArbitrageOpportunity::new(
                        format!("PAIR_{}", i),
                        "AZverse",
                        "GMX",
                        50000.0,
                        50010.0,
                        0.02,
                        5.0,   // expected profit (low)
                        10.0,  // fees (high, making net negative)
                        5.0,   // gas
                        0.5,
                    )
                })
                .collect();

            let selected = detector.select_best_opportunity(&opportunities);
            prop_assert!(
                selected.is_none(),
                "Should not select when all opportunities are unprofitable"
            );
        }

        /// Property 7d: Ranking sorts by profit-to-risk ratio descending
        #[test]
        fn prop_ranking_sorts_by_profit_ratio(
            num_opportunities in 2usize..10,
        ) {
            let detector = OpportunityDetector::default();

            // Generate opportunities with varying profit ratios
            let mut opportunities: Vec<ArbitrageOpportunity> = (0..num_opportunities)
                .map(|i| {
                    let profit = 50.0 + (i as f64 * 20.0);
                    let fees = 5.0 + (i as f64 * 2.0);
                    ArbitrageOpportunity::new(
                        format!("PAIR_{}", i),
                        "AZverse",
                        "GMX",
                        50000.0,
                        50100.0,
                        0.2,
                        profit,
                        fees,
                        2.0,
                        0.8,
                    )
                })
                .collect();

            detector.rank_opportunities(&mut opportunities);

            // Verify sorted in descending order by profit-to-risk ratio
            for i in 1..opportunities.len() {
                let prev_ratio = opportunities[i - 1].profit_to_risk_ratio();
                let curr_ratio = opportunities[i].profit_to_risk_ratio();
                prop_assert!(
                    prev_ratio >= curr_ratio,
                    "Opportunities should be sorted by profit-to-risk ratio descending: {} >= {}",
                    prev_ratio, curr_ratio
                );
            }
        }
    }

}
