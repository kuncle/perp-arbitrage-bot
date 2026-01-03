//! Volume Farming Backtest CLI
//!
//! Run backtest for low-cost volume farming strategy on AZverse and Paradex.
//!
//! Usage:
//!   cargo run --bin volume_farming -- [OPTIONS]
//!
//! Options:
//!   --min-spread      Minimum spread to open (%), default: 0.10
//!   --exit-spread     Exit spread threshold (%), default: 0.02
//!   --position-size   Position size (USD), default: 500
//!   --max-hold        Max hold time (seconds), default: 300
//!   --cooldown        Trade cooldown (seconds), default: 30
//!   --mode            Config mode: default, minimum_cost, aggressive
//!   --days            Number of days to simulate, default: 7
//!   --sweep           Run parameter sweep optimization
//!   --real-data       Use real data from database (requires DB connection)

use chrono::{Duration, Utc};
use perp_arbitrage_bot::{
    config::{DatabaseConfig, ExchangeConfig},
    storage::DataStore,
    trading::{FarmingBacktestResult, FarmingBacktester, VolumeFarmingConfig},
    types::PriceData,
};
use rand::Rng;
use std::env;

#[tokio::main]
async fn main() {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    // Load .env file
    let _ = dotenvy::dotenv();

    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║        Volume Farming Backtest - AZverse & Paradex           ║");
    println!("╚══════════════════════════════════════════════════════════════╝");
    println!();

    let args: Vec<String> = env::args().collect();
    let (config, days) = parse_args(&args);
    let sweep_mode = args.iter().any(|a| a == "--sweep");
    let use_real_data = args.iter().any(|a| a == "--real-data");

    // Create exchange configs
    let exchanges = create_exchange_configs();

    if sweep_mode {
        run_parameter_sweep(&exchanges, days, use_real_data).await;
    } else {
        run_single_backtest(&config, &exchanges, days, use_real_data).await;
    }
}

