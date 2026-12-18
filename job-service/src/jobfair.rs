//! 招聘会求职者面：企业、收藏、在线简历、场次预约、服务记录、反馈。
//! 全部落在与账号、简历同一份 Postgres。会务主办和企查查不在这里。
//!
//! 数据权威边界（对齐 PR 评审口径）：
//!   · 企业名称、展位、岗位 JD 这类「招聘会目录」由云服务下发（本机不生产，只落副本）；
//!   · 简历结构、评分、匹配、收藏、预约记录、服务记录、反馈是本机能力，留在这份库里；
//!   · 投递是唯一必须交互云服务的动作，且以用户单独同意为前提；本模块不做任何隐式上云。
//! 字段契约以 scripts/jobfair-mock/server.js 与三端模型（JobFairModels）为准，
//! 同时保留 snake_case 与 camelCase 两套键名，107/106 与三端都可读。

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::entities::documents;
use common::looma::{fail, require_consent, resolve_principal, AppState, AuthMode, Principal};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, Statement,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const SCHEMA_SQL: &str = include_str!("../../shared/jobfair_v1.sql");

const DEMO_COMPANIES: &[(&str, &str, &str, &str, &str, &str)] = &[
    (
        "c-bytedance",
        "字节跳动",
        "A012",
        "互联网",
        "深圳",
        "online_offline",
    ),
    (
        "c-tencent",
        "腾讯",
        "A015",
        "互联网",
        "深圳",
        "online_offline",
    ),
    ("c-huawei", "华为", "B001", "通信", "深圳", "online_offline"),
    ("c-alibaba", "阿里", "B008", "电商", "杭州", "online_only"),
    (
        "c-meituan",
        "美团",
        "C021",
        "本地生活",
        "北京",
        "online_offline",
    ),
    (
        "c-byd",
        "比亚迪",
        "C030",
        "新能源",
        "深圳",
        "online_offline",
    ),
    ("c-dji", "大疆", "D005", "智能硬件", "深圳", "online_only"),
];

/// 按启动当天生成仍可预约的演示场次。写死 12 月 5–6 日会在当天之后被 `past_deadline` 全部拒绝。
fn upcoming_demo_sessions() -> Vec<(String, String, String, String, i32, String)> {
    let Some(now) = shanghai_now() else {
        return Vec::new();
    };
    let today = now.date_naive();
    let venue = "深圳会展中心（福田）";
    [
        (7_i64, "am", "上午 09:00-12:00"),
        (7, "pm", "下午 14:00-17:00"),
        (8, "am", "上午 09:00-12:00"),
        (8, "pm", "下午 14:00-17:00"),
    ]
    .into_iter()
    .map(|(offset, half, slot)| {
        let day = today + chrono::Duration::days(offset);
        let deadline_day = today + chrono::Duration::days(offset - 1);
        let date = day.format("%Y-%m-%d").to_string();
        (
            format!("s-demo-{}-{half}", day.format("%Y%m%d")),
            venue.to_string(),
            date,
            slot.to_string(),
            500,
            format!("{} 18:00", deadline_day.format("%Y-%m-%d")),
        )
    })
    .collect()
}

/// 演示数据开关：只有开发态（`ZERVI_DEV_AUTH=1`）或显式 `JOBFAIR_SEED_DEMO=1`，
/// 且企业、场次、岗位三张表都是空的，才灌演示数据。已有云端快照时不再补种，
/// 避免过期真场次旁边再长出可预约的假场次。
fn env_truthy(key: &str) -> bool {
    matches!(
        std::env::var(key).ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    )
}

fn seed_demo_enabled() -> bool {
    env_truthy("JOBFAIR_SEED_DEMO") || env_truthy("ZERVI_DEV_AUTH")
}

/// 三张表都空才允许灌演示数据。任一表已有行（含已过期的真场次、云端岗位）都跳过。
fn demo_seed_allowed(companies: i64, sessions: i64, jobs: i64) -> bool {
    companies == 0 && sessions == 0 && jobs == 0
}

/// `GET /v1/jobs/recommend?limit=`。缺省 10，与 106 的 top-10 相同；上限与列表 `page_size` 相同。
pub(crate) fn recommend_limit(raw: Option<i64>) -> i64 {
    raw.unwrap_or(10).clamp(1, 100)
}

/// 求职会话空闲超时（小时）：超过该时长没有任何活跃访问的 active 会话视为自动结束，
/// 避免客户端异常退出/用户登出后永久保持 active。
const SEEKING_IDLE_TTL_HOURS: i64 = 24;

/// 是否强制要求 active 求职会话。默认关闭（兼容期）：三端（小程序/鸿蒙/iOS）尚未接入
/// `seeking/start|stop` 前，未开过会话的旧客户端放行；显式 `seeking/stop` 之后和
/// 超过 TTL 的会话仍拒绝。显式设置 `ZERVI_ENFORCE_SEEKING_SESSION=1` 切严格。
fn seeking_enforcement_enabled() -> bool {
    env_truthy("ZERVI_ENFORCE_SEEKING_SESSION")
}

#[derive(Debug, PartialEq)]
enum SeekingDecision {
    Allow,
    Reject,
}

/// 兼容期 + TTL 的判定（纯函数便于单测）：
/// - active 且 last_seen 在 TTL 内：放行；
/// - 有记录但非 active（含显式 stop 的 ended）或 active 但已超 TTL：拒绝；
/// - 无记录：兼容期放行旧客户端，强制模式拒绝。
fn seeking_decision(status: Option<&str>, fresh: bool, enforce: bool) -> SeekingDecision {
    match status {
        Some("active") if fresh => SeekingDecision::Allow,
        Some(_) => SeekingDecision::Reject,
        None if enforce => SeekingDecision::Reject,
        None => SeekingDecision::Allow,
    }
}

/// 求职会话未开启且不在兼容放行范围时拒绝。静默期即使同意还在，也不进入读简历的匹配。
///
/// # Errors
///
/// 求职会话未开启且不在兼容放行范围时返回 403；查询会话状态失败时返回 500。
pub(crate) async fn require_seeking_session(
    state: &AppState,
    user_id: &str,
) -> Result<(), Box<Response>> {
    let (status, fresh) = match seeking_state(state, user_id).await {
        Ok(v) => v,
        Err(e) => {
            return Err(Box::new(fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                e,
            )));
        }
    };
    match seeking_decision(status.as_deref(), fresh, seeking_enforcement_enabled()) {
        SeekingDecision::Allow => {
            if status.as_deref() == Some("active") {
                if let Err(e) = touch_seeking(state, user_id).await {
                    return Err(Box::new(fail(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        e,
                    )));
                }
            }
            Ok(())
        }
        SeekingDecision::Reject => Err(Box::new(fail(
            StatusCode::FORBIDDEN,
            "seeking_inactive",
            "求职会话未开启。打开匹配后才会处理简历，静默期不会读取简历。",
        ))),
    }
}

/// 读会话状态与 TTL 新鲜度：`(status, 是否在 TTL 内活跃)`。
async fn seeking_state(state: &AppState, user_id: &str) -> Result<(Option<String>, bool), String> {
    let row = query_one(
        state,
        "SELECT status, (last_seen > now() - make_interval(hours => $2::int))::text AS fresh \
         FROM seeking_sessions WHERE user_id = $1",
        vec![
            user_id.to_string().into(),
            (SEEKING_IDLE_TTL_HOURS as i32).into(),
        ],
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(match row {
        Some(r) => (Some(text(&r, "status")), text(&r, "fresh") == "true"),
        None => (None, false),
    })
}

async fn seeking_is_active(state: &AppState, user_id: &str) -> Result<bool, String> {
    let (status, fresh) = seeking_state(state, user_id).await?;
    Ok(status.as_deref() == Some("active") && fresh)
}

/// 会话内访问续期（滑动 TTL）。
async fn touch_seeking(state: &AppState, user_id: &str) -> Result<(), String> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE seeking_sessions SET last_seen = now() \
             WHERE user_id = $1 AND status = 'active'",
            [user_id.to_string().into()],
        ))
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn write_seeking(state: &AppState, user_id: &str, active: bool) -> Result<(), String> {
    let sql = if active {
        "INSERT INTO seeking_sessions (user_id, status, started_at, ended_at, last_seen)
         VALUES ($1, 'active', now(), NULL, now())
         ON CONFLICT (user_id) DO UPDATE
         SET status = 'active', started_at = now(), ended_at = NULL, last_seen = now()"
    } else {
        "INSERT INTO seeking_sessions (user_id, status, started_at, ended_at, last_seen)
         VALUES ($1, 'ended', now(), now(), now())
         ON CONFLICT (user_id) DO UPDATE
         SET status = 'ended', ended_at = now(), last_seen = now()"
    };
    state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            [user_id.to_string().into()],
        ))
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn start_seeking(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(r) = require_consent(&state, &principal, "jobseeker_core").await {
        return *r;
    }
    if let Err(e) = write_seeking(&state, &principal.user_id, true).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e);
    }
    Json(json!({ "session": "active", "active": true })).into_response()
}

