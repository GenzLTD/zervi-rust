//! `POST /v1/ask` —— 三端职业问答信封，由本网关自己答。
//!
//! 请求字段三端/契约不统一：小程序 `utils/api.ts` 发 `{question}`，iOS/鸿蒙主克隆发
//! `{query}`（兼容 `{message}`），mock 契约（scripts/jobfair-mock）收 `{question|q}`。
//! 这里全部认，优先级 query > question > message > q；响应读 `answer` / `sources`。
//! 本机 Ollama 在则用它；连不上就用底座上的简短答复，不再把这条打到 looma 或 Tatha。
//! 必须带本仓库签发的登录 token，避免匿名打满本机模型。
//!
//! 单端差异（已登记 `contracts/jobs/MATRIX.md` 五·A1，PR #42 评审）：106 线上 `/v1/ask`
//! 是 `@optional_auth` + `@require_consent("ask_rag")` + `consume_with_boost(RESOURCE_ASK)`
//! 并走 RAG（`sources` 非空）；这里定位本地 dev 替身，只校验登录 token（`bearer_sub`），
//! 不校验 `ask_rag` consent、不计每日配额，`sources` 恒为空。走生产路径前需补 consent + 配额 + RAG。

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

use crate::local_auth::err;
use crate::AppState;

#[derive(Debug, Deserialize, Default)]
pub(crate) struct AskBody {
    #[serde(default)]
    query: String,
    /// 小程序 `jobfairApi.ask` / mock 契约（`POST /v1/ask {question}`）用的字段名。
    #[serde(default)]
    question: String,
    #[serde(default)]
    message: String,
    /// mock 契约里 `question || q` 的第二候选。
    #[serde(default)]
    q: String,
    #[serde(default)]
    session_history: Value,
}

/// 取问答正文：query > question > message > q，空串表示四者都没给。
fn resolve_query(body: &AskBody) -> String {
    for raw in [&body.query, &body.question, &body.message, &body.q] {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

pub(crate) async fn ask(
    State(_state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AskBody>,
) -> Response {
    // 生产 Supabase / JWKS 双轨留待后续适配。当前只认本仓库签发的登录 token。
    if let Err(resp) = crate::local_auth::bearer_sub(&headers) {
        return *resp;
    }
    let query = resolve_query(&body);
    if query.is_empty() {
        return err(StatusCode::BAD_REQUEST, "bad_request", "query required");
    }
    let history = format_history(&body.session_history);
    let (answer, provider) = match try_ollama(&query, &history).await {
        Some(text) if !text.trim().is_empty() => (text, "ollama"),
        _ => (local_career_answer(&query), "local"),
    };
    Json(json!({
        "answer": answer,
        "sources": [],
        "intent": "career_chat",
        "intent_confidence": 1.0,
        "mode": "chat",
        "llm_provider": provider,
    }))
    .into_response()
}

fn format_history(history: &Value) -> String {
    let Some(items) = history.as_array() else {
        return String::new();
    };
    items
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter_map(|item| {
            let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let text = item
                .get("content")
                .or_else(|| item.get("query"))
                .or_else(|| item.get("answer"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                None
            } else {
                Some(format!("{role}: {text}"))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn try_ollama(query: &str, history: &str) -> Option<String> {
    let host = std::env::var("OLLAMA_HOST").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let model = std::env::var("OLLAMA_MODEL").unwrap_or_else(|_| "qwen2.5:7b".into());
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(400))
        .timeout(Duration::from_secs(20))
        .build()
        .ok()?;
    let prompt = format!(
        "你是求职助理，用中文简短回答。不要编造具体公司的内部数据。\n\
         对话摘录：\n{history}\n\n问题：{query}"
    );
    let url = format!("{}/api/generate", host.trim_end_matches('/'));
    let resp = client
        .post(url)
        .json(&json!({
            "model": model,
            "prompt": prompt,
            "stream": false,
        }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    body.get("response")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn local_career_answer(query: &str) -> String {
    if query.contains("简历") {
        return "简历可以走两种方式：纯文本用「入库」接口保存，结构化内容写在线简历。\
                保存后用同一份简历做岗位匹配或粘贴 JD 对比。本机模型没接上时，这一步仍然可以完成。"
            .into();
    }
    if query.contains("招聘会") || query.contains("场次") || query.contains("展位") {
        return "招聘会在这个底座上：先看参会企业列表，再点进企业看岗位，收藏和预约都写在本机数据库。\
                预约前需要登录并同意求职数据处理。"
            .into();
    }
    if query.contains("岗位") || query.contains("匹配") || query.contains("工作") {
        return "岗位在职位库里。库内匹配按简历和职位的词面重合度给出结果；\
                拿到具体 JD 后可以做一对一对比。分数是本机计算的，不经过云端撮合。"
            .into();
    }
    "我是这台底座上的求职助理。可以问简历怎么存、岗位怎么对、招聘会企业在哪里。\
     本机模型可用时回答会更具体；现在先按底座上已有的能力说明。"
        .into()
}

#[cfg(test)]
mod tests {
    use super::{local_career_answer, resolve_query, AskBody};
    use serde_json::json;

    #[test]
    fn local_answer_mentions_resume_path() {
        let text = local_career_answer("怎么上传简历");
        assert!(text.contains("简历"));
    }

    /// 小程序 `jobfairApi.ask` 发的是 `{question}`；改之前这里会被当成空请求 400。
    #[test]
    fn ask_body_accepts_question_alias() {
        let body: AskBody = serde_json::from_value(json!({"question": " 简历怎么评分 "}))
            .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&body), "简历怎么评分");
    }

    #[test]
    fn ask_body_prefers_query_then_question_then_message() {
        let all: AskBody = serde_json::from_value(json!({
            "query": "a", "question": "b", "message": "c", "q": "d"
        }))
        .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&all), "a");

        let rest: AskBody = serde_json::from_value(json!({"question": "b", "message": "c"}))
            .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&rest), "b");

        let msg_only: AskBody = serde_json::from_value(json!({"message": "c"}))
            .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&msg_only), "c");

        let q_only: AskBody = serde_json::from_value(json!({"q": "d"}))
            .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&q_only), "d");

        let empty: AskBody = serde_json::from_value(json!({"query": "   "}))
            .expect("AskBody fixture JSON should deserialize");
        assert_eq!(resolve_query(&empty), "");
    }
}
