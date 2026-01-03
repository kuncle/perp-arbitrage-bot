//! Alert service module for sending notifications.
//!
//! This module provides functionality for:
//! - Sending alerts via multiple channels (Telegram, Discord, Email, Webhook)
//! - Rate limiting to prevent spam
//! - Alert aggregation when rate limit is exceeded
//! - Critical alerts that bypass rate limits

use crate::config::AlertConfig;
use crate::types::ArbitrageOpportunity;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AlertError {
    #[error("Failed to send alert: {0}")]
    SendError(String),
    
    #[error("Rate limit exceeded")]
    RateLimitExceeded,
    
    #[error("No channels configured")]
    NoChannelsConfigured,
    
    #[error("HTTP error: {0}")]
    HttpError(String),
}

/// Alert severity level
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertLevel {
    Info,
    Warning,
    Critical,
}

impl AlertLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            AlertLevel::Info => "INFO",
            AlertLevel::Warning => "WARNING",
            AlertLevel::Critical => "CRITICAL",
        }
    }
    
    pub fn emoji(&self) -> &'static str {
        match self {
            AlertLevel::Info => "ℹ️",
            AlertLevel::Warning => "⚠️",
            AlertLevel::Critical => "🚨",
        }
    }
}

/// Alert channel configuration
#[derive(Debug, Clone)]
pub enum AlertChannel {
    Telegram { bot_token: String, chat_id: String },
    Discord { webhook_url: String },
    Webhook { url: String },
}

/// Alert message
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alert {
    pub level: AlertLevel,
    pub title: String,
    pub message: String,
    pub data: Option<serde_json::Value>,
    pub timestamp: DateTime<Utc>,
}

impl Alert {
    /// Create a new alert
    pub fn new(level: AlertLevel, title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            level,
            title: title.into(),
            message: message.into(),
            data: None,
            timestamp: Utc::now(),
        }
    }
    
    /// Create an alert with additional data
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }
    
    /// Create an opportunity alert
    pub fn opportunity(opp: &ArbitrageOpportunity) -> Self {
        let message = format!(
            "Symbol: {}\nLong: {} @ ${:.2}\nShort: {} @ ${:.2}\nSpread: {:.4}%\nExpected Profit: ${:.2}",
            opp.symbol,
            opp.long_exchange, opp.long_price,
            opp.short_exchange, opp.short_price,
            opp.spread_percent,
            opp.net_profit_usd
        );
        
        Self::new(AlertLevel::Info, "Arbitrage Opportunity Detected", message)
            .with_data(serde_json::json!({
                "symbol": opp.symbol,
                "spread_percent": opp.spread_percent,
                "net_profit_usd": opp.net_profit_usd
            }))
    }
    
    /// Create a trade execution alert
    pub fn trade_executed(
        symbol: &str,
        long_exchange: &str,
        short_exchange: &str,
        position_size: f64,
        expected_profit: f64,
    ) -> Self {
        let message = format!(
            "Symbol: {}\nLong: {}\nShort: {}\nSize: ${:.2}\nExpected Profit: ${:.2}",
            symbol, long_exchange, short_exchange, position_size, expected_profit
        );
        
        Self::new(AlertLevel::Info, "Trade Executed", message)
    }
    
    /// Create an error alert (critical)
    pub fn error(error: &str) -> Self {
        Self::new(AlertLevel::Critical, "Critical Error", error)
    }
    
    /// Format alert for display
    pub fn format(&self) -> String {
        format!(
            "{} [{}] {}\n{}\nTime: {}",
            self.level.emoji(),
            self.level.as_str(),
            self.title,
            self.message,
            self.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
        )
    }
}

/// Rate limiter for alerts
#[derive(Debug)]
pub struct RateLimiter {
    /// Maximum alerts per minute
    max_per_minute: u32,
    /// Timestamps of recent alerts
    recent_alerts: VecDeque<DateTime<Utc>>,
    /// Window duration
    window: Duration,
}

impl RateLimiter {
    /// Create a new rate limiter
    pub fn new(max_per_minute: u32) -> Self {
        Self {
            max_per_minute,
            recent_alerts: VecDeque::new(),
            window: Duration::from_secs(60),
        }
    }
    