pub async fn stop_seeking(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(e) = write_seeking(&state, &principal.user_id, false).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e);
    }
    Json(json!({ "session": "ended", "active": false })).into_response()
}

pub async fn seeking_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match seeking_is_active(&state, &principal.user_id).await {
        Ok(active) => Json(json!({
            "session": if active { "active" } else { "ended" },
            "active": active,
        }))
        .into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    }
}

fn signal_tokens(text: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut buf = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            buf.push(ch);
        } else if !buf.is_empty() {
            push_token(&mut tokens, &buf);
            buf.clear();
        }
    }
    if !buf.is_empty() {
        push_token(&mut tokens, &buf);
    }
    tokens
}

fn push_token(tokens: &mut HashSet<String>, buf: &str) {
    let word = buf.to_lowercase();
    if word.chars().count() >= 2 {
        tokens.insert(word.clone());
    }
    let cjk: Vec<char> = word
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect();
    for pair in cjk.windows(2) {
        tokens.insert(pair.iter().collect());
    }
}

fn field_text(job: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = job.get(*key) {
            if let Some(text) = value.as_str() {
                if !text.is_empty() {
                    return text.to_string();
                }
            }
        }
    }
    String::new()
}

/// 按动作记录和 JD 需求重合度排序。没有信号时返回空，不改用简历全文。
pub(crate) fn rank_jobs_by_signals(jobs: &[Value], signal: &str, limit: usize) -> Vec<Value> {
    let tokens = signal_tokens(signal);
    if tokens.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(i64, Value)> = jobs
        .iter()
        .filter_map(|job| {
            let title = field_text(job, &["title", "job_title"]).to_lowercase();
            let company =
                field_text(job, &["company", "company_name", "companyName"]).to_lowercase();
            let desc = field_text(job, &["description", "requirements"]).to_lowercase();
            let score = tokens
                .iter()
                .map(|token| {
                    let mut n = 0;
                    if title.contains(token) {
                        n += 3;
                    }
                    if company.contains(token) {
                        n += 2;
                    }
                    if desc.contains(token) {
                        n += 1;
                    }
                    n
                })
                .sum::<i64>();
            if score <= 0 {
                return None;
            }
            let mut copy = job.clone();
            copy["signal_score"] = json!(score);
            // 三端前端类型（looma-zervi createApi / createMiniApi）按 `match_score` 读推荐分，
            // 过渡期两字段同值并存；signal_score 保留给已有本地消费方。
            copy["match_score"] = json!(score);
            Some((score, copy))
        })
        .collect();
    scored.sort_by_key(|b| std::cmp::Reverse(b.0));
    scored.into_iter().take(limit).map(|(_, job)| job).collect()
}

async fn collect_session_signals(state: &AppState, user_id: &str) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::new();
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("jd_match"))
        .filter(sea_orm::sea_query::Expr::cust_with_values(
            "metadata::json->>'user_id' = $1",
            [user_id.to_string()],
        ))
        .order_by_desc(documents::Column::CreatedAt)
        .limit(40)
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    for row in rows {
        parts.push(row.title);
        let meta: Value = row
            .metadata
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        // 只取 JD，不取简历正文。
        if let Some(jd) = meta.get("jd_text").and_then(|v| v.as_str()) {
            parts.push(jd.chars().take(800).collect());
        }
    }
    if let Ok(records) = query_all(
        state,
        "SELECT summary FROM service_records WHERE user_id = $1 ORDER BY created_at DESC LIMIT 20",
        vec![user_id.to_string().into()],
    )
    .await
    {
        for row in records {
            parts.push(text(&row, "summary"));
        }
    }
    Ok(parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// 会话内推荐。只读动作记录和 JD，不写投递，不发面试，不读简历。
pub async fn recommend_in_session(state: &AppState, user_id: &str, limit: i64) -> Response {
    if let Err(r) = require_seeking_session(state, user_id).await {
        return *r;
    }
    let signal = match collect_session_signals(state, user_id).await {
        Ok(s) => s,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    let jobs = match load_job_docs(state).await {
        Ok(j) => j,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    let ranked = rank_jobs_by_signals(&jobs, &signal, limit as usize);
    let message = if signal.trim().is_empty() {
        "还没有可用的动作记录或 JD 需求，不会改用简历全文。"
    } else if ranked.is_empty() {
        "没有与已有动作或 JD 需求重合的岗位。"
    } else {
        ""
    };
    Json(json!({
        "jobs": ranked,
        "total": ranked.len(),
        "limit": limit,
        "session": "active",
        "message": message,
    }))
    .into_response()
}

/// 确保招聘会相关表存在，并在开关打开时写入演示数据。
///
/// # Errors
///
/// 执行 schema SQL 或写入演示数据失败时返回 [`sea_orm::DbErr`]。
pub async fn ensure_schema(state: &AppState) -> Result<(), sea_orm::DbErr> {
    for stmt in SCHEMA_SQL.split(';') {
        let sql = stmt
            .lines()
            .filter(|line| !line.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        let sql = sql.trim();
        if sql.is_empty() {
            continue;
        }
        state
            .db
            .execute(Statement::from_string(
                DatabaseBackend::Postgres,
                sql.to_string(),
            ))
            .await?;
    }
    if seed_demo_enabled() {
        seed_if_empty(state).await?;
    } else {
        tracing::info!("jobfair: 跳过演示数据（未开 JOBFAIR_SEED_DEMO / ZERVI_DEV_AUTH）");
    }
    Ok(())
}

async fn seed_if_empty(state: &AppState) -> Result<(), sea_orm::DbErr> {
    let companies: i64 =
        scalar_i64(state, "SELECT COUNT(*)::bigint AS n FROM companies", vec![]).await?;
    let sessions: i64 = scalar_i64(
        state,
        "SELECT COUNT(*)::bigint AS n FROM appointment_sessions",
        vec![],
    )
    .await?;
    let jobs: i64 = scalar_i64(
        state,
        "SELECT COUNT(*)::bigint AS n FROM documents WHERE doc_type = 'job'",
        vec![],
    )
    .await?;
    if !demo_seed_allowed(companies, sessions, jobs) {
        tracing::info!(
            companies,
            sessions,
            jobs,
            "jobfair: 跳过演示数据（目录非空，不与已有快照混库）"
        );
        return Ok(());
    }
    for (id, name, booth, industry, city, attendance) in DEMO_COMPANIES {
        state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO companies (id, name, booth_no, industry, city, attendance) \
                 VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (id) DO NOTHING",
                [
                    (*id).into(),
                    (*name).into(),
                    (*booth).into(),
                    (*industry).into(),
                    (*city).into(),
                    (*attendance).into(),
                ],
            ))
            .await?;
    }
    let demo_sessions = upcoming_demo_sessions();
    let n = demo_sessions.len();
    for (id, venue, date, slot, capacity, deadline) in demo_sessions {
        state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO appointment_sessions \
                 (id, venue, date, time_slot, capacity, booked_count, deadline, status) \
                 VALUES ($1, $2, $3, $4, $5, 0, $6, 'open') ON CONFLICT (id) DO NOTHING",
                [
                    id.into(),
                    venue.into(),
                    date.into(),
                    slot.into(),
                    capacity.into(),
                    deadline.into(),
                ],
            ))
            .await?;
    }
    tracing::info!(
        "jobfair: seeded {} demo companies and {n} upcoming appointment sessions",
        DEMO_COMPANIES.len()
    );
    Ok(())
}

#[derive(Deserialize, Default)]
pub(crate) struct PageQuery {
    #[serde(default)]
    q: String,
    /// `keyword` 别名（mock 契约 `GET /v1/companies?keyword=`；小程序发 `q`）。
    #[serde(default)]
    keyword: String,
    #[serde(default)]
    attendance: String,
    #[serde(default)]
    page: Option<i64>,
    #[serde(default)]
    page_size: Option<i64>,
    /// mock/107 的 `size` 别名。
    #[serde(default)]
    size: Option<i64>,
}

