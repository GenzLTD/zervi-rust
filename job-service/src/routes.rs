//! `/v1/jobs/*`（9）与 `/v1/job-posts*`（5）。B 轨 job_posts 不收口。
//! `GET /v1/job-posts/:id/matches` 是关键词计分，不进 LLM。
//! `POST /v1/jobs/match` 双形态：`resume_text` 走库内职位检索（理由可走 X1，
//! 对不上 job_id 的项丢弃）；`{resume_id, job_description}` 走单岗对标（106 契约，
//! iOS `matchResumeToJob` 与鸿蒙 `JdMatchPage` 同形，读 `matches[0].scores`，
//! 同步等本机模型，结果落库 doc_type='jd_match'）。
//! `POST /v1/jobs/jd-match` 粘贴 JD ↔ 指定简历的适配度分析（简历取自 documents 并校验归属，
//! 先按原文重合度立即返回，未脱敏文本再由本机 Ollama 后台补全，结果落库 doc_type='jd_match'）。
//! `POST /v1/jobs/parse` 用原文摘出职位要点，不等模型。

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use common::entities::{documents, job_posts};
use common::looma::{
    consume_daily, fail, now_tz, require_consent, require_tier, resolve_principal, AppState,
    AuthMode, Principal, Resource,
};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/jobs/list", get(list_jobs))
        .route("/v1/jobs/upload", axum::routing::post(upload_job))
        .route("/v1/jobs/parse", axum::routing::post(parse_job))
        .route("/v1/jobs/match", axum::routing::post(match_jobs))
        .route("/v1/jobs/jd-match", axum::routing::post(jd_match))
        .route("/v1/jobs/jd-match/:match_id", get(jd_match_get))
        .route("/v1/jobs/jd-deep-match", axum::routing::post(jd_deep_match))
        .route("/v1/jobs/search", get(crate::jobfair::search_jobs))
        .route("/v1/jobs/seed-demo", axum::routing::post(seed_demo))
        .route("/v1/jobs/recommend", get(recommend_jobs))
        .route(
            "/v1/jobs/seeking/windows",
            get(crate::seeking_window::list_windows),
        )
        .route(
            "/v1/jobs/seeking/start",
            axum::routing::post(crate::seeking_window::start_seeking),
        )
        .route(
            "/v1/jobs/seeking/stop",
            axum::routing::post(crate::seeking_window::stop_seeking),
        )
        .route(
            "/v1/jobs/seeking/status",
            get(crate::seeking_window::seeking_status),
        )
        .route(
            "/v1/jobfair/check-in",
            axum::routing::post(crate::checkin::check_in),
        )
        .route(
            "/v1/jobfair/events",
            get(crate::seeking_window::list_events).post(crate::seeking_window::create_event),
        )
        .route(
            "/v1/jobfair/events/:event_id",
            get(crate::seeking_window::get_event),
        )
        .route(
            "/v1/jobfair/events/:event_id/close",
            axum::routing::post(crate::seeking_window::close_event),
        )
        .route(
            "/v1/jobfair/events/:event_id/open",
            axum::routing::post(crate::seeking_window::open_event),
        )
        .route(
            "/v1/jobfair/events/:event_id/members",
            axum::routing::post(crate::seeking_window::grant_member),
        )
        .route(
            "/v1/jobfair/events/:event_id/companies",
            axum::routing::post(crate::seeking_window::attach_companies),
        )
        .route(
            "/v1/jobfair/events/:event_id/sessions/:session_id",
            axum::routing::post(crate::seeking_window::attach_session),
        )
        .route("/v1/jobs", get(list_jobs))
        .route("/v1/jobs/:job_id", get(job_detail))
        .route("/v1/companies", get(crate::jobfair::list_companies))
        .route(
            "/v1/companies/:company_id/jobs",
            get(crate::jobfair::company_jobs),
        )
        .route(
            "/v1/favorites",
            axum::routing::post(crate::jobfair::toggle_favorite)
                .get(crate::jobfair::list_favorites),
        )
        .route(
            "/v1/appointments/sessions",
            get(crate::jobfair::list_sessions),
        )
        .route(
            "/v1/appointments/mine",
            get(crate::jobfair::my_appointments),
        )
        .route(
            "/v1/appointments",
            axum::routing::post(crate::jobfair::book_appointment),
        )
        .route(
            "/v1/resume/online",
            get(crate::jobfair::get_online_resume).put(crate::jobfair::put_online_resume),
        )
        .route(
            "/v1/resume/score",
            axum::routing::post(crate::jobfair::score_resume),
        )
        .route(
            "/v1/feedback",
            axum::routing::post(crate::jobfair::submit_feedback),
        )
        .route(
            "/v1/service-records",
            get(crate::jobfair::list_service_records),
        )
        .route(
            "/v1/job-posts",
            axum::routing::post(create_post).get(list_posts),
        )
        .route(
            "/v1/job-posts/:post_id",
            axum::routing::put(update_post).delete(delete_post),
        )
        .route("/v1/job-posts/:post_id/matches", get(post_matches))
        .with_state(state)
}

async fn auth(
    state: &AppState,
    headers: &HeaderMap,
    mode: AuthMode,
) -> Result<Principal, Box<Response>> {
    resolve_principal(state, headers, mode).await
}

/// `/v1/jobs/list`、`/v1/jobs/search`、`/v1/jobs` 都走招聘会 wire（scene/attendance/分页/计数）。
/// 分页缺省对齐 106：page=1&page_size=50；整表拉取显式传 `all=1` 或 `page_size=0`
/// （`/v1/jobs/search` 与 106 一致，忽略分页一次回全部命中）。
async fn list_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<crate::jobfair::JobsWireQuery>,
) -> Response {
    crate::jobfair::list_jobs(State(state), headers, Query(q)).await
}

#[derive(Deserialize, Default)]
struct RecommendQuery {
    #[serde(default)]
    limit: Option<i64>,
}

/// `GET /v1/jobs/recommend`。只在求职会话里，用动作记录和 JD 需求出岗位。
/// 不读简历，不写投递，不发面试。`limit` 缺省 10、上限 100。
async fn recommend_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RecommendQuery>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(resp) => return *resp,
    };
    if let Err(resp) = require_consent(&state, &principal, "jobseeker_core").await {
        return *resp;
    }
    crate::jobfair::recommend_in_session(
        &state,
        &principal.user_id,
        crate::jobfair::recommend_limit(q.limit),
    )
    .await
}

