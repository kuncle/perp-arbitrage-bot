//! AZverse exchange adapter implementation.
//!
//! This module provides the adapter for interacting with AZverse DEX
//! using their REST API with Cookie-based authentication.

use async_trait::async_trait;
use reqwest::{header, Client};
use serde::{Deserialize, Serialize};

use crate::trading::executor::{ExchangeAdapter, TradeError};
use crate::types::{OrderSide, OrderStatus, OrderType, Position, TradeOrder, TradeResult};

/// AZverse API configuration
#[derive(Debug, Clone)]
pub struct AZverseConfig {
    /// Base URL for the API (https://app.azverse.xyz/fapi)
    pub base_url: String,
    /// Login token from cookie
    pub token: String,
    /// Client code identifier
    pub client_code: String,
    /// JSESSIONID from cookie
    pub session_id: String,
}

impl AZverseConfig {
    /// Create a new AZverse configuration
    pub fn new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        client_code: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            token: token.into(),
            client_code: client_code.into(),
            session_id: session_id.into(),
        }
    }

    /// Build the cookie header value
    pub fn cookie_header(&self) -> String {
        format!(
            "token={}; client-code={}; JSESSIONID={}",
            self.token, self.client_code, self.session_id
        )
    }
}


/// AZverse order request
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AZverseOrderRequest {
    pub symbol: String,
    pub orig_qty: f64,
    pub trigger_price_type: String,
    pub order_type: String,
    pub time_in_force: String,
    pub order_side: String,
    pub position_side: String,
}

impl AZverseOrderRequest {
    /// Create a new order request from a TradeOrder
    pub fn from_trade_order(order: &TradeOrder) -> Self {
        let (order_side, position_side) = match order.side {
            OrderSide::Long => ("BUY", "LONG"),
            OrderSide::Short => ("SELL", "SHORT"),
        };

        let order_type_str = match order.order_type {
            OrderType::Market => "MARKET",
            OrderType::Limit { .. } => "LIMIT",
        };

        Self {
            symbol: order.symbol.to_lowercase().replace('/', "_"),
            orig_qty: order.size,
            trigger_price_type: "MARK_PRICE".to_string(),
            order_type: order_type_str.to_string(),
            time_in_force: "IOC".to_string(),
            order_side: order_side.to_string(),
            position_side: position_side.to_string(),
        }
    }
}

/// AZverse balance request parameters
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AZverseBalanceRequest {
    pub coin: String,
    pub underlying_type: String,
}

/// AZverse API response wrapper
#[derive(Debug, Clone, Deserialize)]
pub struct AZverseResponse<T> {
    pub code: i32,
    pub msg: Option<String>,
    pub data: Option<T>,
}

impl<T> AZverseResponse<T> {
    /// Check if the response indicates success
    pub fn is_success(&self) -> bool {
        self.code == 0
    }
}

/// AZverse order response data
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AZverseOrderResponse {
    pub order_id: Option<String>,
    pub client_order_id: Option<String>,
    pub symbol: Option<String>,
    pub status: Option<String>,
    pub executed_qty: Option<f64>,
    pub avg_price: Option<f64>,
}

/// AZverse position data
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AZversePosition {
    pub symbol: String,
    pub position_side: String,
    pub position_amt: f64,
    pub entry_price: f64,
    pub mark_price: f64,
    pub unrealized_profit: f64,
}

/// AZverse balance data
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AZverseBalance {
    pub coin: String,
    pub available_balance: f64,
    pub total_balance: f64,
}


/// AZverse exchange adapter
pub struct AZverseAdapter {
    config: AZverseConfig,
    client: Client,
}

impl AZverseAdapter {
    /// Create a new AZverse adapter
    pub fn new(config: AZverseConfig) -> Result<Self, TradeError> {
        let client = Client::builder()
            .build()
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        Ok(Self { config, client })
    }