pub(crate) async fn list_companies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let keyword = {
        let explicit = q.q.trim().to_lowercase();
        if explicit.is_empty() {
            q.keyword.trim().to_lowercase()
        } else {
            explicit
        }
    };
    let rows = match query_all(
        &state,
        "SELECT id, name, booth_no, industry, city, attendance FROM companies ORDER BY name",
        vec![],
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let mut favs = HashSet::new();
    if !principal.guest {
        if let Ok(marked) = query_all(
            &state,
            "SELECT target_id FROM favorites WHERE user_id = $1 AND fav_type = 'company'",
            vec![principal.user_id.clone().into()],
        )
        .await
        {
            for row in marked {
                favs.insert(text(&row, "target_id"));
            }
        }
    }
    let counts_by_name = job_counts_by_company(&state).await.unwrap_or_default();
    let mut matched = Vec::new();
    let mut online_offline = 0_i64;
    let mut online_only = 0_i64;
    for row in rows {
        let name = text(&row, "name");
        let booth = text(&row, "booth_no");
        if !keyword.is_empty()
            && !name.to_lowercase().contains(&keyword)
            && !booth.to_lowercase().contains(&keyword)
        {
            continue;
        }
        let attendance = {
            let raw = text(&row, "attendance");
            if raw.is_empty() {
                "online_offline".to_string()
            } else {
                raw
            }
        };
        if attendance == "online_only" {
            online_only += 1;
        } else if attendance == "online_offline" {
            online_offline += 1;
        }
        matched.push((row, attendance));
    }
    let counts = json!({"online_offline": online_offline, "online_only": online_only});
    let attendance_filter = q.attendance.trim();
    let filtered: Vec<_> =
        if attendance_filter == "online_offline" || attendance_filter == "online_only" {
            matched
                .into_iter()
                .filter(|(_, att)| att == attendance_filter)
                .collect()
        } else {
            matched
        };
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.or(q.size).unwrap_or(50).clamp(1, 100);
    let start = ((page - 1) * page_size) as usize;
    let total = filtered.len();
    let slice = filtered.into_iter().skip(start).take(page_size as usize);
    let companies: Vec<Value> = slice
        .map(|(row, attendance)| {
            let id = text(&row, "id");
            let name = text(&row, "name");
            let booth = text(&row, "booth_no");
            let favorite = favs.contains(&id);
            let job_count = counts_by_name.get(name.trim()).copied().unwrap_or(0);
            json!({
                "id": id,
                "name": name,
                "booth_no": booth,
                "boothNo": booth,
                "industry": text(&row, "industry"),
                "city": text(&row, "city"),
                "attendance": attendance,
                "job_count": job_count,
                "jobCount": job_count,
                "favorite": favorite,
            })
        })
        .collect();
    Json(json!({
        "companies": companies,
        "counts": counts,
        "total": total,
        "page": page,
        "size": page_size,
        "page_size": page_size,
        "has_more": start + companies.len() < total,
    }))
    .into_response()
}

/// 招聘会企业目录的一行（云服务下发的副本，本机只读）。
#[derive(Debug, Clone, Default)]
struct CatalogCompany {
    id: String,
    name: String,
    booth_no: String,
    attendance: String,
}

async fn load_company_catalog(state: &AppState) -> Result<Vec<CatalogCompany>, String> {
    let rows = query_all(
        state,
        "SELECT id, name, booth_no, attendance FROM companies ORDER BY name",
        vec![],
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|row| CatalogCompany {
            id: text(row, "id"),
            name: text(row, "name"),
            booth_no: text(row, "booth_no"),
            attendance: {
                let raw = text(row, "attendance");
                if raw.is_empty() {
                    "online_offline".to_string()
                } else {
                    raw
                }
            },
        })
        .collect())
}

fn job_id(job: &Value) -> String {
    job.get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 岗位所属企业名：终端岗位文档里 `company` / `companyName` / `company_name` 都可能是名字。
fn job_company_name(job: &Value) -> String {
    for key in ["companyName", "company_name", "company"] {
        if let Some(name) = job.get(key).and_then(|v| v.as_str()) {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    String::new()
}

/// 岗位 → 目录企业：先认 companyId/company_id（对接云目录的下发形态），再按企业名匹配。
fn company_for_job<'a>(job: &Value, catalog: &'a [CatalogCompany]) -> Option<&'a CatalogCompany> {
    for key in ["companyId", "company_id"] {
        if let Some(cid) = job.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !cid.is_empty() {
                if let Some(found) = catalog.iter().find(|c| c.id == cid) {
                    return Some(found);
                }
            }
        }
    }
    let name = job_company_name(job);
    if name.is_empty() {
        return None;
    }
    catalog.iter().find(|c| c.name == name)
}