async fn job_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Response {
    let _ = auth(&state, &headers, AuthMode::Optional).await;
    let jobs = match load_jobs(&state).await {
        Ok(j) => j,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    };
    jobs.into_iter()
        .find(|j| j.get("id").and_then(|v| v.as_str()) == Some(job_id.as_str()))
        // 对齐 looma 契约：客户端（JobDetailPage）按 { "job": {... }} 取值
        .map(|j| Json(json!({ "job": j })).into_response())
        .unwrap_or_else(|| fail(StatusCode::NOT_FOUND, "not_found", "职位不存在"))
}

#[derive(Deserialize, Default)]
struct TextBody {
    #[serde(default)]
    text: String,
}

async fn parse_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<TextBody>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if body.text.trim().is_empty() {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "job text required");
    }
    let _ = principal;
    Json(json!({ "parsed": sketch_job(&body.text) })).into_response()
}

async fn upload_job(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let _ = match auth(&state, &headers, AuthMode::Optional).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    fail(
        StatusCode::UNPROCESSABLE_ENTITY,
        "convert_failed",
        "职位文件解析尚未接入 MarkItDown，请改用 POST /v1/jobs/parse 提交纯文本",
    )
}

#[derive(Deserialize, Default)]
struct MatchBody {
    #[serde(default)]
    resume_text: String,
    /// 106 单岗对标契约（iOS `APIClient.matchResumeToJob` / 鸿蒙 `JdMatchPage` 同形）：
    /// `{resume_id, job_description}` → 读 `matches[0].scores`，云端 looma 没有
    /// jd-match 端点。有 `job_description` 即走单岗对标，与库内检索互斥分发。
    #[serde(default)]
    resume_id: String,
    #[serde(default)]
    job_description: String,
    /// 106 回显字段：本地接受并存档进匹配记录，不参与打分。
    #[serde(default)]
    job_title: String,
    #[serde(default)]
    job_company: String,
    #[serde(default)]
    job_location: String,
    #[serde(default)]
    job_salary_range: String,
}

async fn match_jobs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MatchBody>,
) -> Response {
    // 单岗对标：两端 App 都打 /v1/jobs/match，与库内检索（resume_text）按载荷分发。
    if !body.job_description.trim().is_empty() {
        return single_job_match(&state, &headers, &body).await;
    }
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(r) = require_consent(&state, &principal, "job_match").await {
        return *r;
    }
    let window = match crate::seeking_window::require_window(&state, &principal.user_id).await {
        Ok(window) => window,
        Err(r) => return *r,
    };
    if body.resume_text.trim().len() < 20 {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "resume 内容不足以计算匹配",
        );
    }
    if let Err(r) = consume_daily(&state, &principal, Resource::JobMatch).await {
        return *r;
    }
    match library_match_payload(&state, body.resume_text.trim(), &window).await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, "server_error", e),
    }
}

/// `POST /v1/jobs/match` 单岗对标（106 契约）。
///
/// 与 `/v1/jobs/jd-match` 同能力，但两端 App 都打在 `/v1/jobs/match` 且拿这一发
/// 响应直接渲染、不轮询 pending 写回（iOS `JdMatchView.applyMatch` 读
/// `matches[0].scores`；鸿蒙 `JdMatchPage` 把 `scores.overall` 直接按 0-100 取整）。
/// 因此本路径同步等本机模型，45 秒上限护住端上超时；超时/失败回落词面重合度
/// （provisional）并转后台精修。扣 JobMatch 日配额；结果落库 doc_type='jd_match'。
async fn single_job_match(state: &AppState, headers: &HeaderMap, body: &MatchBody) -> Response {
    let principal = match auth(state, headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    // 与库内检索路径同门控：job_match consent + seeking 会话（过渡期默认兼容）。
    if let Err(r) = require_consent(state, &principal, "job_match").await {
        return *r;
    }
    let window = match crate::seeking_window::require_window(state, &principal.user_id).await {
        Ok(window) => window,
        Err(r) => return *r,
    };
    if !window.allows_company_name(body.job_company.trim()) {
        return fail(
            StatusCode::FORBIDDEN,
            "not_in_event",
            "这场招聘会只匹配已登记企业的岗位",
        );
    }
    let jd_text = body.job_description.trim();
    if jd_text.len() < 20 {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "jd 内容不足以计算匹配",
        );
    }
    let resume_id = match body.resume_id.trim().parse::<i64>() {
        Ok(id) => id,
        Err(_) => {
            return fail(StatusCode::BAD_REQUEST, "bad_request", "resume_id required");
        }
    };
    let Some(resume) = documents::Entity::find_by_id(resume_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return fail(StatusCode::NOT_FOUND, "not_found", "简历不存在");
    };
    if resume.doc_type != "resume" {
        return fail(StatusCode::NOT_FOUND, "not_found", "简历不存在");
    }
    let meta = resume
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if meta.get("user_id").and_then(|v| v.as_str()) != Some(principal.user_id.as_str()) {
        return fail(StatusCode::FORBIDDEN, "forbidden", "无权访问该简历");
    }
    let Some(resume_text) = meta.get("markdown").and_then(|v| v.as_str()) else {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "简历无正文内容",
        );
    };
    if resume_text.trim().len() < 20 {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "简历内容不足以计算匹配",
        );
    }
    if let Err(r) = consume_daily(state, &principal, Resource::JobMatch).await {
        return *r;
    }
    let provisional = provisional_match_scores(jd_text, resume_text);
    // 同步等本机模型（两端 App 拿这一发渲染，不轮询）；45 秒上限护住端上超时。
    let refined = tokio::time::timeout(
        std::time::Duration::from_secs(45),
        common::looma::call_llm_unredacted(
            &state.settings,
            &match_scores_prompt(jd_text, resume_text),
            0.2,
        ),
    )
    .await
    .ok()
    .flatten()
    .and_then(|raw| json_block(&raw))
    .map(|model| match_scores_result(model, &provisional));
    let (result, status, is_provisional) = match refined {
        Some(r) => (r, "processed", false),
        None => (provisional, "pending", true),
    };
    let title: String = if !body.job_title.trim().is_empty() {
        body.job_title.trim().chars().take(60).collect()
    } else {
        jd_text
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().chars().take(60).collect())
            .unwrap_or_else(|| "JD 匹配记录".into())
    };
    let stored_jd: String = jd_text.chars().take(8000).collect();
    let rec_meta = json!({
        "user_id": principal.user_id,
        "resume_id": resume.id.to_string(),
        "jd_text": stored_jd.clone(),
        "result": result.clone(),
        "provisional": is_provisional,
        "job_title": body.job_title.trim(),
        "job_company": body.job_company.trim(),
        "job_location": body.job_location.trim(),
        "job_salary_range": body.job_salary_range.trim(),
    });
    let inserted = documents::ActiveModel {
        id: sea_orm::ActiveValue::NotSet,
        title: Set(title),
        file_path: Set(format!(
            "jd-match/{}/{}",
            principal.user_id,
            uuid::Uuid::new_v4().simple()
        )),
        doc_type: Set("jd_match".into()),
        file_size: Set(Some(jd_text.len() as i32)),
        metadata: Set(Some(rec_meta.to_string())),
        status: Set(Some(status.into())),
        chunk_count: Set(None),
        created_at: Set(now_tz()),
        processed_at: Set(if is_provisional { None } else { Some(now_tz()) }),
    }
    .insert(&state.db)
    .await;
    match inserted {
        Ok(row) => {
            if is_provisional {
                let state_bg = state.clone();
                let match_id = row.id;
                let jd_bg = stored_jd.clone();
                let resume_bg = resume_text.to_string();
                tokio::spawn(async move {
                    refine_match_scores(&state_bg, match_id, &jd_bg, &resume_bg).await;
                });
            }
            Json(json!({
                "match_id": row.id.to_string(),
                "resume_id": resume.id.to_string(),
                "status": status,
                "matches": [
                    {
                        "scores": {
                            "overall": result["overall"].clone(),
                            "summary": result["summary"].clone(),
                            "fit_bullets": result["fit_bullets"].clone(),
                            "gap_analysis": result["gap_analysis"].clone(),
                            "improvement_plan": result["improvement_plan"].clone(),
                        },
                        "score": result["score"].clone(),
                        "reason": result["summary"].clone(),
                        "fit_bullets": result["fit_bullets"].clone(),
                        "gap_analysis": result["gap_analysis"].clone(),
                        "improvement_plan": result["improvement_plan"].clone(),
                    }
                ],
            }))
            .into_response()
        }
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("匹配结果入库失败: {e}"),
        ),
    }
}