    /// Check if an alert can be sent
    pub fn can_send(&mut self) -> bool {
        self.cleanup_old();
        self.recent_alerts.len() < self.max_per_minute as usize
    }
    
    /// Record an alert being sent
    pub fn record_sent(&mut self) {
        self.recent_alerts.push_back(Utc::now());
    }
    
    /// Get remaining quota
    pub fn remaining(&mut self) -> u32 {
        self.cleanup_old();
        self.max_per_minute.saturating_sub(self.recent_alerts.len() as u32)
    }
    
    /// Clean up old entries outside the window
    fn cleanup_old(&mut self) {
        let cutoff = Utc::now() - chrono::Duration::from_std(self.window).unwrap();
        while let Some(front) = self.recent_alerts.front() {
            if *front < cutoff {
                self.recent_alerts.pop_front();
            } else {
                break;
            }
        }
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(10)
    }
}

/// Alert aggregator for combining alerts when rate limited
#[derive(Debug)]
pub struct AlertAggregator {
    /// Pending alerts
    pending: Vec<Alert>,
    /// Maximum pending before forced send
    max_pending: usize,
}

impl AlertAggregator {
    pub fn new(max_pending: usize) -> Self {
        Self {
            pending: Vec::new(),
            max_pending,
        }
    }
    
    /// Add an alert to pending
    pub fn add(&mut self, alert: Alert) {
        self.pending.push(alert);
    }
    
    /// Check if should flush
    pub fn should_flush(&self) -> bool {
        self.pending.len() >= self.max_pending
    }
    
    /// Get pending count
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
    
    /// Flush and create aggregated alert
    pub fn flush(&mut self) -> Option<Alert> {
        if self.pending.is_empty() {
            return None;
        }
        
        let count = self.pending.len();
        let alerts = std::mem::take(&mut self.pending);
        
        // Create summary
        let mut info_count = 0;
        let mut warning_count = 0;
        let mut critical_count = 0;
        
        for alert in &alerts {
            match alert.level {
                AlertLevel::Info => info_count += 1,
                AlertLevel::Warning => warning_count += 1,
                AlertLevel::Critical => critical_count += 1,
            }
        }
        
        let level = if critical_count > 0 {
            AlertLevel::Critical
        } else if warning_count > 0 {
            AlertLevel::Warning
        } else {
            AlertLevel::Info
        };
        
        let message = format!(
            "Aggregated {} alerts:\n- Info: {}\n- Warning: {}\n- Critical: {}",
            count, info_count, warning_count, critical_count
        );
        
        Some(Alert::new(level, "Alert Summary", message))
    }
}

impl Default for AlertAggregator {
    fn default() -> Self {
        Self::new(10)
    }
}

/// Alert service for sending opportunity and trade notifications
pub struct AlertService {
    channels: Vec<AlertChannel>,
    rate_limiter: Arc<Mutex<RateLimiter>>,
    aggregator: Arc<Mutex<AlertAggregator>>,
    http_client: reqwest::Client,
}

impl AlertService {
    /// Create a new AlertService from config
    pub fn new(config: &AlertConfig) -> Self {
        let mut channels = Vec::new();
        
        if let (Some(token), Some(chat_id)) = (&config.telegram_bot_token, &config.telegram_chat_id) {
            channels.push(AlertChannel::Telegram {
                bot_token: token.clone(),
                chat_id: chat_id.clone(),
            });
        }
        
        if let Some(webhook) = &config.discord_webhook_url {
            channels.push(AlertChannel::Discord {
                webhook_url: webhook.clone(),
            });
        }
        
        Self {
            channels,
            rate_limiter: Arc::new(Mutex::new(RateLimiter::new(config.rate_limit_per_minute))),
            aggregator: Arc::new(Mutex::new(AlertAggregator::default())),
            http_client: reqwest::Client::new(),
        }
    }
    
    /// Create with custom channels
    pub fn with_channels(channels: Vec<AlertChannel>, rate_limit: u32) -> Self {
        Self {
            channels,
            rate_limiter: Arc::new(Mutex::new(RateLimiter::new(rate_limit))),
            aggregator: Arc::new(Mutex::new(AlertAggregator::default())),
            http_client: reqwest::Client::new(),
        }
    }
    
    /// Check if any channels are configured
    pub fn has_channels(&self) -> bool {
        !self.channels.is_empty()
    }
    
