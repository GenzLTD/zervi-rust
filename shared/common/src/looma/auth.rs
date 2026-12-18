use super::error::{fail, fail_extra};
use super::x1::Settings;
use super::AppState;
use axum::{
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::Response,
};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use serde::Deserialize;
use serde_json::{json, Value};

/// 已解析的调用方身份。
#[derive(Clone, Debug)]
pub struct Principal {
    /// `users.id`。
    pub user_id: String,
    /// 会员档，缺省 `"free"`。
    pub tier: String,
    /// 角色，缺省 `"user"`。
    pub role: String,
    /// 无登录态时的访客身份。
    pub guest: bool,
}

/// 接口对登录态的要求。
#[derive(Clone, Copy)]
pub enum AuthMode {
    /// 无有效身份则拒绝。
    Required,
    /// 无有效身份时降为访客。
    Optional,
}

/// 解析登录态时，对"库里没有可对应的 `users` 行"的处理策略。
///
/// 背景（P0-1 身份键断裂）：`load_user` 原来在 `supabase_uid` 未命中、email 也未命中时
/// **直接 INSERT 一行新 users**（新 uuid / tier=free / role=user）。对只读接口这是便利，
/// 对**写钱**的接口（IAP verify / restore）是灾难：
/// Apple「隐藏我的邮箱」会让 email 匹配失效，于是老账号旁边多出一行"孤儿 user"，
/// 订阅记在孤儿行上 —— HTTP 200、日志无异常、用户买完不解锁（3.1.1 拒审经典款）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provision {
    /// 历史行为：uid 未命中 → 按 email 合并 → 仍没有就新建 users 行。
    Auto,
    /// 禁止隐式建档：uid 未命中时仍允许**按 email 合并**（那是"绑定"，不是"建档"），
    /// 但绝不 INSERT。返回 `409 need_link`，由客户端显式建档/绑定后再重试 verify。
    NoAutoCreate,
}

impl Provision {
    fn allows_auto_create(self) -> bool {
        matches!(self, Provision::Auto)
    }
}

#[derive(Debug, Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    user_metadata: Option<Value>,
}

/// 从请求头解析登录态，建档策略为 [`Provision::Auto`]。
///
/// # Errors
///
/// 令牌无效、身份冲突或数据库失败时返回已装箱的 HTTP [`Response`]。
pub async fn resolve_principal(
    state: &AppState,
    headers: &HeaderMap,
    mode: AuthMode,
) -> Result<Principal, Box<Response>> {
    resolve_principal_with(state, headers, mode, Provision::Auto).await
}