/// 单岗对标的模型提示词：直接产出两端 App 读的 scores 契约。
/// `overall` 为 0-100 整数（鸿蒙 `JdMatchPage` 直接 `Math.round(overall)`）；
/// `gap_analysis` 元素为 `{skill, gap, suggestion}`（两端都按对象读）。
fn match_scores_prompt(jd: &str, resume: &str) -> String {
    format!(
        "你是招聘匹配引擎。评估求职者简历与目标职位 JD 的适配度。\n\
         严格要求：\n\
         1. 只输出一个 JSON 对象，不要任何解释文字，不要 markdown 代码块标记\n\
         2. 必须使用下列英文键名，不得改名，不得翻译成中文\n\
         3. overall 为 0 到 100 的整数；fit_bullets 是简历与 JD 的匹配亮点，每条一句话；\n\
         gap_analysis 是差距清单，每项含 skill（差距维度）、gap（差距描述）、\n\
         suggestion（补齐建议），各为一句中文；improvement_plan 是给求职者的行动建议，\n\
         多条建议用换行分隔；summary 是一句话总评\n\n\
         输出结构：\n\
         {{\"overall\":0,\"summary\":\"\",\"fit_bullets\":[\"\"],\"gap_analysis\":[{{\"skill\":\"\",\"gap\":\"\",\"suggestion\":\"\"}}],\"improvement_plan\":\"\"}}\n\n\
         目标职位 JD：\n{jd}\n\n求职者简历：\n{resume}",
        jd = jd.chars().take(4000).collect::<String>(),
        resume = resume.chars().take(4000).collect::<String>(),
    )
}

/// 不等模型的词面重合度结果，键名对齐两端 App 的 scores 契约（overall 0-100），
/// 并附旧键（score/reasons/gaps/suggestions）兼容 jd_match_get 的既有读者。
fn provisional_match_scores(jd: &str, resume: &str) -> Value {
    let base = provisional_match(jd, resume);
    let score01 = base["score"].as_f64().unwrap_or(0.0);
    json!({
        "overall": (score01 * 100.0).round(),
        "summary": "",
        "fit_bullets": base["reasons"].clone(),
        "gap_analysis": [],
        "improvement_plan": "",
        "score": score01,
        "reasons": base["reasons"].clone(),
        "gaps": base["gaps"].clone(),
        "suggestions": base["suggestions"].clone(),
    })
}

/// 把模型输出归一到两端 App 的 scores 契约；字段缺失时回落 provisional。
fn match_scores_result(model: Value, provisional: &Value) -> Value {
    let fallback = |key: &str| provisional.get(key).cloned().unwrap_or(Value::Null);
    let overall = model
        .get("overall")
        .and_then(|v| v.as_f64())
        .map(|v| v.clamp(0.0, 100.0))
        .unwrap_or_else(|| fallback("overall").as_f64().unwrap_or(0.0));
    let bullets = match model.get("fit_bullets").and_then(|v| v.as_array()) {
        Some(list) if !list.is_empty() => list.clone(),
        _ => fallback("fit_bullets")
            .as_array()
            .cloned()
            .unwrap_or_default(),
    };
    let gaps = match model.get("gap_analysis").and_then(|v| v.as_array()) {
        Some(list) if !list.is_empty() => list.clone(),
        _ => fallback("gap_analysis")
            .as_array()
            .cloned()
            .unwrap_or_default(),
    };
    let plan = match model.get("improvement_plan").and_then(|v| v.as_str()) {
        Some(text) if !text.trim().is_empty() => text.trim().to_string(),
        _ => fallback("improvement_plan")
            .as_str()
            .unwrap_or("")
            .to_string(),
    };
    let summary = match model.get("summary").and_then(|v| v.as_str()) {
        Some(text) if !text.trim().is_empty() => text.trim().to_string(),
        _ => fallback("summary").as_str().unwrap_or("").to_string(),
    };
    let suggestions: Vec<String> = plan
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect();
    json!({
        "overall": overall,
        "summary": summary,
        "fit_bullets": bullets.clone(),
        "gap_analysis": gaps.clone(),
        "improvement_plan": plan,
        "score": overall.round() / 100.0,
        "reasons": bullets,
        "gaps": gaps,
        "suggestions": suggestions,
    })
}

