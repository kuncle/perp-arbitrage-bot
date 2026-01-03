//! Backtest CLI - Run historical strategy validation
//!
//! Usage:
//!   cargo run --bin backtest -- [OPTIONS]
//!
//! Options:
//!   --start-date    Start date (YYYY-MM-DD), default: 30 days ago
//!   --end-date      End date (YYYY-MM-DD), default: today
//!   --capital       Initial capital (USD), default: 10000
//!   --min-spread    Minimum spread threshold (%), default: 0.1
//!   --exit-spread   Exit spread threshold (%), default: 0.02
//!   --position-size Position size (% of capital), default: 10
//!   --sweep         Run parameter sweep optimization
//!   --csv           Export results to CSV file

use chrono::{Duration, NaiveDate, Utc};
use perp_arbitrage_bot::{
    backtest::{BacktestConfig, BacktestEngine, BacktestResult, ParameterSweep},
    storage::PriceSnapshot,
};
use std::env;

fn main() {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║           Perpetual Arbitrage Bot - Backtest Engine          ║");
    println!("╚══════════════════════════════════════════════════════════════╝");
    println!();

    // Parse command line arguments
    let args: Vec<String> = env::args().collect();
    let config = parse_args(&args);

    // Check for sweep mode
    let sweep_mode = args.iter().any(|a| a == "--sweep");

    if sweep_mode {
        run_parameter_sweep(&config);
    } else {
        run_single_backtest(&config);
    }
}

fn parse_args(args: &[String]) -> BacktestConfig {
    let mut start_date = Utc::now() - Duration::days(30);
    let mut end_date = Utc::now();
    let mut initial_capital = 10000.0;
    let mut min_spread = 0.1;
    let mut exit_spread = 0.02;
    let mut position_size = 10.0;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--start-date" => {
                if i + 1 < args.len() {
                    if let Ok(date) = NaiveDate::parse_from_str(&args[i + 1], "%Y-%m-%d") {
                        start_date = date.and_hms_opt(0, 0, 0).unwrap().and_utc();
                    }
                    i += 1;
                }
            }
            "--end-date" => {
                if i + 1 < args.len() {
                    if let Ok(date) = NaiveDate::parse_from_str(&args[i + 1], "%Y-%m-%d") {
                        end_date = date.and_hms_opt(23, 59, 59).unwrap().and_utc();
                    }
                    i += 1;
                }
            }
            "--capital" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        initial_capital = val;
                    }
                    i += 1;
                }
            }
            "--min-spread" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        min_spread = val;
                    }
                    i += 1;
                }
            }
            "--exit-spread" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        exit_spread = val;
                    }
                    i += 1;
                }
            }
            "--position-size" => {
                if i + 1 < args.len() {
                    if let Ok(val) = args[i + 1].parse() {
                        position_size = val;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let mut config = BacktestConfig::new(start_date, end_date, initial_capital);
    config.arbitrage_config.min_spread_percent = min_spread;
    config.arbitrage_config.exit_spread_percent = exit_spread;
    config.position_size_percent = position_size;
    // Lower fees for demo (Arbitrum has very low gas)
    config.fee_percent = 0.05;  // 0.05% per trade
    config.gas_cost_usd = 0.5;  // $0.50 gas per tx
    config
}

fn run_single_backtest(config: &BacktestConfig) {
    println!("📊 Backtest Configuration:");
    println!("   Start Date:     {}", config.start_date.format("%Y-%m-%d"));
    println!("   End Date:       {}", config.end_date.format("%Y-%m-%d"));
    println!("   Initial Capital: ${:.2}", config.initial_capital);
    println!("   Min Spread:     {:.2}%", config.arbitrage_config.min_spread_percent);
    println!("   Exit Spread:    {:.2}%", config.arbitrage_config.exit_spread_percent);
    println!("   Position Size:  {:.1}%", config.position_size_percent);
    println!();

    // Load price data (demo mode with generated data)
    println!("📥 Loading price data...");
    let price_data = generate_demo_price_data(config);
    println!("   Loaded {} price snapshots", price_data.len());
    println!();

    // Run backtest
    println!("🔄 Running backtest...");
    let engine = match BacktestEngine::new(config.clone()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("❌ Failed to create backtest engine: {}", e);
            return;
        }
    };

    let result = match engine.run(&price_data) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("❌ Backtest failed: {}", e);
            return;
        }
    };

    // Print results
    print_results(&result);
}