    /// Send an alert (respects rate limit)
    pub async fn send(&self, alert: Alert) -> Result<(), AlertError> {
        // Critical alerts bypass rate limit
        if alert.level == AlertLevel::Critical {
            return self.send_immediate(alert).await;
        }
        
        // Check rate limit
        let can_send = {
            let mut limiter = self.rate_limiter.lock().unwrap();
            limiter.can_send()
        };
        
        if can_send {
            self.send_immediate(alert).await
        } else {
            // Aggregate and check if we need to flush
            let summary_to_send = {
                let mut aggregator = self.aggregator.lock().unwrap();
                aggregator.add(alert);
                
                if aggregator.should_flush() {
                    aggregator.flush()
                } else {
                    None
                }
            };
            
            if let Some(summary) = summary_to_send {
                return self.send_immediate(summary).await;
            }
            
            Ok(())
        }
    }
    
    /// Send alert immediately (bypasses rate limit)
    async fn send_immediate(&self, alert: Alert) -> Result<(), AlertError> {
        if self.channels.is_empty() {
            return Err(AlertError::NoChannelsConfigured);
        }
        
        // Record in rate limiter
        {
            let mut limiter = self.rate_limiter.lock().unwrap();
            limiter.record_sent();
        }
        
        let formatted = alert.format();
        
        for channel in &self.channels {
            if let Err(e) = self.send_to_channel(channel, &formatted).await {
                tracing::warn!("Failed to send alert to channel: {}", e);
            }
        }
        
        Ok(())
    }
    
    /// Send to a specific channel
    async fn send_to_channel(&self, channel: &AlertChannel, message: &str) -> Result<(), AlertError> {
        match channel {
            AlertChannel::Telegram { bot_token, chat_id } => {
                self.send_telegram(bot_token, chat_id, message).await
            }
            AlertChannel::Discord { webhook_url } => {
                self.send_discord(webhook_url, message).await
            }
            AlertChannel::Webhook { url } => {
                self.send_webhook(url, message).await
            }
        }
    }
    
    /// Send via Telegram
    async fn send_telegram(&self, bot_token: &str, chat_id: &str, message: &str) -> Result<(), AlertError> {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", bot_token);
        
        let response = self.http_client
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": message,
                "parse_mode": "HTML"
            }))
            .send()
            .await
            .map_err(|e| AlertError::HttpError(e.to_string()))?;
        
        if !response.status().is_success() {
            return Err(AlertError::SendError(format!(
                "Telegram API returned status {}",
                response.status()
            )));
        }
        
        Ok(())
    }
    
    /// Send via Discord webhook
    async fn send_discord(&self, webhook_url: &str, message: &str) -> Result<(), AlertError> {
        let response = self.http_client
            .post(webhook_url)
            .json(&serde_json::json!({
                "content": message
            }))
            .send()
            .await
            .map_err(|e| AlertError::HttpError(e.to_string()))?;
        
        if !response.status().is_success() {
            return Err(AlertError::SendError(format!(
                "Discord webhook returned status {}",
                response.status()
            )));
        }
        
        Ok(())
    }
    
    /// Send via generic webhook
    async fn send_webhook(&self, url: &str, message: &str) -> Result<(), AlertError> {
        let response = self.http_client
            .post(url)
            .json(&serde_json::json!({
                "message": message,
                "timestamp": Utc::now().to_rfc3339()
            }))
            .send()
            .await
            .map_err(|e| AlertError::HttpError(e.to_string()))?;
        
        if !response.status().is_success() {
            return Err(AlertError::SendError(format!(
                "Webhook returned status {}",
                response.status()
            )));
        }
        
        Ok(())
    }
    
    /// Send opportunity alert
    pub async fn send_opportunity_alert(&self, opp: &ArbitrageOpportunity) -> Result<(), AlertError> {
        let alert = Alert::opportunity(opp);
        self.send(alert).await
    }
    
    /// Send trade execution alert
    pub async fn send_trade_alert(
        &self,
        symbol: &str,
        long_exchange: &str,
        short_exchange: &str,
        position_size: f64,
        expected_profit: f64,
    ) -> Result<(), AlertError> {
        let alert = Alert::trade_executed(symbol, long_exchange, short_exchange, position_size, expected_profit);
        self.send(alert).await
    }
    
    /// Send error alert (critical, bypasses rate limit)
    pub async fn send_error_alert(&self, error: &str) -> Result<(), AlertError> {
        let alert = Alert::error(error);
        self.send(alert).await
    }
    
    /// Get remaining rate limit quota
    pub fn remaining_quota(&self) -> u32 {
        let mut limiter = self.rate_limiter.lock().unwrap();
        limiter.remaining()
    }
    
    /// Flush any aggregated alerts
    pub async fn flush_aggregated(&self) -> Result<(), AlertError> {
        let summary = {
            let mut aggregator = self.aggregator.lock().unwrap();
            aggregator.flush()
        };
        
        if let Some(alert) = summary {
            self.send_immediate(alert).await?;
        }
        
        Ok(())
    }
}