/// 后台精修（同步等模型超时/失败时的兜底）：把 scores 契约结果写回匹配记录。
async fn refine_match_scores(state: &AppState, match_id: i64, jd: &str, resume: &str) {
    let refined =
        common::looma::call_llm_unredacted(&state.settings, &match_scores_prompt(jd, resume), 0.2)
            .await
            .and_then(|raw| json_block(&raw));
    let Some(row) = documents::Entity::find_by_id(match_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let mut meta = row
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if !meta.is_object() {
        meta = json!({});
    }
    let provisional = meta.get("result").cloned().unwrap_or_else(|| json!({}));
    let (result, status) = match refined {
        Some(model) => (match_scores_result(model, &provisional), "processed"),
        None => (provisional, "partial"),
    };
    meta["result"] = result;
    meta["provisional"] = json!(status != "processed");
    let mut active: documents::ActiveModel = row.into();
    active.metadata = Set(Some(meta.to_string()));
    active.status = Set(Some(status.into()));
    if status == "processed" {
        active.processed_at = Set(Some(now_tz()));
    }
    if let Err(err) = active.update(&state.db).await {
        tracing::warn!("match 写回失败 id={match_id}: {err}");
    }
}

/// `POST /v1/jobs/jd-match` 请求体：粘贴的 JD 原文 + 用户选定的简历 id。
#[derive(Deserialize)]
struct JdMatchBody {
    #[serde(default)]
    jd_text: String,
    #[serde(default)]
    resume_id: String,
    /// resume_identity.v1：external_id（=metadata.content_fp）可替代 resume_id。
    #[serde(default)]
    resume_external_id: String,
}

/// resume_identity.v1：按 external_id（zervi-rust 即 metadata.content_fp）+ 归属解析简历行。
/// 未命中（含归属不符）返回 None，调用方按 404 处理。
async fn find_resume_id_by_external(
    state: &AppState,
    user_id: &str,
    external_id: &str,
) -> Option<i64> {
    documents::Entity::find()
        .filter(documents::Column::DocType.eq("resume"))
        .filter(sea_orm::sea_query::Expr::cust_with_values(
            "metadata::json->>'content_fp' = $1 AND metadata::json->>'user_id' = $2",
            [external_id.to_string(), user_id.to_string()],
        ))
        .order_by_desc(documents::Column::CreatedAt)
        .one(&state.db)
        .await
        .ok()
        .flatten()
        .map(|r| r.id)
}

/// `POST /v1/jobs/jd-match` — 粘贴 JD ↔ 指定简历 的适配度分析（求职侧新匹配机制）。
///
/// 与 `/v1/jobs/match`（简历 → 库内职位检索）方向相反：JD 由用户任意粘贴，
/// 不要求库内存在。简历按 resume_id 从 documents 取并校验 metadata.user_id 归属；
/// 简历未脱敏 → 模型只打本机 Ollama（call_llm_unredacted，与 library_match 同策略）；
/// 扣 JobMatch 日配额；结果落库 doc_type='jd_match' 形成可回看的匹配历史。
async fn jd_match(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<JdMatchBody>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let jd_text = body.jd_text.trim();
    if jd_text.len() < 20 {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "jd 内容不足以计算匹配",
        );
    }
    if let Err(r) = require_consent(&state, &principal, "job_match").await {
        return *r;
    }
    // 会话检查在取简历之前。静默期不查 documents 里的简历正文。
    if let Err(r) = crate::seeking_window::require_window(&state, &principal.user_id).await {
        return *r;
    }
    // resume_identity.v1：resume_id > resume_external_id；未命中/归属不符同 404（不区分，防探测）。
    let resume_id = if !body.resume_id.trim().is_empty() {
        match body.resume_id.trim().parse::<i64>() {
            Ok(id) => id,
            Err(_) => {
                return fail(StatusCode::BAD_REQUEST, "bad_request", "resume_id required");
            }
        }
    } else if !body.resume_external_id.trim().is_empty() {
        match find_resume_id_by_external(&state, &principal.user_id, body.resume_external_id.trim())
            .await
        {
            Some(id) => id,
            None => {
                return fail(StatusCode::NOT_FOUND, "not_found", "简历不存在");
            }
        }
    } else {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "resume_id required");
    };
    let Some(resume) = documents::Entity::find_by_id(resume_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return fail(StatusCode::NOT_FOUND, "not_found", "简历不存在");
    };
    if resume.doc_type != "resume" {
        return fail(StatusCode::NOT_FOUND, "not_found", "简历不存在");
    }
    let meta = resume
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if meta.get("user_id").and_then(|v| v.as_str()) != Some(principal.user_id.as_str()) {
        return fail(StatusCode::FORBIDDEN, "forbidden", "无权访问该简历");
    }
    let Some(resume_text) = meta.get("markdown").and_then(|v| v.as_str()) else {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "简历无正文内容",
        );
    };
    if resume_text.trim().len() < 20 {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "简历内容不足以计算匹配",
        );
    }
    if let Err(r) = consume_daily(&state, &principal, Resource::JobMatch).await {
        return *r;
    }
    // 先按原文重合度返回，页面不用等 7B。完整评语由本机 Ollama 写回同一行。
    let result = provisional_match(jd_text, resume_text);
    let title: String = jd_text
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().chars().take(60).collect())
        .unwrap_or_else(|| "JD 匹配记录".into());
    let stored_jd: String = jd_text.chars().take(8000).collect();
    let rec_meta = json!({
        "user_id": principal.user_id,
        "resume_id": resume.id.to_string(),
        "jd_text": stored_jd.clone(),
        "result": result,
        "provisional": true,
    });
    let inserted = documents::ActiveModel {
        id: sea_orm::ActiveValue::NotSet,
        title: Set(title),
        file_path: Set(format!(
            "jd-match/{}/{}",
            principal.user_id,
            uuid::Uuid::new_v4().simple()
        )),
        doc_type: Set("jd_match".into()),
        file_size: Set(Some(jd_text.len() as i32)),
        metadata: Set(Some(rec_meta.to_string())),
        status: Set(Some("pending".into())),
        chunk_count: Set(None),
        created_at: Set(now_tz()),
        processed_at: Set(None),
    }
    .insert(&state.db)
    .await;
    match inserted {
        Ok(row) => {
            let state_bg = state.clone();
            let match_id = row.id;
            let jd_bg = stored_jd.clone();
            let resume_bg = resume_text.to_string();
            tokio::spawn(async move {
                refine_jd_match(&state_bg, match_id, &jd_bg, &resume_bg).await;
            });
            Json(json!({
                "match_id": row.id.to_string(),
                "resume_id": resume.id.to_string(),
                "status": "pending",
                "result": result,
            }))
            .into_response()
        }
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("匹配结果入库失败: {e}"),
        ),
    }
}

/// `POST /v1/jobs/jd-deep-match` 请求体。
///
/// `company_name` 来自 App 解析步骤回显、用户确认过的公司名（省一次 LLM 抽取）；
/// `resident_city`/`resident_district` 来自 App 端常驻定位（逆地理编码），手动兜底时为用户输入。
#[derive(Deserialize)]
struct JdDeepMatchBody {
    #[serde(default)]
    match_id: String,
    #[serde(default)]
    company_name: String,
    #[serde(default)]
    resident_city: String,
    #[serde(default)]
    resident_district: String,
}

