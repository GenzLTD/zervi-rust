//! 本地开发账号体系（邮箱 + 密码）
//!
//! ## 为什么放在网关而不是 auth-service
//!
//! `auth-service` 是**手机号 + 短信验证码**体系，依赖 MySQL `adirp_auth` 与 Redis，
//! 且自签 token 的 claims 口径与 `shared/common/src/looma/auth.rs` 的校验不一致
//! （后者要求 `iss=looma` 的 HS256 token，并把 `sub` 落到 PostgreSQL `users.id`）。
//!
//! 而 resume / job / application 等服务的 `AuthMode::Required` 全部走 looma 口径。
//! 因此这里直接对 `users` 表做邮箱密码登录，签发 **looma 同源 HS256 token**，
//! 使客户端拿到的 token 能被所有后端服务直接认可。
//!
//! ## 边界（重要）
//!
//! - 仅在 `ZERVI_DEV_AUTH=1` 时启用；未设置时三个端点一律返回 503。
//! - 生产环境的账号体系是 **Supabase Auth**（`SUPABASE_JWKS_URL` / `SUPABASE_JWT_SECRET`
//!   两轨已在 `looma::auth` 里就绪），本模块不参与生产。
//! - 密码用 bcrypt(cost=10) 存储到 `users.password_hash`，与 schema 既有列对齐。

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use jsonwebtoken::{encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tracing::{info, warn};

use crate::AppState;

/// 本地账号体系开关。未设置 ⇒ 端点关闭。
const ENV_DEV_AUTH: &str = "ZERVI_DEV_AUTH";
/// 与 `looma::auth::decode_looma` 的 issuer 断言保持一致 —— 改这里会让 token 全挂。
const JWT_ISSUER: &str = "looma";
/// 开发期 token 有效期：30 天（免去反复登录）
const TOKEN_TTL_SECS: i64 = 30 * 24 * 3600;
/// bcrypt 成本因子（与常见默认一致；过高会让注册在模拟器上明显变慢）
const BCRYPT_COST: u32 = 10;

// ─────────────────────────────────────────────────────────────────────────────
// 数据结构
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct UserInfo {
    pub id: String,
    pub email: String,
    pub name: String,
    pub tier: String,
    pub role: String,
}

/// 对齐 looma 生产契约（客户端 `LoomaAuthRaw` 期望的字段）：
/// `access_token` / `token_type` / `expires_in` / `refresh_token` / `user`。
/// `token` 为兼容字段（历史 curl 脚本取 `.token`），值与 `access_token` 相同。
#[derive(Debug, Serialize)]
struct AuthResponse {
    token: String,
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    refresh_token: String,
    user: UserInfo,
}

impl AuthResponse {
    /// 本地无独立 refresh 端点：`refresh_token` 直接复用同一 JWT（TTL 30 天）。
    fn mint(user: &UserInfo) -> Result<Self, Box<Response>> {
        let access_token = mint_token(user)?;
        Ok(Self {
            expires_in: TOKEN_TTL_SECS,
            refresh_token: access_token.clone(),
            token: access_token.clone(),
            access_token,
            token_type: "Bearer",
            user: user.clone(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct LoomaClaims {
    sub: String,
    iss: String,
    iat: i64,
    exp: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    role: String,
    tier: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// 工具
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) fn dev_auth_enabled() -> bool {
    matches!(
        std::env::var(ENV_DEV_AUTH).ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    )
}

/// 本地 game/referral 模块独立开关：dev_auth 开着且未显式关闭
/// （`ZERVI_DEV_LOCAL_GAME=0`）时启用。looma Flask（:5200）在跑时置 0，
/// 让整条星舰链（profile/sync/mission/fleet/match/narrative/referral）
/// 归一到 looma.db——否则画像写在本地 PG、匹配读 looma.db，跨库劈裂。
pub(crate) fn dev_local_game_enabled() -> bool {
    dev_auth_enabled()
        && !matches!(
            std::env::var("ZERVI_DEV_LOCAL_GAME").ok().as_deref(),
            Some("0") | Some("false") | Some("FALSE")
        )
}

pub(crate) fn err(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({ "error": code, "message": message.into() })),
    )
        .into_response()
}

fn disabled() -> Response {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "dev_auth_disabled",
        "本地开发账号体系未启用：请在 .env 设置 ZERVI_DEV_AUTH=1（生产环境请接入 Supabase Auth）",
    )
}

/// 本地 HS256 token 的 `sub`，与 `users.id` 相同。
///
/// # Errors
///
/// `JWT_SECRET` 未配置时返回 500；缺少或无效的本地 HS256 bearer 时返回 401。
pub(crate) fn bearer_sub(headers: &HeaderMap) -> Result<String, Box<Response>> {
    let Some(secret) = jwt_secret() else {
        return Err(Box::new(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "JWT_SECRET 未配置",
        )));
    };
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(Box::new(err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少 Authorization 头",
        )));
    };
    let token = raw.trim().strip_prefix("Bearer ").unwrap_or(raw).trim();
    if token.is_empty() {
        return Err(Box::new(err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "token 为空",
        )));
    }
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_aud = false;
    validation.set_issuer(&[JWT_ISSUER]);
    match jsonwebtoken::decode::<LoomaClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    ) {
        Ok(data) => Ok(data.claims.sub),
        Err(e) => Err(Box::new(err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            format!("token 无效或已过期：{e}"),
        ))),
    }
}

