//! 求职窗口：个人求职期，或某一场仍开放的招聘会。
//!
//! 打开页面不会开始匹配。本人选定窗口后才读简历；离开即停。
//! 不带 event_id 是个人求职期。带 event_id 时，这场必须开放且落在起止时间内，
//! 本人必须是本场求职者，岗位只取本场已登记企业。

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::looma::{fail, require_consent, resolve_principal, AppState, AuthMode, Principal};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

use crate::jobfair::{
    job_company_name, query_all, query_one, require_seeking_session, seeking_is_active, text,
    SEEKING_IDLE_TTL_HOURS,
};

const MEMBER_ROLES: &[&str] = &["organizer", "exhibitor", "jobseeker"];

#[derive(Debug, Clone)]
pub struct Window {
    pub kind: &'static str,
    pub event_id: Option<String>,
    pub name: String,
    /// None 表示个人求职期，不按企业收窄。Some 表示只保留这些企业名。
    pub companies: Option<HashSet<String>>,
    /// 场次登记企业 id 集合（与 companies 同时填充）；岗位带 companyId/company_id 时按 id 精确过滤。
    pub company_ids: Option<HashSet<String>>,
}

/// 当前上海时间戳，格式 `YYYY-MM-DDTHH:MM:SS+0800`。
///
/// # Errors
///
/// UTC+8 偏移无法构造时返回错误。
fn now_stamp() -> Result<String, String> {
    let Some(tz) = chrono::FixedOffset::east_opt(8 * 3600) else {
        return Err("UTC+8 offset".into());
    };
    Ok(chrono::Utc::now()
        .with_timezone(&tz)
        .format("%Y-%m-%dT%H:%M:%S%z")
        .to_string())
}

fn stamp_for<'a>(bound: &str, now: &'a str) -> &'a str {
    if bound.len() == 10 {
        now.get(..10).unwrap_or(now)
    } else {
        now
    }
}

/// 起止时间只接受空值、`YYYY-MM-DD`，或 `YYYY-MM-DDTHH:MM:SS±HHMM`。
pub fn valid_event_bound(raw: &str) -> bool {
    if raw.is_empty() {
        return true;
    }
    if raw.len() == 10 {
        return chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").is_ok();
    }
    // 与 now_stamp 同一长度：`+0800`，拒绝 `Z` 和 `+08:00`，避免字典序比较误判。
    raw.len() == 24 && chrono::DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z").is_ok()
}

fn bound_instant(raw: &str, end_of_day: bool) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if raw.is_empty() {
        return None;
    }
    let tz = chrono::FixedOffset::east_opt(8 * 3600)?;
    if raw.len() == 10 {
        let date = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
        let time = if end_of_day {
            chrono::NaiveTime::from_hms_opt(23, 59, 59)?
        } else {
            chrono::NaiveTime::from_hms_opt(0, 0, 0)?
        };
        return date.and_time(time).and_local_timezone(tz).single();
    }
    if raw.len() != 24 {
        return None;
    }
    chrono::DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z").ok()
}

pub fn event_bounds_ordered(starts_at: &str, ends_at: &str) -> bool {
    match (
        bound_instant(starts_at, false),
        bound_instant(ends_at, true),
    ) {
        (Some(start), Some(end)) => start <= end,
        _ => true,
    }
}

/// 场次 status 为 open，且当前时间落在起止范围内。日期按当天比较。
pub fn window_is_open(status: &str, starts_at: &str, ends_at: &str, now: &str) -> bool {
    if status != "open" {
        return false;
    }
    if !starts_at.is_empty() && stamp_for(starts_at, now) < starts_at {
        return false;
    }
    if !ends_at.is_empty() && stamp_for(ends_at, now) > ends_at {
        return false;
    }
    true
}