    /// Build headers with authentication
    fn build_headers(&self) -> Result<header::HeaderMap, TradeError> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::COOKIE,
            header::HeaderValue::from_str(&self.config.cookie_header())
                .map_err(|e| TradeError::AuthError(e.to_string()))?,
        );
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        Ok(headers)
    }

    /// Create an order via POST /trade/v1/order/create
    async fn create_order(&self, request: &AZverseOrderRequest) -> Result<TradeResult, TradeError> {
        let url = format!("{}/trade/v1/order/create", self.config.base_url);
        let headers = self.build_headers()?;

        let response = self
            .client
            .post(&url)
            .headers(headers)
            .json(request)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::OrderFailed(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let api_response: AZverseResponse<AZverseOrderResponse> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !api_response.is_success() {
            return Err(TradeError::OrderFailed(
                api_response.msg.unwrap_or_else(|| "Unknown error".to_string()),
            ));
        }

        let data = api_response
            .data
            .ok_or_else(|| TradeError::OrderFailed("No data in response".to_string()))?;

        let status = match data.status.as_deref() {
            Some("FILLED") => OrderStatus::Filled,
            Some("PARTIALLY_FILLED") => OrderStatus::PartiallyFilled,
            Some("CANCELED") | Some("CANCELLED") => OrderStatus::Cancelled,
            Some("NEW") | Some("PENDING") => OrderStatus::Pending,
            _ => OrderStatus::Failed {
                reason: "Unknown status".to_string(),
            },
        };

        Ok(TradeResult {
            order_id: data.order_id.unwrap_or_default(),
            exchange: "AZverse".to_string(),
            status,
            filled_price: data.avg_price,
            filled_size: data.executed_qty,
            fees: 0.0, // Fees would need to be calculated separately
            tx_hash: None,
        })
    }

    /// Close all positions via POST /user/v1/position/close-all
    async fn close_all_positions(&self, symbol: &str) -> Result<TradeResult, TradeError> {
        let url = format!("{}/user/v1/position/close-all", self.config.base_url);
        let headers = self.build_headers()?;

        let body = serde_json::json!({
            "symbol": symbol.to_lowercase().replace('/', "_")
        });

        let response = self
            .client
            .post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::OrderFailed(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let api_response: AZverseResponse<serde_json::Value> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !api_response.is_success() {
            return Err(TradeError::OrderFailed(
                api_response.msg.unwrap_or_else(|| "Unknown error".to_string()),
            ));
        }

        Ok(TradeResult {
            order_id: String::new(),
            exchange: "AZverse".to_string(),
            status: OrderStatus::Filled,
            filled_price: None,
            filled_size: None,
            fees: 0.0,
            tx_hash: None,
        })
    }

    /// Get positions via GET /user/v1/position/adl
    async fn get_positions(&self) -> Result<Vec<AZversePosition>, TradeError> {
        let url = format!(
            "{}/user/v1/position/adl?welfareAccountVersion=true",
            self.config.base_url
        );
        let headers = self.build_headers()?;

        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::NetworkError(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let api_response: AZverseResponse<Vec<AZversePosition>> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !api_response.is_success() {
            return Err(TradeError::NetworkError(
                api_response.msg.unwrap_or_else(|| "Unknown error".to_string()),
            ));
        }

        Ok(api_response.data.unwrap_or_default())
    }

    /// Get balance via GET /user/v1/balance/detail
    async fn get_balance_detail(&self, coin: &str) -> Result<AZverseBalance, TradeError> {
        let url = format!(
            "{}/user/v1/balance/detail?coin={}&underlyingType=U_BASED",
            self.config.base_url, coin
        );
        let headers = self.build_headers()?;

        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !response.status().is_success() {
            return Err(TradeError::NetworkError(format!(
                "HTTP error: {}",
                response.status()
            )));
        }

        let api_response: AZverseResponse<AZverseBalance> = response
            .json()
            .await
            .map_err(|e| TradeError::NetworkError(e.to_string()))?;

        if !api_response.is_success() {
            return Err(TradeError::NetworkError(
                api_response.msg.unwrap_or_else(|| "Unknown error".to_string()),
            ));
        }

        api_response
            .data
            .ok_or_else(|| TradeError::NetworkError("No balance data".to_string()))
    }
}


#[async_trait]
impl ExchangeAdapter for AZverseAdapter {
    /// Open a new position on AZverse
    async fn open_position(&self, order: &TradeOrder) -> Result<TradeResult, TradeError> {
        let request = AZverseOrderRequest::from_trade_order(order);
        self.create_order(&request).await
    }

    /// Close an existing position
    async fn close_position(&self, position_id: &str) -> Result<TradeResult, TradeError> {
        // AZverse uses symbol-based position closing
        // The position_id is expected to be the symbol
        self.close_all_positions(position_id).await
    }

    /// Get current position for a symbol
    async fn get_position(&self, symbol: &str) -> Result<Option<Position>, TradeError> {
        let positions = self.get_positions().await?;
        let normalized_symbol = symbol.to_lowercase().replace('/', "_");

        let az_position = positions
            .into_iter()
            .find(|p| p.symbol.to_lowercase() == normalized_symbol && p.position_amt.abs() > 0.0);

        match az_position {
            Some(pos) => {
                let side = if pos.position_side == "LONG" {
                    OrderSide::Long
                } else {
                    OrderSide::Short
                };

                let mut position = Position::new(
                    "AZverse",
                    symbol,
                    side,
                    pos.position_amt.abs(),
                    pos.entry_price,
                    chrono::Utc::now(),
                );
                position.update_price(pos.mark_price);

                Ok(Some(position))
            }
            None => Ok(None),
        }
    }

    /// Get available USDT balance
    async fn get_balance(&self) -> Result<f64, TradeError> {
        let balance = self.get_balance_detail("usdt").await?;
        Ok(balance.available_balance)
    }

    fn exchange_name(&self) -> &str {
        "AZverse"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_azverse_config_cookie_header() {
        let config = AZverseConfig::new(
            "https://app.azverse.xyz/fapi",
            "test_token",
            "test_client",
            "test_session",
        );

        let cookie = config.cookie_header();
        assert!(cookie.contains("token=test_token"));
        assert!(cookie.contains("client-code=test_client"));
        assert!(cookie.contains("JSESSIONID=test_session"));
    }

    #[test]
    fn test_azverse_order_request_long() {
        let order = TradeOrder::market("AZverse", "BTC/USDT", OrderSide::Long, 0.1, 10);
        let request = AZverseOrderRequest::from_trade_order(&order);

        assert_eq!(request.symbol, "btc_usdt");
        assert_eq!(request.orig_qty, 0.1);
        assert_eq!(request.order_side, "BUY");
        assert_eq!(request.position_side, "LONG");
        assert_eq!(request.order_type, "MARKET");
        assert_eq!(request.time_in_force, "IOC");
    }

    #[test]
    fn test_azverse_order_request_short() {
        let order = TradeOrder::market("AZverse", "ETH/USDT", OrderSide::Short, 1.0, 5);
        let request = AZverseOrderRequest::from_trade_order(&order);

        assert_eq!(request.symbol, "eth_usdt");
        assert_eq!(request.orig_qty, 1.0);
        assert_eq!(request.order_side, "SELL");
        assert_eq!(request.position_side, "SHORT");
    }

    #[test]
    fn test_azverse_order_request_limit() {
        let order = TradeOrder::limit("AZverse", "BTC/USDT", OrderSide::Long, 0.1, 50000.0, 10);
        let request = AZverseOrderRequest::from_trade_order(&order);

        assert_eq!(request.order_type, "LIMIT");
    }

    #[test]
    fn test_azverse_response_success() {
        let response: AZverseResponse<String> = AZverseResponse {
            code: 0,
            msg: None,
            data: Some("test".to_string()),
        };
        assert!(response.is_success());
    }

    #[test]
    fn test_azverse_response_failure() {
        let response: AZverseResponse<String> = AZverseResponse {
            code: -1,
            msg: Some("Error".to_string()),
            data: None,
        };
        assert!(!response.is_success());
    }
}