fn jwt_secret() -> Option<String> {
    std::env::var("JWT_SECRET")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

fn email_hash(email: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(email.as_bytes());
    hex::encode(hasher.finalize())
}

/// 与 `looma::auth::resolve_principal` 同一把钥匙、同一个 issuer ⇒ 服务端可直接认。
fn mint_token(user: &UserInfo) -> Result<String, Box<Response>> {
    let secret = jwt_secret().ok_or_else(|| {
        Box::new(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "JWT_SECRET 未配置，无法签发 token",
        ))
    })?;
    let now = Utc::now().timestamp();
    let claims = LoomaClaims {
        sub: user.id.clone(),
        iss: JWT_ISSUER.to_string(),
        iat: now,
        exp: now + TOKEN_TTL_SECS,
        email: Some(user.email.clone()),
        name: Some(user.name.clone()),
        role: user.role.clone(),
        tier: user.tier.clone(),
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| {
        Box::new(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("token 签发失败：{e}"),
        ))
    })
}

/// 取出 Postgres 连接池。
///
/// # Errors
///
/// `DATABASE_URL` 未配置、连接池为空时返回 503。
pub(crate) fn db_or_503(state: &AppState) -> Result<PgPool, Box<Response>> {
    state.db.clone().ok_or_else(|| {
        Box::new(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "db_unavailable",
            "DATABASE_URL 未配置，本地账号体系不可用",
        ))
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 数据访问（沿用 schema 既有 users 表，不新增实体文件）
//
// 全部列在 schema 里都可空（除 id），所以统一按 Option<String> 读取再兜底。
// ─────────────────────────────────────────────────────────────────────────────

struct UserRow {
    id: String,
    email: String,
    name: String,
    tier: String,
    role: String,
    password_hash: Option<String>,
}

impl UserRow {
    fn info(&self) -> UserInfo {
        UserInfo {
            id: self.id.clone(),
            email: self.email.clone(),
            name: if !self.name.is_empty() {
                self.name.clone()
            } else if let Some(local) = self.email.split('@').next().filter(|s| !s.is_empty()) {
                local.to_string()
            } else {
                "微信用户".into()
            },
            tier: if self.tier.is_empty() {
                "free".into()
            } else {
                self.tier.clone()
            },
            role: if self.role.is_empty() {
                "user".into()
            } else {
                self.role.clone()
            },
        }
    }
}

fn text(row: &sqlx::postgres::PgRow, col: &str) -> String {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .unwrap_or_default()
}

const SELECT_COLUMNS: &str = "id, email, name, tier, role, password_hash";

async fn find_by_email(db: &PgPool, email: &str) -> Result<Option<UserRow>, sqlx::Error> {
    let sql = format!("SELECT {SELECT_COLUMNS} FROM users WHERE lower(email) = lower($1) LIMIT 1");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(email)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| UserRow {
        id: text(&r, "id"),
        email: text(&r, "email"),
        name: text(&r, "name"),
        tier: text(&r, "tier"),
        role: text(&r, "role"),
        password_hash: r
            .try_get::<Option<String>, _>("password_hash")
            .ok()
            .flatten(),
    }))
}