/// looma host `/v1/credit/check-company` 的 QCC 企业数据（只取深度匹配需要的紧凑子集）。
fn compact_qcc_payload(qcc: &Value) -> Value {
    let company = qcc
        .pointer("/extended/company")
        .cloned()
        .unwrap_or(json!({}));
    let risk_count = qcc
        .pointer("/extended/risk/count")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    json!({
        "source": qcc.get("source").cloned().unwrap_or(json!("unknown")),
        "company": {
            "name": company.get("name").cloned().unwrap_or(json!("")),
            "address": company.get("address").cloned().unwrap_or(json!("")),
            "registered_capital": company.get("registered_capital").cloned().unwrap_or(json!("")),
            "established_date": company.get("established_date").cloned().unwrap_or(json!("")),
            "status": company.get("status").cloned().unwrap_or(json!("")),
        },
        "risk_count": risk_count,
    })
}

/// 经 looma host `/v1/credit/check-company` 调 QCC（企查查）MCP 数据源。
///
/// 用户 token 原样转发（同一 JWT 在 looma 侧解析为同一用户，consent 沿用 credit_query）。
/// looma 内部自带 LLM 兜底与缓存：QCC 不可用时 `source=llm`，数据变薄但链路不断。
async fn qcc_check_company(
    looma_base: &str,
    auth_header: Option<&str>,
    company_name: &str,
) -> Result<Value, Box<Response>> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .map_err(|e| {
            Box::new(fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("构建 HTTP 客户端失败: {e}"),
            ))
        })?;
    let mut req = client
        .post(format!(
            "{}/v1/credit/check-company",
            looma_base.trim_end_matches('/')
        ))
        .json(&serde_json::json!({ "company_name": company_name }));
    if let Some(auth) = auth_header {
        req = req.header("authorization", auth);
    }
    let resp = req.send().await.map_err(|e| {
        Box::new(fail(
            StatusCode::BAD_GATEWAY,
            "credit_service_unavailable",
            format!("企业征信服务暂不可用: {e}"),
        ))
    })?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| {
        Box::new(fail(
            StatusCode::BAD_GATEWAY,
            "credit_service_unavailable",
            format!("企业征信服务响应异常: {e}"),
        ))
    })?;
    if !status.is_success() {
        // 透传 looma 侧的语义化错误（consent_required / quota 等）
        let code = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("credit_failed");
        let msg = body
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("企业征信查询失败");
        let st = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        return Err(Box::new(fail(
            st,
            "credit_service_error",
            format!("{msg} (code={code})"),
        )));
    }
    Ok(body)
}

/// `POST /v1/jobs/jd-deep-match` — 「钱多事少离家近」深度匹配（QCC 二次匹配）。
///
/// 链路：PG 取 jd_match 初次匹配记录（归属校验）→ 用户确认过的公司名（缺失时 X1 兜底抽取）
/// → 经 looma check-company 调 QCC MCP 取企业工商/风险数据
/// → X1 综合 JD 薪资 + QCC 企业数据 + 用户常驻城市三维打分
/// （money=钱多 / ease=事少=公司稳定度推断 / distance=离家近，0-1，未知为 -1）
/// → 结果追加写回 metadata.deep_match。扣 JobMatch 日配额。
async fn jd_deep_match(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<JdDeepMatchBody>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if let Err(r) = require_consent(&state, &principal, "job_match").await {
        return *r;
    }
    if let Err(r) = crate::seeking_window::require_window(&state, &principal.user_id).await {
        return *r;
    }
    let Ok(match_id) = body.match_id.trim().parse::<i64>() else {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "match_id required");
    };
    let Some(doc) = documents::Entity::find_by_id(match_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return fail(StatusCode::NOT_FOUND, "not_found", "匹配记录不存在");
    };
    if doc.doc_type != "jd_match" {
        return fail(StatusCode::NOT_FOUND, "not_found", "匹配记录不存在");
    }
    let mut meta = doc
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if !meta.is_object() {
        meta = json!({});
    }
    if meta.get("user_id").and_then(|v| v.as_str()) != Some(principal.user_id.as_str()) {
        return fail(StatusCode::FORBIDDEN, "forbidden", "无权访问该匹配记录");
    }
    let Some(jd_text) = meta
        .get("jd_text")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
    else {
        return fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable",
            "匹配记录缺少 JD 原文",
        );
    };
    if let Err(r) = consume_daily(&state, &principal, Resource::JobMatch).await {
        return *r;
    }

    // ── 公司名：App 解析步骤用户确认的优先，缺失时 X1 从 JD 兜底抽取 ──
    let mut company_name = body.company_name.trim().to_string();
    if company_name.is_empty() {
        let prompt = format!(
            "从下面的职位 JD 中提取招聘公司名称。只输出一个 JSON 对象：{{\"company\":\"\"}}，\
             找不到则 company 为空字符串，不要任何解释。\n\nJD：\n{}",
            jd_text.chars().take(2000).collect::<String>()
        );
        if let Some(raw) = common::looma::call_llm(&state.settings, &prompt, 0.1).await {
            company_name = json_block(&raw)
                .and_then(|v| {
                    v.get("company")
                        .and_then(|c| c.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }

    // ── QCC 企业数据（公司名识别失败时该步跳过，ease/distance 置 -1 未知）──
    let mut qcc_compact: Option<Value> = None;
    if !company_name.is_empty() {
        let looma_base =
            std::env::var("LOOMA_HOST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:5200".into());
        let auth_header = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        match qcc_check_company(&looma_base, auth_header.as_deref(), &company_name).await {
            Ok(qcc) => qcc_compact = Some(compact_qcc_payload(&qcc)),
            Err(r) => return *r, // consent_required 等语义化错误直接透传给用户处理
        }
    }

    // ── X1 三维打分：钱多（JD 薪资）/ 事少（QCC 公司稳定度推断）/ 离家近（常驻地 vs QCC 注册地址）──
    let initial = meta.get("result").cloned().unwrap_or(json!({}));
    let prompt = format!(
        "你是求职深度评估引擎。基于目标职位 JD、企业工商数据（企查查 QCC）与求职者初次匹配结果，\
         按「钱多事少离家近」三个维度评估这份工作对该求职者的综合价值。\n\
         严格要求：\n\
         1. 只输出一个 JSON 对象，不要任何解释文字，不要 markdown 代码块标记\n\
         2. 必须使用英文键名：money（钱多，JD 薪资竞争力与公司实力）、ease（事少，基于公司规模/成立年限/\
         风险数的稳定度与强度推断，QCC 无加班数据时须在 analysis 里注明这是推断）、\
         distance（离家近，求职者常驻城市/区 vs 公司注册地址）、overall（综合，0-1）\n\
         3. 四个分数均为 0 到 1 的小数保留两位；对应维度信息缺失时该分数为 -1（未知）\n\
         4. analysis 为 2-3 句中文综合结论；suggestions 为 0-3 条中文行动建议，每条一句话\n\n\
         输出结构：\n\
         {{\"money\":0.0,\"ease\":0.0,\"distance\":0.0,\"overall\":0.0,\"analysis\":\"\",\"suggestions\":[\"\"]}}\n\n\
         目标职位 JD：\n{jd}\n\n\
         企业工商数据（QCC，可能缺失）：\n{qcc}\n\n\
         求职者常驻城市：{city}\n常驻区域：{district}\n\n\
         初次简历匹配结果（score 0-1）：\n{initial}",
        jd = jd_text.chars().take(3000).collect::<String>(),
        qcc = qcc_compact
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "（无企业数据）".into()),
        city = if body.resident_city.trim().is_empty() {
            "（未知）".to_string()
        } else {
            body.resident_city.trim().to_string()
        },
        district = if body.resident_district.trim().is_empty() {
            "（未知）".to_string()
        } else {
            body.resident_district.trim().to_string()
        },
        initial = initial,
    );
    let Some(raw) = common::looma::call_llm(&state.settings, &prompt, 0.2).await else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "parse_failed",
            "AI 服务暂不可用（本地模型未就绪或上游失败）",
        );
    };
    let Some(deep) = json_block(&raw) else {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "parse_failed",
            "AI 返回了内容但未能解析为有效 JSON",
        );
    };

    // ── 追加写回 metadata.deep_match（可回看），并更新行 ──
    let deep_record = json!({
        "company_name": company_name,
        "resident_city": body.resident_city.trim(),
        "resident_district": body.resident_district.trim(),
        "qcc": qcc_compact.clone().unwrap_or(json!(null)),
        "result": deep.clone(),
    });
    meta["deep_match"] = deep_record.clone();
    let mut active: documents::ActiveModel = doc.into();
    active.metadata = Set(Some(meta.to_string()));
    if let Err(e) = active.update(&state.db).await {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("深度匹配结果写回失败: {e}"),
        );
    }

    Json(json!({
        "match_id": match_id.to_string(),
        "company_name": company_name,
        "deep_match": deep_record,
    }))
    .into_response()
}