/// 场次是否已经结束。`ends_at` 为空视为不结束；日期按当天 23:59:59 计。
pub fn event_ended(ends_at: &str, now: &str) -> bool {
    match (bound_instant(ends_at, true), bound_instant(now, false)) {
        (Some(end), Some(now)) => now > end,
        _ => false,
    }
}

/// 岗位是否属于窗口。个人求职期一律通过；场次窗口里岗位带企业 id 时按 id 判定，
/// 否则回退到企业名精确匹配（老数据没有 id）。
pub fn job_in_window(window: &Window, job: &Value) -> bool {
    let Some(companies) = window.companies.as_ref() else {
        return true;
    };
    for key in ["companyId", "company_id"] {
        if let Some(id) = job
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            return window
                .company_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(id));
        }
    }
    let name = job_company_name(job);
    !name.is_empty() && companies.contains(&name)
}

pub fn jobs_in_window(window: &Window, jobs: Vec<Value>) -> Vec<Value> {
    if window.companies.is_none() {
        return jobs;
    }
    jobs.into_iter()
        .filter(|job| job_in_window(window, job))
        .collect()
}

fn env_truthy(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    )
}

fn is_admin(principal: &Principal) -> bool {
    principal.role == "admin"
}

fn can_open_event(principal: &Principal) -> bool {
    is_admin(principal) || env_truthy("ZERVI_DEV_AUTH")
}

/// 查询用户在本场的角色；没有成员记录时返回空字符串。
///
/// # Errors
///
/// 查询成员角色失败时返回错误说明。
async fn member_role(state: &AppState, event_id: &str, user_id: &str) -> Result<String, String> {
    let row = query_one(
        state,
        "SELECT role FROM jobfair_event_members WHERE event_id = $1 AND user_id = $2",
        vec![event_id.to_string().into(), user_id.to_string().into()],
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.map(|r| text(&r, "role")).unwrap_or_default())
}

/// 管理员或本场主办方可以管理这场招聘会。
///
/// # Errors
///
/// 查询成员角色失败时返回错误说明。
async fn can_manage(
    state: &AppState,
    principal: &Principal,
    event_id: &str,
) -> Result<bool, String> {
    if is_admin(principal) {
        return Ok(true);
    }
    Ok(member_role(state, event_id, &principal.user_id).await? == "organizer")
}

struct EventRow {
    id: String,
    name: String,
    status: String,
    starts_at: String,
    ends_at: String,
}

/// 按 id 读取场次；不存在时返回 `None`。
///
/// # Errors
///
/// 查询场次失败时返回错误说明。
async fn load_event(state: &AppState, event_id: &str) -> Result<Option<EventRow>, String> {
    let row = query_one(
        state,
        "SELECT id, name, status, starts_at, ends_at FROM jobfair_events WHERE id = $1",
        vec![event_id.to_string().into()],
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.map(|r| EventRow {
        id: text(&r, "id"),
        name: text(&r, "name"),
        status: text(&r, "status"),
        starts_at: text(&r, "starts_at"),
        ends_at: text(&r, "ends_at"),
    }))
}