async fn find_by_id(db: &PgPool, id: &str) -> Result<Option<UserRow>, sqlx::Error> {
    let sql = format!("SELECT {SELECT_COLUMNS} FROM users WHERE id = $1 LIMIT 1");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| UserRow {
        id: text(&r, "id"),
        email: text(&r, "email"),
        name: text(&r, "name"),
        tier: text(&r, "tier"),
        role: text(&r, "role"),
        password_hash: r
            .try_get::<Option<String>, _>("password_hash")
            .ok()
            .flatten(),
    }))
}

// ─────────────────────────────────────────────────────────────────────────────
// Handlers
// ─────────────────────────────────────────────────────────────────────────────

/// POST /v1/auth/register —— 邮箱注册，成功即返回 token（免二次登录）
pub async fn register(State(state): State<AppState>, Json(req): Json<RegisterRequest>) -> Response {
    if !dev_auth_enabled() {
        return disabled();
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };

    let email = normalize_email(&req.email);
    if !email.contains('@') || email.split('@').nth(1).is_none_or(|d| !d.contains('.')) {
        return err(StatusCode::BAD_REQUEST, "invalid_email", "邮箱格式不正确");
    }
    if req.password.chars().count() < 8 {
        return err(StatusCode::BAD_REQUEST, "weak_password", "密码至少 8 位");
    }
    let name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("用户"))
        .to_string();

    match find_by_email(&db, &email).await {
        Ok(Some(_)) => {
            return err(
                StatusCode::CONFLICT,
                "email_taken",
                "该邮箱已注册，请直接登录",
            )
        }
        Ok(None) => {}
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("查询用户失败：{e}"),
            )
        }
    }

    let password = req.password.clone();
    let hash = match tokio::task::spawn_blocking(move || bcrypt::hash(password, BCRYPT_COST)).await
    {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("密码加密失败：{e}"),
            )
        }
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("密码加密任务失败：{e}"),
            )
        }
    };

    let id = uuid::Uuid::new_v4().to_string();
    let insert = sqlx::query(
        "INSERT INTO users \
         (id, email, email_hash, password_hash, name, tier, role, is_early_adopter, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'free', 'user', 1, now(), now())",
    )
    .bind(&id)
    .bind(&email)
    .bind(email_hash(&email))
    .bind(hash)
    .bind(&name)
    .execute(&db)
    .await;
    if let Err(e) = insert {
        // 并发注册时唯一约束兜底
        let msg = e.to_string();
        if msg.contains("users_email_key") || msg.contains("duplicate key") {
            return err(
                StatusCode::CONFLICT,
                "email_taken",
                "该邮箱已注册，请直接登录",
            );
        }
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("创建用户失败：{msg}"),
        );
    }

    let user = UserInfo {
        id,
        email: email.clone(),
        name,
        tier: "free".into(),
        role: "user".into(),
    };
    info!("🆕 [dev-auth] 注册成功：{} ({})", user.email, user.id);
    match AuthResponse::mint(&user) {
        Ok(resp) => (StatusCode::CREATED, Json(resp)).into_response(),
        Err(resp) => *resp,
    }
}

/// POST /v1/auth/login —— 邮箱 + 密码登录
pub async fn login(State(state): State<AppState>, Json(req): Json<LoginRequest>) -> Response {
    if !dev_auth_enabled() {
        return disabled();
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let email = normalize_email(&req.email);

    let row = match find_by_email(&db, &email).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return err(
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                "邮箱或密码不正确",
            )
        }
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("查询用户失败：{e}"),
            )
        }
    };

    let Some(stored) = row.password_hash.clone().filter(|h| !h.is_empty()) else {
        return err(
            StatusCode::UNAUTHORIZED,
            "no_password",
            "该账号未设置密码登录（可能由 Supabase / 微信创建）",
        );
    };
    let password = req.password.clone();
    let ok = match tokio::task::spawn_blocking(move || bcrypt::verify(password, &stored)).await {
        Ok(Ok(ok)) => ok,
        Ok(Err(e)) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("密码校验失败：{e}"),
            )
        }
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("密码校验任务失败：{e}"),
            )
        }
    };
    if !ok {
        warn!("🚫 [dev-auth] 登录失败（密码不匹配）：{email}");
        return err(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "邮箱或密码不正确",
        );
    }

    let user = row.info();
    info!("✅ [dev-auth] 登录成功：{} ({})", user.email, user.id);
    match AuthResponse::mint(&user) {
        Ok(resp) => Json(resp).into_response(),
        Err(resp) => *resp,
    }
}

