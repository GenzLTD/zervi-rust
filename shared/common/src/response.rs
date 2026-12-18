//! 统一 JSON 成功/失败响应与分页包装。

use axum::{http::StatusCode, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};

/// 统一 JSON 响应体：`code` / `message` / `data` / `success`。
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    /// 业务码；成功为 0。
    pub code: i32,
    /// 给人看的说明。
    pub message: String,
    /// 成功时的载荷；失败时为 `None`。
    pub data: Option<T>,
    /// 是否成功。
    pub success: bool,
}

impl<T: Serialize> ApiResponse<T> {
    /// 构造成功响应，`message` 为 `"Success"`。
    pub fn success(data: T) -> Self {
        Self {
            code: 0,
            message: "Success".to_string(),
            data: Some(data),
            success: true,
        }
    }

    /// 构造成功响应，并使用调用方给出的 `message`。
    pub fn success_with_message(data: T, message: impl Into<String>) -> Self {
        Self {
            code: 0,
            message: message.into(),
            data: Some(data),
            success: true,
        }
    }

    /// 构造失败响应，`data` 为空。
    pub fn error(code: i32, message: impl Into<String>) -> ApiResponse<()> {
        ApiResponse {
            code,
            message: message.into(),
            data: None,
            success: false,
        }
    }
}

impl<T: Serialize> IntoResponse for ApiResponse<T> {
    fn into_response(self) -> axum::response::Response {
        let status = if self.success {
            StatusCode::OK
        } else {
            match self.code {
                400..=499 => StatusCode::BAD_REQUEST,
                500..=599 => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::OK,
            }
        };

        (status, Json(self)).into_response()
    }
}

/// 分页列表响应。
#[derive(Debug, Serialize, Deserialize)]
pub struct PaginatedResponse<T> {
    /// 当前页条目。
    pub items: Vec<T>,
    /// 总条数。
    pub total: u64,
    /// 当前页码。
    pub page: u64,
    /// 每页大小。
    pub page_size: u64,
    /// 总页数，由 `total` 与 `page_size` 向上取整得到。
    pub total_pages: u64,
}

impl<T> PaginatedResponse<T> {
    /// 由条目、总数、页码和页大小构造分页响应。
    ///
    /// # Panics
    ///
    /// `page_size` 为 0 时，`u64::div_ceil` 会 panic。
    pub fn new(items: Vec<T>, total: u64, page: u64, page_size: u64) -> Self {
        let total_pages = total.div_ceil(page_size);
        Self {
            items,
            total,
            page,
            page_size,
            total_pages,
        }
    }
}