/// 同 [`resolve_principal`]，但由调用方指定建档策略。
///
/// 写钱路径（payment 的 verify / restore）必须传 [`Provision::NoAutoCreate`]：
/// 认不出身份时宁可 409，也不能新开一行。
///
/// # Errors
///
/// 令牌无效、需要显式绑定、身份冲突或数据库失败时返回已装箱的 HTTP [`Response`]。
pub async fn resolve_principal_with(
    state: &AppState,
    headers: &HeaderMap,
    mode: AuthMode,
    provision: Provision,
) -> Result<Principal, Box<Response>> {
    let token = bearer(headers);
    match (token, mode) {
        (None, AuthMode::Required) => Err(Box::new(fail(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Missing or invalid Authorization header",
        ))),
        (None, AuthMode::Optional) => Ok(guest()),
        (Some(token), mode) => match verify_token(&state.settings, &token) {
            Ok((source, claims)) => match load_user(state, source, &claims, provision).await {
                Ok(Some(p)) => Ok(p),
                Ok(None) if matches!(mode, AuthMode::Required) => Err(Box::new(fail(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "user not found",
                ))),
                Ok(None) => Ok(guest()),
                Err(resp) => Err(resp),
            },
            Err(_) if matches!(mode, AuthMode::Optional) => Ok(guest()),
            Err(message) => Err(Box::new(fail(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                message,
            ))),
        },
    }
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// JWT 里的邮箱：looma 签在顶层 `email`，supabase 有时塞在 `user_metadata.email`。
fn claims_email(claims: &Claims) -> Option<String> {
    claims.email.clone().filter(|e| !e.is_empty()).or_else(|| {
        claims
            .user_metadata
            .as_ref()
            .and_then(|m| m.get("email"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    })
}

/// 与 `api-gateway::local_auth::email_hash` / THOMAS 生态同一口径：`sha256(trim+lower)`。
fn email_hash(email: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(email.trim().to_lowercase().as_bytes());
    hex::encode(hasher.finalize())
}

fn guest() -> Principal {
    let id = uuid::Uuid::new_v4().simple().to_string();
    Principal {
        user_id: format!("guest-{}", &id[..12]),
        tier: "guest".into(),
        role: "user".into(),
        guest: true,
    }
}

fn verify_token(settings: &Settings, token: &str) -> Result<(&'static str, Claims), String> {
    if let Some(claims) = decode_looma(settings, token) {
        return Ok(("looma", claims));
    }
    if let Some(claims) = decode_supabase_hs(settings, token) {
        return Ok(("supabase", claims));
    }
    Err("Invalid token: token failed looma and supabase verification".into())
}

fn decode_looma(settings: &Settings, token: &str) -> Option<Claims> {
    if settings.jwt_secret.is_empty() {
        return None;
    }
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_issuer(&["looma"]);
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(settings.jwt_secret.as_bytes()),
        &validation,
    )
    .ok()
    .map(|d| d.claims)
}

fn decode_supabase_hs(settings: &Settings, token: &str) -> Option<Claims> {
    if settings.supabase_jwt_secret.is_empty() {
        return None;
    }
    let mut validation = Validation::new(Algorithm::HS256);
    validation.set_audience(&["authenticated"]);
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(settings.supabase_jwt_secret.as_bytes()),
        &validation,
    )
    .ok()
    .map(|d| d.claims)
}

async fn load_user(
    state: &AppState,
    source: &str,
    claims: &Claims,
    provision: Provision,
) -> Result<Option<Principal>, Box<Response>> {
    use crate::entities::users;
    if source == "looma" {
        let user = users::Entity::find_by_id(claims.sub.clone())
            .one(&state.db)
            .await
            .map_err(|e| {
                Box::new(fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    e.to_string(),
                ))
            })?;
        if let Some(user) = user {
            return Ok(Some(principal_from_user(user)));
        }

        // JIT 投影（2026-11-14）：
        // 账号权威源已经收到 Looma（注册/登录在 :5200，token `iss=looma`），
        // 而 resume/job/application/company 仍按 `users.id` 取 tier/role 与外键。
        // 老库账号由 migrate_identity.py 平移过（id 两边一致），**新注册账号在 PG 里没有行**，
        // 于是所有 `AuthMode::Required` 端点统一 401 user not found（冒烟实测 3 步全挂）。
        //
        // 这里的建档不是 P0-1 说的"孤儿用户"：`sub` 就是 Looma 的主键，落行 id 与之一致，
        // 不存在"猜一个 uid 对应谁"的问题。`NoAutoCreate`（写钱路径）仍然拒绝隐式建档。
        if !provision.allows_auto_create() {
            tracing::warn!(
                looma_user_id = %claims.sub,
                email = ?claims_email(claims),
                "identity: looma 账号在 PG 无投影行，策略=NoAutoCreate，拒绝隐式建档（409 need_link）"
            );
            return Err(Box::new(need_link(
                &claims.sub,
                claims_email(claims).as_deref(),
                "unlinked_login",
                "该 looma 账号尚未在业务库建档；请先显式建档，再重试",
            )));
        }

        let email = claims_email(claims);
        let now = super::now_tz();
        let created = users::ActiveModel {
            id: Set(claims.sub.clone()),
            email: Set(email.clone()),
            email_hash: Set(email.as_deref().map(email_hash)),
            password_hash: Set(None),
            wechat_openid: Set(None),
            // looma 账号不走 supabase 绑定，此列必须留空，否则会被当成"已绑定的 supabase 行"。
            supabase_uid: Set(None),
            name: Set(None),
            tier: Set(Some("free".into())),
            role: Set(Some("user".into())),
            is_early_adopter: Set(None),
            created_at: Set(Some(now)),
            updated_at: Set(Some(now)),
        }
        .insert(&state.db)
        .await;

        return match created {
            Ok(user) => {
                tracing::info!(
                    user_id = %user.id,
                    email = ?email,
                    "identity: 为 looma 账号 JIT 建 PG 投影行（tier=free）"
                );
                Ok(Some(principal_from_user(user)))
            }
            Err(e) => {
                // 同一账号的首个并发请求可能双双 miss；主键冲突时重读一次即可，
                // 不要返回 500 —— 否则并发首屏会随机 401/500。
                let again = users::Entity::find_by_id(claims.sub.clone())
                    .one(&state.db)
                    .await
                    .map_err(|e| {
                        Box::new(fail(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "server_error",
                            e.to_string(),
                        ))
                    })?;
                if let Some(user) = again {
                    return Ok(Some(principal_from_user(user)));
                }

                // 2026-11-14（v2.9）：`users.email` 是唯一键，「同一邮箱、不同 id」不是并发竞态，
                // 而是身份漂移（两侧账本各有一套 id）。这类冲突以前落到 500 server_error，
                // 把数据问题伪装成服务故障：种子账号 beta_*@looma.test 在 PG 是名册 id `…0001~0004`、
                // 在 Looma 是 uuid4，四个账号的 resume 面全线 500。
                // 改成 409 + 明确 code，并把两个 id 都写出来，便于对账后决定改哪一侧。
                if let Some(email) = email.as_deref() {
                    let by_email = users::Entity::find()
                        .filter(users::Column::Email.eq(email.to_string()))
                        .one(&state.db)
                        .await
                        .map_err(|e| {
                            Box::new(fail(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "server_error",
                                e.to_string(),
                            ))
                        })?;
                    if let Some(other) = by_email {
                        tracing::error!(
                            sub = %claims.sub,
                            pg_user_id = %other.id,
                            email_hash = ?other.email_hash,
                            "identity: 同一邮箱在业务库已属于另一个 id（身份漂移），拒绝 JIT 建档"
                        );
                        return Err(Box::new(fail(
                            StatusCode::CONFLICT,
                            "identity_conflict",
                            format!(
                                "该 looma 账号（sub={}）的邮箱在业务库已属于另一用户（id={}）：\
                                 两侧 id 不一致，JIT 建档被拒。需先把两侧 id 对齐（见 \
                                 scripts/local-dev-up/TEST-IDENTITY.md 名册），再重试。",
                                claims.sub, other.id
                            ),
                        )));
                    }
                }

                Err(Box::new(fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    format!("identity: looma 账号 JIT 建档失败：{e}"),
                )))
            }
        };
    }
    // ① 已绑定：`users.supabase_uid == sub` —— 唯一可信的稳定命中。
    let existing = users::Entity::find()
        .filter(users::Column::SupabaseUid.eq(claims.sub.clone()))
        .one(&state.db)
        .await
        .map_err(|e| {
            Box::new(fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                e.to_string(),
            ))
        })?;
    if let Some(user) = existing {
        return Ok(Some(principal_from_user(user)));
    }

    let email = claims_email(claims);

    // ② 未绑定但 email 命中历史行：这是"绑定"（link），不是"建档"，两种策略都放行。
    //    生产库 users.email **没有 UNIQUE 约束**，命中多行时不能瞎挑一行绑，交人工处理。
    if let Some(email) = email.clone() {
        let matches = users::Entity::find()
            .filter(users::Column::Email.eq(email.clone()))
            .all(&state.db)
            .await
            .map_err(|e| {
                Box::new(fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    e.to_string(),
                ))
            })?;
        match matches.len() {
            1 => {
                let Some(user) = matches.into_iter().next() else {
                    return Err(Box::new(fail(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "identity: email 命中行在取出时消失".to_string(),
                    )));
                };
                let user_id = user.id.clone();
                let mut active: users::ActiveModel = user.into();
                active.supabase_uid = Set(Some(claims.sub.clone()));
                let saved = active.update(&state.db).await.map_err(|e| {
                    Box::new(fail(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        e.to_string(),
                    ))
                })?;
                tracing::info!(
                    user_id = %user_id,
                    supabase_uid = %claims.sub,
                    email = %email,
                    "identity: 按 email 绑定历史账号（未建档）"
                );
                return Ok(Some(principal_from_user(saved)));
            }
            n if n > 1 => {
                tracing::error!(
                    supabase_uid = %claims.sub,
                    email = %email,
                    candidates = n,
                    "identity: email 命中多行 users，拒绝自动绑定"
                );
                return Err(Box::new(need_link(
                    &claims.sub,
                    Some(&email),
                    "ambiguous_email",
                    "该邮箱在 users 表对应多个账号，需人工确认绑定关系后再重试",
                )));
            }
            _ => {}
        }
    }

    // ③ 完全认不出：这是会产生"孤儿用户"的分叉点。
    if !provision.allows_auto_create() {
        tracing::warn!(
            supabase_uid = %claims.sub,
            email = ?email,
            "identity: 无绑定且无 email 命中，策略=NoAutoCreate，拒绝隐式建档（409 need_link）"
        );
        return Err(Box::new(need_link(
            &claims.sub,
            email.as_deref(),
            "unlinked_login",
            "该登录态尚未绑定任何账号；请先显式绑定或新建账号，再重试",
        )));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let now = super::now_tz();
    let created = users::ActiveModel {
        id: Set(id),
        email: Set(email),
        email_hash: Set(None),
        password_hash: Set(None),
        wechat_openid: Set(None),
        supabase_uid: Set(Some(claims.sub.clone())),
        name: Set(claims
            .user_metadata
            .as_ref()
            .and_then(|m| m.get("full_name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())),
        tier: Set(Some("free".into())),
        role: Set(Some("user".into())),
        is_early_adopter: Set(None),
        created_at: Set(Some(now)),
        updated_at: Set(Some(now)),
    };
    let user = created.insert(&state.db).await.map_err(|e| {
        Box::new(fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            e.to_string(),
        ))
    })?;
    Ok(Some(principal_from_user(user)))
}

/// `409 need_link`：身份未绑定，客户端需先显式绑定/建档。
///
/// 契约（客户端按 `error` 分支处理，不要只看 HTTP 码）：
/// ```json
/// {
///   "error": "need_link",
///   "message": "…",
///   "code": "need_link",
///   "reason": "unlinked_login" | "ambiguous_email",
///   "supabase_uid": "<JWT sub>",
///   "email": "<JWT email 或 null>"
/// }
/// ```
fn need_link(
    sub: &str,
    email: Option<&str>,
    reason: &'static str,
    message: &'static str,
) -> Response {
    fail_extra(
        StatusCode::CONFLICT,
        "need_link",
        message,
        json!({
            "code": "need_link",
            "reason": reason,
            "supabase_uid": sub,
            "email": email,
        }),
    )
}

fn principal_from_user(user: crate::entities::users::Model) -> Principal {
    Principal {
        user_id: user.id,
        tier: user.tier.unwrap_or_else(|| "free".into()),
        role: user.role.unwrap_or_else(|| "user".into()),
        guest: false,
    }
}

/// 要求 `principal.tier` 不低于 `min_tier`。
///
/// # Errors
///
/// 档位不足时返回 403 的装箱 [`Response`]。
pub fn require_tier(principal: &Principal, min_tier: &str) -> Result<(), Box<Response>> {
    let rank = |t: &str| match t {
        "guest" => -1,
        "free" => 0,
        "supporter" => 1,
        "pro" => 2,
        "enterprise" => 3,
        _ => 0,
    };
    if rank(&principal.tier) < rank(min_tier) {
        return Err(Box::new(fail(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("Requires tier '{min_tier}' or above"),
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    /// JIT 建档写进 `users.email_hash` 的值必须与网关 local_auth 同口径，
    /// 否则同一邮箱在 THOMAS 侧会被算成两个人。
    #[test]
    fn email_hash_matches_gateway_normalization() {
        assert_eq!(email_hash("Foo@Bar.com"), email_hash("  foo@bar.com "));
        assert_eq!(email_hash("a@b.c").len(), 64, "sha256 十六进制应为 64 字符");
    }

    #[test]
    fn claims_email_falls_back_to_user_metadata() {
        let mut claims = Claims {
            sub: "u1".into(),
            email: None,
            user_metadata: None,
        };
        assert_eq!(claims_email(&claims), None);
        claims.user_metadata = Some(serde_json::json!({ "email": "x@y.z" }));
        assert_eq!(claims_email(&claims), Some("x@y.z".to_string()));
        // 顶层 email 为空串时也走 user_metadata，不把 "" 当邮箱写库
        claims.email = Some(String::new());
        assert_eq!(claims_email(&claims), Some("x@y.z".to_string()));
    }

    #[test]
    fn provision_gates_implicit_creation() {
        assert!(Provision::Auto.allows_auto_create());
        assert!(
            !Provision::NoAutoCreate.allows_auto_create(),
            "NoAutoCreate 必须拒绝隐式建档，否则 P0-1 会复现"
        );
    }

    /// 契约测试：客户端按 `error`/`reason` 分支处理，不只看 HTTP 码。
    #[tokio::test]
    async fn need_link_is_409_with_machine_readable_body() {
        let resp = need_link("sub-abc", Some("a@b.c"), "unlinked_login", "先绑定再来");
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        let bytes = to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("response body should be readable");
        let v: serde_json::Value =
            serde_json::from_slice(&bytes).expect("response body should be JSON");
        assert_eq!(v["error"], "need_link");
        assert_eq!(v["code"], "need_link");
        assert_eq!(v["reason"], "unlinked_login");
        assert_eq!(v["supabase_uid"], "sub-abc");
        assert_eq!(v["email"], "a@b.c");
    }

    /// 邮箱缺失时也要给出稳定结构（`email: null`），客户端不必判空。
    #[tokio::test]
    async fn need_link_tolerates_missing_email() {
        let resp = need_link("sub-abc", None, "ambiguous_email", "多行");
        let bytes = to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("response body should be readable");
        let v: serde_json::Value =
            serde_json::from_slice(&bytes).expect("response body should be JSON");
        assert_eq!(v["reason"], "ambiguous_email");
        assert!(v["email"].is_null());
    }
}