#[derive(Debug, Deserialize)]
pub struct WechatRequest {
    #[serde(default)]
    pub code: String,
}

/// POST /v1/auth/wechat —— 小程序 `wx.login` code 换 looma JWT。
///
/// openid 的取得方式见 [`openid_mode`]：
///   · 没配 `WECHAT_APPID` / `WECHAT_APP_SECRET`，或显式 `WECHAT_DEV_MODE=1` → 开发态，
///     把 code 当 openid（`dev_` 前缀），三端不连微信服务器也能登录；
///   · 配齐了 AppSecret 且 `WECHAT_DIRECT_EXCHANGE=1` → 云端网关直连 `jscode2session`；
///   · 配齐了 AppSecret 但没开 `WECHAT_DIRECT_EXCHANGE` → 拒绝（fail closed）。
///     终端机是发给客户的设备，AppSecret 不能下发到设备上；设备侧应把 code 交给云端换
///     openid（或会话票据），而不是自己拿 AppSecret 去调微信。也不静默退回 dev_ 前缀——
///     那样任何人拿任意 code 都能凭空得到一个账号。
/// 认人走 `users.wechat_openid`。
pub async fn wechat(State(state): State<AppState>, Json(req): Json<WechatRequest>) -> Response {
    if !dev_auth_enabled() {
        return disabled();
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let code = req.code.trim();
    if code.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "wx.login code required",
        );
    }
    let openid = match resolve_openid(code).await {
        Ok(openid) => openid,
        Err(message) => return err(StatusCode::BAD_REQUEST, "wechat_error", message),
    };
    let existing = match find_by_openid(&db, &openid).await {
        Ok(row) => row,
        Err(e) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("查询用户失败：{e}"),
            )
        }
    };
    let user = if let Some(row) = existing {
        row.info()
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        let name = "微信用户".to_string();
        let insert = sqlx::query(
            "INSERT INTO users \
             (id, wechat_openid, name, tier, role, is_early_adopter, created_at, updated_at) \
             VALUES ($1, $2, $3, 'free', 'user', 1, now(), now())",
        )
        .bind(&id)
        .bind(&openid)
        .bind(&name)
        .execute(&db)
        .await;
        if let Err(e) = insert {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                format!("创建用户失败：{e}"),
            );
        }
        let identity_id = uuid::Uuid::new_v4().to_string();
        let _ = sqlx::query(
            "INSERT INTO user_identities (id, user_id, provider, provider_uid, created_at) \
             VALUES ($1, $2, 'wechat', $3, now())",
        )
        .bind(&identity_id)
        .bind(&id)
        .bind(&openid)
        .execute(&db)
        .await;
        UserInfo {
            id,
            email: String::new(),
            name,
            tier: "free".into(),
            role: "user".into(),
        }
    };
    info!(
        "✅ [dev-auth] 微信登录：openid_hash={} user={}",
        openid_log_id(&openid),
        user.id
    );
    match AuthResponse::mint(&user) {
        Ok(resp) => Json(resp).into_response(),
        Err(resp) => *resp,
    }
}

fn openid_log_id(openid: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(openid.as_bytes());
    hex::encode(hasher.finalize()).chars().take(8).collect()
}

async fn find_by_openid(db: &PgPool, openid: &str) -> Result<Option<UserRow>, sqlx::Error> {
    let sql = format!("SELECT {SELECT_COLUMNS} FROM users WHERE wechat_openid = $1 LIMIT 1");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(openid)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| UserRow {
        id: text(&r, "id"),
        email: text(&r, "email"),
        name: text(&r, "name"),
        tier: text(&r, "tier"),
        role: text(&r, "role"),
        password_hash: r
            .try_get::<Option<String>, _>("password_hash")
            .ok()
            .flatten(),
    }))
}

/// 微信 openid 的取得方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenidMode {
    /// 开发态：code 直接映射成 `dev_` 前缀的 openid，不连微信。
    Dev,
    /// 云端网关：拿 AppSecret 直连 `jscode2session`。
    Direct,
    /// AppSecret 配了但没显式允许直连：拒绝，不静默退回 Dev。
    Denied,
}

