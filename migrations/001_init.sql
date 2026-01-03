-- Perpetual Arbitrage Bot - Database Schema
-- Run this script to initialize the database tables

-- Trade records table
CREATE TABLE IF NOT EXISTS trades (
    id VARCHAR(36) PRIMARY KEY,
    symbol VARCHAR(20) NOT NULL,
    long_exchange VARCHAR(50) NOT NULL,
    short_exchange VARCHAR(50) NOT NULL,
    long_entry_price DECIMAL(20, 8) NOT NULL,
    short_entry_price DECIMAL(20, 8) NOT NULL,
    position_size DECIMAL(20, 8) NOT NULL,
    entry_spread DECIMAL(10, 6) NOT NULL,
    expected_profit DECIMAL(20, 8),
    long_close_price DECIMAL(20, 8),
    short_close_price DECIMAL(20, 8),
    exit_spread DECIMAL(10, 6),
    realized_pnl DECIMAL(20, 8),
    fees_paid DECIMAL(20, 8),
    gas_cost DECIMAL(20, 8),
    status ENUM('open', 'closed', 'failed') NOT NULL DEFAULT 'open',
    opened_at TIMESTAMP NOT NULL,
    closed_at TIMESTAMP NULL,
    created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
    INDEX idx_symbol (symbol),
    INDEX idx_status (status),
    INDEX idx_opened_at (opened_at)
);

-- Price snapshots table
CREATE TABLE IF NOT EXISTS price_snapshots (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    exchange VARCHAR(50) NOT NULL,
    symbol VARCHAR(20) NOT NULL,
    bid DECIMAL(20, 8) NOT NULL,
    ask DECIMAL(20, 8) NOT NULL,
    last DECIMAL(20, 8) NOT NULL,
    timestamp TIMESTAMP NOT NULL,
    INDEX idx_exchange_symbol_time (exchange, symbol, timestamp)
);

-- Opportunities table
CREATE TABLE IF NOT EXISTS opportunities (
    id VARCHAR(36) PRIMARY KEY,
    symbol VARCHAR(20) NOT NULL,
    long_exchange VARCHAR(50) NOT NULL,
    short_exchange VARCHAR(50) NOT NULL,
    spread_percent DECIMAL(10, 6) NOT NULL,
    expected_profit DECIMAL(20, 8) NOT NULL,
    action_taken ENUM('executed', 'skipped', 'alert_only') NOT NULL,
    skip_reason VARCHAR(255),
    detected_at TIMESTAMP NOT NULL,
    INDEX idx_detected_at (detected_at)
);

-- Backtest results table
CREATE TABLE IF NOT EXISTS backtest_results (
    id VARCHAR(36) PRIMARY KEY,
    config JSON NOT NULL,
    total_trades INT NOT NULL,
    win_rate DECIMAL(5, 4) NOT NULL,
    total_pnl DECIMAL(20, 8) NOT NULL,
    max_drawdown DECIMAL(10, 6) NOT NULL,
    sharpe_ratio DECIMAL(10, 4) NOT NULL,
    created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
);