impl Default for AlertService {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            rate_limiter: Arc::new(Mutex::new(RateLimiter::default())),
            aggregator: Arc::new(Mutex::new(AlertAggregator::default())),
            http_client: reqwest::Client::new(),
        }
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alert_level_as_str() {
        assert_eq!(AlertLevel::Info.as_str(), "INFO");
        assert_eq!(AlertLevel::Warning.as_str(), "WARNING");
        assert_eq!(AlertLevel::Critical.as_str(), "CRITICAL");
    }

    #[test]
    fn test_alert_level_emoji() {
        assert_eq!(AlertLevel::Info.emoji(), "ℹ️");
        assert_eq!(AlertLevel::Warning.emoji(), "⚠️");
        assert_eq!(AlertLevel::Critical.emoji(), "🚨");
    }

    #[test]
    fn test_alert_new() {
        let alert = Alert::new(AlertLevel::Info, "Test Title", "Test message");
        
        assert_eq!(alert.level, AlertLevel::Info);
        assert_eq!(alert.title, "Test Title");
        assert_eq!(alert.message, "Test message");
        assert!(alert.data.is_none());
    }

    #[test]
    fn test_alert_with_data() {
        let alert = Alert::new(AlertLevel::Warning, "Test", "Message")
            .with_data(serde_json::json!({"key": "value"}));
        
        assert!(alert.data.is_some());
        assert_eq!(alert.data.unwrap()["key"], "value");
    }

    #[test]
    fn test_alert_opportunity() {
        let opp = ArbitrageOpportunity::new(
            "BTC_USDT",
            "AZverse",
            "GMX",
            50000.0,
            50100.0,
            0.2,
            100.0,
            10.0,
            5.0,
            0.9,
        );
        
        let alert = Alert::opportunity(&opp);
        
        assert_eq!(alert.level, AlertLevel::Info);
        assert!(alert.title.contains("Opportunity"));
        assert!(alert.message.contains("BTC_USDT"));
        assert!(alert.message.contains("AZverse"));
        assert!(alert.data.is_some());
    }

    #[test]
    fn test_alert_trade_executed() {
        let alert = Alert::trade_executed("ETH_USDT", "AZverse", "Vertex", 10000.0, 50.0);
        
        assert_eq!(alert.level, AlertLevel::Info);
        assert!(alert.title.contains("Trade"));
        assert!(alert.message.contains("ETH_USDT"));
    }

    #[test]
    fn test_alert_error() {
        let alert = Alert::error("Connection failed");
        
        assert_eq!(alert.level, AlertLevel::Critical);
        assert!(alert.title.contains("Error"));
        assert!(alert.message.contains("Connection failed"));
    }

    #[test]
    fn test_alert_format() {
        let alert = Alert::new(AlertLevel::Warning, "Test", "Test message");
        let formatted = alert.format();
        
        assert!(formatted.contains("⚠️"));
        assert!(formatted.contains("WARNING"));
        assert!(formatted.contains("Test"));
        assert!(formatted.contains("Test message"));
    }

    #[test]
    fn test_rate_limiter_new() {
        let limiter = RateLimiter::new(5);
        assert_eq!(limiter.max_per_minute, 5);
    }

    #[test]
    fn test_rate_limiter_can_send() {
        let mut limiter = RateLimiter::new(3);
        
        assert!(limiter.can_send());
        limiter.record_sent();
        assert!(limiter.can_send());
        limiter.record_sent();
        assert!(limiter.can_send());
        limiter.record_sent();
        assert!(!limiter.can_send()); // Limit reached
    }

    #[test]
    fn test_rate_limiter_remaining() {
        let mut limiter = RateLimiter::new(5);
        
        assert_eq!(limiter.remaining(), 5);
        limiter.record_sent();
        assert_eq!(limiter.remaining(), 4);
        limiter.record_sent();
        assert_eq!(limiter.remaining(), 3);
    }

    #[test]
    fn test_alert_aggregator_new() {
        let aggregator = AlertAggregator::new(5);
        assert_eq!(aggregator.pending_count(), 0);
        assert!(!aggregator.should_flush());
    }

    #[test]
    fn test_alert_aggregator_add() {
        let mut aggregator = AlertAggregator::new(5);
        
        aggregator.add(Alert::new(AlertLevel::Info, "Test1", "Message1"));
        assert_eq!(aggregator.pending_count(), 1);
        
        aggregator.add(Alert::new(AlertLevel::Warning, "Test2", "Message2"));
        assert_eq!(aggregator.pending_count(), 2);
    }

    #[test]
    fn test_alert_aggregator_should_flush() {
        let mut aggregator = AlertAggregator::new(3);
        
        aggregator.add(Alert::new(AlertLevel::Info, "Test1", "Message1"));
        assert!(!aggregator.should_flush());
        
        aggregator.add(Alert::new(AlertLevel::Info, "Test2", "Message2"));
        assert!(!aggregator.should_flush());
        
        aggregator.add(Alert::new(AlertLevel::Info, "Test3", "Message3"));
        assert!(aggregator.should_flush());
    }

    #[test]
    fn test_alert_aggregator_flush() {
        let mut aggregator = AlertAggregator::new(10);
        
        aggregator.add(Alert::new(AlertLevel::Info, "Test1", "Message1"));
        aggregator.add(Alert::new(AlertLevel::Warning, "Test2", "Message2"));
        aggregator.add(Alert::new(AlertLevel::Critical, "Test3", "Message3"));
        
        let summary = aggregator.flush();
        assert!(summary.is_some());
        
        let summary = summary.unwrap();
        assert_eq!(summary.level, AlertLevel::Critical); // Highest level
        assert!(summary.message.contains("3 alerts"));
        assert!(summary.message.contains("Info: 1"));
        assert!(summary.message.contains("Warning: 1"));
        assert!(summary.message.contains("Critical: 1"));
        
        assert_eq!(aggregator.pending_count(), 0);
    }

    #[test]
    fn test_alert_aggregator_flush_empty() {
        let mut aggregator = AlertAggregator::new(10);
        let summary = aggregator.flush();
        assert!(summary.is_none());
    }

    #[test]
    fn test_alert_service_default() {
        let service = AlertService::default();
        assert!(!service.has_channels());
    }

    #[test]
    fn test_alert_service_with_channels() {
        let channels = vec![
            AlertChannel::Discord { webhook_url: "https://discord.com/webhook".to_string() },
        ];
        
        let service = AlertService::with_channels(channels, 10);
        assert!(service.has_channels());
        assert_eq!(service.remaining_quota(), 10);
    }

    #[test]
    fn test_alert_service_from_config() {
        let config = AlertConfig {
            telegram_bot_token: Some("bot123".to_string()),
            telegram_chat_id: Some("chat456".to_string()),
            discord_webhook_url: Some("https://discord.com/webhook".to_string()),
            rate_limit_per_minute: 20,
        };
        
        let service = AlertService::new(&config);
        assert!(service.has_channels());
        assert_eq!(service.remaining_quota(), 20);
    }

    #[test]
    fn test_alert_service_no_channels_from_empty_config() {
        let config = AlertConfig {
            telegram_bot_token: None,
            telegram_chat_id: None,
            discord_webhook_url: None,
            rate_limit_per_minute: 10,
        };
        
        let service = AlertService::new(&config);
        assert!(!service.has_channels());
    }

    #[test]
    fn test_alert_error_display() {
        let err = AlertError::SendError("Failed".to_string());
        assert!(err.to_string().contains("Failed"));
        
        let err = AlertError::RateLimitExceeded;
        assert!(err.to_string().contains("Rate limit"));
        
        let err = AlertError::NoChannelsConfigured;
        assert!(err.to_string().contains("No channels"));
    }
}
