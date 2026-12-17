//! 招聘会求职者面：企业、收藏、在线简历、场次预约、服务记录、反馈。
//! 全部落在与账号、简历同一份 Postgres。会务主办和企查查不在这里。

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::entities::documents;
use common::looma::{fail, require_consent, resolve_principal, AppState, AuthMode};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, QueryFilter, Statement};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const SCHEMA_SQL: &str = include_str!("../../shared/jobfair_v1.sql");

const DEMO_COMPANIES: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("c-bytedance", "字节跳动", "A012", "互联网", "深圳", "online_offline"),
    ("c-tencent", "腾讯", "A015", "互联网", "深圳", "online_offline"),
    ("c-huawei", "华为", "B001", "通信", "深圳", "online_offline"),
    ("c-alibaba", "阿里", "B008", "电商", "杭州", "online_only"),
    ("c-meituan", "美团", "C021", "本地生活", "北京", "online_offline"),
    ("c-byd", "比亚迪", "C030", "新能源", "深圳", "online_offline"),
    ("c-dji", "大疆", "D005", "智能硬件", "深圳", "online_only"),
];

/// 按启动当天生成仍可预约的演示场次。写死 12 月 5–6 日会在当天之后被 `past_deadline` 全部拒绝。
fn upcoming_demo_sessions() -> Vec<(String, String, String, String, i32, String)> {
    let tz = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    let today = chrono::Utc::now().with_timezone(&tz).date_naive();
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
            .execute(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
            .await?;
    }
    seed_if_empty(state).await?;
    Ok(())
}

async fn seed_if_empty(state: &AppState) -> Result<(), sea_orm::DbErr> {
    let companies: i64 = scalar_i64(
        state,
        "SELECT COUNT(*)::bigint AS n FROM companies",
        vec![],
    )
    .await?;
    if companies == 0 {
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
        tracing::info!("jobfair: seeded {} demo companies", DEMO_COMPANIES.len());
    }
    let now_s = shanghai_now_stamp();
    let bookable: i64 = scalar_i64(
        state,
        "SELECT COUNT(*)::bigint AS n FROM appointment_sessions \
         WHERE COALESCE(status, 'open') = 'open' \
           AND (deadline IS NULL OR btrim(deadline) = '' OR deadline >= $1)",
        vec![now_s.into()],
    )
    .await?;
    if bookable == 0 {
        let sessions = upcoming_demo_sessions();
        let n = sessions.len();
        for (id, venue, date, slot, capacity, deadline) in sessions {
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
        tracing::info!("jobfair: seeded {n} upcoming appointment sessions");
    }
    Ok(())
}

#[derive(Deserialize, Default)]
pub(crate) struct PageQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    attendance: String,
    #[serde(default)]
    page: Option<i64>,
    #[serde(default)]
    page_size: Option<i64>,
}

pub(crate) async fn list_companies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let keyword = q.q.trim().to_lowercase();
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
    let filtered: Vec<_> = if attendance_filter == "online_offline" || attendance_filter == "online_only"
    {
        matched
            .into_iter()
            .filter(|(_, att)| att == attendance_filter)
            .collect()
    } else {
        matched
    };
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 100);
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
        "page_size": page_size,
        "has_more": start + companies.len() < total,
    }))
    .into_response()
}

pub async fn company_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(company_id): Path<String>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let row = match query_one(
        &state,
        "SELECT id, name FROM companies WHERE id = $1",
        vec![company_id.into()],
    )
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "not_found", "企业不存在"),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string()),
    };
    let company_name = text(&row, "name");
    let jobs = match load_job_docs(&state).await {
        Ok(jobs) => jobs,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    };
    let mut favs = HashSet::new();
    if !principal.guest {
        if let Ok(marked) = query_all(
            &state,
            "SELECT target_id FROM favorites WHERE user_id = $1 AND fav_type = 'job'",
            vec![principal.user_id.into()],
        )
        .await
        {
            for row in marked {
                favs.insert(text(&row, "target_id"));
            }
        }
    }
    let jobs: Vec<Value> = jobs
        .into_iter()
        .filter(|job| job.get("company").and_then(|v| v.as_str()).unwrap_or("") == company_name)
        .map(|mut job| {
            let id = job.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            job["favorite"] = json!(favs.contains(&id));
            job
        })
        .collect();
    let total = jobs.len();
    Json(json!({ "company": company_name, "jobs": jobs, "total": total })).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct FavBody {
    #[serde(default)]
    fav_type: String,
    #[serde(default)]
    target_id: String,
}