async fn library_match_payload(
    state: &AppState,
    resume_text: &str,
    window: &crate::seeking_window::Window,
) -> Result<Value, String> {
    let jobs = crate::seeking_window::jobs_in_window(window, load_jobs(state).await?);
    let total_evaluated = jobs.iter().filter_map(crate::library_match::job_id).count();
    if total_evaluated == 0 {
        let message = if window.companies.is_some() {
            "这场招聘会没有可匹配的岗位。"
        } else {
            ""
        };
        return Ok(json!({
            "matches": [],
            "total_evaluated": 0,
            "match_status": "empty_library",
            "window": window.kind,
            "event_id": window.event_id,
            "message": message,
        }));
    }
    let ranked = crate::library_match::rank_library_jobs(resume_text, &jobs);
    if ranked.is_empty() {
        return Ok(json!({
            "matches": [],
            "total_evaluated": total_evaluated,
            "match_status": "no_fit",
        }));
    }
    let prompt_ids: Vec<String> = ranked
        .iter()
        .filter_map(|m| {
            m.get("job_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .collect();
    let matches = if let Some(raw) = common::looma::call_llm_unredacted(
        &state.settings,
        &crate::library_match::catalog_prompt(resume_text, &ranked, &jobs),
        0.2,
    )
    .await
    {
        let parsed = json_block(&raw).unwrap_or_else(|| json!({}));
        let llm_matches = parsed
            .get("matches")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        crate::library_match::pin_to_catalog(&prompt_ids, &llm_matches, &ranked)
    } else {
        ranked
    };
    Ok(json!({
        "matches": matches,
        "total_evaluated": total_evaluated,
        "match_status": "ok",
    }))
}

#[derive(Deserialize, Default)]
struct SeedBody {
    #[serde(default)]
    jobs: Vec<Value>,
}

async fn seed_demo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SeedBody>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let jobs = if body.jobs.is_empty() {
        vec![json!({"id": "demo-1", "title": "演示职位", "company": "Demo"})]
    } else {
        body.jobs
    };
    let mut created = Vec::new();
    let mut skipped = Vec::new();
    for job in jobs {
        let job_id = job
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("demo")
            .to_string();
        if job_exists_doc(&state, &job_id).await.unwrap_or(false) {
            skipped.push(job_id);
            continue;
        }
        let title = job
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("未命名职位");
        let mut meta = json!({ "user_id": principal.user_id, "job_id": job_id, "parsed": job });
        meta["parsed"]["id"] = json!(job_id);
        let model = documents::ActiveModel {
            id: sea_orm::ActiveValue::NotSet,
            title: Set(title.into()),
            file_path: Set(format!(
                "job/{}/{}",
                principal.user_id,
                uuid::Uuid::new_v4()
            )),
            doc_type: Set("job".into()),
            file_size: Set(Some(0)),
            metadata: Set(Some(meta.to_string())),
            status: Set(Some("processed".into())),
            chunk_count: Set(None),
            created_at: Set(now_tz()),
            processed_at: Set(None),
        };
        if model.insert(&state.db).await.is_ok() {
            created.push(job_id);
        }
    }
    Json(json!({ "created": created, "skipped": skipped })).into_response()
}

#[derive(Deserialize, Default)]
struct PostBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    company: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    requirements: String,
    #[serde(default)]
    status: String,
}

async fn create_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PostBody>,
) -> Response {
    let principal = match supporter(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    if body.title.trim().is_empty() {
        return fail(StatusCode::BAD_REQUEST, "bad_request", "title required");
    }
    let limit = post_limit(&principal.tier);
    let count = job_posts::Entity::find()
        .filter(job_posts::Column::UserId.eq(principal.user_id.clone()))
        .all(&state.db)
        .await
        .map(|r| r.len())
        .unwrap_or(0);
    if count >= limit {
        return fail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "职位发布数量已达当前档位上限",
        );
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = Some(now_tz());
    let model = job_posts::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(principal.user_id.clone()),
        title: Set(body.title.clone()),
        company: Set(Some(body.company.clone())),
        description: Set(Some(body.description.clone())),
        requirements: Set(Some(body.requirements.clone())),
        status: Set(Some(if body.status.is_empty() {
            "active".into()
        } else {
            body.status
        })),
        created_at: Set(now),
        updated_at: Set(now),
    };
    match model.insert(&state.db).await {
        Ok(row) => (StatusCode::CREATED, Json(post_json(&row))).into_response(),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "create_failed",
            e.to_string(),
        ),
    }
}