/// 字段存在且非空白才算是招聘会标记。106 快照里 5 条 `source=upload` 岗位
/// 带着**空串** `attendance` / `boothNo`，按「键存在」判真会多算进招聘会池
/// （3421 vs 106 的 3416，PR #42 评审 D4）。
fn has_non_blank_text(job: &Value, key: &str) -> bool {
    job.get(key)
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// 招聘会池判定：能落到目录企业，或岗位自带非空的 attendance/boothNo（云端下发的招聘会岗位）。
fn is_jobfair_job(job: &Value, catalog: &[CatalogCompany]) -> bool {
    company_for_job(job, catalog).is_some()
        || [
            "attendance",
            "attendanceType",
            "attendance_type",
            "boothNo",
            "booth_no",
        ]
        .iter()
        .any(|key| has_non_blank_text(job, key))
}

fn job_attendance(job: &Value, catalog: &[CatalogCompany]) -> String {
    for key in ["attendance", "attendanceType", "attendance_type"] {
        if let Some(v) = job.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    company_for_job(job, catalog)
        .map(|c| c.attendance.clone())
        .unwrap_or_default()
}

/// 招聘会池的计数（线上+线下 / 仅线上）。缺省值按 online_offline 计，与企业的缺省口径一致。
fn attendance_counts(jobs: &[Value], catalog: &[CatalogCompany]) -> (i64, i64) {
    let mut online_offline = 0_i64;
    let mut online_only = 0_i64;
    for job in jobs {
        if job_attendance(job, catalog) == "online_only" {
            online_only += 1;
        } else {
            online_offline += 1;
        }
    }
    (online_offline, online_only)
}

/// 列表/搜索/企业岗位共用的查询参数（`size` 是 107 与 mock 写法，`page_size` 是 106/三端写法）。
const DEFAULT_JOB_PAGE_SIZE: i64 = 50;
const MAX_JOB_PAGE_SIZE: i64 = 100;

fn env_flag(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "true" | "TRUE" | "yes")
}

/// 是否显式要求整表返回（`all=1` / `page_size=0` / `size=0`）。
fn wants_full_list(q: &JobsWireQuery) -> bool {
    env_flag(&q.all)
        || matches!(q.page_size, Some(n) if n <= 0)
        || matches!(q.size, Some(n) if n <= 0)
}

/// 分页计划：返回 `(start, take, size)`。缺省 page=1&page_size=50（对齐 106）；
/// 显式整表拉取时 `start=0`、`take=total`、`size=total`。
fn paging_plan(q: &JobsWireQuery, total: usize) -> (usize, usize, i64) {
    if wants_full_list(q) {
        return (0, total, total.max(1) as i64);
    }
    let page = q.page.unwrap_or(1).max(1);
    let size = q
        .page_size
        .or(q.size)
        .unwrap_or(DEFAULT_JOB_PAGE_SIZE)
        .clamp(1, MAX_JOB_PAGE_SIZE);
    let start = ((page - 1).saturating_mul(size)).max(0) as usize;
    (start, size as usize, size)
}

#[derive(Deserialize, Default)]
pub(crate) struct JobsWireQuery {
    #[serde(default)]
    pub(crate) q: String,
    #[serde(default)]
    pub(crate) keyword: String,
    #[serde(default)]
    pub(crate) location: String,
    #[serde(default)]
    pub(crate) scene: String,
    #[serde(default)]
    pub(crate) attendance: String,
    #[serde(default)]
    pub(crate) page: Option<i64>,
    #[serde(default)]
    pub(crate) page_size: Option<i64>,
    #[serde(default)]
    pub(crate) size: Option<i64>,
    /// 显式整表拉取：`all=1`（与 `page_size=0` / `size=0` 等价，写入契约）。
    #[serde(default)]
    pub(crate) all: String,
}

/// 当前用户的岗位收藏与已投递（未登录游客返回两个空集）。
async fn personal_marks(
    state: &AppState,
    principal: &Principal,
) -> (HashSet<String>, HashSet<String>) {
    let mut favs = HashSet::new();
    let mut applied = HashSet::new();
    if principal.guest {
        return (favs, applied);
    }
    if let Ok(rows) = query_all(
        state,
        "SELECT target_id FROM favorites WHERE user_id = $1 AND fav_type = 'job'",
        vec![principal.user_id.clone().into()],
    )
    .await
    {
        for row in rows {
            favs.insert(text(&row, "target_id"));
        }
    }
    // applications 属投递域（application-service），个别环境可能没建这张表；
    // 查不到就按「未投递」展示，不让职位列表跟着报错。
    if let Ok(rows) = query_all(
        state,
        "SELECT job_id FROM applications WHERE seeker_user_id = $1",
        vec![principal.user_id.clone().into()],
    )
    .await
    {
        for row in rows {
            applied.insert(text(&row, "job_id"));
        }
    }
    (favs, applied)
}

/// 岗位卡片 wire 补齐（JobFairModels / 小程序 `jobfair-wire.ts` 都认这些键）：
/// companyName / companyId / boothNo / attendance / favorite / applied。
fn enrich_job(
    job: &mut Value,
    company: Option<&CatalogCompany>,
    favs: &HashSet<String>,
    applied: &HashSet<String>,
) {
    let id = job_id(job);
    let existing_name = job_company_name(job);
    let existing_att = job
        .get("attendance")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let existing_booth = job
        .get("boothNo")
        .or_else(|| job.get("booth_no"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let existing_cid = job
        .get("companyId")
        .or_else(|| job.get("company_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let company_name = if existing_name.is_empty() {
        company.map(|c| c.name.clone()).unwrap_or_default()
    } else {
        existing_name
    };
    let company_id = if existing_cid.is_empty() {
        company.map(|c| c.id.clone()).unwrap_or_default()
    } else {
        existing_cid
    };
    let booth = if existing_booth.is_empty() {
        company.map(|c| c.booth_no.clone()).unwrap_or_default()
    } else {
        existing_booth
    };
    let attendance = if existing_att.is_empty() {
        company.map(|c| c.attendance.clone()).unwrap_or_default()
    } else {
        existing_att
    };
    let favorite = favs.contains(&id);
    let did_apply = applied.contains(&id);
    if let Some(obj) = job.as_object_mut() {
        if !company_name.is_empty() {
            obj.insert("companyName".into(), json!(company_name));
        }
        if !company_id.is_empty() {
            obj.insert("companyId".into(), json!(company_id));
        }
        if !booth.is_empty() {
            obj.insert("boothNo".into(), json!(booth));
        }
        if !attendance.is_empty() {
            obj.insert("attendance".into(), json!(attendance));
        }
        obj.insert("favorite".into(), json!(favorite));
        obj.insert("applied".into(), json!(did_apply));
    }
}

/// 岗位列表 / 搜索 / 企业岗位的共用实现。
///
/// · `scope = Some(company)`：只看该企业的岗位（企业 → 岗位联动）；
/// · `q.scene == "jobfair"`：只看招聘会池（能落到目录企业或自带 attendance/boothNo），
///   不带 scene 时与职位库原行为一致（全库最新岗位）；
/// · 显式给了 page/page_size/size 才切片，不带分页参数仍返回全部（107 职位库整表拉取兼容）；
/// · counts 按过滤前的池统计（mock 契约口径），favorite/applied 按当前登录人补齐。
async fn build_jobs_payload(
    state: &AppState,
    principal: &Principal,
    q: &JobsWireQuery,
    scope: Option<&CatalogCompany>,
) -> Result<Value, String> {
    let catalog = load_company_catalog(state).await.unwrap_or_default();
    let mut pool = load_job_docs(state).await?;
    if let Some(company) = scope {
        pool.retain(|job| {
            company_for_job(job, std::slice::from_ref(company))
                .map(|c| c.id == company.id)
                .unwrap_or(false)
        });
    } else if q.scene.trim() == "jobfair" {
        pool.retain(|job| is_jobfair_job(job, &catalog));
    }
    let (online_offline, online_only) = attendance_counts(&pool, &catalog);
    let needle = {
        let explicit = q.q.trim().to_lowercase();
        if explicit.is_empty() {
            q.keyword.trim().to_lowercase()
        } else {
            explicit
        }
    };
    let loc = q.location.trim().to_lowercase();
    let att_filter = q.attendance.trim();
    let filtered: Vec<Value> = pool
        .into_iter()
        .filter(|job| {
            let blob = job.to_string().to_lowercase();
            (needle.is_empty() || blob.contains(&needle))
                && (loc.is_empty() || blob.contains(&loc))
                && (att_filter.is_empty() || job_attendance(job, &catalog) == att_filter)
        })
        .collect();
    let total = filtered.len();
    let full = wants_full_list(q);
    let page = q.page.unwrap_or(1).max(1);
    let (start, take, size) = paging_plan(q, total);
    let slice: Vec<Value> = filtered.into_iter().skip(start).take(take).collect();
    let (favs, applied) = personal_marks(state, principal).await;
    let jobs: Vec<Value> = slice
        .into_iter()
        .map(|mut job| {
            let company = company_for_job(&job, &catalog).or(scope);
            enrich_job(&mut job, company, &favs, &applied);
            job
        })
        .collect();
    let has_more = !full && start + jobs.len() < total;
    Ok(json!({
        "jobs": jobs,
        "total": total,
        "page": page,
        "size": size,
        "page_size": size,
        "has_more": has_more,
        "counts": {"online_offline": online_offline, "online_only": online_only},
    }))
}

/// `GET /v1/jobs/list`、`/v1/jobs` 共用入口（`/v1/jobs/search` 走 `search_jobs`）。
/// `/v1/jobs/recommend` 不走这里：它要求登录，并且只返回 `limit` 条。
/// 原先 routes.rs 里的 list/search 只回 `{jobs,total}` 且不认分页/招聘会池，
/// 招聘会页带 `scene=jobfair&page=&page_size=` 打过来时等于没生效。
pub(crate) async fn list_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<JobsWireQuery>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match build_jobs_payload(&state, &principal, &q, None).await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    }
}

/// `GET /v1/jobs/search`：106 忽略分页参数、一次回全部命中（`{jobs,total}`）。
/// 本实现同样不分页（传了 `page_size` 也忽略），只在 106 形状上多带
/// `counts/page/size/page_size/has_more`（超集，旧消费方只读 `jobs`/`total` 不受影响）。
pub(crate) async fn search_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(mut q): Query<JobsWireQuery>,
) -> Response {
    q.all = "1".into();
    list_jobs(State(state), headers, Query(q)).await
}

/// `GET /v1/companies/:company_id/jobs` —— 企业 → 岗位联动。
/// 响应形状对齐 mock/106：`{company:{id,name,booth_no,boothNo,attendance}, company_name,
/// jobs, total, page, size, page_size, has_more, counts}`；`company` 不再是一个裸字符串
/// （那样既放下 `company_id` 也没法带上展位/参会形式）。
pub async fn company_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(company_id): Path<String>,
    Query(q): Query<JobsWireQuery>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let row = match query_one(
        &state,
        "SELECT id, name, booth_no, attendance FROM companies WHERE id = $1",
        vec![company_id.into()],
    )
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "企业不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let raw_att = text(&row, "attendance");
    let company = CatalogCompany {
        id: text(&row, "id"),
        name: text(&row, "name"),
        booth_no: text(&row, "booth_no"),
        attendance: if raw_att.is_empty() {
            "online_offline".to_string()
        } else {
            raw_att
        },
    };
    match build_jobs_payload(&state, &principal, &q, Some(&company)).await {
        Ok(mut payload) => {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "company".into(),
                    json!({
                        "id": company.id,
                        "name": company.name,
                        "booth_no": company.booth_no,
                        "boothNo": company.booth_no,
                        "attendance": company.attendance,
                    }),
                );
                obj.insert("company_name".into(), json!(company.name));
                obj.insert("companyName".into(), json!(company.name));
            }
            Json(payload).into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct FavBody {
    #[serde(default, alias = "favType")]
    fav_type: String,
    #[serde(default, alias = "targetId")]
    target_id: String,
}

pub(crate) async fn toggle_favorite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<FavBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let fav_type = body.fav_type.trim();
    let target_id = body.target_id.trim();
    if fav_type != "job" && fav_type != "company" {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "fav_type 必须为 job 或 company",
        );
    }
    if target_id.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "target_id 不能为空");
    }
    let existing = match query_one(
        &state,
        "SELECT id FROM favorites WHERE user_id = $1 AND fav_type = $2 AND target_id = $3",
        vec![
            principal.user_id.clone().into(),
            fav_type.into(),
            target_id.into(),
        ],
    )
    .await
    {
        Ok(row) => row,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let favorited = if let Some(row) = existing {
        let id = text(&row, "id");
        if let Err(e) = state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM favorites WHERE id = $1",
                [id.into()],
            ))
            .await
        {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
        }
        false
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        if let Err(e) = state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO favorites (id, user_id, fav_type, target_id) VALUES ($1, $2, $3, $4)",
                [
                    id.into(),
                    principal.user_id.into(),
                    fav_type.into(),
                    target_id.into(),
                ],
            ))
            .await
        {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
        }
        true
    };
    Json(json!({
        "favorited": favorited,
        "fav_type": fav_type,
        "favType": fav_type,
        "target_id": target_id,
        "targetId": target_id,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct FavListQuery {
    #[serde(default, alias = "favType")]
    fav_type: String,
}

pub(crate) async fn list_favorites(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<FavListQuery>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let fav_type = q.fav_type.trim();
    if !fav_type.is_empty() && fav_type != "job" && fav_type != "company" {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "fav_type 必须为 job 或 company",
        );
    }
    let sql = if fav_type.is_empty() {
        "SELECT id, fav_type, target_id, created_at::text AS created_at \
         FROM favorites WHERE user_id = $1 ORDER BY created_at DESC LIMIT 100"
    } else {
        "SELECT id, fav_type, target_id, created_at::text AS created_at \
         FROM favorites WHERE user_id = $1 AND fav_type = $2 ORDER BY created_at DESC LIMIT 100"
    };
    let binds = if fav_type.is_empty() {
        vec![principal.user_id.clone().into()]
    } else {
        vec![principal.user_id.clone().into(), fav_type.into()]
    };
    let rows = match query_all(&state, sql, binds).await {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let mut favorites = Vec::new();
    for row in rows {
        let kind = text(&row, "fav_type");
        let target = text(&row, "target_id");
        let (title, subtitle, company, industry) = enrich_title(&state, &kind, &target).await;
        let created_at = text(&row, "created_at");
        // snake_case 与 camelCase 并存（mock 契约是 `favType/targetId/createdAt`，
        // 小程序 favorites 页读 `target_id` / `title` / `company` / `industry`）。
        favorites.push(json!({
            "id": text(&row, "id"),
            "fav_type": kind,
            "favType": kind,
            "target_id": target,
            "targetId": target,
            "title": title,
            "subtitle": subtitle,
            "company": company,
            "industry": industry,
            "created_at": created_at,
            "createdAt": created_at,
        }));
    }
    let total = favorites.len();
    Json(json!({ "favorites": favorites, "total": total })).into_response()
}

pub async fn list_sessions(State(state): State<AppState>) -> Response {
    let rows = match query_all(
        &state,
        "SELECT id, venue, date, time_slot, capacity, booked_count, deadline, status \
         FROM appointment_sessions ORDER BY date ASC, time_slot ASC",
        vec![],
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let sessions: Vec<Value> = rows.iter().map(session_json).collect();
    let total = sessions.len();
    Json(json!({ "sessions": sessions, "total": total })).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct BookBody {
    #[serde(default)]
    role: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    id_type: String,
    /// 证件号码：三端预约表单里是选填项。服务端只做长度校验，**不落库**
    /// （见 jobfair_v1.sql `appointment_records.id_number` 注释：列留空）。
    #[serde(default, alias = "idNumber")]
    id_number: String,
    /// 小程序表单发 `id_no`（pages/jobfair/appointment）。
    #[serde(default)]
    id_no: String,
    #[serde(default)]
    city: String,
    #[serde(default)]
    university: String,
    /// 小程序表单把高校名称写作 `school`。
    #[serde(default)]
    school: String,
    #[serde(default)]
    education: String,
    #[serde(default)]
    major: String,
    #[serde(default)]
    session_id: String,
}

/// 角色归一：小程序发 `jobseeker`，鸿蒙/107 发 `candidate`，统一按 `jobseeker` / `staff` 落库。
fn normalize_role(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "jobseeker" | "candidate" | "seeker" | "求职者" => Some("jobseeker"),
        "staff" | "工作人员" => Some("staff"),
        _ => None,
    }
}

fn session_label_of(date: &str, time_slot: &str, venue: &str) -> String {
    [venue.trim(), date.trim(), time_slot.trim()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 预约记录 wire 字段。小程序 appointment/index.ts 只看 `record` 里的
/// `session_label` / `venue` / `submitted_at` / `role` / `name`，鸿蒙与 107 另有 snake/camel 两种。
struct AppointmentRecord<'a> {
    id: &'a str,
    role: &'a str,
    name: &'a str,
    session_id: &'a str,
    venue: &'a str,
    date: &'a str,
    time_slot: &'a str,
    submitted_at: &'a str,
}

fn appointment_record_json(fields: AppointmentRecord<'_>) -> Value {
    let label = session_label_of(fields.date, fields.time_slot, fields.venue);
    json!({
        "id": fields.id,
        "role": fields.role,
        "name": fields.name,
        "session_id": fields.session_id,
        "sessionId": fields.session_id,
        "session_label": label,
        "sessionLabel": label,
        "venue": fields.venue,
        "session_venue": fields.venue,
        "date": fields.date,
        "time_slot": fields.time_slot,
        "timeSlot": fields.time_slot,
        "submitted_at": fields.submitted_at,
        "submittedAt": fields.submitted_at,
    })
}

pub(crate) async fn book_appointment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<BookBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(role) = normalize_role(&body.role) else {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "参会人员类别不合法");
    };
    let phone = body.phone.trim();
    let name = body.name.trim();
    let id_type = body.id_type.trim();
    let id_number = if body.id_number.trim().is_empty() {
        body.id_no.trim()
    } else {
        body.id_number.trim()
    };
    let session_id = body.session_id.trim();
    // 必填只有手机号、姓名、场次；证件类型/号码在三端表单里都是选填（选了才校验）。
    for (value, label) in [(phone, "手机号"), (name, "姓名"), (session_id, "预约时间")] {
        if value.is_empty() {
            return fail(
                StatusCode::BAD_REQUEST,
                "bad_request",
                format!("请填写{label}"),
            );
        }
    }
    if !id_number.is_empty() && !(4..=32).contains(&id_number.chars().count()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "请输入正确的证件号码",
        );
    }
    if !phone.chars().all(|c| c.is_ascii_digit()) || !(5..=20).contains(&phone.len()) {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "请输入正确的手机号");
    }
    let session = match query_one(
        &state,
        "SELECT id, venue, date, time_slot, capacity, booked_count, deadline, status \
         FROM appointment_sessions WHERE id = $1",
        vec![session_id.into()],
    )
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "session_not_found", "预约场次不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let venue = text(&session, "venue");
    let date = text(&session, "date");
    let time_slot = text(&session, "time_slot");
    // 先查重复预约：同账号同场次按**幂等**处理——回已有记录（`already_booked: true`），
    // 不再占名额、也不再拿 409 打断小程序重试；场次已截止也不影响回看自己那条记录。
    if let Ok(Some(existing)) = query_one(
        &state,
        "SELECT id, role, name, submitted_at::text AS submitted_at \
         FROM appointment_records WHERE user_id = $1 AND session_id = $2",
        vec![principal.user_id.clone().into(), session_id.into()],
    )
    .await
    {
        let record = appointment_record_json(AppointmentRecord {
            id: &text(&existing, "id"),
            role: &text(&existing, "role"),
            name: &text(&existing, "name"),
            session_id,
            venue: &venue,
            date: &date,
            time_slot: &time_slot,
            submitted_at: &text(&existing, "submitted_at"),
        });
        return Json(json!({ "record": record, "already_booked": true })).into_response();
    }
    let status = text(&session, "status");
    if (!status.is_empty() && status != "open") || past_deadline(&text(&session, "deadline")) {
        return fail(StatusCode::CONFLICT, "session_closed", "该场次已截止");
    }
    let updated = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE appointment_sessions SET booked_count = booked_count + 1 \
             WHERE id = $1 AND booked_count < capacity",
            [session_id.into()],
        ))
        .await;
    match updated {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return fail(StatusCode::CONFLICT, "session_full", "该场次已满员"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
    let record_id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO appointment_records \
             (id, user_id, role, phone, name, id_type, city, university, education, major, session_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            [
                record_id.clone().into(),
                principal.user_id.clone().into(),
                role.into(),
                phone.into(),
                name.into(),
                id_type.into(),
                body.city.trim().into(),
                {
                    let university = body.university.trim();
                    if university.is_empty() {
                        body.school.trim().into()
                    } else {
                        university.into()
                    }
                },
                body.education.trim().into(),
                body.major.trim().into(),
                session_id.into(),
            ],
        ))
        .await
    {
        let _ = state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE appointment_sessions SET booked_count = GREATEST(booked_count - 1, 0) WHERE id = $1",
                [session_id.into()],
            ))
            .await;
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    let summary = format!("已预约 {} {} {}", date, time_slot, venue);
    let _ = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO service_records (id, user_id, record_type, summary, ref_id) \
             VALUES ($1, $2, 'appointment', $3, $4)",
            [
                uuid::Uuid::new_v4().to_string().into(),
                principal.user_id.into(),
                summary.into(),
                record_id.clone().into(),
            ],
        ))
        .await;
    let submitted_at = query_one(
        &state,
        "SELECT submitted_at::text AS submitted_at FROM appointment_records WHERE id = $1",
        vec![record_id.clone().into()],
    )
    .await
    .ok()
    .flatten()
    .map(|r| text(&r, "submitted_at"))
    .unwrap_or_default();
    let record = appointment_record_json(AppointmentRecord {
        id: &record_id,
        role,
        name,
        session_id,
        venue: &venue,
        date: &date,
        time_slot: &time_slot,
        submitted_at: &submitted_at,
    });
    (
        StatusCode::CREATED,
        Json(json!({
            "record": record.clone(),
            "appointment": record,
            "already_booked": false,
        })),
    )
        .into_response()
}