/// 本场已登记企业的名称集合与 id 集合。
///
/// # Errors
///
/// 查询登记企业失败时返回错误说明。
async fn event_companies(
    state: &AppState,
    event_id: &str,
) -> Result<(HashSet<String>, HashSet<String>), String> {
    let rows = query_all(
        state,
        "SELECT c.id, c.name FROM jobfair_event_companies ec
         JOIN companies c ON c.id = ec.company_id
         WHERE ec.event_id = $1",
        vec![event_id.to_string().into()],
    )
    .await
    .map_err(|e| e.to_string())?;
    let names = rows
        .iter()
        .map(|r| text(r, "name").trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    let ids = rows
        .iter()
        .map(|r| text(r, "id").trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    Ok((names, ids))
}

/// 进入一场之前：场次存在、当前开放、本人是本场求职者。
///
/// # Errors
///
/// 场次不存在时返回 404；场次未开放或不在起止时间内返回 403 `event_closed`；
/// 本人不是本场求职者时返回 403 `not_member`；查询失败或无法生成当前时间戳时返回 500。
async fn check_event(
    state: &AppState,
    user_id: &str,
    event_id: &str,
) -> Result<Window, Box<Response>> {
    let Some(event) = load_event(state, event_id)
        .await
        .map_err(|e| Box::new(fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e)))?
    else {
        return Err(Box::new(fail(
            StatusCode::NOT_FOUND,
            "not_found",
            "招聘会不存在",
        )));
    };
    let now = now_stamp()
        .map_err(|e| Box::new(fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e)))?;
    if !window_is_open(&event.status, &event.starts_at, &event.ends_at, &now) {
        return Err(Box::new(fail(
            StatusCode::FORBIDDEN,
            "event_closed",
            "这场招聘会未开放，或还不在它的起止时间内。",
        )));
    }
    let role = member_role(state, event_id, user_id)
        .await
        .map_err(|e| Box::new(fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e)))?;
    if role != "jobseeker" {
        return Err(Box::new(fail(
            StatusCode::FORBIDDEN,
            "not_member",
            "只有本场求职者可以在这场里打开匹配。",
        )));
    }
    Ok(Window {
        kind: "event",
        event_id: Some(event.id),
        name: event.name,
        companies: None,
        company_ids: None,
    })
}

/// 当前求职会话的 status、是否仍在 TTL 内、以及绑定的场次 id。
///
/// # Errors
///
/// 查询求职会话失败时返回错误说明。
async fn current_session(
    state: &AppState,
    user_id: &str,
) -> Result<(Option<String>, bool, Option<String>), String> {
    let row = query_one(
        state,
        "SELECT status, event_id, \
         (last_seen > now() - make_interval(hours => $2::int))::text AS fresh \
         FROM seeking_sessions WHERE user_id = $1",
        vec![
            user_id.to_string().into(),
            (SEEKING_IDLE_TTL_HOURS as i32).into(),
        ],
    )
    .await
    .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        return Ok((None, false, None));
    };
    let status = text(&row, "status");
    let fresh = text(&row, "fresh") == "true";
    let event_id = text(&row, "event_id").trim().to_string();
    Ok((
        Some(status),
        fresh,
        if event_id.is_empty() {
            None
        } else {
            Some(event_id)
        },
    ))
}

fn personal_window() -> Window {
    Window {
        kind: "personal",
        event_id: None,
        name: "个人求职期".into(),
        companies: None,
        company_ids: None,
    }
}

/// 求职窗口门控沿用 D8：读 `last_seen` 与 24h TTL，默认过渡兼容；active 访问滑动续期。
/// 绑了场次时，场次关闭或身份不再是求职者则拒绝，且调用方不得读简历。
///
/// # Errors
///
/// 求职会话未开启且不在兼容放行范围时返回 403；绑了场次但场次不可用或身份不符时返回
/// 对应的 404 / 403；查询失败时返回 500。
pub async fn require_window(state: &AppState, user_id: &str) -> Result<Window, Box<Response>> {
    require_seeking_session(state, user_id).await?;
    let (_status, _fresh, event_id) = current_session(state, user_id)
        .await
        .map_err(|e| Box::new(fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e)))?;
    let Some(event_id) = event_id else {
        return Ok(personal_window());
    };
    // 兼容期无会话记录时不会绑场次；有 event_id 的行必须仍是有效窗口。
    let mut window = check_event(state, user_id, &event_id).await?;
    let (names, ids) = event_companies(state, &event_id)
        .await
        .map_err(|e| Box::new(fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e)))?;
    window.companies = Some(names);
    window.company_ids = Some(ids);
    Ok(window)
}