fn run_parameter_sweep(base_config: &BacktestConfig) {
    println!("🔍 Running Parameter Sweep Optimization...");
    println!();

    let sweep = ParameterSweep {
        min_spread_values: vec![0.05, 0.1, 0.15, 0.2, 0.25],
        exit_spread_values: vec![0.01, 0.02, 0.03, 0.05],
        position_size_values: vec![5.0, 10.0, 15.0, 20.0],
    };

    let combinations = sweep.combinations();
    println!("   Testing {} parameter combinations...", combinations.len());
    println!();

    let price_data = generate_demo_price_data(base_config);
    let mut results: Vec<(f64, f64, f64, BacktestResult)> = Vec::new();

    for (min_spread, exit_spread, position_size) in combinations {
        let mut config = base_config.clone();
        config.arbitrage_config.min_spread_percent = min_spread;
        config.arbitrage_config.exit_spread_percent = exit_spread;
        config.position_size_percent = position_size;

        if let Ok(engine) = BacktestEngine::new(config) {
            if let Ok(result) = engine.run(&price_data) {
                results.push((min_spread, exit_spread, position_size, result));
            }
        }
    }

    // Sort by total PnL
    results.sort_by(|a, b| b.3.metrics.total_pnl.partial_cmp(&a.3.metrics.total_pnl).unwrap());

    // Print top 10 results
    println!("╔════════════════════════════════════════════════════════════════════════════╗");
    println!("║                        Top 10 Parameter Combinations                        ║");
    println!("╠════════════════════════════════════════════════════════════════════════════╣");
    println!("║ Rank │ Min Spread │ Exit Spread │ Pos Size │ Trades │ Win Rate │ Total PnL ║");
    println!("╠════════════════════════════════════════════════════════════════════════════╣");

    for (i, (min_spread, exit_spread, position_size, result)) in results.iter().take(10).enumerate() {
        println!(
            "║ {:>4} │ {:>9.2}% │ {:>10.2}% │ {:>7.1}% │ {:>6} │ {:>7.1}% │ ${:>8.2} ║",
            i + 1,
            min_spread,
            exit_spread,
            position_size,
            result.metrics.total_trades,
            result.metrics.win_rate * 100.0,
            result.metrics.total_pnl
        );
    }
    println!("╚════════════════════════════════════════════════════════════════════════════╝");

    // Print best result details
    if let Some((min_spread, exit_spread, position_size, best)) = results.first() {
        println!();
        println!("🏆 Best Configuration:");
        println!("   Min Spread:    {:.2}%", min_spread);
        println!("   Exit Spread:   {:.2}%", exit_spread);
        println!("   Position Size: {:.1}%", position_size);
        println!();
        print_results(best);
    }
}