pub async fn my_appointments(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let rows = match query_all(
        &state,
        "SELECT r.id, r.role, r.phone, r.name, r.session_id, r.submitted_at::text AS submitted_at, \
                s.venue, s.date, s.time_slot \
         FROM appointment_records r \
         LEFT JOIN appointment_sessions s ON s.id = r.session_id \
         WHERE r.user_id = $1 ORDER BY r.submitted_at DESC",
        vec![principal.user_id.into()],
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let appointments: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut record = appointment_record_json(AppointmentRecord {
                id: &text(row, "id"),
                role: &text(row, "role"),
                name: &text(row, "name"),
                session_id: &text(row, "session_id"),
                venue: &text(row, "venue"),
                date: &text(row, "date"),
                time_slot: &text(row, "time_slot"),
                submitted_at: &text(row, "submitted_at"),
            });
            if let Some(obj) = record.as_object_mut() {
                obj.insert("phone".into(), json!(text(row, "phone")));
            }
            record
        })
        .collect();
    // 小程序只认 `record`（最近一条）；鸿蒙/107 列表读 `appointments`。两条键都给。
    let latest = appointments.first().cloned().unwrap_or(Value::Null);
    Json(json!({ "record": latest, "appointments": appointments })).into_response()
}

pub async fn get_online_resume(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    match query_one(
        &state,
        "SELECT doc, last_saved_at::text AS last_saved_at FROM online_resumes WHERE user_id = $1",
        vec![principal.user_id.into()],
    )
    .await
    {
        Ok(Some(row)) => {
            let mut doc: Value = serde_json::from_str(&text(&row, "doc")).unwrap_or(json!({}));
            // 读出前再剥一遍：挡住本次修复之前已经落库的证件号/卡号。
            strip_sensitive_resume_fields(&mut doc);
            let saved = text(&row, "last_saved_at");
            Json(json!({
                "doc": doc,
                "last_saved_at": saved,
                "lastSavedAt": saved,
            }))
            .into_response()
        }
        Ok(None) => Json(json!({
            "doc": null,
            "last_saved_at": null,
            "lastSavedAt": null,
        }))
        .into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct OnlineBody {
    #[serde(default)]
    doc: Value,
}

pub(crate) async fn put_online_resume(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<OnlineBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(doc) = normalize_doc(&body.doc) else {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "doc 需要是对象");
    };
    let raw = doc.to_string();
    if raw.len() > 200_000 {
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "简历内容过长",
        );
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO online_resumes (id, user_id, doc, last_saved_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (user_id) DO UPDATE SET doc = EXCLUDED.doc, last_saved_at = now()",
            [id.into(), principal.user_id.clone().into(), raw.into()],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    let saved = query_one(
        &state,
        "SELECT last_saved_at::text AS last_saved_at FROM online_resumes WHERE user_id = $1",
        vec![principal.user_id.into()],
    )
    .await
    .ok()
    .flatten();
    let saved_at = saved
        .as_ref()
        .map(|r| text(r, "last_saved_at"))
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "saved": true,
        "last_saved_at": saved_at,
        "lastSavedAt": saved_at,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct ScoreBody {
    #[serde(default)]
    source: String,
}

pub(crate) async fn score_resume(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ScoreBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let row = match query_one(
        &state,
        "SELECT doc FROM online_resumes WHERE user_id = $1",
        vec![principal.user_id.clone().into()],
    )
    .await
    {
        Ok(row) => row,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let doc = row
        .as_ref()
        .and_then(|r| serde_json::from_str::<Value>(&text(r, "doc")).ok())
        .unwrap_or(json!({}));
    let Some(scored) = score_doc(&doc) else {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "empty_resume",
            "简历内容为空",
        );
    };
    let source = if body.source.trim().is_empty() {
        "online"
    } else {
        body.source.trim()
    };
    let _ = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO service_records (id, user_id, record_type, summary, ref_id) \
             VALUES ($1, $2, 'score', $3, 'online')",
            [
                uuid::Uuid::new_v4().to_string().into(),
                principal.user_id.into(),
                format!("在线简历评分 {} 分", scored["score"]).into(),
            ],
        ))
        .await;
    let mut body = scored;
    body["source"] = json!(source);
    Json(body).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct FeedbackBody {
    #[serde(default)]
    content: String,
}

pub(crate) async fn submit_feedback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<FeedbackBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let content = body.content.trim();
    if content.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "请输入反馈内容");
    }
    if content.chars().count() > 1000 {
        return fail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "反馈内容过长，请精简后提交",
        );
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = state
        .db
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO feedback (id, user_id, content) VALUES ($1, $2, $3)",
            [id.clone().into(), principal.user_id.into(), content.into()],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }
    // mock 契约是 `{ok, id}`，三端旧口径是 `{success, feedback_id}`，两套都给。
    Json(json!({
        "ok": true,
        "success": true,
        "id": id,
        "feedback_id": id,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct RecordQuery {
    #[serde(default)]
    r#type: String,
}

pub(crate) async fn list_service_records(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RecordQuery>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let kind = q.r#type.trim();
    if !kind.is_empty() && !matches!(kind, "match" | "score" | "improve" | "appointment") {
        return fail(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "type 必须为 match/score/improve/appointment",
        );
    }
    let (sql, binds) = if kind.is_empty() {
        (
            "SELECT id, record_type, summary, created_at::text AS created_at \
             FROM service_records WHERE user_id = $1 ORDER BY created_at DESC LIMIT 100",
            vec![principal.user_id.into()],
        )
    } else {
        (
            "SELECT id, record_type, summary, created_at::text AS created_at \
             FROM service_records WHERE user_id = $1 AND record_type = $2 \
             ORDER BY created_at DESC LIMIT 100",
            vec![principal.user_id.into(), kind.into()],
        )
    };
    let rows = match query_all(&state, sql, binds).await {
        Ok(rows) => rows,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let records: Vec<Value> = rows
        .iter()
        .map(|row| {
            let kind = text(row, "record_type");
            let created_at = text(row, "created_at");
            json!({
                "id": text(row, "id"),
                "record_type": kind,
                "recordType": kind,
                "type": kind,
                "service_type": kind,
                "summary": text(row, "summary"),
                "created_at": created_at,
                "createdAt": created_at,
                "date": created_at,
            })
        })
        .collect();
    let total = records.len();
    Json(json!({ "records": records, "total": total })).into_response()
}

async fn gated(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<common::looma::Principal, Box<Response>> {
    let principal = resolve_principal(state, headers, AuthMode::Required).await?;
    require_consent(state, &principal, "jobseeker_core").await?;
    Ok(principal)
}

fn session_json(row: &sea_orm::QueryResult) -> Value {
    let capacity = int(row, "capacity");
    let booked = int(row, "booked_count");
    let remaining = (capacity - booked).max(0);
    let status = {
        let raw = text(row, "status");
        if raw.is_empty() {
            "open".to_string()
        } else {
            raw
        }
    };
    let deadline = text(row, "deadline");
    let closed = status != "open" || past_deadline(&deadline);
    let venue = text(row, "venue");
    let date = text(row, "date");
    let time_slot = text(row, "time_slot");
    let label = session_label_of(&date, &time_slot, &venue);
    json!({
        "id": text(row, "id"),
        "label": label,
        "venue": venue,
        "date": date,
        "time_slot": time_slot,
        "timeSlot": time_slot,
        "capacity": capacity,
        "booked_count": booked,
        "bookedCount": booked,
        "remaining": remaining,
        "deadline": deadline,
        "status": status,
        "full": remaining <= 0,
        "closed": closed,
    })
}

fn shanghai_now() -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let tz = chrono::FixedOffset::east_opt(8 * 3600)?;
    Some(chrono::Utc::now().with_timezone(&tz))
}

fn past_deadline(deadline: &str) -> bool {
    let deadline = deadline.trim();
    if deadline.len() < 16 {
        return false;
    }
    let Some(now) = shanghai_now() else {
        return false;
    };
    let now_s = now.format("%Y-%m-%d %H:%M").to_string();
    deadline < now_s.as_str()
}

/// 证件号/银行卡号一类字段：在线简历是自由 JSON，旧版客户端或自造请求都可能
/// 塞进来（预约侧已明确「证件号不落库」）。键名归一（小写、去下划线/连字符）后
/// 按名单精确比对，`id` / `phone` 这类正常键不受影响（手机号是简历本身要用的联系方式）。
fn is_sensitive_resume_key(key: &str) -> bool {
    let k: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        k.as_str(),
        "idno"
            | "idnumber"
            | "idcard"
            | "idcardno"
            | "idcardnumber"
            | "identityno"
            | "identitynumber"
            | "nationalid"
            | "nationalidnumber"
            | "bankcard"
            | "bankcardno"
            | "bankcardnumber"
            | "bankaccount"
            | "passportno"
            | "passportnumber"
    )
}

/// 递归剔除敏感键（写入前与读出前都过一遍：读出那遍是为了兜住改前已落库的旧文档）。
fn strip_sensitive_resume_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !is_sensitive_resume_key(k));
            for v in map.values_mut() {
                strip_sensitive_resume_fields(v);
            }
        }
        Value::Array(items) => {
            for v in items.iter_mut() {
                strip_sensitive_resume_fields(v);
            }
        }
        _ => {}
    }
}