impl Window {
    /// 个人求职期不按企业收窄。场次窗口只接受已登记企业名。
    pub fn allows_company_name(&self, name: &str) -> bool {
        match &self.companies {
            None => true,
            Some(companies) => {
                let name = name.trim();
                !name.is_empty() && companies.contains(name)
            }
        }
    }
}

fn json_body(body: &Bytes) -> Value {
    if body.is_empty() {
        return json!({});
    }
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

fn body_text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

pub async fn list_windows(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let mut windows = vec![json!({
        "kind": "personal",
        "event_id": Value::Null,
        "name": "个人求职期",
    })];
    let rows = match query_all(
        &state,
        "SELECT e.id, e.name, e.status, e.starts_at, e.ends_at
         FROM jobfair_events e
         JOIN jobfair_event_members m ON m.event_id = e.id
         WHERE m.user_id = $1 AND m.role = 'jobseeker'
         ORDER BY e.created_at DESC",
        vec![principal.user_id.clone().into()],
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                e.to_string(),
            )
        }
    };
    let now = match now_stamp() {
        Ok(now) => now,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    for row in rows {
        let status = text(&row, "status");
        let starts_at = text(&row, "starts_at");
        let ends_at = text(&row, "ends_at");
        if !window_is_open(&status, &starts_at, &ends_at, &now) {
            continue;
        }
        windows.push(json!({
            "kind": "event",
            "event_id": text(&row, "id"),
            "name": text(&row, "name"),
            "starts_at": starts_at,
            "ends_at": ends_at,
        }));
    }
    Json(json!({ "windows": windows })).into_response()
}

pub async fn start_seeking(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(r) = require_consent(&state, &principal, "jobseeker_core").await {
        return *r;
    }
    let payload = json_body(&body);
    let event_id = body_text(&payload, "event_id");
    let window = if event_id.is_empty() {
        Window {
            kind: "personal",
            event_id: None,
            name: "个人求职期".into(),
            companies: None,
            company_ids: None,
        }
    } else {
        match check_event(&state, &principal.user_id, &event_id).await {
            Ok(window) => window,
            Err(r) => return *r,
        }
    };
    let event_value: sea_orm::Value = match window.event_id.clone() {
        Some(id) => id.into(),
        None => sea_orm::Value::String(None),
    };
    if let Err(e) = state
        .db
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO seeking_sessions (user_id, status, started_at, ended_at, last_seen, event_id)
             VALUES ($1, 'active', now(), NULL, now(), $2)
             ON CONFLICT (user_id) DO UPDATE
             SET status = 'active', started_at = now(), ended_at = NULL, last_seen = now(), event_id = EXCLUDED.event_id",
            [principal.user_id.clone().into(), event_value],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e.to_string());
    }
    Json(json!({
        "session": "active",
        "active": true,
        "window": window.kind,
        "event_id": window.event_id,
        "event_name": window.name,
    }))
    .into_response()
}

pub async fn stop_seeking(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(e) = state
        .db
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO seeking_sessions (user_id, status, started_at, ended_at, last_seen, event_id)
             VALUES ($1, 'ended', now(), now(), now(), NULL)
             ON CONFLICT (user_id) DO UPDATE
             SET status = 'ended', ended_at = now(), last_seen = now(), event_id = NULL",
            [principal.user_id.clone().into()],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e.to_string());
    }
    Json(json!({ "session": "ended", "active": false })).into_response()
}

