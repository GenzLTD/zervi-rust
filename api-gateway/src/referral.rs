//! 本地开发的 HR 画像分享码。
//!
//! `ZERVI_DEV_AUTH=1` 时：
//! - `POST /v1/referral/create`（`purpose=profile_share`）写入 `share_codes`
//! - `GET /v1/referral/profile-view/:code` 公开读取，不要求登录
//!
//! 开关关闭时两条都转给 :5200。普通邀请码 `purpose=referral` 仍走旧桩。

use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::local_auth::{bearer_sub, db_or_503, dev_local_game_enabled, err};
use crate::AppState;

const PROFILE_SHARE: &str = "profile_share";

#[derive(Debug, Deserialize)]
struct CreateBody {
    #[serde(default)]
    purpose: Option<String>,
}

pub async fn create(State(state): State<AppState>, req: Request) -> Response {
    if !dev_local_game_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 16 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return err(StatusCode::BAD_REQUEST, "invalid_body", "请求体读不出来"),
    };
    let payload: CreateBody = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(_) => return err(StatusCode::BAD_REQUEST, "invalid_body", "分享码需要 JSON"),
    };
    if payload.purpose.as_deref() != Some(PROFILE_SHARE) {
        return err(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            "本地网关这一轮只签发 purpose=profile_share",
        );
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let user_id = match bearer_sub(&parts.headers) {
        Ok(sub) => sub,
        Err(resp) => return *resp,
    };

    let existing = sqlx::query(
        "SELECT code FROM share_codes
         WHERE owner_id = $1 AND scope = $2 AND status = 'active' AND expires_at > now()
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .bind(&user_id)
    .bind(PROFILE_SHARE)
    .fetch_optional(&db)
    .await;

    match existing {
        Ok(Some(row)) => {
            let code: String = row.get("code");
            return Json(json!({
                "code": code,
                "purpose": PROFILE_SHARE,
                "tier_grant": PROFILE_SHARE,
            }))
            .into_response();
        }
        Ok(None) => {}
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取分享码失败：{e}"),
            );
        }
    }

    let id = uuid::Uuid::new_v4().to_string();
    let code = share_code();
    let inserted = sqlx::query(
        "INSERT INTO share_codes
            (id, code, owner_id, scope, max_access_count, access_count, expires_at, status, created_at)
         VALUES ($1, $2, $3, $4, 100000, 0, now() + interval '365 days', 'active', now())",
    )
    .bind(&id)
    .bind(&code)
    .bind(&user_id)
    .bind(PROFILE_SHARE)
    .execute(&db)
    .await;

    if let Err(e) = inserted {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("写入分享码失败：{e}"),
        );
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "code": code,
            "purpose": PROFILE_SHARE,
            "tier_grant": PROFILE_SHARE,
        })),
    )
        .into_response()
}

pub async fn profile_view(
    State(state): State<AppState>,
    Path(code): Path<String>,
    req: Request,
) -> Response {
    if !dev_local_game_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let code = code.trim().to_uppercase();
    if code.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "share code required",
        );
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };

    let share = sqlx::query(
        "SELECT owner_id FROM share_codes
         WHERE upper(code) = $1 AND scope = $2 AND status = 'active' AND expires_at > now()",
    )
    .bind(&code)
    .bind(PROFILE_SHARE)
    .fetch_optional(&db)
    .await;

    let owner_id: String = match share {
        Ok(Some(row)) => row.get("owner_id"),
        Ok(None) => {
            return err(StatusCode::NOT_FOUND, "not_found", "分享码无效或已失效");
        }
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取分享码失败：{e}"),
            );
        }
    };

    let profile = sqlx::query(
        "SELECT personality_type, personality_detail,
                COALESCE(xp, 0)::int AS xp, COALESCE(level, 1)::int AS level
         FROM game_profiles WHERE user_id = $1",
    )
    .bind(&owner_id)
    .fetch_optional(&db)
    .await;

    let profile = match profile {
        Ok(Some(row)) => row,
        Ok(None) => {
            return err(StatusCode::NOT_FOUND, "not_found", "该用户尚未完成人格测试");
        }
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取画像失败：{e}"),
            );
        }
    };

    let user = sqlx::query("SELECT name, email FROM users WHERE id = $1")
        .bind(&owner_id)
        .fetch_optional(&db)
        .await;
    let (name, email) = match user {
        Ok(Some(row)) => (
            row.get::<Option<String>, _>("name"),
            row.get::<Option<String>, _>("email"),
        ),
        Ok(None) => (None, None),
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取用户失败：{e}"),
            );
        }
    };

    let _ = sqlx::query(
        "UPDATE share_codes SET access_count = access_count + 1 WHERE upper(code) = $1",
    )
    .bind(&code)
    .execute(&db)
    .await;

    let events = sqlx::query(
        "SELECT COUNT(*)::int AS event_count,
                to_char(MAX(occurred_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS last_active_at
         FROM timeline_events WHERE user_id = $1",
    )
    .bind(&owner_id)
    .fetch_one(&db)
    .await;
    let (event_count, last_active_at): (i32, Option<String>) = match events {
        Ok(row) => (row.get("event_count"), row.get("last_active_at")),
        Err(_) => (0, None),
    };
    let has_thickness = event_count > 0;

    let personality_type: Option<String> = profile.get("personality_type");
    let detail_raw: Option<String> = profile.get("personality_detail");
    let xp: i32 = profile.try_get("xp").unwrap_or(0);
    let level: i32 = profile.try_get("level").unwrap_or(1);

    Json(json!({
        "share_code": code,
        "user_id": owner_id,
        "user_display": display_name(name, email),
        "personality_type": personality_type,
        "personality_detail": parse_detail(detail_raw),
        "xp": xp,
        "level": level,
        "timeline_l1": {
            "level": "l1",
            "event_count": event_count,
            "has_thickness": has_thickness,
            "confidence": if has_thickness { "thin" } else { "empty" },
            "message": if has_thickness {
                "已有行为记录，厚度仍薄"
            } else {
                "尚无足够行为沉淀，画像厚度不足"
            },
            "last_active_at": last_active_at,
            "recent_labels": [],
        },
    }))
    .into_response()
}

fn share_code() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase()
}

fn display_name(name: Option<String>, email: Option<String>) -> String {
    let raw = name
        .filter(|s| !s.trim().is_empty())
        .or(email)
        .unwrap_or_else(|| "求职者".to_string());
    if let Some((local, _)) = raw.split_once('@') {
        if local.is_empty() {
            "求职者".to_string()
        } else {
            local.to_string()
        }
    } else {
        raw
    }
}

fn parse_detail(raw: Option<String>) -> Value {
    let Some(raw) = raw else {
        return Value::Null;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(trimmed).unwrap_or(Value::String(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_hides_email_domain() {
        assert_eq!(
            display_name(None, Some("mp-devtools@local.test".into())),
            "mp-devtools"
        );
        assert_eq!(
            display_name(Some("星云艺术家".into()), Some("a@b.c".into())),
            "星云艺术家"
        );
    }

    #[test]
    fn detail_keeps_object_for_either_vocabulary() {
        let entj = parse_detail(Some(
            r#"{"name":"ENTJ","strengths":["领导力"],"growth":["耐心倾听"]}"#.into(),
        ));
        assert_eq!(entj["name"], "ENTJ");
        assert_eq!(entj["strengths"][0], "领导力");
        let archetype = parse_detail(Some(r#"{"name":"星云艺术家","emoji":"🎨"}"#.into()));
        assert_eq!(archetype["name"], "星云艺术家");
    }
}