fn normalize_doc(doc: &Value) -> Option<Value> {
    let obj = doc.as_object()?;
    let mut cleaned = serde_json::Map::new();
    if let Some(basics) = obj.get("basics").and_then(|v| v.as_object()) {
        cleaned.insert("basics".into(), Value::Object(basics.clone()));
    }
    if let Some(summary) = obj.get("summary").and_then(|v| v.as_str()) {
        cleaned.insert(
            "summary".into(),
            json!(summary.chars().take(5000).collect::<String>()),
        );
    }
    for key in [
        "workExperiences",
        "projectExperiences",
        "educations",
        "certificates",
    ] {
        if let Some(items) = obj.get(key).and_then(|v| v.as_array()) {
            let kept: Vec<Value> = items
                .iter()
                .filter(|item| item.is_object())
                .take(50)
                .cloned()
                .collect();
            cleaned.insert(key.into(), Value::Array(kept));
        }
    }
    let mut out = Value::Object(cleaned);
    strip_sensitive_resume_fields(&mut out);
    Some(out)
}

fn score_doc(doc: &Value) -> Option<Value> {
    let basics = doc.get("basics").cloned().unwrap_or(json!({}));
    let summary = doc.get("summary").and_then(|v| v.as_str()).unwrap_or("");
    let work = doc.get("workExperiences").and_then(|v| v.as_array());
    let projects = doc.get("projectExperiences").and_then(|v| v.as_array());
    let education = doc.get("educations").and_then(|v| v.as_array());
    let filled_basics = basics
        .as_object()
        .map(|o| {
            o.values()
                .any(|v| v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false))
        })
        .unwrap_or(false);
    let work_n = work.map(|a| a.len()).unwrap_or(0);
    let project_n = projects.map(|a| a.len()).unwrap_or(0);
    let edu_n = education.map(|a| a.len()).unwrap_or(0);
    if !filled_basics && summary.trim().is_empty() && work_n == 0 && project_n == 0 && edu_n == 0 {
        return None;
    }
    let mut score = 20;
    if filled_basics {
        score += 20;
    }
    if summary.trim().chars().count() >= 20 {
        score += 15;
    }
    if work_n > 0 {
        score += 25;
    }
    if project_n > 0 {
        score += 10;
    }
    if edu_n > 0 {
        score += 10;
    }
    score = score.min(100);
    Some(json!({
        "score": score,
        "summary": format!("在线简历完整度 {score} 分"),
        "suggestions": suggestions(filled_basics, summary, work_n),
        "dimensions": [
            {"name": "基本信息", "score": if filled_basics { 80 } else { 20 }, "comment": "姓名、城市、学历"},
            {"name": "工作经历", "score": if work_n > 0 { 80 } else { 20 }, "comment": "至少一段工作或实习"},
            {"name": "自我评价", "score": if summary.trim().chars().count() >= 20 { 80 } else { 30 }, "comment": "用结果说明你能做什么"},
        ],
    }))
}