fn print_results(result: &BacktestResult) {
    let m = &result.metrics;

    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║                     Backtest Results                         ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Performance Summary                                          ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Initial Capital:     ${:>12.2}                          ║", result.config.initial_capital);
    println!("║ Final Capital:       ${:>12.2}                          ║", m.final_capital);
    println!("║ Total Return:        {:>12.2}%                          ║", m.return_percent);
    println!("║ Total PnL:           ${:>12.2}                          ║", m.total_pnl);
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Trade Statistics                                             ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Total Trades:        {:>12}                            ║", m.total_trades);
    println!("║ Winning Trades:      {:>12}                            ║", m.winning_trades);
    println!("║ Losing Trades:       {:>12}                            ║", m.losing_trades);
    println!("║ Win Rate:            {:>12.2}%                          ║", m.win_rate * 100.0);
    println!("║ Avg Trade PnL:       ${:>12.2}                          ║", m.avg_trade_pnl);
    println!("║ Avg Winner:          ${:>12.2}                          ║", m.avg_winner);
    println!("║ Avg Loser:           ${:>12.2}                          ║", m.avg_loser);
    println!("║ Avg Duration:        {:>12.0}s                          ║", m.avg_trade_duration_secs);
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Risk Metrics                                                 ║");
    println!("╠══════════════════════════════════════════════════════════════╣");
    println!("║ Max Drawdown:        ${:>12.2}                          ║", m.max_drawdown);
    println!("║ Max Drawdown %:      {:>12.2}%                          ║", m.max_drawdown_percent);
    println!("║ Sharpe Ratio:        {:>12.2}                           ║", m.sharpe_ratio);
    println!("║ Profit Factor:       {:>12.2}                           ║", if m.profit_factor.is_infinite() { 999.99 } else { m.profit_factor });
    println!("╚══════════════════════════════════════════════════════════════╝");

    // Print recent trades
    if !result.trades.is_empty() {
        println!();
        println!("📋 Recent Trades (last 10):");
        println!("┌────────────────────┬────────────┬────────────┬────────────┬──────────┐");
        println!("│ Time               │ Long@      │ Short@     │ Spread     │ PnL      │");
        println!("├────────────────────┼────────────┼────────────┼────────────┼──────────┤");

        for trade in result.trades.iter().rev().take(10) {
            let pnl_str = trade.net_pnl.map(|p| format!("${:.2}", p)).unwrap_or_else(|| "Open".to_string());
            let exit_spread = trade.exit_spread.map(|s| format!("{:.2}%", s)).unwrap_or_else(|| "-".to_string());
            println!(
                "│ {} │ {:>10} │ {:>10} │ {:>10} │ {:>8} │",
                trade.entry_time.format("%Y-%m-%d %H:%M"),
                trade.long_exchange,
                trade.short_exchange,
                exit_spread,
                pnl_str
            );
        }
        println!("└────────────────────┴────────────┴────────────┴────────────┴──────────┘");
    }
}

/// Generate demo price data for testing
/// In production, this would load from database
fn generate_demo_price_data(config: &BacktestConfig) -> Vec<PriceSnapshot> {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut data = Vec::new();

    let mut current_time = config.start_date;
    let base_price = 50000.0;

    while current_time < config.end_date {
        // Base prices with small random noise
        let noise_az = rng.gen_range(-5.0..5.0);
        let noise_bn = rng.gen_range(-5.0..5.0);
        
        let mut azverse_price = base_price + noise_az;
        let binance_price = base_price + noise_bn;

        // 5% chance to create a spread opportunity
        if rng.gen_bool(0.05) {
            // Create spread of 0.1% to 0.3%
            let spread_bps = rng.gen_range(10.0..30.0);
            let spread_direction: f64 = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
            azverse_price = binance_price * (1.0 + spread_direction * spread_bps / 10000.0);
        }

        // AZverse snapshot
        data.push(PriceSnapshot {
            exchange: "AZverse".to_string(),
            symbol: "BTC_USDT".to_string(),
            bid: azverse_price * 0.9999,
            ask: azverse_price * 1.0001,
            last: azverse_price,
            timestamp: current_time,
        });

        // Binance snapshot
        data.push(PriceSnapshot {
            exchange: "Binance".to_string(),
            symbol: "BTC_USDT".to_string(),
            bid: binance_price * 0.9999,
            ask: binance_price * 1.0001,
            last: binance_price,
            timestamp: current_time,
        });

        // Advance time by 1 second
        current_time = current_time + Duration::seconds(1);

        // Skip some time randomly to simulate gaps (10% chance)
        if rng.gen_bool(0.1) {
            current_time = current_time + Duration::seconds(rng.gen_range(1..60));
        }
    }

    data
}
