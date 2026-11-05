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
        Err(resp) => return resp,
    };
    let user_id = match bearer_sub(&headers) {
        Ok(sub) => sub,
        Err(resp) => return resp,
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
        Err(resp) => return resp,
    };
    let user_id = match bearer_sub(&parts.headers) {
        Ok(sub) => sub,
        Err(resp) => return resp,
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
        return Json(json!({ "granted": true, "consent_id": consent_id })).into_response();
    }

    let id = uuid::Uuid::new_v4().to_string();
    let purpose = payload.purpose.filter(|s| !s.trim().is_empty()).unwrap_or(scope.clone());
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
        "SELECT scope FROM consents WHERE user_id = $1 AND status = 'granted'",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    let mut map = Map::new();
    for row in rows {
        let scope: String = row.get("scope");
        map.insert(scope, Value::Bool(true));
    }
    Ok(map)
}