pub async fn seeking_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let active = match seeking_is_active(&state, &principal.user_id).await {
        Ok(active) => active,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    let event_id = match current_session(&state, &principal.user_id).await {
        Ok((_, _, event_id)) => event_id,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    if !active {
        return Json(json!({
            "session": "ended",
            "active": false,
            "window": Value::Null,
            "event_id": Value::Null,
            "event_name": Value::Null,
        }))
        .into_response();
    }
    if let Some(id) = event_id.as_deref() {
        match check_event(&state, &principal.user_id, id).await {
            Ok(window) => {
                return Json(json!({
                    "session": "active",
                    "active": true,
                    "window": window.kind,
                    "event_id": window.event_id,
                    "event_name": window.name,
                }))
                .into_response();
            }
            Err(resp) if resp.status().is_server_error() => return *resp,
            Err(_) => {
                return Json(json!({
                    "session": "ended",
                    "active": false,
                    "window": Value::Null,
                    "event_id": Value::Null,
                    "event_name": Value::Null,
                }))
                .into_response();
            }
        }
    }
    Json(json!({
        "session": "active",
        "active": true,
        "window": "personal",
        "event_id": Value::Null,
        "event_name": "个人求职期",
    }))
    .into_response()
}

fn event_json(event: &EventRow, role: &str, company_count: i64) -> Value {
    json!({
        "id": event.id,
        "name": event.name,
        "status": event.status,
        "starts_at": event.starts_at,
        "ends_at": event.ends_at,
        "role": if role.is_empty() { Value::Null } else { json!(role) },
        "company_count": company_count,
    })
}

pub async fn list_events(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let sql = if is_admin(&principal) {
        "SELECT e.id, e.name, e.status, e.starts_at, e.ends_at, m.role AS role,
                COALESCE(c.n, 0)::bigint AS company_count
         FROM jobfair_events e
         LEFT JOIN jobfair_event_members m ON m.event_id = e.id AND m.user_id = $1
         LEFT JOIN (
             SELECT event_id, COUNT(*) AS n FROM jobfair_event_companies GROUP BY event_id
         ) c ON c.event_id = e.id
         ORDER BY e.created_at DESC"
    } else {
        "SELECT e.id, e.name, e.status, e.starts_at, e.ends_at, m.role AS role,
                COALESCE(c.n, 0)::bigint AS company_count
         FROM jobfair_events e
         JOIN jobfair_event_members m ON m.event_id = e.id
         LEFT JOIN (
             SELECT event_id, COUNT(*) AS n FROM jobfair_event_companies GROUP BY event_id
         ) c ON c.event_id = e.id
         WHERE m.user_id = $1
         ORDER BY e.created_at DESC"
    };
    let rows = match query_all(&state, sql, vec![principal.user_id.clone().into()]).await {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let mut events = Vec::new();
    for row in rows {
        let event = EventRow {
            id: text(&row, "id"),
            name: text(&row, "name"),
            status: text(&row, "status"),
            starts_at: text(&row, "starts_at"),
            ends_at: text(&row, "ends_at"),
        };
        let count = row.try_get::<i64>("", "company_count").unwrap_or(0);
        events.push(event_json(&event, &text(&row, "role"), count));
    }
    let total = events.len();
    Json(json!({ "events": events, "total": total })).into_response()
}

pub async fn create_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if !can_open_event(&principal) {
        return fail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有管理员可以开办招聘会",
        );
    }
    let payload = json_body(&body);
    let name = body_text(&payload, "name");
    if name.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "请填写招聘会名称");
    }
    let starts_at = body_text(&payload, "starts_at");
    let ends_at = body_text(&payload, "ends_at");
    if !valid_event_bound(&starts_at) || !valid_event_bound(&ends_at) {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "起止时间只接受 YYYY-MM-DD 或 YYYY-MM-DDTHH:MM:SS+0800",
        );
    }
    if !event_bounds_ordered(&starts_at, &ends_at) {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "开始时间不能晚于结束时间",
        );
    }
    let event_id = Uuid::new_v4().to_string();
    let member_id = Uuid::new_v4().to_string();
    let starts_value: sea_orm::Value = if starts_at.is_empty() {
        sea_orm::Value::String(None)
    } else {
        starts_at.clone().into()
    };
    let ends_value: sea_orm::Value = if ends_at.is_empty() {
        sea_orm::Value::String(None)
    } else {
        ends_at.clone().into()
    };
    let txn = match state.db.begin().await {
        Ok(txn) => txn,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    if let Err(e) = txn
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO jobfair_events (id, name, status, starts_at, ends_at)
             VALUES ($1, $2, 'open', $3, $4)",
            [
                event_id.clone().into(),
                name.clone().into(),
                starts_value,
                ends_value,
            ],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    if let Err(e) = txn
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO jobfair_event_members (id, event_id, user_id, role)
             VALUES ($1, $2, $3, 'organizer')",
            [
                member_id.into(),
                event_id.clone().into(),
                principal.user_id.clone().into(),
            ],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    if let Err(e) = txn.commit().await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "event": {
                "id": event_id,
                "name": name,
                "status": "open",
                "role": "organizer",
                "starts_at": if starts_at.is_empty() { Value::Null } else { json!(starts_at) },
                "ends_at": if ends_at.is_empty() { Value::Null } else { json!(ends_at) },
            }
        })),
    )
        .into_response()
}

