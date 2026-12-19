//! 招聘会现场签到。签到本身只记账。
//! 若求职者已经留下简历和意向，复用库内词面匹配，返回企业、展位、JD 和名次。

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::entities::documents;
use common::looma::{fail, require_consent, resolve_principal, AppState, AuthMode};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use serde::Deserialize;
use serde_json::{json, Value};

const CHECKIN_SQL: &str = include_str!("../../shared/jobfair_checkin_v1.sql");

#[derive(Deserialize, Default)]
pub struct CheckInBody {
    #[serde(default)]
    event_id: String,
    #[serde(default)]
    intent: String,
}

pub async fn ensure_schema(state: &AppState) -> Result<(), sea_orm::DbErr> {
    for stmt in CHECKIN_SQL.split(';') {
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
            .execute_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                sql.to_string(),
            ))
            .await?;
    }
    Ok(())
}

pub async fn check_in(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CheckInBody>,
) -> Response {
    let principal = match resolve_principal(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    // 签到会读取库内简历/意向做匹配：与其它读简历路径一致，要求求职核心同意。
    if let Err(r) = require_consent(&state, &principal, "jobseeker_core").await {
        return *r;
    }
    if let Err(e) = ensure_schema(&state).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }

    let resume_text = match load_shared_resume(&state, &principal.user_id).await {
        Ok(text) => text,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
    };
    let intent = {
        let from_body = body.intent.trim().to_string();
        if !from_body.is_empty() {
            from_body
        } else {
            match load_shared_intent(&state, &principal.user_id).await {
                Ok(text) => text,
                Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e),
            }
        }
    };

    let checkin_id = uuid::Uuid::new_v4().to_string();
    if let Err(e) = state
        .db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO jobfair_checkins (id, user_id, event_id, intent) VALUES ($1, $2, $3, $4)",
            [
                checkin_id.clone().into(),
                principal.user_id.clone().into(),
                body.event_id.trim().to_string().into(),
                intent.clone().into(),
            ],
        ))
        .await
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "db_error", e.to_string());
    }

    let has_resume = resume_text.trim().len() >= 20;
    let has_intent = !intent.trim().is_empty();
    if !has_resume || !has_intent {
        return Json(json!({
            "checked_in": true,
            "checkin_id": checkin_id,
            "matched": false,
            "reason": if !has_resume { "resume_missing" } else { "intent_missing" },
            "matches": [],
        }))
        .into_response();
    }

    match ranked_jobfair_matches(&state, resume_text.trim(), intent.trim()).await {
        Ok(matches) => Json(json!({
            "checked_in": true,
            "checkin_id": checkin_id,
            "matched": true,
            "intent": intent,
            "matches": matches,
        }))
        .into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    }
}

async fn load_shared_resume(state: &AppState, user_id: &str) -> Result<String, String> {
    // 在 SQL 里按 metadata.user_id 过滤，避免把其他用户的简历文档读进进程再丢弃。
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("resume"))
        .filter(sea_orm::sea_query::Expr::cust_with_values(
            "metadata::json->>'user_id' = $1",
            [user_id.to_string()],
        ))
        .order_by_desc(documents::Column::CreatedAt)
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    for row in rows {
        let Some(meta_raw) = row.metadata.as_deref() else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<Value>(meta_raw) else {
            continue;
        };
        if meta.get("user_id").and_then(|v| v.as_str()) != Some(user_id) {
            continue;
        }
        if let Some(markdown) = meta.get("markdown").and_then(|v| v.as_str()) {
            if markdown.trim().len() >= 20 {
                return Ok(markdown.to_string());
            }
        }
    }

    if let Some(doc) = load_online_resume(state, user_id).await? {
        let text = online_resume_text(&doc);
        if text.trim().len() >= 20 {
            return Ok(text);
        }
    }
    Ok(String::new())
}

