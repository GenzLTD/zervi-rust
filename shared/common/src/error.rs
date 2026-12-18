//! 应用错误类型及其 HTTP 映射。

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use thiserror::Error;

/// 服务层统一 `Result`，错误类型为 [`AppError`]。
pub type Result<T> = std::result::Result<T, AppError>;

/// 可映射为 HTTP JSON 的应用错误。
#[derive(Debug, Error)]
pub enum AppError {
    /// 资源不存在，对应 HTTP 404。
    #[error("Not found: {0}")]
    NotFound(String),

    /// 未认证，对应 HTTP 401。
    #[error("Unauthorized: {0}")]
    Unauthorized(String),

    /// 请求不合法，对应 HTTP 400。
    #[error("Bad request: {0}")]
    BadRequest(String),

    /// 内部错误，对应 HTTP 500。
    #[error("Internal server error: {0}")]
    InternalServerError(String),

    /// 数据库错误，对应 HTTP 500；响应体不回传底层细节。
    #[error("Database error: {0}")]
    DatabaseError(#[from] sea_orm::DbErr),

    /// Redis 错误，对应 HTTP 500。
    #[error("Redis error: {0}")]
    RedisError(String),

    /// JWT 校验失败，对应 HTTP 401。
    #[error("JWT error: {0}")]
    JwtError(String),

    /// 参数校验失败，对应 HTTP 400。
    #[error("Validation error: {0}")]
    ValidationError(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, 404, msg),
            AppError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, 401, msg),
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, 400, msg),
            AppError::ValidationError(msg) => (StatusCode::BAD_REQUEST, 400, msg),
            AppError::DatabaseError(err) => {
                tracing::error!("Database error: {:?}", err);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    500,
                    "Database error".to_string(),
                )
            }
            AppError::RedisError(msg) => {
                tracing::error!("Redis error: {}", msg);
                (StatusCode::INTERNAL_SERVER_ERROR, 500, msg)
            }
            AppError::JwtError(msg) => (StatusCode::UNAUTHORIZED, 401, msg),
            AppError::InternalServerError(msg) => {
                tracing::error!("Internal server error: {}", msg);
                (StatusCode::INTERNAL_SERVER_ERROR, 500, msg)
            }
        };

        let body = Json(json!({
            "code": code,
            "message": message,
            "success": false,
        }));

        (status, body).into_response()
    }
}