async fn list_posts(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match supporter(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let rows = job_posts::Entity::find()
        .filter(job_posts::Column::UserId.eq(principal.user_id.clone()))
        .order_by_desc(job_posts::Column::CreatedAt)
        .all(&state.db)
        .await
        .unwrap_or_default();
    let count = rows.len();
    let posts: Vec<Value> = rows.iter().map(post_json).collect();
    Json(json!({
        "job_posts": posts,
        "limit": post_limit(&principal.tier),
        "count": count,
    }))
    .into_response()
}

async fn update_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(post_id): Path<String>,
    Json(body): Json<PostBody>,
) -> Response {
    let principal = match supporter(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(row) = owned_post(&state, &post_id, &principal.user_id).await else {
        return fail(StatusCode::NOT_FOUND, "not_found", "职位不存在");
    };
    let mut active: job_posts::ActiveModel = row.into();
    if !body.title.trim().is_empty() {
        active.title = Set(body.title);
    }
    if !body.company.is_empty() {
        active.company = Set(Some(body.company));
    }
    if !body.description.is_empty() {
        active.description = Set(Some(body.description));
    }
    if !body.requirements.is_empty() {
        active.requirements = Set(Some(body.requirements));
    }
    active.updated_at = Set(Some(now_tz()));
    match active.update(&state.db).await {
        Ok(row) => Json(post_json(&row)).into_response(),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_failed",
            e.to_string(),
        ),
    }
}

async fn delete_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(post_id): Path<String>,
) -> Response {
    let principal = match supporter(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let res = job_posts::Entity::delete_many()
        .filter(job_posts::Column::Id.eq(post_id))
        .filter(job_posts::Column::UserId.eq(principal.user_id))
        .exec(&state.db)
        .await;
    match res {
        Ok(r) if r.rows_affected > 0 => Json(json!({ "ok": true })).into_response(),
        Ok(_) => fail(StatusCode::NOT_FOUND, "not_found", "职位不存在"),
        Err(e) => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delete_failed",
            e.to_string(),
        ),
    }
}

async fn post_matches(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(post_id): Path<String>,
) -> Response {
    let principal = match supporter(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(post) = owned_post(&state, &post_id, &principal.user_id).await else {
        return fail(StatusCode::NOT_FOUND, "not_found", "职位不存在");
    };
    use common::entities::{candidates, enterprise_users};
    let Some(eu) = enterprise_users::Entity::find()
        .filter(enterprise_users::Column::UserId.eq(principal.user_id.clone()))
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return fail(StatusCode::NOT_FOUND, "not_found", "请先创建或加入企业");
    };
    let rows = candidates::Entity::find()
        .filter(candidates::Column::EnterpriseId.eq(eu.enterprise_id))
        .all(&state.db)
        .await
        .unwrap_or_default();
    let mut matches: Vec<Value> = rows
        .into_iter()
        .map(|c| {
            let score = keyword_score(&post, c.profile_data.as_deref().unwrap_or(""));
            json!({ "candidate": { "id": c.id, "name": c.name }, "match_score": score })
        })
        .collect();
    matches.sort_by(|a, b| {
        let sa = a["match_score"].as_f64().unwrap_or(0.0);
        let sb = b["match_score"].as_f64().unwrap_or(0.0);
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });
    let total = matches.len();
    Json(json!({ "job_post": post_json(&post), "matches": matches, "total": total }))
        .into_response()
}

fn keyword_score(post: &job_posts::Model, profile: &str) -> f64 {
    let blob = format!(
        "{} {}",
        post.requirements.clone().unwrap_or_default(),
        post.description.clone().unwrap_or_default()
    )
    .to_lowercase();
    let keywords: Vec<&str> = blob.split_whitespace().filter(|k| k.len() > 2).collect();
    if keywords.is_empty() {
        return 0.5;
    }
    let profile = profile.to_lowercase();
    let hits = keywords.iter().filter(|k| profile.contains(*k)).count();
    ((hits as f64) / (keywords.len() as f64)).min(1.0)
}

fn post_limit(tier: &str) -> usize {
    match tier {
        "pro" => 20,
        "enterprise" => usize::MAX,
        _ => 3,
    }
}

fn post_json(row: &job_posts::Model) -> Value {
    json!({
        "id": row.id,
        "user_id": row.user_id,
        "title": row.title,
        "company": row.company,
        "description": row.description,
        "requirements": row.requirements,
        "status": row.status,
    })
}

async fn supporter(state: &AppState, headers: &HeaderMap) -> Result<Principal, Box<Response>> {
    let principal = auth(state, headers, AuthMode::Required).await?;
    require_tier(&principal, "supporter")?;
    Ok(principal)
}

async fn owned_post(state: &AppState, id: &str, user_id: &str) -> Option<job_posts::Model> {
    job_posts::Entity::find_by_id(id.to_string())
        .filter(job_posts::Column::UserId.eq(user_id))
        .one(&state.db)
        .await
        .ok()
        .flatten()
}

async fn load_jobs(state: &AppState) -> Result<Vec<Value>, String> {
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("job"))
        .filter(documents::Column::Status.eq("processed"))
        .order_by_desc(documents::Column::CreatedAt)
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let meta: Value = serde_json::from_str(r.metadata.as_deref()?).ok()?;
            let mut job = meta.get("parsed").cloned().unwrap_or(meta);
            if job.get("id").is_none() {
                job["id"] = json!(r.id);
            }
            if job.get("title").is_none() {
                job["title"] = json!(r.title);
            }
            // requirements 归一化为字符串数组（客户端 ForEach/forEach 契约）：
            // nanyue 种子数据是"学历 经验 地址"空格分隔字符串，按空白切分；
            // 缺失/null 归为空数组，数组原样保留。
            match job.get("requirements").cloned() {
                Some(Value::Array(_)) => {}
                Some(Value::String(s)) => {
                    let items: Vec<Value> = s.split_whitespace().map(|seg| json!(seg)).collect();
                    job["requirements"] = Value::Array(items);
                }
                _ => {
                    job["requirements"] = json!([]);
                }
            }
            Some(job)
        })
        .collect())
}

