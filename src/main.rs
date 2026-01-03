//! Perpetual Arbitrage Bot - Main Entry Point
//!
//! This is the main entry point for the cross-DEX perpetual contract arbitrage bot.
//! It initializes all modules and starts the trading loop.

use perp_arbitrage_bot::{
    config::Config,
    monitoring::{AlertService, PriceMonitor},
    risk::RiskManager,
    storage::DataStore,
    trading::{OpportunityDetector, PositionManager, TradeExecutor},
    types::PriceData,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::signal;
use tokio::sync::{mpsc, RwLock};
use tokio::time::{interval, Duration};
use tracing::{debug, error, info, warn};

/// Application state holding all modules
struct AppState {
    config: Config,
    price_monitor: Arc<RwLock<PriceMonitor>>,
    opportunity_detector: OpportunityDetector,
    position_manager: Arc<RwLock<PositionManager>>,
    risk_manager: Arc<RiskManager>,
    trade_executor: Arc<TradeExecutor>,
    alert_service: Arc<AlertService>,
    data_store: Arc<DataStore>,
    running: Arc<AtomicBool>,
    /// Latest prices from all exchanges, keyed by "exchange:symbol"
    latest_prices: Arc<RwLock<HashMap<String, PriceData>>>,
    /// Dry run mode - only log opportunities, don't execute trades
    dry_run: bool,
}

impl AppState {
    /// Check if all required exchanges have fresh price data for a symbol
    async fn has_fresh_prices(&self, symbol: &str) -> bool {
        let prices = self.latest_prices.read().await;
        let monitor = self.price_monitor.read().await;
        
        // Check AZverse price exists and is not stale
        let azverse_key = format!("AZverse:{}", symbol);
        if !prices.contains_key(&azverse_key) || monitor.is_stale("AZverse").await {
            return false;
        }
        
        // Check at least one hedge exchange has fresh data
        for exchange in &self.config.exchanges {
            if exchange.name != "AZverse" && exchange.enabled {
                let key = format!("{}:{}", exchange.name, symbol);
                if prices.contains_key(&key) && !monitor.is_stale(&exchange.name).await {
                    return true;
                }
            }
        }
        
        false
    }
    
    /// Get all fresh prices for a symbol
    async fn get_fresh_prices(&self, symbol: &str) -> Vec<PriceData> {
        let prices = self.latest_prices.read().await;
        let monitor = self.price_monitor.read().await;
        
        let mut result = Vec::new();
        for (_key, price) in prices.iter() {
            if price.symbol == symbol && !monitor.is_stale(&price.exchange).await {
                result.push(price.clone());
            }
        }
        result
    }
}

#[tokio::main]
async fn main() {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    info!("Starting Perpetual Arbitrage Bot v0.1.0...");

    // Load .env file
    if let Err(e) = dotenvy::dotenv() {
        warn!("Could not load .env file: {}", e);
    }

    // Load configuration
    let config = match Config::from_env() {
        Ok(c) => {
            info!("Configuration loaded successfully");
            c
        }
        Err(e) => {
            error!("Failed to load configuration: {}", e);
            std::process::exit(1);
        }
    };

    info!("Monitoring {} exchange(s)", config.exchanges.len());
    info!("Trading pairs: {:?}", config.arbitrage.trading_pairs);
    info!(
        "Min spread threshold: {}%",
        config.arbitrage.min_spread_percent
    );
    info!("Max position size: ${}", config.risk.max_position_size_usd);
    info!("Daily loss limit: ${}", config.risk.daily_loss_limit_usd);

    // Check for dry run mode from environment variable
    let dry_run = std::env::var("DRY_RUN")
        .map(|v| v == "1" || v.to_lowercase() == "true")
        .unwrap_or(false);
    
    if dry_run {
        info!("🔍 DRY RUN MODE ENABLED - Will only log opportunities, no trades will be executed");
    }

    // Initialize modules
    let price_monitor = Arc::new(RwLock::new(PriceMonitor::new()));
    let opportunity_detector = OpportunityDetector::with_exchanges(config.arbitrage.clone(), &config.exchanges);
    let position_manager = Arc::new(RwLock::new(PositionManager::with_defaults()));
    let risk_manager = Arc::new(RiskManager::new(config.risk.clone()));
    let trade_executor = Arc::new(TradeExecutor::default());
    let alert_service = Arc::new(AlertService::new(&config.alerts));
    
    // Initialize and connect to database
    let mut data_store = DataStore::new(config.database.clone());
    match data_store.connect().await {
        Ok(()) => info!("💾 Database connected and tables initialized"),
        Err(e) => {
            warn!("⚠️ Database connection failed: {}. Data will be buffered in memory.", e);
        }
    }
    let data_store = Arc::new(data_store);
    
    let latest_prices = Arc::new(RwLock::new(HashMap::new()));

    let running = Arc::new(AtomicBool::new(true));

    // Add exchanges to price monitor
    {
        let monitor = price_monitor.write().await;
        for exchange_config in &config.exchanges {
            if exchange_config.enabled {
                if let Err(e) = monitor.add_exchange(exchange_config.clone()).await {
                    error!("Failed to add exchange {}: {}", exchange_config.name, e);
                } else {
                    info!("Added exchange: {}", exchange_config.name);
                }
            }
        }
    }

    let state = Arc::new(AppState {
        config: config.clone(),
        price_monitor: price_monitor.clone(),
        opportunity_detector,
        position_manager: position_manager.clone(),
        risk_manager: risk_manager.clone(),
        trade_executor: trade_executor.clone(),
        alert_service: alert_service.clone(),
        data_store: data_store.clone(),
        running: running.clone(),
        latest_prices: latest_prices.clone(),
        dry_run,
    });

    // Setup graceful shutdown
    let running_shutdown = running.clone();
    let state_shutdown = state.clone();
    tokio::spawn(async move {
        match signal::ctrl_c().await {
            Ok(()) => {
                info!("Shutdown signal received, stopping...");
                running_shutdown.store(false, Ordering::SeqCst);

                // Close all open positions on shutdown
                info!("Closing all open positions...");
                let pm = state_shutdown.position_manager.read().await;
                let positions = pm.get_all_positions();
                drop(pm);

                for pos in positions {
                    info!("Closing position {} for {}", pos.id, pos.symbol);
                    // In production, would call trade_executor.close_arbitrage_position()
                }
            }
            Err(e) => {
                error!("Failed to listen for shutdown signal: {}", e);
            }
        }
    });

    info!("Bot initialized successfully");
    info!("Press Ctrl+C to stop");

    // Create channel for price updates
    let (price_tx, price_rx) = mpsc::channel::<PriceData>(1000);

    // Start price monitoring
    {
        let monitor = price_monitor.read().await;
        if let Err(e) = monitor.start(price_tx).await {
            error!("Failed to start price monitoring: {}", e);
            return;
        }
        info!("Price monitoring started");
    }

    // Spawn price update handler
    let state_price = state.clone();
    let price_handler = tokio::spawn(handle_price_updates(price_rx, state_price));

    // Spawn main trading loop
    let state_trading = state.clone();
    let trading_loop = tokio::spawn(run_trading_loop(state_trading));

    // Spawn position monitoring loop
    let state_position = state.clone();
    let position_loop = tokio::spawn(run_position_monitor(state_position));

    // Wait for all tasks
    let _ = tokio::join!(price_handler, trading_loop, position_loop);

    info!("Bot stopped");
}

/// Handle incoming price updates from WebSocket connections
async fn handle_price_updates(mut price_rx: mpsc::Receiver<PriceData>, state: Arc<AppState>) {
    info!("Price update handler started");
    
    // Flush prices to database every 10 seconds
    let mut flush_interval = interval(Duration::from_secs(10));
    let mut price_count: u64 = 0;

    while state.running.load(Ordering::SeqCst) {
        tokio::select! {
            Some(price) = price_rx.recv() => {
                let key = format!("{}:{}", price.exchange, price.symbol);
                
                // Update latest prices (for real-time comparison)
                {
                    let mut prices = state.latest_prices.write().await;
                    prices.insert(key, price.clone());
                }

                // When AZverse price arrives, calculate and log spread with all other exchanges
                // AZverse has the slowest data feed, so we use it as the baseline
                if price.exchange == "AZverse" && state.dry_run {
                    let prices_map = state.latest_prices.read().await;
                    
                    // Build spread comparison string for all exchanges
                    let mut spread_info = Vec::new();
                    let az_mid = price.mid_price();
                    
                    // Check Binance
                    let binance_key = format!("BinanceFutures:{}", price.symbol);
                    if let Some(bn_price) = prices_map.get(&binance_key) {
                        let bn_mid = bn_price.mid_price();
                        let spread = (az_mid - bn_mid) / bn_mid * 100.0;
                        spread_info.push(format!("BN:{:.2}({:+.4}%)", bn_mid, spread));
                    }
                    
                    // Check Paradex (convert symbol format: BTC_USDT -> BTC/USD)
                    let paradex_symbol = price.symbol.replace("_USDT", "/USD");
                    let paradex_key = format!("Paradex:{}", paradex_symbol);
                    if let Some(pdx_price) = prices_map.get(&paradex_key) {
                        let pdx_mid = pdx_price.mid_price();
                        let spread = (az_mid - pdx_mid) / pdx_mid * 100.0;
                        spread_info.push(format!("PDX:{:.2}({:+.4}%)", pdx_mid, spread));
                    }
                    
                    if !spread_info.is_empty() {
                        info!(
                            "📈 {} | AZ:{:.2} | {} | threshold:{:.2}%",
                            price.symbol, 
                            az_mid,
                            spread_info.join(" | "),
                            state.config.arbitrage.min_spread_percent
                        );
                    } else {
                        info!(
                            "📊 {} | AZ:{:.2} | waiting for other exchanges...",
                            price.symbol, az_mid
                        );
                    }
                    
                    // Store AZverse prices to database
                    state.data_store.buffer_price(&price);
                    price_count += 1;
                }
            }
            _ = flush_interval.tick() => {
                // Flush buffered prices to database
                let buffer_size = state.data_store.buffer_size();
                let is_connected = state.data_store.is_connected();
                
                if is_connected {
                    if buffer_size > 0 {
                        match state.data_store.flush_prices().await {
                            Ok(count) if count > 0 => {
                                info!("💾 Flushed {} price snapshots to database (total received: {})", count, price_count);
                            }
                            Err(e) => {
                                warn!("Failed to flush prices to database: {}", e);
                            }
                            _ => {}
                        }
                    } else {
                        debug!("No prices to flush (buffer empty, total received: {})", price_count);
                    }
                } else {
                    debug!("Database not connected, skipping flush (buffer: {}, total: {})", buffer_size, price_count);
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                // Check if we should stop
                if !state.running.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }
    
    // Final flush on shutdown
    if state.data_store.is_connected() {
        if let Ok(count) = state.data_store.flush_prices().await {
            if count > 0 {
                info!("💾 Final flush: {} price snapshots saved", count);
            }
        }
    }

    info!("Price update handler stopped");
}

/// Main trading loop - detects opportunities and executes trades
async fn run_trading_loop(state: Arc<AppState>) {
    info!("Trading loop started");

    // Check for opportunities every 100ms
    let mut check_interval = interval(Duration::from_millis(100));

    while state.running.load(Ordering::SeqCst) {
        check_interval.tick().await;

        // Skip if trading is paused due to risk limits
        if state.risk_manager.is_trading_paused() {
            debug!("Trading paused due to risk limits");
            continue;
        }

        // Check each trading pair
        for symbol in &state.config.arbitrage.trading_pairs {
            // Ensure we have fresh prices from all exchanges
            if !state.has_fresh_prices(symbol).await {
                continue;
            }

            // Get all fresh prices for this symbol
            let prices = state.get_fresh_prices(symbol).await;
            if prices.len() < 2 {
                continue;
            }

            // Detect arbitrage opportunities
            let position_size = state.config.risk.max_position_size_usd;
            let opportunities = state
                .opportunity_detector
                .detect_opportunities(&prices, position_size);

            if opportunities.is_empty() {
                continue;
            }

            // Select the best opportunity
            if let Some(best) = state.opportunity_detector.select_best_opportunity(&opportunities)
            {
                // Log the opportunity with detailed information
                info!(
                    "🎯 OPPORTUNITY: {} | spread={:.4}% | net_profit=${:.2} | long@{} short@{}",
                    best.symbol, 
                    best.spread_percent, 
                    best.net_profit_usd,
                    best.long_exchange,
                    best.short_exchange
                );
                
                // In dry run mode, just log and continue
                if state.dry_run {
                    info!(
                        "   └─ [DRY RUN] Would execute: BUY {} on {}, SELL {} on {} | size=${:.2}",
                        best.symbol, best.long_exchange,
                        best.symbol, best.short_exchange,
                        position_size
                    );
                    // Log opportunity as skipped in dry run mode
                    let _ = state.data_store.log_opportunity_skipped(best, "Dry run mode").await;
                    continue;
                }

                // Check if we can open a new position
                let can_open = state
                    .risk_manager
                    .can_open_position(position_size)
                    .is_ok();

                if !can_open {
                    debug!("Cannot open position: risk limits exceeded");
                    // Log opportunity as skipped
                    let _ = state.data_store.log_opportunity_skipped(best, "Risk limits exceeded").await;
                    continue;
                }

                // Send alert for the opportunity
                let _ = state.alert_service.send_opportunity_alert(best).await;

                // Execute the arbitrage trade
                match state
                    .trade_executor
                    .execute_arbitrage(best, position_size)
                    .await
                {
                    Ok(execution) => {
                        info!(
                            "Trade executed: {} long@{} short@{}",
                            execution.symbol, execution.long_exchange, execution.short_exchange
                        );

                        // Record position opened
                        state.risk_manager.record_position_opened(position_size);

                        // Add to position manager
                        let pm = state.position_manager.write().await;
                        pm.add_position(execution.into());

                        // Log to database
                        let _ = state.data_store.log_opportunity_executed(best).await;
                    }
                    Err(e) => {
                        error!("Trade execution failed: {}", e);
                        let _ = state
                            .alert_service
                            .send_error_alert(&format!("Trade failed: {}", e))
                            .await;
                    }
                }
            }
        }
    }

    info!("Trading loop stopped");
}

/// Position monitoring loop - checks for positions that need to be closed
async fn run_position_monitor(state: Arc<AppState>) {
    info!("Position monitor started");

    // Check positions every 500ms
    let mut check_interval = interval(Duration::from_millis(500));

    while state.running.load(Ordering::SeqCst) {
        check_interval.tick().await;

        // Update position prices from latest data
        {
            let prices = state.latest_prices.read().await;
            let pm = state.position_manager.write().await;
            pm.update_prices(&prices);
        }

        // Get positions that need to be closed
        let positions_to_close = {
            let pm = state.position_manager.read().await;
            pm.get_positions_to_close()
        };

        for pos_to_close in positions_to_close {
            let position = &pos_to_close.position;
            info!(
                "Closing position {} for {} (spread={:.4}%, pnl=${:.2}, reason={:?})",
                position.id, position.symbol, position.current_spread, position.total_unrealized_pnl, pos_to_close.reason
            );

            // Close the position
            match state
                .trade_executor
                .close_arbitrage_position(position)
                .await
            {
                Ok(result) => {
                    info!(
                        "Position closed: {} realized_pnl=${:.2}",
                        position.id, result.realized_pnl
                    );

                    // Record PnL
                    state.risk_manager.record_pnl(result.realized_pnl);
                    state
                        .risk_manager
                        .record_position_closed(position.long_position.size * position.long_position.entry_price);

                    // Remove from position manager
                    let pm = state.position_manager.write().await;
                    pm.remove_position(&position.id);

                    // Update database
                    // In production, would update trade record with close data
                }
                Err(e) => {
                    error!("Failed to close position {}: {}", position.id, e);
                    let _ = state
                        .alert_service
                        .send_error_alert(&format!("Position close failed: {}", e))
                        .await;
                }
            }
        }
    }

    info!("Position monitor stopped");
}