/// 纯函数便于单测：`dev_flag`/`direct_flag` 传环境变量原值（None = 未设）。
fn openid_mode(
    dev_flag: Option<&str>,
    appid: &str,
    secret: &str,
    direct_flag: Option<&str>,
) -> OpenidMode {
    let on = |v: Option<&str>| matches!(v, Some("1") | Some("true") | Some("TRUE"));
    if on(dev_flag) {
        return OpenidMode::Dev;
    }
    if appid.trim().is_empty() || secret.trim().is_empty() {
        return OpenidMode::Dev;
    }
    if on(direct_flag) {
        OpenidMode::Direct
    } else {
        OpenidMode::Denied
    }
}

fn current_openid_mode() -> OpenidMode {
    openid_mode(
        std::env::var("WECHAT_DEV_MODE").ok().as_deref(),
        &std::env::var("WECHAT_APPID").unwrap_or_default(),
        &std::env::var("WECHAT_APP_SECRET").unwrap_or_default(),
        std::env::var("WECHAT_DIRECT_EXCHANGE").ok().as_deref(),
    )
}

async fn resolve_openid(code: &str) -> Result<String, String> {
    let appid = std::env::var("WECHAT_APPID").unwrap_or_default();
    let secret = std::env::var("WECHAT_APP_SECRET").unwrap_or_default();
    match current_openid_mode() {
        OpenidMode::Dev => {
            let prefix: String = code.chars().take(20).collect();
            Ok(format!("dev_{prefix}"))
        }
        OpenidMode::Denied => Err(
            "终端机不直接调微信 jscode2session（AppSecret 不应下发到设备）。\
             开发联调请设 WECHAT_DEV_MODE=1；云端网关请设 WECHAT_DIRECT_EXCHANGE=1"
                .to_string(),
        ),
        OpenidMode::Direct => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client
                .get("https://api.weixin.qq.com/sns/jscode2session")
                .query(&[
                    ("appid", appid.as_str()),
                    ("secret", secret.as_str()),
                    ("js_code", code),
                    ("grant_type", "authorization_code"),
                ])
                .send()
                .await
                .map_err(|e| format!("微信接口不可达：{e}"))?;
            let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
            let errcode = data.get("errcode").and_then(|v| v.as_i64()).unwrap_or(0);
            if errcode != 0 {
                let errmsg = data
                    .get("errmsg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                return Err(format!("WeChat code2session error: {errmsg}"));
            }
            data.get("openid")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .ok_or_else(|| "WeChat code2session: no openid in response".into())
        }
    }
}

/// GET /v1/auth/me —— 用当前 token 换取账号信息（客户端冷启动校验登录态）
pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !dev_auth_enabled() {
        return disabled();
    }
    let db = match db_or_503(&state) {
        Ok(db) => db,
        Err(resp) => return *resp,
    };
    let sub = match bearer_sub(&headers) {
        Ok(sub) => sub,
        Err(resp) => return *resp,
    };

    match find_by_id(&db, &sub).await {
        Ok(Some(row)) => Json(row.info()).into_response(),
        Ok(None) => err(
            StatusCode::UNAUTHORIZED,
            "user_not_found",
            "token 指向的用户不存在（可能已被删除）",
        ),
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            format!("查询用户失败：{e}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{openid_mode, OpenidMode};

    #[test]
    fn missing_secret_falls_back_to_dev() {
        assert_eq!(openid_mode(None, "", "", None), OpenidMode::Dev);
        assert_eq!(openid_mode(None, "wx-app", "", None), OpenidMode::Dev);
    }

    #[test]
    fn explicit_dev_flag_wins_even_with_secret() {
        assert_eq!(
            openid_mode(Some("1"), "wx-app", "sec", None),
            OpenidMode::Dev
        );
    }

    #[test]
    fn secret_without_direct_opt_in_is_denied() {
        // 终端机把 AppSecret 配上却没显式允许直连：拒绝，不静默退回 dev_ 前缀。
        assert_eq!(openid_mode(None, "wx-app", "sec", None), OpenidMode::Denied);
        assert_eq!(
            openid_mode(None, "wx-app", "sec", Some("0")),
            OpenidMode::Denied
        );
    }

    #[test]
    fn direct_exchange_requires_explicit_opt_in() {
        assert_eq!(
            openid_mode(None, "wx-app", "sec", Some("1")),
            OpenidMode::Direct
        );
        assert_eq!(
            openid_mode(None, "wx-app", "sec", Some("true")),
            OpenidMode::Direct
        );
    }
}