fn parse_args(args: &[String]) -> (VolumeFarmingConfig, i64) {
    let mut config = VolumeFarmingConfig::default();
    let mut days = 7i64;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--min-spread" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        config.min_spread_percent = val;
                    }
                    i += 1;
                }
            }
            "--exit-spread" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        config.exit_spread_percent = val;
                    }
                    i += 1;
                }
            }
            "--position-size" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        config.position_size_usd = val;
                    }
                    i += 1;
                }
            }
            "--max-hold" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        config.max_hold_time_secs = val;
                    }
                    i += 1;
                }
            }
            "--cooldown" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        config.trade_cooldown_secs = val;
                    }
                    i += 1;
                }
            }
            "--days" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        days = val;
                    }
                    i += 1;
                }
            }
            "--mode" => {
                if i + 1 < args.len() {
                    config = match args[i + 1].as_str() {
                        "minimum_cost" => VolumeFarmingConfig::minimum_cost(),
                        "aggressive" => VolumeFarmingConfig::aggressive_volume(),
                        _ => VolumeFarmingConfig::default(),
                    };
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    (config, days)
}

fn create_exchange_configs() -> Vec<ExchangeConfig> {
    use perp_arbitrage_bot::config::ExchangeType;

    vec![
        ExchangeConfig {
            name: "AZverse".to_string(),
            exchange_type: ExchangeType::AZverse,
            ws_url: "wss://fstream.azverse.xyz/ws/market".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.02,
            taker_fee_percent: 0.05,
            is_on_chain: false,
        },
        ExchangeConfig {
            name: "Paradex".to_string(),
            exchange_type: ExchangeType::Paradex,
            ws_url: "wss://ws.api.prod.paradex.trade/v1".to_string(),
            api_url: None,
            api_key: None,
            api_secret: None,
            contract_address: None,
            enabled: true,
            maker_fee_percent: 0.02,
            taker_fee_percent: 0.05,
            is_on_chain: false,
        },
    ]
}


/// Load real price data from database
async fn load_real_price_data(days: i64) -> Result<Vec<PriceData>, String> {
    println!("📥 Loading real price data from database...");
    println!("   ⚠️  Requires: price_snapshots table with historical data");
    println!("   ⚠️  Run the bot first to collect price data");
    println!();

    // Load database config from environment
    let db_config = DatabaseConfig {
        host: env::var("DB_HOST").unwrap_or_else(|_| "localhost".to_string()),
        port: env::var("DB_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3306),
        username: env::var("DB_USERNAME").unwrap_or_else(|_| "root".to_string()),
        password: env::var("DB_PASSWORD").unwrap_or_default(),
        database: env::var("DB_DATABASE").unwrap_or_else(|_| "arbitrage_bot".to_string()),
    };

    let mut store = DataStore::new(db_config);
    store
        .connect()
        .await
        .map_err(|e| format!("Database connection failed: {}", e))?;

    let end_time = Utc::now();
    let start_time = end_time - Duration::days(days);

    let mut all_prices = Vec::new();

    // Load prices for each exchange and symbol combination
    let exchanges = ["AZverse", "Paradex"];
    let symbols = ["BTC_USDT", "ETH_USDT", "BTC/USD", "ETH/USD"];

    for exchange in &exchanges {
        for symbol in &symbols {
            match store
                .get_price_history(symbol, exchange, start_time, end_time)
                .await
            {
                Ok(snapshots) => {
                    println!(
                        "   Loaded {} snapshots for {}:{}",
                        snapshots.len(),
                        exchange,
                        symbol
                    );
                    for snapshot in snapshots {
                        all_prices.push(PriceData::new(
                            &snapshot.exchange,
                            &snapshot.symbol,
                            snapshot.bid,
                            snapshot.ask,
                            snapshot.last,
                            snapshot.timestamp,
                        ));
                    }
                }
                Err(e) => {
                    println!(
                        "   ⚠️  Failed to load {}:{}: {}",
                        exchange, symbol, e
                    );
                }
            }
        }
    }

    if all_prices.is_empty() {
        return Err(
            "No price data found in database. Run the bot first to collect historical prices."
                .to_string(),
        );
    }

    // Sort by timestamp
    all_prices.sort_by_key(|p| p.timestamp);

    println!("   Total: {} price snapshots loaded", all_prices.len());
    println!();

    Ok(all_prices)
}

async fn run_single_backtest(
    config: &VolumeFarmingConfig,
    exchanges: &[ExchangeConfig],
    days: i64,
    use_real_data: bool,
) {
    println!("📊 Volume Farming Configuration:");
    println!("   Min Spread:      {:.2}%", config.min_spread_percent);
    println!("   Exit Spread:     {:.2}%", config.exit_spread_percent);
    println!("   Position Size:   ${:.2}", config.position_size_usd);
    println!("   Max Hold Time:   {}s", config.max_hold_time_secs);
    println!("   Trade Cooldown:  {}s", config.trade_cooldown_secs);
    println!("   Use Maker Orders: {}", config.use_maker_orders);
    println!("   Target Exchanges: {:?}", config.target_exchanges);
    println!(
        "   Data Source:     {}",
        if use_real_data {
            "Real (Database)"
        } else {
            "Simulated"
        }
    );
    println!();

    // Calculate expected costs
    let maker_fee = 0.02; // Both exchanges have 0.02% maker fee
    let round_trip_cost = config.calculate_round_trip_cost(maker_fee);
    println!("💰 Cost Analysis:");
    println!("   Maker Fee (each): {:.2}%", maker_fee);
    println!("   Round Trip Cost:  {:.2}%", round_trip_cost);
    println!("   Break-even Spread: {:.2}%", round_trip_cost);
    println!();

    // Load price data
    let price_data = if use_real_data {
        match load_real_price_data(days).await {
            Ok(data) => data,
            Err(e) => {
                println!("❌ Error: {}", e);
                println!();
                println!("💡 Tip: Use simulated data first, or run the bot to collect real data:");
                println!("   cargo run --bin volume_farming -- --days 7");
                println!();
                println!("   To collect real data, run the main bot:");
                println!("   DRY_RUN=true cargo run --release");
                return;
            }
        }
    } else {
        println!("📥 Generating {} days of simulated price data...", days);
        let data = generate_demo_price_data(days, config);
        println!("   Generated {} price snapshots", data.len());
        println!();
        data
    };

    // Run backtest
    println!("🔄 Running backtest...");
    let backtester = FarmingBacktester::with_exchanges(config.clone(), exchanges);
    let result = backtester.run(&price_data);

    // Print results
    print_results(&result, use_real_data);
}

async fn run_parameter_sweep(exchanges: &[ExchangeConfig], days: i64, use_real_data: bool) {
    println!("🔍 Running Parameter Sweep Optimization...");
    println!(
        "   Data Source: {}",
        if use_real_data {
            "Real (Database)"
        } else {
            "Simulated"
        }
    );
    println!();

    let min_spread_values = vec![0.06, 0.08, 0.10, 0.12, 0.15];
    let exit_spread_values = vec![0.01, 0.02, 0.03];
    let position_size_values = vec![500.0, 1000.0, 2000.0];
    let max_hold_values = vec![180, 300, 600];

    let total_combinations = min_spread_values.len()
        * exit_spread_values.len()
        * position_size_values.len()
        * max_hold_values.len();
    println!("   Testing {} parameter combinations...", total_combinations);
    println!();

    // Load price data once
    let base_config = VolumeFarmingConfig::default();
    let price_data = if use_real_data {
        match load_real_price_data(days).await {
            Ok(data) => data,
            Err(e) => {
                println!("❌ Error: {}", e);
                println!();
                println!("💡 Falling back to simulated data...");
                generate_demo_price_data(days, &base_config)
            }
        }
    } else {
        generate_demo_price_data(days, &base_config)
    };

    let mut results: Vec<(VolumeFarmingConfig, FarmingBacktestResult)> = Vec::new();

    for &min_spread in &min_spread_values {
        for &exit_spread in &exit_spread_values {
            if exit_spread >= min_spread {
                continue;
            }
            for &position_size in &position_size_values {
                for &max_hold in &max_hold_values {
                    let config = VolumeFarmingConfig {
                        min_spread_percent: min_spread,
                        exit_spread_percent: exit_spread,
                        position_size_usd: position_size,
                        max_hold_time_secs: max_hold,
                        ..VolumeFarmingConfig::default()
                    };

                    let backtester = FarmingBacktester::with_exchanges(config.clone(), exchanges);
                    let result = backtester.run(&price_data);
                    results.push((config, result));
                }
            }
        }
    }

    // Sort by net PnL (best first)
    results.sort_by(|a, b| {
        b.1.metrics
            .net_pnl_usd
            .partial_cmp(&a.1.metrics.net_pnl_usd)
            .unwrap()
    });

    // Print top 10 results
    println!("╔═══════════════════════════════════════════════════════════════════════════════════════════╗");
    println!("║                              Top 10 Parameter Combinations                                 ║");
    println!("╠═══════════════════════════════════════════════════════════════════════════════════════════╣");
    println!("║ Rank │ MinSprd │ ExitSprd │ PosSize │ MaxHold │ Trades │ Volume($) │ Net PnL │ Cost/1K$ ║");
    println!("╠═══════════════════════════════════════════════════════════════════════════════════════════╣");

    for (i, (config, result)) in results.iter().take(10).enumerate() {
        let m = &result.metrics;
        println!(
            "║ {:>4} │ {:>6.2}% │ {:>7.2}% │ ${:>6.0} │ {:>6}s │ {:>6} │ {:>9.0} │ ${:>6.2} │ ${:>6.2} ║",
            i + 1,
            config.min_spread_percent,
            config.exit_spread_percent,
            config.position_size_usd,
            config.max_hold_time_secs,
            m.total_trades,
            m.total_volume_usd,
            m.net_pnl_usd,
            m.cost_per_1000_volume
        );
    }
    println!("╚═══════════════════════════════════════════════════════════════════════════════════════════╝");

    // Print best result details
    if let Some((best_config, best_result)) = results.first() {
        println!();
        println!("🏆 Best Configuration:");
        println!("   Min Spread:     {:.2}%", best_config.min_spread_percent);
        println!("   Exit Spread:    {:.2}%", best_config.exit_spread_percent);
        println!("   Position Size:  ${:.0}", best_config.position_size_usd);
        println!("   Max Hold Time:  {}s", best_config.max_hold_time_secs);
        println!();
        print_results(best_result, use_real_data);
    }

    // Also show lowest cost configuration
    results.sort_by(|a, b| {
        a.1.metrics
            .cost_per_1000_volume
            .partial_cmp(&b.1.metrics.cost_per_1000_volume)
            .unwrap()
    });

    if let Some((lowest_cost_config, lowest_cost_result)) = results.first() {
        if lowest_cost_result.metrics.total_trades > 0 {
            println!();
            println!("💰 Lowest Cost Configuration:");
            println!(
                "   Min Spread:     {:.2}%",
                lowest_cost_config.min_spread_percent
            );
            println!(
                "   Exit Spread:    {:.2}%",
                lowest_cost_config.exit_spread_percent
            );
            println!(
                "   Position Size:  ${:.0}",
                lowest_cost_config.position_size_usd
            );
            println!(
                "   Max Hold Time:  {}s",
                lowest_cost_config.max_hold_time_secs
            );
            println!(
                "   Cost per $1000: ${:.4}",
                lowest_cost_result.metrics.cost_per_1000_volume
            );
        }
    }
}


fn print_results(result: &FarmingBacktestResult, use_real_data: bool) {
    let m = &result.metrics;

    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║              Volume Farming Backtest Results                 ║");
    if use_real_data {
        println!("║                    (Using Real Data)                         ║");
    } else {
        println!("║                  (Using Simulated Data)                      ║");
    }
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Volume Statistics                                            ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!(
        "║ Total Trades:        {:>12}                            ║",
        m.total_trades
    );
    println!(
        "║ Total Volume:        ${:>11.2}                          ║",
        m.total_volume_usd
    );
    println!(
        "║ Avg Volume/Trade:    ${:>11.2}                          ║",
        if m.total_trades > 0 {
            m.total_volume_usd / m.total_trades as f64
        } else {
            0.0
        }
    );
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Cost Analysis                                                ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!(
        "║ Total Fees Paid:     ${:>11.2}                          ║",
        m.total_fees_usd
    );
    println!(
        "║ Spread PnL:          ${:>11.2}                          ║",
        m.total_spread_pnl_usd
    );
    println!(
        "║ Net PnL:             ${:>11.2}                          ║",
        m.net_pnl_usd
    );
    println!(
        "║ Cost per $1000 Vol:  ${:>11.4}                          ║",
        m.cost_per_1000_volume
    );
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Trade Performance                                            ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!(
        "║ Win Rate:            {:>12.1}%                          ║",
        m.win_rate * 100.0
    );
    println!(
        "║ Avg Spread Captured: {:>12.4}%                          ║",
        m.avg_spread_captured
    );
    println!(
        "║ Avg Hold Time:       {:>12.0}s                          ║",
        m.avg_hold_time_secs
    );
    println!(
        "║ Spread Closes:       {:>12}                            ║",
        m.spread_closes
    );
    println!(
        "║ Timeout Closes:      {:>12}                            ║",
        m.timeout_closes
    );
    println!("╚══════════════════════════════════════════════════════════════╝");

    // Print recent trades
    if !result.trades.is_empty() {
        println!();
        println!("📋 Recent Trades (last 10):");
        println!("┌────────────────────┬──────────┬──────────┬─────────┬─────────┬──────────┬──────────┐");
        println!("│ Time               │ Long@    │ Short@   │ Entry%  │ Exit%   │ Net PnL  │ Reason   │");
        println!("├────────────────────┼──────────┼──────────┼─────────┼─────────┼──────────┼──────────┤");

        for trade in result.trades.iter().rev().take(10) {
            let reason_str = match trade.close_reason {
                perp_arbitrage_bot::trading::FarmingCloseReason::SpreadConverged => "Spread",
                perp_arbitrage_bot::trading::FarmingCloseReason::Timeout => "Timeout",
                perp_arbitrage_bot::trading::FarmingCloseReason::Manual => "Manual",
                perp_arbitrage_bot::trading::FarmingCloseReason::StopLoss => "StopLoss",
            };
            println!(
                "│ {} │ {:>8} │ {:>8} │ {:>6.2}% │ {:>6.2}% │ ${:>7.2} │ {:>8} │",
                trade.entry_time.format("%Y-%m-%d %H:%M"),
                trade.long_exchange,
                trade.short_exchange,
                trade.entry_spread,
                trade.exit_spread,
                trade.net_pnl,
                reason_str
            );
        }
        println!("└────────────────────┴──────────┴──────────┴─────────┴─────────┴──────────┴──────────┘");
    }

    // Summary
    println!();
    if m.net_pnl_usd >= 0.0 {
        println!(
            "✅ Strategy is PROFITABLE: Generated ${:.2} volume with ${:.2} profit",
            m.total_volume_usd, m.net_pnl_usd
        );
    } else {
        println!(
            "⚠️  Strategy has COST: Generated ${:.2} volume with ${:.2} cost",
            m.total_volume_usd,
            m.net_pnl_usd.abs()
        );
    }
    println!(
        "   Effective cost: ${:.4} per $1000 volume",
        m.cost_per_1000_volume
    );

    if !use_real_data {
        println!();
        println!("💡 Note: Results are based on simulated data.");
        println!("   For more accurate results, use --real-data flag with historical data from DB.");
    }
}

/// Generate demo price data simulating AZverse and Paradex
fn generate_demo_price_data(days: i64, config: &VolumeFarmingConfig) -> Vec<PriceData> {
    let mut rng = rand::thread_rng();
    let mut data = Vec::new();

    let end_time = Utc::now();
    let start_time = end_time - Duration::days(days);
    let mut current_time = start_time;

    // Base prices for BTC and ETH
    let mut btc_base = 95000.0;
    let mut eth_base = 3500.0;

    while current_time < end_time {
        // Random walk for base prices
        btc_base += rng.gen_range(-50.0..50.0);
        eth_base += rng.gen_range(-5.0..5.0);

        // Generate prices for both exchanges
        for symbol in &["BTC_USDT", "ETH_USDT"] {
            let base_price = if *symbol == "BTC_USDT" {
                btc_base
            } else {
                eth_base
            };

            // AZverse price with small noise
            let az_noise = rng.gen_range(-0.0005..0.0005);
            let az_price = base_price * (1.0 + az_noise);

            // Paradex price - sometimes with spread opportunity
            let pdx_noise = rng.gen_range(-0.0005..0.0005);
            let mut pdx_price = base_price * (1.0 + pdx_noise);

            // 8% chance to create a spread opportunity
            if rng.gen_bool(0.08) {
                // Create spread between min_spread and min_spread + 0.1%
                let spread_pct = rng
                    .gen_range(config.min_spread_percent..(config.min_spread_percent + 0.1));
                let direction: f64 = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
                pdx_price = az_price * (1.0 + direction * spread_pct / 100.0);
            }

            // AZverse snapshot
            data.push(PriceData::new(
                "AZverse",
                symbol.to_string(),
                az_price * 0.9999,
                az_price * 1.0001,
                az_price,
                current_time,
            ));

            // Paradex snapshot (convert symbol format)
            let pdx_symbol = symbol.replace("_USDT", "/USD");
            data.push(PriceData::new(
                "Paradex",
                pdx_symbol,
                pdx_price * 0.9999,
                pdx_price * 1.0001,
                pdx_price,
                current_time,
            ));
        }

        // Advance time by 1-5 seconds (simulating real data frequency)
        current_time = current_time + Duration::seconds(rng.gen_range(1..5));
    }

    data
}
