//! 本地开发的同意记录。结果页签发 HR 画像链接前会先问 `profile_share`。
//!
//! `ZERVI_DEV_AUTH=1` 时读写 PostgreSQL `consents`。开关关闭时转给 :5200。

use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;

use crate::local_auth::{bearer_sub, db_or_503, dev_auth_enabled, err};
use crate::AppState;

#[derive(Debug, Deserialize)]
struct GrantBody {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

pub async fn status(State(state): State<AppState>, req: Request) -> Response {
    if !dev_auth_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let headers = req.headers().clone();
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let user_id = match bearer_sub(&headers) {
        Ok(sub) => sub,
        Err(resp) => return *resp,
    };
    match status_map(&db, &user_id).await {
        Ok(map) => Json(json!({
            "user_id": user_id,
            "status": map,
        }))
        .into_response(),
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("读取同意记录失败：{e}"),
        ),
    }
}

pub async fn grant(State(state): State<AppState>, req: Request) -> Response {
    if !dev_auth_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 16 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return err(StatusCode::BAD_REQUEST, "invalid_body", "请求体读不出来"),
    };
    let payload: GrantBody = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(_) => return err(StatusCode::BAD_REQUEST, "invalid_body", "同意记录需要 JSON"),
    };
    let scope = payload.scope.unwrap_or_default().trim().to_string();
    if scope.is_empty() || scope.len() > 64 {
        return err(StatusCode::BAD_REQUEST, "missing_scope", "请指定 scope");
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let user_id = match bearer_sub(&parts.headers) {
        Ok(sub) => sub,
        Err(resp) => return *resp,
    };

    let purpose = if scope == "application_submit" {
        "explicit".to_string()
    } else {
        payload
            .purpose
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(scope.clone())
    };

    let existing = sqlx::query(
        "SELECT id FROM consents
         WHERE user_id = $1 AND scope = $2 AND status = 'granted'
         LIMIT 1",
    )
    .bind(&user_id)
    .bind(&scope)
    .fetch_optional(&db)
    .await;

    let existing_id: Option<String> = match existing {
        Ok(Some(row)) => Some(row.get("id")),
        Ok(None) => None,
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取同意记录失败：{e}"),
            );
        }
    };
    if let Some(consent_id) = existing_id {
        if scope == "application_submit" {
            let _ = sqlx::query(
                "UPDATE consents SET purpose = 'explicit', updated_at = now()
                 WHERE id = $1 AND (purpose IS NULL OR purpose NOT LIKE 'explicit%')",
            )
            .bind(&consent_id)
            .execute(&db)
            .await;
        }
        return Json(json!({ "granted": true, "consent_id": consent_id })).into_response();
    }

    let id = uuid::Uuid::new_v4().to_string();
    let inserted = sqlx::query(
        "INSERT INTO consents
            (id, user_id, scope, purpose, status, granted_at, created_at, updated_at)
         VALUES ($1, $2, $3, $4, 'granted', now(), now(), now())",
    )
    .bind(&id)
    .bind(&user_id)
    .bind(&scope)
    .bind(&purpose)
    .execute(&db)
    .await;

    if let Err(e) = inserted {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("写入同意记录失败：{e}"),
        );
    }
    Json(json!({ "granted": true, "consent_id": id })).into_response()
}

async fn status_map(db: &sqlx::PgPool, user_id: &str) -> Result<Map<String, Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT scope, purpose FROM consents WHERE user_id = $1 AND status = 'granted'",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    let mut map = Map::new();
    let mut core_granted = false;
    for row in rows {
        let scope: String = row.get("scope");
        if scope == "jobseeker_core" {
            core_granted = true;
        }
        let granted = if scope == "application_submit" {
            let purpose: Option<String> = row.get("purpose");
            application_purpose_counts(purpose.as_deref().unwrap_or(""))
        } else {
            true
        };
        map.insert(scope, Value::Bool(granted));
    }
    // 与 shared/common 的 require_consent 同步：兼容期 jobseeker_core 覆盖投递，
    // 严格模式（ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT=1）只认显式授权。
    if application_compat_grant(core_granted, explicit_application_required()) {
        map.insert("application_submit".to_string(), Value::Bool(true));
    }
    Ok(map)
}

fn env_truthy(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    )
}

fn explicit_application_required() -> bool {
    env_truthy("ZERVI_REQUIRE_EXPLICIT_APPLICATION_CONSENT")
}

fn application_compat_grant(core_granted: bool, strict: bool) -> bool {
    core_granted && !strict
}

fn application_purpose_counts(purpose: &str) -> bool {
    let text = purpose.trim();
    text == "explicit" || text.starts_with("explicit:")
}

#[cfg(test)]
mod tests {
    use super::{application_compat_grant, application_purpose_counts};

    #[test]
    fn application_submit_status_mirrors_compat_gate() {
        assert!(application_compat_grant(true, false));
        assert!(!application_compat_grant(true, true));
        assert!(!application_compat_grant(false, false));
        assert!(!application_compat_grant(false, true));
        assert!(application_purpose_counts("explicit"));
        assert!(application_purpose_counts("explicit:apply"));
        assert!(!application_purpose_counts("application_submit"));
    }
}