async fn job_exists_doc(state: &AppState, job_id: &str) -> Result<bool, String> {
    let rows = documents::Entity::find()
        .filter(documents::Column::DocType.eq("job"))
        .all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.into_iter().any(|r| {
        r.metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<Value>(m).ok())
            .map(|meta| {
                meta.get("job_id").and_then(|v| v.as_str()) == Some(job_id)
                    || meta.pointer("/parsed/id").and_then(|v| v.as_str()) == Some(job_id)
            })
            .unwrap_or(false)
    }))
}

async fn jd_match_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(match_id): Path<i64>,
) -> Response {
    let principal = match auth(&state, &headers, AuthMode::Required).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(doc) = documents::Entity::find_by_id(match_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return fail(StatusCode::NOT_FOUND, "not_found", "匹配记录不存在");
    };
    if doc.doc_type != "jd_match" {
        return fail(StatusCode::NOT_FOUND, "not_found", "匹配记录不存在");
    }
    let meta = doc
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if meta.get("user_id").and_then(|v| v.as_str()) != Some(principal.user_id.as_str()) {
        return fail(StatusCode::FORBIDDEN, "forbidden", "无权访问该匹配记录");
    }
    let status = if meta.get("provisional").and_then(|v| v.as_bool()) == Some(true) {
        "pending"
    } else if doc.status.as_deref() == Some("partial") {
        "partial"
    } else {
        "processed"
    };
    Json(json!({
        "match_id": doc.id.to_string(),
        "resume_id": meta.get("resume_id").cloned().unwrap_or(json!("")),
        "status": status,
        "result": meta.get("result").cloned().unwrap_or(json!(null)),
    }))
    .into_response()
}

async fn refine_jd_match(state: &AppState, match_id: i64, jd: &str, resume: &str) {
    let prompt = format!(
        "你是招聘匹配引擎。评估求职者简历与目标职位 JD 的适配度。\n\
         严格要求：\n\
         1. 只输出一个 JSON 对象，不要任何解释文字，不要 markdown 代码块标记\n\
         2. 必须使用下列英文键名，不得改名，不得翻译成中文\n\
         3. score 为 0 到 1 的小数，保留两位；reasons 是简历与 JD 的匹配亮点；\
         gaps 是明显差距；suggestions 是给求职者的具体行动建议，每条一句话\n\n\
         输出结构：\n\
         {{\"score\":0.0,\"reasons\":[\"\"],\"gaps\":[\"\"],\"suggestions\":[\"\"]}}\n\n\
         目标职位 JD：\n{jd}\n\n求职者简历：\n{resume}",
        jd = jd.chars().take(4000).collect::<String>(),
        resume = resume.chars().take(4000).collect::<String>(),
    );
    let refined = common::looma::call_llm_unredacted(&state.settings, &prompt, 0.2)
        .await
        .and_then(|raw| json_block(&raw));
    let Some(row) = documents::Entity::find_by_id(match_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let mut meta = row
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    if !meta.is_object() {
        meta = json!({});
    }
    let status = if refined.is_some() {
        "processed"
    } else {
        "partial"
    };
    if let Some(result) = refined {
        meta["result"] = result;
        meta["provisional"] = json!(false);
    }
    let mut active: documents::ActiveModel = row.into();
    active.metadata = Set(Some(meta.to_string()));
    active.status = Set(Some(status.into()));
    if status == "processed" {
        active.processed_at = Set(Some(now_tz()));
    }
    if let Err(err) = active.update(&state.db).await {
        tracing::warn!("jd-match 写回失败 id={match_id}: {err}");
    }
}

/// 不调用模型。用简历和 JD 的共有词估计重合度，让页面先有一个数。
fn provisional_match(jd: &str, resume: &str) -> Value {
    let jd_terms = text_terms(jd);
    let resume_terms = text_terms(resume);
    if jd_terms.is_empty() {
        return json!({
            "score": 0.0,
            "reasons": [],
            "gaps": [],
            "suggestions": []
        });
    }
    let mut hit = 0usize;
    let mut reasons: Vec<String> = Vec::new();
    for term in &jd_terms {
        if resume_terms.contains(term) {
            hit += 1;
            if reasons.len() < 3 {
                reasons.push(term.clone());
            }
        }
    }
    let score = ((hit as f64) / (jd_terms.len() as f64) * 100.0).round() / 100.0;
    json!({
        "score": score.min(1.0),
        "reasons": reasons,
        "gaps": [],
        "suggestions": []
    })
}

fn text_terms(text: &str) -> std::collections::HashSet<String> {
    let mut terms = std::collections::HashSet::new();
    let mut ascii = String::new();
    let chars: Vec<char> = text.chars().collect();
    for ch in &chars {
        if ch.is_ascii_alphanumeric() {
            ascii.push(ch.to_ascii_lowercase());
            continue;
        }
        if ascii.chars().count() >= 3 {
            terms.insert(std::mem::take(&mut ascii));
        } else {
            ascii.clear();
        }
    }
    if ascii.chars().count() >= 3 {
        terms.insert(ascii);
    }
    let mut han: Vec<char> = Vec::new();
    for ch in chars {
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            han.push(ch);
            if han.len() == 2 {
                terms.insert(han.iter().collect());
                han.remove(0);
            }
        } else {
            han.clear();
        }
    }
    terms
}

/// 从 JD 原文摘出确认卡要用的字段，避免解析按钮等待模型。
fn sketch_job(text: &str) -> Value {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let take = |line: &str| line.chars().take(40).collect::<String>();
    let position = lines.first().map(|line| take(line)).unwrap_or_default();
    let company = lines
        .iter()
        .find(|line| line.contains("公司") || line.contains("集团"))
        .map(|line| take(line))
        .unwrap_or_default();
    let location = lines
        .iter()
        .find(|line| line.contains('市') || line.contains("远程") || line.contains("地点"))
        .map(|line| take(line))
        .unwrap_or_default();
    let salary_range = lines
        .iter()
        .find(|line| {
            line.contains('薪') || line.contains('万') || line.to_ascii_lowercase().contains('k')
        })
        .map(|line| take(line))
        .unwrap_or_default();
    let requirements: Vec<String> = lines
        .iter()
        .skip(1)
        .filter(|line| line.chars().count() >= 6)
        .take(5)
        .map(|line| line.chars().take(80).collect())
        .collect();
    json!({
        "position": position,
        "company": company,
        "location": location,
        "salary_range": salary_range,
        "requirements": requirements
    })
}

fn json_block(raw: &str) -> Option<Value> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    serde_json::from_str(&raw[start..=end]).ok()
}