fn suggestions(basics: bool, summary: &str, work_n: usize) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !basics {
        out.push("补上姓名、城市和学历");
    }
    if work_n == 0 {
        out.push("加上一段工作或项目经历");
    }
    if summary.trim().chars().count() < 20 {
        out.push("自我评价写清你想找的方向");
    }
    if out.is_empty() {
        out.push("可以拿这份简历去做岗位匹配");
    }
    out
}

/// 收藏条目补齐：`(title, subtitle, company, industry)`。
/// 企业收藏取目录里的名称/展位/行业；岗位收藏取岗位标题 + 所属企业名 + 薪资。
async fn enrich_title(
    state: &AppState,
    kind: &str,
    target: &str,
) -> (String, String, String, String) {
    if kind == "company" {
        if let Ok(Some(row)) = query_one(
            state,
            "SELECT name, booth_no, industry FROM companies WHERE id = $1",
            vec![target.into()],
        )
        .await
        {
            let name = text(&row, "name");
            let booth = text(&row, "booth_no");
            let industry = text(&row, "industry");
            let subtitle = [format!("展位 {booth}"), industry.clone()]
                .iter()
                .filter(|s| !s.trim().is_empty() && !s.ends_with("展位 "))
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
            return (name.clone(), subtitle, name, industry);
        }
        return ("企业".into(), String::new(), String::new(), String::new());
    }
    if let Ok(jobs) = load_job_docs(state).await {
        for job in jobs {
            if job.get("id").and_then(|v| v.as_str()) == Some(target) {
                let title = job
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("岗位")
                    .to_string();
                let company = job_company_name(&job);
                let salary = job
                    .get("salary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let subtitle = [company.clone(), salary]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · ");
                return (title, subtitle, company, String::new());
            }
        }
    }
    ("岗位".into(), String::new(), String::new(), String::new())
}

/// 目录企业的岗位数：岗位文档里企业名可能在 `company` / `companyName` / `company_name`，
/// 统一按 `job_company_name` 归一后按企业名计数（与 `load_company_catalog` 的按名匹配一致）。
async fn job_counts_by_company(state: &AppState) -> Result<HashMap<String, i64>, String> {
    let mut counts = HashMap::new();
    for job in load_job_docs(state).await? {
        let name = job_company_name(&job);
        if !name.is_empty() {
            *counts.entry(name).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

async fn load_job_docs(state: &AppState) -> Result<Vec<Value>, String> {
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("job"))
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let meta: Value = serde_json::from_str(row.metadata.as_deref()?).ok()?;
            let mut job = meta.get("parsed").cloned().unwrap_or(meta);
            if job.get("id").is_none() {
                job["id"] = json!(row.id.to_string());
            }
            if job.get("title").is_none() {
                job["title"] = json!(row.title);
            }
            Some(job)
        })
        .collect())
}

async fn scalar_i64(
    state: &AppState,
    sql: &str,
    values: Vec<sea_orm::Value>,
) -> Result<i64, sea_orm::DbErr> {
    let row = query_one(state, sql, values)
        .await?
        .ok_or_else(|| sea_orm::DbErr::Custom("count returned no row".into()))?;
    Ok(row.try_get::<i64>("", "n").unwrap_or(0))
}

async fn query_one(
    state: &AppState,
    sql: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Option<sea_orm::QueryResult>, sea_orm::DbErr> {
    state
        .db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            values,
        ))
        .await
}

async fn query_all(
    state: &AppState,
    sql: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Vec<sea_orm::QueryResult>, sea_orm::DbErr> {
    state
        .db
        .query_all(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            values,
        ))
        .await
}

fn text(row: &sea_orm::QueryResult, col: &str) -> String {
    row.try_get::<String>("", col).unwrap_or_default()
}