async fn load_shared_intent(state: &AppState, user_id: &str) -> Result<String, String> {
    if let Some(doc) = load_online_resume(state, user_id).await? {
        let intent = intent_from_value(&doc);
        if !intent.is_empty() {
            return Ok(intent);
        }
    }
    Ok(String::new())
}

async fn load_online_resume(state: &AppState, user_id: &str) -> Result<Option<Value>, String> {
    let row = state
        .db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT doc FROM online_resumes WHERE user_id = $1",
            [user_id.to_string().into()],
        ))
        .await
        .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        return Ok(None);
    };
    let raw: String = row.try_get("", "doc").unwrap_or_default();
    Ok(serde_json::from_str(&raw).ok())
}

fn intent_from_value(doc: &Value) -> String {
    for key in [
        "intent",
        "target",
        "objective",
        "jobIntent",
        "job_intent",
        "expected_position",
        "求职意向",
    ] {
        if let Some(text) = doc.get(key).and_then(|v| v.as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn online_resume_text(doc: &Value) -> String {
    if let Some(text) = doc.get("markdown").and_then(|v| v.as_str()) {
        if text.trim().len() >= 20 {
            return text.to_string();
        }
    }
    doc.to_string()
}

async fn ranked_jobfair_matches(
    state: &AppState,
    resume_text: &str,
    intent: &str,
) -> Result<Vec<Value>, String> {
    let mut jobs = load_jobfair_jobs(state).await?;
    // 本机招聘会池为空时，仍复用库内词面匹配，避免已分享简历和意向却没有名次。
    if jobs.is_empty() {
        jobs = load_library_jobs(state).await?;
    }
    let signal = format!("{resume_text}\n{intent}");
    let ranked = crate::library_match::rank_library_jobs(&signal, &jobs);
    let mut out = Vec::new();
    for (index, item) in ranked.into_iter().enumerate() {
        let job_id = item
            .get("job_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let job = jobs.iter().find(|job| {
            job.get("id")
                .and_then(|v| v.as_str())
                .map(|id| id == job_id)
                .unwrap_or(false)
        });
        let mut company = item
            .get("company")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if company.is_empty() {
            if let Some(job) = job {
                company = job
                    .get("company")
                    .or_else(|| job.get("companyName"))
                    .or_else(|| job.get("company_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
        let booth = job
            .map(booth_of)
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        let jd = job.map(jd_of).unwrap_or_default();
        out.push(json!({
            "rank": index + 1,
            "job_id": job_id,
            "title": item.get("title").cloned().unwrap_or(json!("")),
            "company": company,
            "booth_no": booth,
            "boothNo": booth,
            "jd": jd,
            "score": item.get("score").cloned().unwrap_or(json!(0)),
        }));
    }
    Ok(out)
}

async fn load_jobfair_jobs(state: &AppState) -> Result<Vec<Value>, String> {
    let companies = load_companies(state).await?;
    let jobs = load_library_jobs(state).await?;
    Ok(jobs
        .into_iter()
        .filter(|job| is_jobfair_job(job, &companies))
        .map(|mut job| {
            attach_company_booth(&mut job, &companies);
            job
        })
        .collect())
}

async fn load_library_jobs(state: &AppState) -> Result<Vec<Value>, String> {
    let companies = load_companies(state).await?;
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("job"))
        .filter(documents::Column::Status.eq("processed"))
        .order_by_desc(documents::Column::CreatedAt)
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let mut jobs = Vec::new();
    for row in rows {
        let Some(meta_raw) = row.metadata.as_deref() else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<Value>(meta_raw) else {
            continue;
        };
        let mut job = meta.get("parsed").cloned().unwrap_or(meta);
        if job
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        {
            job["id"] = json!(row.id.to_string());
        }
        if job.get("title").is_none() {
            job["title"] = json!(row.title);
        }
        if job
            .get("company")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        {
            if let Some(name) = job
                .get("companyName")
                .or_else(|| job.get("company_name"))
                .and_then(|v| v.as_str())
            {
                job["company"] = json!(name);
            }
        }
        attach_company_booth(&mut job, &companies);
        jobs.push(job);
    }
    Ok(jobs)
}

async fn load_companies(state: &AppState) -> Result<Vec<(String, String, String)>, String> {
    let rows = state
        .db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT id, name, booth_no FROM companies".to_string(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.try_get::<String>("", "id").unwrap_or_default(),
                row.try_get::<String>("", "name").unwrap_or_default(),
                row.try_get::<String>("", "booth_no").unwrap_or_default(),
            )
        })
        .collect())
}

fn is_jobfair_job(job: &Value, companies: &[(String, String, String)]) -> bool {
    if company_for_job(job, companies).is_some() {
        return true;
    }
    [
        "attendance",
        "attendanceType",
        "attendance_type",
        "boothNo",
        "booth_no",
    ]
    .iter()
    .any(|key| {
        job.get(*key)
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    })
}

fn company_for_job<'a>(
    job: &Value,
    companies: &'a [(String, String, String)],
) -> Option<&'a (String, String, String)> {
    for key in ["companyId", "company_id"] {
        if let Some(cid) = job.get(key).and_then(|v| v.as_str()).map(str::trim) {
            if !cid.is_empty() {
                if let Some(found) = companies.iter().find(|(id, _, _)| id == cid) {
                    return Some(found);
                }
            }
        }
    }
    let name = job
        .get("companyName")
        .or_else(|| job.get("company_name"))
        .or_else(|| job.get("company"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    companies
        .iter()
        .find(|(_, company_name, _)| company_name == name)
}

fn attach_company_booth(job: &mut Value, companies: &[(String, String, String)]) {
    if !booth_of(job).is_empty() {
        return;
    }
    if let Some((_, name, booth)) = company_for_job(job, companies) {
        if let Some(obj) = job.as_object_mut() {
            if !booth.is_empty() {
                obj.insert("boothNo".into(), json!(booth));
                obj.insert("booth_no".into(), json!(booth));
            }
            if obj
                .get("company")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .is_empty()
            {
                obj.insert("company".into(), json!(name));
            }
        }
    }
}

fn booth_of(job: &Value) -> String {
    job.get("boothNo")
        .or_else(|| job.get("booth_no"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn jd_of(job: &Value) -> String {
    for key in ["jd", "description", "desc"] {
        if let Some(text) = job.get(key).and_then(|v| v.as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::{intent_from_value, is_jobfair_job, online_resume_text};
    use serde_json::json;

    #[test]
    fn intent_reads_known_keys_in_order() {
        // intent 优先于中文键，且两端空白被裁掉
        assert_eq!(
            intent_from_value(&json!({"求职意向": "后端开发", "intent": " 前端 "})),
            "前端"
        );
        assert_eq!(
            intent_from_value(&json!({"expected_position": "Rust 工程师"})),
            "Rust 工程师"
        );
        assert_eq!(intent_from_value(&json!({"skills": ["Rust"]})), "");
    }

    #[test]
    fn blank_markers_do_not_count_as_jobfair_job() {
        let companies: Vec<(String, String, String)> = Vec::new();
        // 106 upload 岗位带空串 attendance/boothNo：不算招聘会岗（与 jobfair.rs D4 同口径）
        assert!(!is_jobfair_job(
            &json!({"attendance": "", "boothNo": "  ", "source": "upload"}),
            &companies
        ));
        assert!(is_jobfair_job(
            &json!({"attendance": "online_offline"}),
            &companies
        ));
    }

    #[test]
    fn online_resume_text_uses_markdown_or_json_fallback() {
        let long = "三年前端开发经验，熟悉多端组件与工程化".repeat(2);
        assert_eq!(online_resume_text(&json!({"markdown": long})), long);
        assert_eq!(
            online_resume_text(&json!({"skills": ["Rust"]})),
            "{\"skills\":[\"Rust\"]}"
        );
    }
}
