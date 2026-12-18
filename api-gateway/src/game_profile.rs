//! 本地开发的游戏画像。
//!
//! `ZERVI_DEV_AUTH=1` 时，`GET /v1/game/profile`、`POST /v1/game/profile-sync`
//! 与 `POST /v1/game/mission-complete` 读写 PostgreSQL `game_profiles` /
//! `mission_completions`。
//! 开关关闭时原样转给 :5200，避免本地开发路由挡掉生产 looma 的 game 面。

use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::local_auth::{bearer_sub, db_or_503, dev_local_game_enabled, err};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct SyncBody {
    #[serde(default)]
    personality_type: Option<String>,
    #[serde(default)]
    personality_detail: Option<String>,
    #[serde(default)]
    identity: Option<String>,
}

pub async fn profile(State(state): State<AppState>, req: Request) -> Response {
    if !dev_local_game_enabled() {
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
    match load_profile(&db, &user_id).await {
        Ok(body) => Json(body).into_response(),
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("读取画像失败：{e}"),
        ),
    }
}

pub async fn sync(State(state): State<AppState>, req: Request) -> Response {
    if !dev_local_game_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return err(StatusCode::BAD_REQUEST, "invalid_body", "请求体读不出来");
        }
    };
    let payload: SyncBody = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(_) => {
            return err(StatusCode::BAD_REQUEST, "invalid_body", "画像同步需要 JSON");
        }
    };
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let user_id = match bearer_sub(&parts.headers) {
        Ok(sub) => sub,
        Err(resp) => return *resp,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let result = sqlx::query(
        "INSERT INTO game_profiles
            (id, user_id, identity, personality_type, personality_detail, xp, level, updated_at)
         VALUES ($1, $2, $3, $4, $5, 0, 1, now())
         ON CONFLICT (user_id) DO UPDATE SET
            identity = COALESCE(EXCLUDED.identity, game_profiles.identity),
            personality_type = COALESCE(EXCLUDED.personality_type, game_profiles.personality_type),
            personality_detail = COALESCE(EXCLUDED.personality_detail, game_profiles.personality_detail),
            updated_at = now()",
    )
    .bind(&id)
    .bind(&user_id)
    .bind(payload.identity.as_deref())
    .bind(payload.personality_type.as_deref())
    .bind(payload.personality_detail.as_deref())
    .execute(&db)
    .await;
    if let Err(e) = result {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("写入画像失败：{e}"),
        );
    }
    match load_profile(&db, &user_id).await {
        Ok(body) => Json(body).into_response(),
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("读取画像失败：{e}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct MissionBody {
    #[serde(default)]
    mission_id: Option<String>,
    #[serde(default)]
    xp_reward: Option<i32>,
}

/// POST /v1/game/mission-complete —— 任务完成落 `mission_completions`，
/// XP 计入 `game_profiles`。与 looma 侧 `complete_mission` 对齐：
/// 同一任务只发一次 XP（重复提交 409 already_completed）。
/// 注意：本地 PG 的 mission_completions 没有 UNIQUE(user_id, mission_id)
/// 约束，幂等靠先查后插；looma 侧 `match` 的共识门（403 consensus_required）
/// 在本地开发面不设，联调不阻塞。
pub async fn mission_complete(State(state): State<AppState>, req: Request) -> Response {
    if !dev_local_game_enabled() {
        return crate::route_to_legacy_backend(State(state), req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, 64 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return err(StatusCode::BAD_REQUEST, "invalid_body", "请求体读不出来");
        }
    };
    let payload: MissionBody = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(_) => {
            return err(StatusCode::BAD_REQUEST, "invalid_body", "任务完成需要 JSON");
        }
    };
    let mission_id = payload.mission_id.unwrap_or_default().trim().to_string();
    if mission_id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "mission_id required",
        );
    }
    let xp_reward = payload.xp_reward.unwrap_or(10);
    if xp_reward < 0 {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "xp_reward must be non-negative",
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

    // 幂等检查：同一 (user, mission) 只发一次 XP
    match sqlx::query(
        "SELECT id FROM mission_completions WHERE user_id = $1 AND mission_id = $2 LIMIT 1",
    )
    .bind(&user_id)
    .bind(&mission_id)
    .fetch_optional(&db)
    .await
    {
        Ok(Some(_)) => {
            return err(
                StatusCode::CONFLICT,
                "already_completed",
                format!("Mission {mission_id} already completed"),
            );
        }
        Ok(None) => {}
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("查询任务失败：{e}"),
            );
        }
    }

    // 保证 game_profiles 行存在（与 looma 侧 stub 语义一致）
    let pid = uuid::Uuid::new_v4().to_string();
    if let Err(e) = sqlx::query(
        "INSERT INTO game_profiles
            (id, user_id, identity, personality_type, personality_detail, xp, level, updated_at)
         VALUES ($1, $2, NULL, NULL, NULL, 0, 1, now())
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(&pid)
    .bind(&user_id)
    .execute(&db)
    .await
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("初始化画像失败：{e}"),
        );
    }

    let cid = uuid::Uuid::new_v4().to_string();
    if let Err(e) = sqlx::query(
        "INSERT INTO mission_completions (id, user_id, mission_id, xp_reward, completed_at)
         VALUES ($1, $2, $3, $4, now())",
    )
    .bind(&cid)
    .bind(&user_id)
    .bind(&mission_id)
    .bind(xp_reward)
    .execute(&db)
    .await
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("写入任务失败：{e}"),
        );
    }

    // XP 计入 game_profiles
    if let Err(e) = sqlx::query(
        "UPDATE game_profiles SET xp = COALESCE(xp, 0) + $1, updated_at = now() WHERE user_id = $2",
    )
    .bind(xp_reward)
    .bind(&user_id)
    .execute(&db)
    .await
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("累计 XP 失败：{e}"),
        );
    }

    // 与 looma _calculate_level 对齐：level = floor(sqrt(xp / 100)) + 1
    let total_xp: i64 = match sqlx::query(
        "SELECT COALESCE(xp, 0)::bigint AS xp FROM game_profiles WHERE user_id = $1",
    )
    .bind(&user_id)
    .fetch_one(&db)
    .await
    {
        Ok(row) => row.try_get("xp").unwrap_or(0),
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("读取 XP 失败：{e}"),
            );
        }
    };
    let level = ((total_xp as f64 / 100.0).sqrt().floor() as i64) + 1;
    if let Err(e) = sqlx::query("UPDATE game_profiles SET level = $1 WHERE user_id = $2")
        .bind(level as i32)
        .bind(&user_id)
        .execute(&db)
        .await
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("写入等级失败：{e}"),
        );
    }

    Json(json!({
        "message": "mission completed",
        "mission_id": mission_id,
        "xp_earned": xp_reward,
        "total_xp": total_xp,
        "level": level,
    }))
    .into_response()
}

