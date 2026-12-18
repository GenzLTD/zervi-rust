//! 共享库：数据库实体、HTTP 错误/响应类型，以及 Looma 契约辅助函数。

pub mod entities;
pub mod error;
pub mod looma;
pub mod response;

pub use error::{AppError, Result};
pub use response::ApiResponse;