pub(crate) async fn toggle_favorite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<FavBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let fav_type = body.fav_type.trim();
    let target_id = body.target_id.trim();
    if fav_type != "job" && fav_type != "company" {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "fav_type 必须为 job 或 company");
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
        "target_id": target_id,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct FavListQuery {
    #[serde(default)]
    fav_type: String,
}

pub(crate) async fn list_favorites(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<FavListQuery>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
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
        let (title, subtitle) = enrich_title(&state, &kind, &target).await;
        favorites.push(json!({
            "id": text(&row, "id"),
            "fav_type": kind,
            "target_id": target,
            "title": title,
            "subtitle": subtitle,
            "created_at": text(&row, "created_at"),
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
    #[serde(default)]
    id_number: String,
    #[serde(default)]
    city: String,
    #[serde(default)]
    university: String,
    #[serde(default)]
    education: String,
    #[serde(default)]
    major: String,
    #[serde(default)]
    session_id: String,
}

pub(crate) async fn book_appointment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<BookBody>,
) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let role = body.role.trim();
    if role != "candidate" && role != "staff" {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "参会人员类别不合法");
    }
    let phone = body.phone.trim();
    let name = body.name.trim();
    let id_type = body.id_type.trim();
    let id_number = body.id_number.trim();
    let session_id = body.session_id.trim();
    for (value, label) in [
        (phone, "手机号"),
        (name, "姓名"),
        (id_type, "证件类型"),
        (id_number, "证件号码"),
        (session_id, "预约时间"),
    ] {
        if value.is_empty() {
            return fail(
                StatusCode::BAD_REQUEST,
                "bad_request",
                format!("请填写{label}"),
            );
        }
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
    let status = text(&session, "status");
    if (!status.is_empty() && status != "open") || past_deadline(&text(&session, "deadline")) {
        return fail(StatusCode::CONFLICT, "session_closed", "该场次已截止");
    }
    if query_one(
        &state,
        "SELECT id FROM appointment_records WHERE user_id = $1 AND session_id = $2",
        vec![principal.user_id.clone().into(), session_id.into()],
    )
    .await
    .ok()
    .flatten()
    .is_some()
    {
        return fail(StatusCode::CONFLICT, "already_booked", "已预约该场次，请勿重复预约");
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
             (id, user_id, role, phone, name, id_type, id_number, city, university, education, major, session_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
            [
                record_id.clone().into(),
                principal.user_id.clone().into(),
                role.into(),
                phone.into(),
                name.into(),
                id_type.into(),
                id_fingerprint(id_number).into(),
                body.city.trim().into(),
                body.university.trim().into(),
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
    let summary = format!(
        "已预约 {} {} {}",
        text(&session, "date"),
        text(&session, "time_slot"),
        text(&session, "venue")
    );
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
    (
        StatusCode::CREATED,
        Json(json!({
            "appointment": {
                "id": record_id,
                "session_id": session_id,
                "role": role,
                "name": name,
            },
            "already_booked": false,
        })),
    )
        .into_response()
}

pub async fn my_appointments(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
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
            json!({
                "id": text(row, "id"),
                "role": text(row, "role"),
                "phone": text(row, "phone"),
                "name": text(row, "name"),
                "session_id": text(row, "session_id"),
                "venue": text(row, "venue"),
                "date": text(row, "date"),
                "time_slot": text(row, "time_slot"),
                "submitted_at": text(row, "submitted_at"),
            })
        })
        .collect();
    Json(json!({ "appointments": appointments })).into_response()
}

pub async fn get_online_resume(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match gated(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    match query_one(
        &state,
        "SELECT doc, last_saved_at::text AS last_saved_at FROM online_resumes WHERE user_id = $1",
        vec![principal.user_id.into()],
    )
    .await
    {
        Ok(Some(row)) => {
            let doc: Value = serde_json::from_str(&text(&row, "doc")).unwrap_or(json!({}));
            Json(json!({
                "doc": doc,
                "last_saved_at": text(&row, "last_saved_at"),
            }))
            .into_response()
        }
        Ok(None) => Json(json!({ "doc": null, "last_saved_at": null })).into_response(),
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
        Err(r) => return r,
    };
    let Some(doc) = normalize_doc(&body.doc) else {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "doc 需要是对象");
    };
    let raw = doc.to_string();
    if raw.len() > 200_000 {
        return fail(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", "简历内容过长");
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
    Json(json!({
        "saved": true,
        "last_saved_at": saved.as_ref().map(|r| text(r, "last_saved_at")).unwrap_or_default(),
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
        Err(r) => return r,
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
        return fail(StatusCode::UNPROCESSABLE_ENTITY, "empty_resume", "简历内容为空");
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
        Err(r) => return r,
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
    Json(json!({ "success": true, "feedback_id": id })).into_response()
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
        Err(r) => return r,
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
            json!({
                "id": text(row, "id"),
                "record_type": text(row, "record_type"),
                "summary": text(row, "summary"),
                "created_at": text(row, "created_at"),
            })
        })
        .collect();
    let total = records.len();
    Json(json!({ "records": records, "total": total })).into_response()
}

async fn gated(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<common::looma::Principal, Response> {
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
    let closed = status != "open" || past_deadline(&text(row, "deadline"));
    json!({
        "id": text(row, "id"),
        "venue": text(row, "venue"),
        "date": text(row, "date"),
        "time_slot": text(row, "time_slot"),
        "capacity": capacity,
        "booked_count": booked,
        "remaining": remaining,
        "deadline": text(row, "deadline"),
        "status": status,
        "full": remaining <= 0,
        "closed": closed,
    })
}

fn shanghai_now_stamp() -> String {
    let tz = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
    chrono::Utc::now()
        .with_timezone(&tz)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// 证件号只留 sha256，不落明文。预约列表也不回传这一列。
fn id_fingerprint(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

fn past_deadline(deadline: &str) -> bool {
    let deadline = deadline.trim();
    if deadline.len() < 16 {
        return false;
    }
    let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap());
    let now_s = now.format("%Y-%m-%d %H:%M").to_string();
    deadline < now_s.as_str()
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
    Some(Value::Object(cleaned))
}

fn score_doc(doc: &Value) -> Option<Value> {
    let basics = doc.get("basics").cloned().unwrap_or(json!({}));
    let summary = doc.get("summary").and_then(|v| v.as_str()).unwrap_or("");
    let work = doc.get("workExperiences").and_then(|v| v.as_array());
    let projects = doc.get("projectExperiences").and_then(|v| v.as_array());
    let education = doc.get("educations").and_then(|v| v.as_array());
    let filled_basics = basics
        .as_object()
        .map(|o| o.values().any(|v| v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false)))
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

async fn enrich_title(state: &AppState, kind: &str, target: &str) -> (String, String) {
    if kind == "company" {
        if let Ok(Some(row)) = query_one(
            state,
            "SELECT name, booth_no FROM companies WHERE id = $1",
            vec![target.into()],
        )
        .await
        {
            return (text(&row, "name"), text(&row, "booth_no"));
        }
        return ("企业".into(), String::new());
    }
    if let Ok(jobs) = load_job_docs(state).await {
        for job in jobs {
            if job.get("id").and_then(|v| v.as_str()) == Some(target) {
                return (
                    job.get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("岗位")
                        .to_string(),
                    job.get("company")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                );
            }
        }
    }
    ("岗位".into(), String::new())
}

async fn job_counts_by_company(state: &AppState) -> Result<HashMap<String, i64>, String> {
    let mut counts = HashMap::new();
    for job in load_job_docs(state).await? {
        if let Some(name) = job.get("company").and_then(|v| v.as_str()) {
            let name = name.trim();
            if !name.is_empty() {
                *counts.entry(name.to_string()).or_insert(0) += 1;
            }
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
    let row = query_one(state, sql, values).await?.ok_or_else(|| {
        sea_orm::DbErr::Custom("count returned no row".into())
    })?;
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
    use super::{id_fingerprint, past_deadline, score_doc, upcoming_demo_sessions};
    use serde_json::json;

    #[test]
    fn empty_doc_is_unscored() {
        assert!(score_doc(&json!({})).is_none());
    }

    #[test]
    fn filled_doc_scores() {
        let scored = score_doc(&json!({
            "basics": {"name": "陈"},
            "summary": "三年前端，做过多端组件",
            "workExperiences": [{"company": "南粤"}],
        }))
        .unwrap();
        assert!(scored["score"].as_i64().unwrap() >= 60);
    }

    #[test]
    fn short_deadline_is_not_closed() {
        assert!(!past_deadline(""));
    }

    #[test]
    fn seeded_sessions_are_still_bookable() {
        let sessions = upcoming_demo_sessions();
        assert_eq!(sessions.len(), 4);
        for (_, _, date, _, _, deadline) in &sessions {
            assert!(!past_deadline(deadline), "{date} deadline {deadline} already closed");
        }
    }

    #[test]
    fn yesterday_deadline_is_closed() {
        assert!(past_deadline("2020-01-01 18:00"));
    }

    #[test]
    fn id_number_is_not_stored_in_the_clear() {
        let raw = "440301199001011234";
        let stored = id_fingerprint(raw);
        assert_eq!(stored.len(), 64);
        assert!(!stored.contains(raw));
    }
}