async fn load_profile(db: &sqlx::PgPool, user_id: &str) -> Result<Value, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, user_id, identity, personality_type, personality_detail,
                COALESCE(xp, 0) AS xp, COALESCE(level, 1) AS level,
                COALESCE(updated_at::text, '') AS updated_at
         FROM game_profiles WHERE user_id = $1 LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    let missions = sqlx::query(
        "SELECT mission_id FROM mission_completions WHERE user_id = $1 ORDER BY completed_at",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    let mission_ids: Vec<String> = missions
        .iter()
        .filter_map(|row| row.try_get::<String, _>("mission_id").ok())
        .collect();
    let total_xp: i64 = sqlx::query(
        "SELECT COALESCE(SUM(xp_reward), 0)::bigint AS total FROM mission_completions WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_one(db)
    .await?
    .try_get("total")
    .unwrap_or(0);

    let (id, identity, personality_type, personality_detail, xp, level, updated_at) = match row {
        Some(row) => (
            row.try_get::<String, _>("id").unwrap_or_default(),
            row.try_get::<Option<String>, _>("identity").ok().flatten(),
            row.try_get::<Option<String>, _>("personality_type")
                .ok()
                .flatten()
                .unwrap_or_default(),
            row.try_get::<Option<String>, _>("personality_detail")
                .ok()
                .flatten()
                .unwrap_or_default(),
            row.try_get::<i32, _>("xp").unwrap_or(0),
            row.try_get::<i32, _>("level").unwrap_or(1),
            row.try_get::<String, _>("updated_at").unwrap_or_default(),
        ),
        None => (
            String::new(),
            None,
            String::new(),
            String::new(),
            0,
            1,
            String::new(),
        ),
    };

    Ok(json!({
        "id": id,
        "user_id": user_id,
        "identity": identity,
        "personality_type": personality_type,
        "personality_detail": personality_detail,
        "xp": xp,
        "level": level,
        "missions_completed": mission_ids,
        "total_mission_xp": total_xp,
        "updated_at": updated_at,
    }))
}
