use super::auth::Principal;
use super::error::{fail, fail_extra};
use super::AppState;
use axum::{http::StatusCode, response::Response};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde_json::json;

const LABELS: &[(&str, &str)] = &[
    ("jobseeker_core", "求职核心处理"),
    ("application_submit", "投递简历到职位"),
    ("resume_parse", "简历结构化提取"),
    ("job_match", "职位智能匹配"),
];

fn label(scope: &str) -> &str {
    LABELS
        .iter()
        .find(|(k, _)| *k == scope)
        .map(|(_, v)| *v)
        .unwrap_or(scope)
}

fn parent(scope: &str) -> Option<&'static str> {
    match scope {
        "resume_upload" | "resume_parse" | "job_match" | "report_generate" => {
            Some("jobseeker_core")
        }
        _ => None,
    }
}

/// 要求当前用户已授权 `scope`。
///
/// # Errors
///
/// 未授权时返回 403 `consent_required`；数据库失败时返回 500。二者都是装箱 [`Response`]。
pub async fn require_consent(
    state: &AppState,
    principal: &Principal,
    scope: &str,
) -> Result<(), Box<Response>> {
    // 本地开发旁路（对齐 looma AUTH_STUB 双轨口径）：
    // 仅当显式设置 ZERVI_DEV_BYPASS_CONSENT=1 时生效，生产部署绝不设置该变量。
    if std::env::var("ZERVI_DEV_BYPASS_CONSENT").as_deref() == Ok("1") {
        return Ok(());
    }
    // 投递不随求职核心包生效。旧包展开行的 purpose 不是 explicit，不算同意投递。
    if scope == "application_submit" {
        if explicit_application(state, &principal.user_id).await? {
            return Ok(());
        }
        return Err(Box::new(fail_extra(
            StatusCode::FORBIDDEN,
            "consent_required",
            format!("需要授权: {}", label(scope)),
            json!({
                "required_scope": scope,
                "action": "grant_consent",
            }),
        )));
    }
    let shown = parent(scope).unwrap_or(scope);
    if !has_granted(state, &principal.user_id, scope).await? {
        if let Some(pkg) = parent(scope) {
            if has_granted(state, &principal.user_id, pkg).await? {
                return Ok(());
            }
        }
        return Err(Box::new(fail_extra(
            StatusCode::FORBIDDEN,
            "consent_required",
            format!("需要授权: {}", label(shown)),
            json!({
                "required_scope": shown,
                "action": "grant_consent",
            }),
        )));
    }
    Ok(())
}

async fn has_granted(state: &AppState, user_id: &str, scope: &str) -> Result<bool, Box<Response>> {
    use crate::entities::consents;
    let row = consents::Entity::find()
        .filter(consents::Column::UserId.eq(user_id))
        .filter(consents::Column::Scope.eq(scope))
        .filter(consents::Column::Status.eq("granted"))
        .one(&state.db)
        .await
        .map_err(|e| {
            Box::new(fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                e.to_string(),
            ))
        })?;
    Ok(row.is_some())
}

fn application_purpose_counts(purpose: &str) -> bool {
    let text = purpose.trim();
    text == "explicit" || text.starts_with("explicit:")
}

async fn explicit_application(state: &AppState, user_id: &str) -> Result<bool, Box<Response>> {
    use crate::entities::consents;
    let rows = consents::Entity::find()
        .filter(consents::Column::UserId.eq(user_id))
        .filter(consents::Column::Scope.eq("application_submit"))
        .filter(consents::Column::Status.eq("granted"))
        .all(&state.db)
        .await
        .map_err(|e| {
            Box::new(fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                e.to_string(),
            ))
        })?;
    Ok(rows
        .iter()
        .any(|row| application_purpose_counts(row.purpose.as_deref().unwrap_or(""))))
}

#[cfg(test)]
mod tests {
    use super::{application_purpose_counts, parent};

    #[test]
    fn apply_is_not_covered_by_jobseeker_core() {
        assert_eq!(parent("job_match"), Some("jobseeker_core"));
        assert_eq!(parent("application_submit"), None);
        assert!(application_purpose_counts("explicit"));
        assert!(application_purpose_counts("explicit:apply"));
        assert!(!application_purpose_counts("application_submit"));
        assert!(!application_purpose_counts(""));
    }
}
