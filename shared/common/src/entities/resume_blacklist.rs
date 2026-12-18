//! `resume_blacklist` —— 用户维屏蔽企业（手写，非 codegen）。
//!
//! 契约：looma-zervi backend/contracts/resume.v1.json v0.1.0 · blacklist_list / blacklist_add / blacklist_remove
//! DDL：shared/resume_blacklist_v0.1.sql（含分情况必填 CHECK + 三条部分唯一索引 + 随 users 级联）
//!
//! 两处刻意与 codegen 产物不同：
//! · 列名 `match_kind` 而非 `match` —— match 是多方言关键字，避开可省掉一整类引号问题；
//!   JSON 面仍是 `match`，序列化在 routes.rs 显式拼装，不靠 Serialize 直出。
//! · 无 auto_increment —— 主键是 uuid 文本（同 consents / report_sharing），由 handler 生成，
//!   便于客户端把 id 当不透明字符串用（契约 type: string）。

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

/// `resume_blacklist` 表的 SeaORM 行模型。
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq, Serialize, Deserialize)]
#[sea_orm(table_name = "resume_blacklist")]
pub struct Model {
    /// `resume_blacklist.id` 列。
    #[sea_orm(primary_key, auto_increment = false, column_type = "Text")]
    pub id: String,
    /// `resume_blacklist.user_id` 列。
    #[sea_orm(column_type = "Text")]
    pub user_id: String,
    /// `resume_blacklist.match_kind` 列。
    #[sea_orm(column_type = "Text")]
    pub match_kind: String,
    /// `resume_blacklist.company_name` 列。
    #[sea_orm(column_type = "Text")]
    pub company_name: String,
    /// `resume_blacklist.credit_code` 列。
    #[sea_orm(column_type = "Text", nullable)]
    pub credit_code: Option<String>,
    /// `resume_blacklist.enterprise_id` 列。
    #[sea_orm(column_type = "Text", nullable)]
    pub enterprise_id: Option<String>,
    /// `resume_blacklist.note` 列。
    #[sea_orm(column_type = "Text", nullable)]
    pub note: Option<String>,
    /// `resume_blacklist.created_at` 列。
    pub created_at: DateTimeWithTimeZone,
}

/// `resume_blacklist` 表的 SeaORM 关系。
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    /// 关联 `Users`。
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id",
        on_update = "NoAction",
        on_delete = "Cascade"
    )]
    Users,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Users.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
