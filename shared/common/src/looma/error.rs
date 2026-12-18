use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

/// Looma 错误体：`{"error","message"}`，无 `code` / `success` 包裹。
pub struct LoomaError {
    /// HTTP 状态码。
    pub status: StatusCode,
    /// 机器可读错误码，例如 `"need_link"`。
    pub error: &'static str,
    /// 给人看的说明。
    pub message: String,
    /// 额外 JSON 字段，合并进响应体。
    pub extra: Value,
}

impl LoomaError {
    /// 构造不含 extra 字段的错误体。
    pub fn new(status: StatusCode, error: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            error,
            message: message.into(),
            extra: json!({}),
        }
    }
}

impl IntoResponse for LoomaError {
    fn into_response(self) -> Response {
        let mut body = json!({
            "error": self.error,
            "message": self.message,
        });
        if let (Some(obj), Some(extra)) = (body.as_object_mut(), self.extra.as_object()) {
            for (k, v) in extra {
                obj.insert(k.clone(), v.clone());
            }
        }
        (self.status, Json(body)).into_response()
    }
}

/// 返回 Looma 错误响应。
pub fn fail(status: StatusCode, error: &'static str, message: impl Into<String>) -> Response {
    LoomaError::new(status, error, message).into_response()
}

/// 返回带 extra JSON 字段的 Looma 错误响应。
pub fn fail_extra(
    status: StatusCode,
    error: &'static str,
    message: impl Into<String>,
    extra: Value,
) -> Response {
    LoomaError {
        status,
        error,
        message: message.into(),
        extra,
    }
    .into_response()
}
