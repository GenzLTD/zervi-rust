//! Looma 契约层：错误体、双轨身份、同意、配额、X1 出境守卫。
//!
//! 四服务（resume / job / application / company）共用。会员与账户导出不在本轮。

mod auth;
mod consent;
mod error;
mod quota;
mod x1;

pub use auth::{
    require_tier, resolve_principal, resolve_principal_with, AuthMode, Principal, Provision,
};
pub use consent::require_consent;
pub use error::{fail, fail_extra, LoomaError};
pub use quota::{consume_daily, Resource};
pub use x1::{
    allow_cloud_for_unredacted, call_llm, call_llm_unredacted, is_overseas_deploy,
    qcc_disabled_reason, safe_llm_provider_order, unredacted_llm_providers, Settings,
};

use sea_orm::DatabaseConnection;
use std::sync::Arc;

/// Looma 四服务共用的请求状态：数据库连接与进程配置。
#[derive(Clone)]
pub struct AppState {
    /// PostgreSQL 连接。
    pub db: DatabaseConnection,
    /// 从环境变量加载的进程配置。
    pub settings: Arc<Settings>,
}

impl AppState {
    /// 读取环境变量并连接 `DATABASE_URL`。
    ///
    /// # Errors
    ///
    /// 数据库 URL 无效或 Postgres 不可达时返回 [`sea_orm::DbErr`]。
    pub async fn connect() -> Result<Self, sea_orm::DbErr> {
        let settings = Arc::new(Settings::from_env());
        let db = sea_orm::Database::connect(&settings.database_url).await?;
        Ok(Self { db, settings })
    }
}

/// 当前 UTC 时间，带固定偏移，供 SeaORM `DateTimeWithTimeZone` 写入。
pub fn now_tz() -> chrono::DateTime<chrono::FixedOffset> {
    chrono::Utc::now().fixed_offset()
}