pub async fn get_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(event_id): Path<String>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let event = match load_event(&state, &event_id).await {
        Ok(Some(event)) => event,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "招聘会不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    };
    let role = match member_role(&state, &event_id, &principal.user_id).await {
        Ok(role) => role,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    };
    if role.is_empty() && !is_admin(&principal) {
        return fail(StatusCode::FORBIDDEN, "forbidden", "你不是本场成员");
    }
    let companies = match query_all(
        &state,
        "SELECT c.id, c.name FROM jobfair_event_companies ec
         JOIN companies c ON c.id = ec.company_id
         WHERE ec.event_id = $1
         ORDER BY c.name",
        vec![event_id.clone().into()],
    )
    .await
    {
        Ok(rows) => rows
            .iter()
            .map(|r| json!({ "id": text(r, "id"), "name": text(r, "name") }))
            .collect::<Vec<_>>(),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let mut payload = event_json(&event, &role, companies.len() as i64);
    payload["companies"] = json!(companies);
    Json(json!({ "event": payload })).into_response()
}

async fn set_event_status(
    state: &AppState,
    headers: &HeaderMap,
    event_id: &str,
    status: &str,
) -> Response {
    let principal = match resolve_principal(state, headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let event = match load_event(state, event_id).await {
        Ok(Some(event)) => event,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "招聘会不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    };
    match can_manage(state, &principal, event_id).await {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::FORBIDDEN,
                "forbidden",
                "只有本场主办方可以改这场的开放状态",
            )
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    if status == "open" {
        let now = match now_stamp() {
            Ok(now) => now,
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
        };
        if event_ended(&event.ends_at, &now) {
            return fail(
                StatusCode::CONFLICT,
                "event_expired",
                "这场招聘会已过结束时间，不能重新开放",
            );
        }
    }
    if let Err(e) = state
        .db
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "UPDATE jobfair_events SET status = $1 WHERE id = $2",
            [status.to_string().into(), event_id.to_string().into()],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    Json(json!({ "event_id": event_id, "status": status })).into_response()
}

pub async fn close_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(event_id): Path<String>,
) -> Response {
    set_event_status(&state, &headers, &event_id, "closed").await
}

pub async fn open_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(event_id): Path<String>,
) -> Response {
    set_event_status(&state, &headers, &event_id, "open").await
}

pub async fn grant_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(event_id): Path<String>,
    body: Bytes,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let payload = json_body(&body);
    let target_id = body_text(&payload, "user_id");
    let role = body_text(&payload, "role");
    if target_id.is_empty() || !MEMBER_ROLES.contains(&role.as_str()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "需要 user_id，以及 organizer、exhibitor 或 jobseeker",
        );
    }
    match load_event(&state, &event_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "招聘会不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    match can_manage(&state, &principal, &event_id).await {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::FORBIDDEN,
                "forbidden",
                "只有本场主办方可以授予角色",
            )
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    match query_one(
        &state,
        "SELECT id FROM users WHERE id = $1",
        vec![target_id.clone().into()],
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "用户不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
    let member_id = Uuid::new_v4().to_string();
    if let Err(e) = state
        .db
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO jobfair_event_members (id, event_id, user_id, role)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (event_id, user_id) DO UPDATE SET role = EXCLUDED.role",
            [
                member_id.into(),
                event_id.clone().into(),
                target_id.clone().into(),
                role.clone().into(),
            ],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    Json(json!({ "event_id": event_id, "user_id": target_id, "role": role })).into_response()
}