fn int(row: &sea_orm::QueryResult, col: &str) -> i32 {
    row.try_get::<i32>("", col)
        .or_else(|_| row.try_get::<i64>("", col).map(|n| n as i32))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        appointment_record_json, demo_seed_allowed, is_jobfair_job, normalize_doc, normalize_role,
        paging_plan, past_deadline, rank_jobs_by_signals, recommend_limit, score_doc,
        seeking_decision, session_label_of, upcoming_demo_sessions, AppointmentRecord,
        CatalogCompany, JobsWireQuery, SeekingDecision,
    };
    use serde_json::json;

    #[test]
    fn empty_doc_is_unscored() {
        assert!(score_doc(&json!({})).is_none());
    }

    #[test]
    fn role_aliases_share_one_storage_value() {
        // 小程序发 jobseeker，鸿蒙/107 发 candidate，统一落 jobseeker。
        assert_eq!(normalize_role("jobseeker"), Some("jobseeker"));
        assert_eq!(normalize_role("candidate"), Some("jobseeker"));
        assert_eq!(normalize_role("staff"), Some("staff"));
        assert_eq!(normalize_role("visitor"), None);
    }

    #[test]
    fn session_label_skips_blank_parts() {
        assert_eq!(
            session_label_of("2026-12-20", "09:00-12:00", "1 号馆 主会场"),
            "1 号馆 主会场 2026-12-20 09:00-12:00"
        );
        assert_eq!(session_label_of("2026-12-20", "", ""), "2026-12-20");
    }

    #[test]
    fn appointment_record_carries_wire_keys() {
        // 小程序 appointment 页读 record.session_label / submitted_at，
        // mock 与鸿蒙另认 camelCase；id_number 绝不回显。
        let record = appointment_record_json(AppointmentRecord {
            id: "ap-1",
            role: "jobseeker",
            name: "陈嘉禾",
            session_id: "s-1",
            venue: "1 号馆 主会场",
            date: "2026-12-20",
            time_slot: "09:00-12:00",
            submitted_at: "2026-12-12 10:00",
        });
        assert_eq!(record["session_label"], record["sessionLabel"]);
        assert!(record["session_label"]
            .as_str()
            .expect("session_label should be a string")
            .contains("2026-12-20"));
        assert_eq!(record["submitted_at"], record["submittedAt"]);
        assert_eq!(record["session_id"], "s-1");
        assert!(record.get("id_number").is_none());
        assert!(record.get("id_no").is_none());
    }

    #[test]
    fn online_resume_drops_id_and_bank_fields() {
        // 在线简历是自由 JSON：证件号/卡号无论挂在 basics 还是嵌套在经历里都不落库，
        // 而 `id`（条目 id）与 `phone`（简历本身的联系方式）必须留着。
        let doc = json!({
            "basics": {
                "name": "陈嘉禾",
                "phone": "13800000000",
                "id_number": "440301199912310000",
                "idCard": "440301199912310000",
                "id": "b1",
            },
            "workExperiences": [{"company": "南粤", "bank_card_no": "6222000000000000"}],
            "summary": "三年前端",
        });
        let cleaned = normalize_doc(&doc).expect("resume document should normalize");
        let text = cleaned.to_string();
        assert!(!text.contains("440301199912310000"), "{text}");
        assert!(!text.contains("6222000000000000"), "{text}");
        assert_eq!(cleaned["basics"]["phone"], "13800000000");
        assert_eq!(cleaned["basics"]["id"], "b1");
        assert_eq!(cleaned["basics"]["name"], "陈嘉禾");
        assert_eq!(cleaned["workExperiences"][0]["company"], "南粤");
    }

    #[test]
    fn filled_doc_scores() {
        let scored = score_doc(&json!({
            "basics": {"name": "陈"},
            "summary": "三年前端，做过多端组件",
            "workExperiences": [{"company": "南粤"}],
        }))
        .expect("filled resume document should score");
        assert!(
            scored["score"]
                .as_i64()
                .expect("score_doc should return an integer score")
                >= 60
        );
    }

    #[test]
    fn short_deadline_is_not_closed() {
        assert!(!past_deadline(""));
    }

    #[test]
    fn demo_seed_skips_when_any_catalog_table_has_rows() {
        assert!(demo_seed_allowed(0, 0, 0));
        assert!(!demo_seed_allowed(929, 4, 3421));
        assert!(!demo_seed_allowed(929, 0, 0));
        assert!(!demo_seed_allowed(0, 4, 0));
        assert!(!demo_seed_allowed(0, 0, 5));
    }

    #[test]
    fn recommend_limit_defaults_to_ten_and_caps_at_100() {
        assert_eq!(recommend_limit(None), 10);
        assert_eq!(recommend_limit(Some(3)), 3);
        assert_eq!(recommend_limit(Some(0)), 1);
        assert_eq!(recommend_limit(Some(5000)), 100);
    }

    #[test]
    fn recommend_uses_jd_signals_and_stays_empty_without_them() {
        let jobs = vec![
            json!({"id": "a", "title": "后端开发工程师", "company": "南粤", "description": "Rust"}),
            json!({"id": "b", "title": "会计", "company": "财务所", "description": "报表"}),
        ];
        assert!(rank_jobs_by_signals(&jobs, "", 10).is_empty());
        let ranked = rank_jobs_by_signals(&jobs, "后端开发 JD 需求", 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0]["id"], "a");
        assert!(ranked[0].get("application_id").is_none());
        // 三端按 match_score 读分；signal_score 并存兼容
        assert_eq!(ranked[0]["match_score"], ranked[0]["signal_score"]);
    }

    #[test]
    fn seeking_compat_allows_legacy_clients_but_respects_stop_and_ttl() {
        // 旧三端未接入 seeking/start：无记录时兼容期内放行，强制模式拒绝
        assert_eq!(seeking_decision(None, false, false), SeekingDecision::Allow);
        assert_eq!(seeking_decision(None, false, true), SeekingDecision::Reject);
        // active 且 TTL 内：放行
        assert_eq!(
            seeking_decision(Some("active"), true, false),
            SeekingDecision::Allow
        );
        assert_eq!(
            seeking_decision(Some("active"), true, true),
            SeekingDecision::Allow
        );
        // active 但超过 TTL（视为自动结束）：拒绝
        assert_eq!(
            seeking_decision(Some("active"), false, false),
            SeekingDecision::Reject
        );
        // 显式 stop（ended）：兼容模式也拒绝
        assert_eq!(
            seeking_decision(Some("ended"), true, false),
            SeekingDecision::Reject
        );
    }

    #[test]
    fn seeded_sessions_are_still_bookable() {
        let sessions = upcoming_demo_sessions();
        assert_eq!(sessions.len(), 4);
        for (_, _, date, _, _, deadline) in &sessions {
            assert!(
                !past_deadline(deadline),
                "{date} deadline {deadline} already closed"
            );
        }
    }

    #[test]
    fn yesterday_deadline_is_closed() {
        assert!(past_deadline("2020-01-01 18:00"));
    }
    fn catalog_with_company() -> Vec<CatalogCompany> {
        vec![CatalogCompany {
            id: "c-1".into(),
            name: "深圳市人力资源服务有限公司".into(),
            booth_no: "A001".into(),
            attendance: "online_offline".into(),
        }]
    }

    /// PR #42 评审 D4：106 快照里 5 条 upload 岗位带空串 attendance/boothNo，
    /// 按「键存在」判真会多算进招聘会池（3421 vs 3416）。改为非空判定。
    #[test]
    fn blank_jobfair_markers_do_not_enter_pool() {
        let catalog = catalog_with_company();
        let upload_job = json!({
            "id": "upload-1",
            "title": "自传岗位",
            "source": "upload",
            "attendance": "",
            "boothNo": "   ",
            "company": "未登记公司",
        });
        assert!(!is_jobfair_job(&upload_job, &catalog));

        let by_company = json!({"id": "j-1", "companyId": "c-1", "title": "前端"});
        assert!(is_jobfair_job(&by_company, &catalog));

        let with_attendance = json!({"id": "j-2", "attendance": "online_only", "title": "后端"});
        assert!(is_jobfair_job(&with_attendance, &catalog));
    }

    /// PR #42 评审 D2：`/v1/jobs/list`、`/v1/companies/:id/jobs` 缺省对齐 106 的
    /// page=1&page_size=50；整表拉取改走显式 `all=1` / `page_size=0`。
    #[test]
    fn jobs_list_defaults_to_fifty_per_page() {
        let default_q = JobsWireQuery::default();
        assert_eq!(paging_plan(&default_q, 3421), (0, 50, 50));

        let page2 = JobsWireQuery {
            page: Some(2),
            ..Default::default()
        };
        assert_eq!(paging_plan(&page2, 3421), (50, 50, 50));

        let size_alias = JobsWireQuery {
            size: Some(20),
            ..Default::default()
        };
        assert_eq!(paging_plan(&size_alias, 3421), (0, 20, 20));

        let zero_size = JobsWireQuery {
            page_size: Some(0),
            ..Default::default()
        };
        assert_eq!(paging_plan(&zero_size, 3421), (0, 3421, 3421));

        let all_flag = JobsWireQuery {
            all: "1".into(),
            page: Some(3),
            ..Default::default()
        };
        assert_eq!(paging_plan(&all_flag, 3421), (0, 3421, 3421));

        let capped = JobsWireQuery {
            page_size: Some(500),
            ..Default::default()
        };
        assert_eq!(paging_plan(&capped, 3421), (0, 100, 100));
    }
}
