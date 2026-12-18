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
    // 投递不随求职核心包自动展开；但三端尚未接入 `application_submit` 显式授权前，
    // 默认由 `jobseeker_core` 覆盖投递（与 106 契约一致）；只有填了
    // `ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT=1` 才切严格模式（只认 explicit）。
    if scope == "application_submit" {
        if explicit_application(state, &principal.user_id).await? {
            return Ok(());
        }
        if application_submit_granted(
            false,
            has_granted(state, &principal.user_id, "jobseeker_core").await?,
            explicit_application_required(),
        ) {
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

fn env_truthy(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    )
}

/// 过渡开关：三端接入投递显式授权弹窗前保持默认兼容（106 口径：jobseeker_core 覆盖投递）。
fn explicit_application_required() -> bool {
    env_truthy("ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT")
}

/// 投递是否放行：显式授权恒放行；兼容期（非严格）父 scope `jobseeker_core` 也放行。
fn application_submit_granted(explicit: bool, core_granted: bool, strict: bool) -> bool {
    explicit || (!strict && core_granted)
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
    use super::{application_purpose_counts, application_submit_granted, parent};

    #[test]
    fn apply_is_not_covered_by_jobseeker_core() {
        assert_eq!(parent("job_match"), Some("jobseeker_core"));
        assert_eq!(parent("application_submit"), None);
        assert!(application_purpose_counts("explicit"));
        assert!(application_purpose_counts("explicit:apply"));
        assert!(!application_purpose_counts("application_submit"));
        assert!(!application_purpose_counts(""));
    }

    #[test]
    fn application_submit_falls_back_to_jobseeker_core_unless_strict() {
        // 兼容期默认：只授 jobseeker_core 的旧三端可投递（对齐 106）
        assert!(application_submit_granted(false, true, false));
        // 显式授权恒放行
        assert!(application_submit_granted(true, false, false));
        assert!(application_submit_granted(true, false, true));
        // 严格模式：必须显式授权
        assert!(!application_submit_granted(false, true, true));
        // 什么都没授：拒绝
        assert!(!application_submit_granted(false, false, false));
    }
}