pub async fn attach_companies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(event_id): Path<String>,
    body: Bytes,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match load_event(&state, &event_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "招聘会不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    match can_manage(&state, &principal, &event_id).await {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::FORBIDDEN,
                "forbidden",
                "只有本场主办方可以登记参会企业",
            )
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    let payload = json_body(&body);
    let mut company_ids = Vec::new();
    let single = body_text(&payload, "company_id");
    if !single.is_empty() {
        company_ids.push(single);
    }
    if let Some(list) = payload.get("company_ids").and_then(|v| v.as_array()) {
        for item in list {
            let id = item.as_str().unwrap_or("").trim().to_string();
            if !id.is_empty() && !company_ids.contains(&id) {
                company_ids.push(id);
            }
        }
    }
    if company_ids.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "需要 company_id 或 company_ids",
        );
    }
    for company_id in &company_ids {
        let found = query_one(
            &state,
            "SELECT id FROM companies WHERE id = $1",
            vec![company_id.clone().into()],
        )
        .await;
        match found {
            Ok(Some(_)) => {}
            Ok(None) => {
                return fail(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("企业不存在：{company_id}"),
                )
            }
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
        }
    }
    let txn = match state.db.begin().await {
        Ok(txn) => txn,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    for company_id in &company_ids {
        if let Err(e) = txn
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "INSERT INTO jobfair_event_companies (event_id, company_id)
                 VALUES ($1, $2)
                 ON CONFLICT (event_id, company_id) DO NOTHING",
                [event_id.clone().into(), company_id.clone().into()],
            ))
            .await
        {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
        }
    }
    if let Err(e) = txn.commit().await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    Json(json!({ "event_id": event_id, "company_ids": company_ids })).into_response()
}

pub async fn attach_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((event_id, session_id)): Path<(String, String)>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match load_event(&state, &event_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "招聘会不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    match can_manage(&state, &principal, &event_id).await {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::FORBIDDEN,
                "forbidden",
                "只有本场主办方可以挂靠预约场次",
            )
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
    let current_event = match query_one(
        &state,
        "SELECT id, event_id FROM appointment_sessions WHERE id = $1",
        vec![session_id.clone().into()],
    )
    .await
    {
        Ok(Some(row)) => text(&row, "event_id").trim().to_string(),
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "预约场次不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    if !current_event.is_empty() && current_event != event_id {
        return fail(
            StatusCode::CONFLICT,
            "already_attached",
            "这场预约已挂靠其他招聘会",
        );
    }
    match state
        .db
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "UPDATE appointment_sessions SET event_id = $1
             WHERE id = $2 AND (event_id IS NULL OR event_id = '' OR event_id = $1)",
            [event_id.clone().into(), session_id.clone().into()],
        ))
        .await
    {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => {
            return fail(
                StatusCode::CONFLICT,
                "already_attached",
                "这场预约已挂靠其他招聘会",
            )
        }
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
    Json(json!({ "event_id": event_id, "session_id": session_id })).into_response()
}

#[cfg(test)]
mod tests {
    use super::{
        event_bounds_ordered, event_ended, jobs_in_window, valid_event_bound, window_is_open,
        Window,
    };
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn open_window_respects_status_and_dates() {
        let now = "2026-12-18T15:00:00+0800";
        assert!(window_is_open("open", "", "", now));
        assert!(window_is_open("open", "2026-12-18", "2026-12-18", now));
        assert!(!window_is_open("closed", "", "", now));
        assert!(!window_is_open("open", "2026-12-19", "", now));
        assert!(!window_is_open("open", "", "2026-12-17", now));
    }

    #[test]
    fn event_bounds_accept_only_date_or_shanghai_stamp() {
        assert!(valid_event_bound(""));
        assert!(valid_event_bound("2026-12-18"));
        assert!(valid_event_bound("2026-12-18T15:00:00+0800"));
        assert!(!valid_event_bound("2026-12-18T15:00:00Z"));
        assert!(!valid_event_bound("2026-12-18T15:00:00+08:00"));
        assert!(event_bounds_ordered(
            "2026-12-18",
            "2026-12-18T18:00:00+0800"
        ));
        assert!(!event_bounds_ordered("2026-12-19", "2026-12-18"));
    }

    #[test]
    fn event_window_allows_only_registered_company_names() {
        let personal = Window {
            kind: "personal",
            event_id: None,
            name: "个人求职期".into(),
            companies: None,
            company_ids: None,
        };
        assert!(personal.allows_company_name(""));
        assert!(personal.allows_company_name("任意企业"));

        let mut companies = HashSet::new();
        companies.insert("深圳市中医院".into());
        let event = Window {
            kind: "event",
            event_id: Some("fair-1".into()),
            name: "春招".into(),
            companies: Some(companies),
            company_ids: Some(["c-1".to_string()].into_iter().collect()),
        };
        assert!(event.allows_company_name("深圳市中医院"));
        assert!(!event.allows_company_name("其他医院"));
        assert!(!event.allows_company_name(""));
    }

    #[test]
    fn event_window_keeps_only_registered_companies() {
        let mut companies = HashSet::new();
        companies.insert("深圳市中医院".into());
        let window = Window {
            kind: "event",
            event_id: Some("fair-1".into()),
            name: "秋招".into(),
            companies: Some(companies),
            company_ids: Some(["c-1".to_string()].into_iter().collect()),
        };
        let jobs = vec![
            json!({"id": "1", "company": "深圳市中医院", "title": "护士"}),
            json!({"id": "2", "companyName": "其他公司", "title": "前端"}),
        ];
        let kept = jobs_in_window(&window, jobs);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["id"], "1");
    }

    #[test]
    fn event_window_prefers_company_id_over_name() {
        let mut companies = HashSet::new();
        companies.insert("深圳市中医院".into());
        let window = Window {
            kind: "event",
            event_id: Some("fair-1".into()),
            name: "秋招".into(),
            companies: Some(companies),
            company_ids: Some(["c-1".to_string()].into_iter().collect()),
        };
        let jobs = vec![
            // 企业改名但 id 匹配 → 保留
            json!({"id": "1", "companyId": "c-1", "company": "深圳市中医院（新名）"}),
            // 别家同名但 id 不匹配 → 拒绝（不能靠企业名混进来）
            json!({"id": "2", "company_id": "c-9", "company": "深圳市中医院"}),
            // 老数据无 id → 回退企业名
            json!({"id": "3", "company": "深圳市中医院"}),
            json!({"id": "4", "company": "其他医院"}),
        ];
        let kept = jobs_in_window(&window, jobs);
        let ids: Vec<&str> = kept.iter().filter_map(|j| j["id"].as_str()).collect();
        assert_eq!(ids, vec!["1", "3"]);
    }

    #[test]
    fn expired_event_detection_uses_end_of_day_and_stamp() {
        let now = "2026-12-18T15:00:00+0800";
        assert!(event_ended("2026-12-17", now));
        assert!(event_ended("2026-12-18T14:00:00+0800", now));
        assert!(!event_ended("2026-12-18", now));
        assert!(!event_ended("2026-12-18T15:00:00+0800", now));
        assert!(!event_ended("", now));
    }
}
