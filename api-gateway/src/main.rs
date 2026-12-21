//! API 网关：对外暴露 `/v1/*`，并把请求转到后端服务。

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get, post},
    Router,
};
use consul_client::ServiceDiscovery;
use reqwest::Client;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower_http::cors::{Any, CorsLayer};
use tracing::{error, info, warn};

mod ask;
mod consent;
mod game_profile;
mod local_auth;
mod referral;
mod tatha;

#[derive(Clone)]
struct AppState {
    http_client: Client,
    service_discovery: Arc<ServiceDiscovery>,
    /// 本地开发账号体系用的 PG 连接池（懒连接，不阻塞启动）。
    ///
    /// 只有 `/v1/auth/register|login|me` 会用到；转发链路（resume/job/...）不依赖它，
    /// 所以 `DATABASE_URL` 缺失或 PG 未起时网关仍能正常做反向代理。
    db: Option<sqlx::PgPool>,
}

/// 构建网关 Router。
///
/// 从 `main()` 抽出，唯一目的是让测试能复用它：`api-gateway` 是 binary crate
/// （无 `src/lib.rs`），`tests/` 下的集成测试访问不到本文件的项，故端到端测试
/// 以 `#[cfg(test)] mod tests` 形式放在本文件内。
///
/// 路由、CORS、state 构造与抽离前**逐行一致**，不含任何逻辑改动。
/// looma 单体后端（Flask）端口 —— 过渡期兜底目标。
/// 本轮未迁移的 Blueprint（poetry / game / trust / compliance / reports / ...）
/// 仍在 :5200。
///
/// ⚠️ **payment 已于 2026-10-21 部分移出本兜底** —— 原先它被列在上面那串
///「仍在 :5200」里，payment-service 后来已在 :3009 独立运行却没人回头改注释，
/// 网关迟迟没给直通路由。
///
/// **但要特别注意：looma :5200 并非没有支付实现。** 它挂着 `payment_bp`
///（url_prefix="/v1"）与 `huawei_iap_bp`（url_prefix="/v1/payment/huawei"），
/// 提供微信 / Stripe / PayPal / Airwallex / 华为 IAP，即 `/v1/payment/*` 在
/// :5200 **本来就存在**，只是**不含 Apple 分支**。所以：
///   · 修复前 Apple 三端点落到 :5200 得到的是 **404**（不是"那边没支付"）；
///   · 本机 looma 未启动时表现为 502 连接失败。
///
/// **数据面与 looma 并不互通（跨仓一致性检查，2026-10-21）**：
/// looma 侧落 **SQLite**（`backend/src/db/manager.py`，`subscriptions` / `users.tier`），
/// 本仓 payment-service 落 **PostgreSQL**（`iap_subscriptions` / `apple_iap_transactions`
/// / `users.tier`）。两侧表名与列名同名但不同库 ⇒ Apple 支付成功后写的是 PG，
/// looma 的 `/v1/payment/status` 读 SQLite，看到的仍是 free。**这是当前最大的
/// 一致性缺口，收敛方案待定，勿假定两边会自动同步。**
const LOOMA_LEGACY_PORT: u16 = 5200;

fn app() -> anyhow::Result<Router> {
    // 创建状态
    //
    // ⚠️ `reqwest` 默认会读取环境变量 `HTTP_PROXY` / `HTTPS_PROXY`，
    // 但网关做的是**内网服务间调用**（Consul 服务发现 + localhost 回落），
    // 走外部代理会带来三个问题：
    //   1. 请求行退化为 absolute-form（`GET http://localhost:3004/v1/xxx`），
    //      与 looma 直连语义不一致；
    //   2. 每次转发多一跳，延迟与失败面扩大；
    //   3. 代理不可用时整个网关瘫痪。
    // ⇒ 显式 `no_proxy()`，服务间调用一律直连。
    let http_client = Client::builder()
        .no_proxy()
        // jd-match 等本机模型调用可以到数分钟；没有超时时，上游一挂网关连接就不释放。
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(360))
        .build()
        .map_err(|e| anyhow::anyhow!("failed to build reqwest client: {e}"))?;

    let state = AppState {
        http_client,
        service_discovery: Arc::new(ServiceDiscovery::new()),
        // `connect_lazy` 不发起真实连接 ⇒ 网关不会因为 PG 没起而启动失败
        db: std::env::var("DATABASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .and_then(|url| sqlx::postgres::PgPool::connect_lazy(&url).ok()),
    };

    // 配置 CORS（前端走 Bearer header，不用 cookie ⇒ 无需 allow_credentials）
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION]);

    // 构建路由
    // 口径（2026-10-16 拍板）：
    //   · 对外只暴露 /v1/*（无 /api 层，也不加 /api/v1/* 别名）
    //   · 转发保留**完整原始 path+query**（不剥前缀）⇒ 下游服务可与 looma 逐字对齐
    //   · 鉴权**不在网关裁决**：Authorization 原样透传，由服务层按 looma 装饰器语义收口
    //   · 未迁移的 looma Blueprint 由 fallback 兜到 :5200
    let router = Router::new()
        // ── 网关自有端点 ────────────────────────────────────────────────
        .route("/health", axum::routing::get(health_check))
        .route(
            "/jobfair/check-in",
            axum::routing::get(jobfair_checkin_page),
        )
        // 三端问答由本网关回答：`{query|message}` → `{answer, sources}`。
        // 本机 Ollama 在则用它，否则返回底座上的简短说明。不再转发到 looma / Tatha。
        .route("/v1/ask", post(ask::ask))
        // MBTI 短路径：不鉴权，转发到 Tatha POST /v1/mbti/analyze（客户端鉴权透传，匿名注入服务 token 兜底）
        .route("/v1/mbti", post(tatha::mbti))
        // 量子认证兼容端点：Tatha 的 QUANTUM_AUTH_URL 指向此处
        .route("/v1/auth/verify", get(tatha::verify))
        // 本地开发账号体系（register|login|me）改在链尾按 ZERVI_DEV_AUTH 条件注册；
        // 关闭时不注册 ⇒ /v1/auth/* 落 fallback → :5200（looma 真账号面）。见链尾注释。
        // 本地画像：开关打开时读 game_profiles；关闭时仍转 :5200。
        .route("/v1/game/profile", get(game_profile::profile))
        .route("/v1/game/profile-sync", post(game_profile::sync))
        // 任务完成：开关打开时落 mission_completions；关闭时仍转 :5200。
        .route(
            "/v1/game/mission-complete",
            post(game_profile::mission_complete),
        )
        // HR 画像分享：开关打开时写 share_codes；关闭时仍转 :5200。
        .route("/v1/referral/create", post(referral::create))
        .route(
            "/v1/referral/profile-view/:code",
            get(referral::profile_view),
        )
        // 结果页签发分享链接前要先记下 profile_share 同意。
        .route("/v1/compliance/consent/status", get(consent::status))
        .route("/v1/compliance/consent/grant", post(consent::grant))
        // ── resume-service · /v1/resume/* (15) ──────────────────────────
        // 静态段优先于 :resume_id（契约 path_design.literal_before_param）：
        // templates / blacklist 必须显式注册，不能落进 :resume_id 通配。
        .route("/v1/resume/parse", any(route_to_resume_service))
        .route("/v1/resume/upload", any(route_to_resume_service))
        .route("/v1/resume/ingest", any(route_to_resume_service))
        .route("/v1/resume/improve", any(route_to_resume_service))
        .route("/v1/resume/list", any(route_to_resume_service))
        .route("/v1/resume/templates", any(route_to_resume_service))
        .route("/v1/resume/analysis", any(route_to_resume_service))
        // 招聘会在线简历 / 评分在 job-service（同一份 Postgres），必须先于 :resume_id。
        .route("/v1/resume/online", any(route_to_job_service))
        .route("/v1/resume/score", any(route_to_job_service))
        // 屏蔽企业三条：GET/POST 同段 + DELETE 子段（:item_id 与 :resume_id 不同层级，不冲突）
        .route("/v1/resume/blacklist", any(route_to_resume_service))
        .route(
            "/v1/resume/blacklist/:item_id",
            any(route_to_resume_service),
        )
        .route("/v1/resume/:resume_id", any(route_to_resume_service))
        // 两段路径不会被单段 :resume_id 匹配（段数不同），必须显式注册，
        // 否则 /v1/resume/5/permission 直接落 fallback。
        .route(
            "/v1/resume/:resume_id/permission",
            any(route_to_resume_service),
        )
        // ── job-service · /v1/jobs/* (9) ────────────────────────────────
        // #12 根路径：looma 侧 strict_slashes=False（/v1/jobs 与 /v1/jobs/ 都收）；
        // 尾斜杠版本轮落 fallback → :5200，行为仍与 looma 一致。
        .route("/v1/jobs", any(route_to_job_service))
        .route("/v1/jobs/list", any(route_to_job_service))
        .route("/v1/jobs/upload", any(route_to_job_service))
        .route("/v1/jobs/parse", any(route_to_job_service))
        .route("/v1/jobs/match", any(route_to_job_service))
        .route("/v1/jobs/jd-match", any(route_to_job_service))
        .route("/v1/jobs/jd-match/:match_id", any(route_to_job_service))
        .route("/v1/jobs/jd-deep-match", any(route_to_job_service))
        .route("/v1/jobs/search", any(route_to_job_service))
        .route("/v1/jobs/seed-demo", any(route_to_job_service))
        .route("/v1/jobs/recommend", any(route_to_job_service))
        .route("/v1/jobs/seeking/windows", any(route_to_job_service))
        .route("/v1/jobs/seeking/start", any(route_to_job_service))
        .route("/v1/jobs/seeking/stop", any(route_to_job_service))
        .route("/v1/jobs/seeking/status", any(route_to_job_service))
        .route("/v1/jobfair/check-in", any(route_to_job_service))
        .route("/v1/jobs/:job_id", any(route_to_job_service))
        .route("/v1/jobfair/events", any(route_to_job_service))
        .route("/v1/jobfair/events/:event_id", any(route_to_job_service))
        .route(
            "/v1/jobfair/events/:event_id/close",
            any(route_to_job_service),
        )
        .route(
            "/v1/jobfair/events/:event_id/open",
            any(route_to_job_service),
        )
        .route(
            "/v1/jobfair/events/:event_id/members",
            any(route_to_job_service),
        )
        .route(
            "/v1/jobfair/events/:event_id/companies",
            any(route_to_job_service),
        )
        .route(
            "/v1/jobfair/events/:event_id/sessions/:session_id",
            any(route_to_job_service),
        )
        // 招聘会求职者面（企业 / 预约 / 收藏 / 反馈 / 服务记录）→ job-service。
        .route("/v1/companies", any(route_to_job_service))
        .route("/v1/companies/:company_id/jobs", any(route_to_job_service))
        .route("/v1/appointments/sessions", any(route_to_job_service))
        .route("/v1/appointments/mine", any(route_to_job_service))
        .route("/v1/appointments", any(route_to_job_service))
        .route("/v1/favorites", any(route_to_job_service))
        .route("/v1/feedback", any(route_to_job_service))
        .route("/v1/service-records", any(route_to_job_service))
        // ── job-service · /v1/job-posts (5) ──  双轨 B 轨入口
        .route("/v1/job-posts", any(route_to_job_service))
        .route("/v1/job-posts/:post_id", any(route_to_job_service))
        .route("/v1/job-posts/:post_id/matches", any(route_to_job_service))
        // ── application-service · /v1/application/* (5) ─────────────────
        .route("/v1/application", any(route_to_application_service))
        .route(
            "/v1/application/:application_id",
            any(route_to_application_service),
        )
        .route(
            "/v1/application/:application_id/report",
            any(route_to_application_service),
        )
        // #27 D6：跨前缀路径 `/v1/jobs/<job_id>/applications` → application-service
        //（matchit 中 param 分支比 wildcard/static 兄弟节点独立建树，与 `/v1/jobs/:job_id` 不冲突）
        .route(
            "/v1/jobs/:job_id/applications",
            any(route_to_application_service),
        )
        // ── company-service · /v1/enterprise/* (8) ──────────────────────
        // 对外路径用 looma 的 enterprise 命名；crate 名保持 company-service（已拍板不改）
        // 端口挪到 :3010（2026-11-12）：:3006 被 FlexJob 树的 company-service 占用，
        // 其路由形态不同（短路径、无 /v1/enterprise 面），企业面打过去只会得到空正文 404。
        .route("/v1/enterprise/create", any(route_to_enterprise_service))
        .route("/v1/enterprise/join", any(route_to_enterprise_service))
        .route("/v1/enterprise/profile", any(route_to_enterprise_service))
        .route(
            "/v1/enterprise/candidates",
            any(route_to_enterprise_service),
        )
        .route(
            "/v1/enterprise/candidate/:candidate_id",
            any(route_to_enterprise_service),
        )
        .route(
            "/v1/enterprise/candidates/import-share",
            any(route_to_enterprise_service),
        )
        .route(
            "/v1/enterprise/candidates/add",
            any(route_to_enterprise_service),
        )
        .route(
            "/v1/enterprise/contact-sales",
            any(route_to_enterprise_service),
        )
        // ── payment-service · /v1/payment/apple/* (3) ───────────────────
        // Apple IAP（2026-10-21 由 feat/apple-iap 合入主线）→ payment-service :3009。
        //
        // ⚠️ **`/v1/payment/` 前缀现在是分裂的，勿假定同源**：
        //   · `/v1/payment/apple/*`  → 本仓 payment-service :3009（PostgreSQL）
        //   · `/v1/payment/*` 其余   → fallback looma :5200（SQLite，微信/Stripe/
        //                              PayPal/Airwallex/华为 IAP，**不含 Apple**）
        // 两侧数据不互通，Apple 支付成功后写 PG，looma 的 status 查 SQLite 仍为 free。
        // 详见文件顶部 `LOOMA_LEGACY_PORT` 处的说明。
        //
        // 转发遵循 D2 口径保留完整 path+query，故网关对外路径与 payment-service
        // 内部路由逐字相同（/v1/payment/apple/verify 等）。
        // Apple 的 webhook 由 App Store 服务器回调，无网关鉴权头 —— 鉴权在
        // payment-service 内部按 Apple 签名校验收口（与网关「不在网关裁决」口径一致）。
        .route("/v1/payment/apple/webhook", any(route_to_payment_service))
        .route("/v1/payment/apple/verify", any(route_to_payment_service))
        .route("/v1/payment/apple/restore", any(route_to_payment_service))
        // ── 过渡期 /api/v1/* 通路（main 侧既有，非 looma 35 端点口径）──────
        // 合并说明：上面的 /v1/* 是新口径（10-16 拍板），但 auth / user /
        // upload / slice 这几个 Blueprint 尚未迁到 /v1/*，GFCC 终端仍在打
        // /api/v1/slice/*。原 #8 分支重写路由表时把整段 /api/v1/* 删掉了，
        // 那会让终端 job_match 通路静默失效 ⇒ 此处显式补回。
        // *path 不做抽取由 handler 自行处理，`any()` 仍可匹配。
        .route("/api/v1/auth/*path", any(route_to_auth_service))
        .route("/api/v1/user/*path", any(route_to_user_service))
        .route("/api/v1/resume/*path", any(route_to_resume_service))
        .route("/api/v1/job/*path", any(route_to_job_service))
        .route(
            "/api/v1/application/*path",
            any(route_to_application_service),
        )
        .route("/api/v1/slice/*path", any(route_to_jobfirst_slice))
        .route("/api/v1/company/*path", any(route_to_company_service))
        .route("/api/v1/upload/*path", any(route_to_upload_service))
        // FlexJob 面保留：flexjob-service（:3008，本地由 FlexJob 树构建运行）。
        // 缺这条会让工人页 / 企业侧的 /api/v1/flexjob/* 落 fallback 打到 looma :5200 变 404。
        .route("/api/v1/flexjob/*path", any(route_to_flexjob_service))
        .route("/api/*path", any(route_to_legacy_backend))
        // ── 其余 looma Blueprint（poetry / game / trust / compliance /
        //    reports / ...）→ 仍在 :5200 ────────────────────────────────
        //    payment 已不再此列 —— 见上方 /v1/payment/apple/* 直通路由。
        .fallback(route_to_legacy_backend);

    // ── 本地开发账号体系（邮箱 + 密码，ZERVI_DEV_AUTH=1 才注册）────────
    // 生产走 Supabase Auth。开关关闭时不注册这三条静态路由 ⇒
    // /v1/auth/register|login|me 落 fallback → :5200（looma 真账号面），
    // 小程序 devtools 的 wechat 自动登录 / bind / login 链路因此始终可达
    // （Surface 联调 2026-11-12：此前关闭时静态路由挡成 404/503，阻断自动登录）。
    // 注意：条件追加必须在 .layer(cors) 之前，否则本地账号路由缺 CORS。
    let router = if crate::local_auth::dev_auth_enabled() {
        router
            .route("/v1/auth/register", post(local_auth::register))
            .route("/v1/auth/login", post(local_auth::login))
            .route("/v1/auth/me", get(local_auth::me))
            // iOS 冷启动校验与小程序 authApi.profile() 打的是 /v1/auth/profile
            //（字段对齐 looma 233e2ca）。dev-auth 关闭时不注册这条，
            // 仍落 fallback → :5200 真账号面，与上面三条同口径。
            .route("/v1/auth/profile", get(local_auth::me))
            .route("/v1/auth/wechat", post(local_auth::wechat))
    } else {
        router
    };

    Ok(router.layer(cors).with_state(state))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 加载仓库根 .env（不覆盖已存在的环境变量）：
    // JWT_SECRET / DATABASE_URL 等既被 tatha 鉴权用到，也被本地账号体系用到。
    let _ = dotenvy::dotenv();

    // 初始化日志
    tracing_subscriber::fmt()
        .with_target(false)
        .compact()
        .init();

    info!("🚀 Starting ADIRP API Gateway...");
    if matches!(
        std::env::var("ZERVI_DEV_AUTH").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    ) {
        info!("🔑 本地开发账号体系已启用：/v1/auth/register|login|me|wechat、game profile、profile_share（生产请用 Supabase Auth）");
    }

    let app = app()?;

    // 启动服务器（默认 3333；GATEWAY_PORT 可覆盖，Windows 保留端口冲突时用）
    let port: u16 = std::env::var("GATEWAY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3333);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    info!("✅ API Gateway listening on http://{}", addr);
    info!("📍 Consul: http://localhost:8500");
    info!("🔍 Routes (looma /v1/* contract, 35 endpoints + gateway-owned):");
    info!("   - /health                    -> Health check");
    info!("   - /v1/ask                    -> gateway local career answer");
    info!("   - /v1/mbti                   -> tatha /v1/mbti/analyze (analyzer + career table, open w/ service-token fallback)");
    info!("   - /v1/auth/verify            -> token introspection for tatha");
    info!("   - /v1/auth/register|login|me -> local dev auth (ZERVI_DEV_AUTH=1)");
    info!("   - /v1/game/profile|profile-sync|mission-complete -> game_profiles/mission_completions when ZERVI_DEV_AUTH=1, else :5200");
    info!("   - /v1/referral/create|profile-view -> share_codes when ZERVI_DEV_AUTH=1, else :5200");
    info!("   - /v1/compliance/consent/status|grant -> consents when ZERVI_DEV_AUTH=1, else :5200");
    info!("   - /v1/resume/*          (15) -> resume-service");
    info!("   - /v1/jobs/*            (9)  -> job-service");
    info!("   - /v1/job-posts*        (5)  -> job-service (双轨 B)");
    info!("   - /v1/application/*     (5)  -> application-service");
    info!("   - /v1/jobs/:id/applications  -> application-service (D6 跨前缀)");
    info!("   - /v1/enterprise/*      (8)  -> company-service");
    info!("   - /v1/payment/apple/*   (3)  -> payment-service :3009 (Apple IAP)");
    info!(
        "   - * (fallback)               -> looma legacy :{}",
        LOOMA_LEGACY_PORT
    );

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

async fn jobfair_checkin_page() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!("../static/jobfair-checkin.html"))
}

async fn health_check() -> &'static str {
    "OK - API Gateway is running"
}

// ── 路由处理函数 ───────────────────────────────────────────────────────────

async fn route_to_resume_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service(&state, "resume-service", 3003, req).await
}

async fn route_to_job_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service(&state, "job-service", 3004, req).await
}

async fn route_to_application_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service(&state, "application-service", 3005, req).await
}

/// FlexJob 面（`/api/v1/company/*`）：FlexJob 树 company-service :3006（短路径）。
async fn route_to_company_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service_short(&state, "company-service", 3006, req, "/api/v1/company").await
}

/// 企业面（`/v1/enterprise/*`，8 条）：zervi-rust company-service，跑在 :3010
/// （`COMPANY_PORT=3010`）。默认 3006 被 FlexJob 树同 crate 名服务占用，
/// 2026-11-12 拍板企业路由整体让开；转发保留完整 path（该服务自身即 /v1/enterprise/*）。
async fn route_to_enterprise_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service(&state, "company-service", 3010, req).await
}

/// Apple 内购支付（paywall / 收据校验 / 订阅恢复）→ payment-service :3009。
///
/// 端口 3009 由 payment-service 启动日志实测确认（`payment-service listening
/// on 0.0.0.0:3009`），不是从既有文档推得 —— 早期笔记里写的 3006/3005 均与
/// company / application-service 冲突。
async fn route_to_payment_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service(&state, "payment-service", 3009, req).await
}

// ── 以下服务本轮不注册（对应 Blueprint 仍在 looma :5200，注册会抢走 looma 端点）──
//    auth-service  → looma auth_bp 仍在 :5200（仅 /v1/auth/verify 由网关自有）
//    user-service  → looma 无独立 user 路由组
//    upload-service→ looma 的上传在 /v1/resume/upload、/v1/jobs/upload（属 resume/job 域）
//    jobfirst-slice → 非 35 端点，端口已从 3005 让到 3008（解 D7 冲突），待后续轮次
//    保留实现供后续接入。

#[allow(dead_code)]
async fn route_to_auth_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service_short(&state, "auth-service", 3001, req, "/api/v1/auth").await
}

#[allow(dead_code)]
async fn route_to_user_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service_short(&state, "user-service", 3002, req, "/api/v1/user").await
}

/// `/api/v1/slice/*` —— JobFirst M0 Slice（收件箱），终端侧 job_match 适配器入口。
///
/// 与 `/v1/ask` 共用 `authenticate_and_stamp`：先验 token，再注入
/// `X-Actor-Sub`（原始 sub）与 `X-User-Id`（sha256(sub)）。此前这条路由是
/// **纯透传**：匿名也能写简历、读收件箱，且下游拿不到任何身份 ——
/// GFCC 1.3.0 要求 `job_match` 结果只能以 `weight: auxiliary` 喂
/// `identity.capability_trace`，没有 actor 就无法归因，适配器等于不可用。
///
/// 合并说明（PR #8 × main）：main 原先手工把 query 拼回 path 再传给下游，
/// 是因为当时的 `route_to_service` 会丢 query；本分支合并后采信 main.rs 底部
/// `route_to_service` 的 D2 口径 —— 内部统一保留**完整原始 path+query**，
/// 因此此处不再提取 `Path`，直接透传 `req` 即可，语义与旧实现等价。
async fn route_to_jobfirst_slice(State(state): State<AppState>, mut req: Request) -> Response {
    if let Err(resp) = tatha::authenticate_and_stamp(&mut req).await {
        tracing::warn!("🚫 /api/v1/slice rejected: no identity");
        return *resp;
    }
    // D7：端口让到 3008，避免与 application-service（3005）撞车。
    route_to_service(&state, "jobfirst-slice-service", 3008, req).await
}

#[allow(dead_code)]
async fn route_to_upload_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service_short(&state, "upload-service", 3007, req, "/api/v1/upload").await
}

/// FlexJob 面（工人页 / 企业侧）：flexjob-service 本地跑在 :3008（FlexJob 树构建）。
/// 与 jobfirst-slice 同端口 —— 本机以在听的那个为准，网关不区分。
async fn route_to_flexjob_service(State(state): State<AppState>, req: Request) -> Response {
    route_to_service_short(&state, "flexjob-service", 3008, req, "/api/v1/flexjob").await
}

/// 兜底：转发到 looma 单体后端（:5200），**保留完整原始 path+query**。
pub(crate) async fn route_to_legacy_backend(
    State(state): State<AppState>,
    req: Request,
) -> Response {
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let fallback_url = format!("http://localhost:{}{}", LOOMA_LEGACY_PORT, path_and_query);
    info!("🔄 Routing to looma legacy backend: {}", fallback_url);
    proxy_request(&state.http_client, &fallback_url, req).await
}

// ── 核心服务发现和路由逻辑 ─────────────────────────────────────────────────

/// 转发到注册在 Consul 的服务；Consul 未命中时回落到 localhost:{fallback_port}。
///
/// **D2 关键**：转发保留**完整原始 path+query**（早前实现取 `Path(path)` 后
/// `format!("{}/{}", url, path)` 会剥掉 `/v1/xxx` 前缀，导致下游只能收到 `/parse`，
/// 服务内路由无法与 looma 对齐）。
async fn route_to_service(
    state: &AppState,
    service_name: &str,
    fallback_port: u16,
    req: Request,
) -> Response {
    // 保留完整原始 path + query
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());

    // 1. 从 Consul 发现服务
    let service_url = match state.service_discovery.discover_service(service_name).await {
        Ok(Some(url)) => {
            info!("✅ Discovered {} at {}", service_name, url);
            url
        }
        Ok(None) => {
            warn!(
                "⚠️  Service {} not found in Consul, using fallback localhost:{}",
                service_name, fallback_port
            );
            format!("http://localhost:{}", fallback_port)
        }
        Err(e) => {
            error!("❌ Failed to discover service {}: {}", service_name, e);
            format!("http://localhost:{}", fallback_port)
        }
    };

    // 2. 构建完整 URL（保留完整路径，不剥前缀）
    let target_url = format!("{}{}", service_url.trim_end_matches('/'), path_and_query);
    info!("🔄 Proxying to: {}", target_url);

    // 3. 转发请求（Authorization 原样透传，网关不做身份裁定）
    proxy_request(&state.http_client, &target_url, req).await
}

/// FlexJob 面变体：下游服务是**短路径路由**（如 auth-service 的 `/login/password`、
/// flexjob-service 的 `/tasks`），转发前剥掉 `/api/v1/<svc>` 前缀。
/// 与 `route_to_service` 的差异仅此一处；Consul 发现 / fallback / 透传口径一致。
/// （旧 FlexJob 网关即此行为；zervi-rust 网关 2026-11-12 接管 :3333 时为兼容工人页补齐。）
async fn route_to_service_short(
    state: &AppState,
    service_name: &str,
    fallback_port: u16,
    req: Request,
    prefix: &'static str,
) -> Response {
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let stripped = path_and_query
        .strip_prefix(prefix)
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            warn!("⚠️  {} 未匹配前缀 {}，按原样转发", path_and_query, prefix);
            path_and_query.clone()
        });

    let service_url = match state.service_discovery.discover_service(service_name).await {
        Ok(Some(url)) => {
            info!("✅ Discovered {} at {}", service_name, url);
            url
        }
        Ok(None) => {
            warn!(
                "⚠️  Service {} not found in Consul, using fallback localhost:{}",
                service_name, fallback_port
            );
            format!("http://localhost:{}", fallback_port)
        }
        Err(e) => {
            error!("❌ Failed to discover service {}: {}", service_name, e);
            format!("http://localhost:{}", fallback_port)
        }
    };

    let target_url = format!("{}{}", service_url.trim_end_matches('/'), stripped);
    info!("🔄 Proxying to: {}", target_url);
    proxy_request(&state.http_client, &target_url, req).await
}

/// 这些头由本进程重新生成。原样转发 `expect` / `transfer-encoding` / `content-length`
/// 会让下游按已经解码完的正文再等 100-continue 或下一个 chunk，小文件也会一直挂着。
fn forwarded_request_header(name: &str) -> bool {
    !matches!(
        name,
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "expect"
            | "content-length"
    )
}

fn gateway_error(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        format!(r#"{{"error":"{error}","message":"{message}"}}"#),
    )
        .into_response()
}

// HTTP 代理实现
async fn proxy_request(client: &Client, target_url: &str, req: Request) -> Response {
    let method = req.method().clone();
    let headers = req.headers().clone();
    let body = req.into_body();

    // 读取请求体。客户端停在请求头后不再传正文时，不能无期限占用这条连接。
    let body_bytes = match tokio::time::timeout(
        Duration::from_secs(30),
        axum::body::to_bytes(body, 32 * 1024 * 1024),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            error!("Failed to read request body: {}", e);
            return gateway_error(StatusCode::BAD_REQUEST, "bad_request", "读取上传内容失败");
        }
        Err(_) => {
            error!("Timed out reading request body for {}", target_url);
            return gateway_error(
                StatusCode::REQUEST_TIMEOUT,
                "upload_timeout",
                "上传内容未在时限内传完",
            );
        }
    };

    // 转换 method 为 reqwest 的 Method
    let reqwest_method = match method.as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "DELETE" => reqwest::Method::DELETE,
        "PATCH" => reqwest::Method::PATCH,
        "HEAD" => reqwest::Method::HEAD,
        "OPTIONS" => reqwest::Method::OPTIONS,
        _ => {
            error!("Unsupported method: {}", method);
            return gateway_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "不支持的请求方法",
            );
        }
    };

    // 构建 reqwest 请求
    let mut req_builder = client.request(reqwest_method, target_url);

    // 复制 headers（跳过不应转发的）
    // 注意：Authorization **原样透传** —— 网关不注入 X-User-Id / X-User-Tier，
    // 由服务层按 looma `require_auth`/`optional_auth` 语义收口到 users.id。
    for (name, value) in headers.iter() {
        let name_str = name.as_str();
        if forwarded_request_header(name_str) {
            if let Ok(value_str) = value.to_str() {
                req_builder = req_builder.header(name_str, value_str);
            }
        }
    }

    // 添加请求体
    req_builder = req_builder.body(body_bytes.to_vec());

    // 发起代理请求
    let proxy_resp = match req_builder.send().await {
        Ok(resp) => resp,
        Err(e) => {
            error!("Proxy request failed: {}", e);
            return gateway_error(
                StatusCode::BAD_GATEWAY,
                "bad_gateway",
                "简历服务暂时没有响应",
            );
        }
    };

    // 获取状态码
    let status_code = proxy_resp.status().as_u16();
    let axum_status =
        StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

    // 读取响应体
    let response_body = match proxy_resp.bytes().await {
        Ok(bytes) => bytes,
        Err(e) => {
            error!("Failed to read response body: {}", e);
            return gateway_error(
                StatusCode::BAD_GATEWAY,
                "bad_gateway",
                "简历服务的响应没有读完",
            );
        }
    };

    // 构建响应
    let mut response = Response::new(Body::from(response_body));
    *response.status_mut() = axum_status;

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::sync::Mutex;

    // ── 测试夹具 ──
    //
    // env 是**进程级全局**（`verify_bearer` 直接读 `GATEWAY_JWT_SECRET` 等），
    // JWKS 缓存同样是进程级 `static`。两者叠加 ⇒ 用例并行会互相干扰，
    // 故所有端到端用例共用一个锁串行执行。

    const HS_SECRET: &str = "unit-test-secret-do-not-use-in-prod";

    /// 测试专用 ES256 密钥（公开无害，仅用于本地回归）。
    const ES_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgxSRWiH1RaEPWQvPj\nOAX/JhWJq/DkzL1ceWTPuyjHR+2hRANCAASazzfzCWyyvQ1GF/9g0Yz2gHFXrd9m\nM5PXNxSUHoPaWrqKEBtX1MznaZs3/bMjMys7ZhqfxiY4SlUTilsdS/31\n-----END PRIVATE KEY-----\n";
    const ES_KID: &str = "test-es256-key";
    const ES_JWKS: &str = r#"{"keys":[{"kty":"EC","crv":"P-256","kid":"test-es256-key","x":"ms838wlssr0NRhf_YNGM9oBxV63fZjOT1zcUlB6D2lo","y":"uooQG1fUzOdpmzf9syMzKztmGp_GJjhKVROKWx1L_fU","alg":"ES256","use":"sig"}]}"#;

    static ENV_LOCK: Mutex<()> = Mutex::const_new(());

    /// 起一个临时 server，返回其 base URL（端口由 OS 分配）。
    async fn spawn(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test listener should bind to an ephemeral port");
        let addr = listener
            .local_addr()
            .expect("bound test listener should report its local address");
        tokio::spawn(async move {
            axum::serve(listener, router)
                .await
                .expect("test server should keep serving");
        });
        format!("http://{}", addr)
    }

    /// mock JWKS 端点，并对每次拉取计数（用于验证「不放大出网」）。
    fn jwks_router(counter: Arc<AtomicUsize>) -> Router {
        Router::new().route(
            "/jwks.json",
            axum::routing::get(move || {
                let c = counter.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    ([(header::CONTENT_TYPE, "application/json")], ES_JWKS)
                }
            }),
        )
    }

    /// mock 上游：把**实际收到的头**回显成 JSON。
    /// 「注入了什么」因此是观测值，不是推断值。
    fn echo_router() -> Router {
        Router::new()
            .route(
                "/v1/ask",
                any(|req: Request| async move {
                    let mut map = serde_json::Map::new();
                    for (k, v) in req.headers().iter() {
                        map.insert(
                            k.as_str().to_string(),
                            json!(v.to_str().unwrap_or("<binary>").to_string()),
                        );
                    }
                    Json(Value::Object(map))
                }),
            )
            .route(
                "/v1/mbti/analyze",
                any(|req: Request| async move {
                    Json(json!({
                        "path": req.uri().path(),
                        "has_auth": req.headers().get(header::AUTHORIZATION).is_some(),
                        "auth": req.headers().get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                    }))
                }),
            )
    }

    fn now_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after the Unix epoch")
            .as_secs() as i64
    }

    /// 造 HS256 token（header 无 kid ⇒ 不会触发 JWKS 轨）。
    fn hs_token(sub: &str, email: Option<&str>, tier: Option<&str>, ttl: i64) -> String {
        let now = now_secs();
        let mut claims = serde_json::Map::new();
        claims.insert("sub".into(), json!(sub));
        claims.insert("aud".into(), json!("authenticated"));
        claims.insert("iat".into(), json!(now));
        claims.insert("exp".into(), json!(now + ttl));
        if let Some(e) = email {
            claims.insert("email".into(), json!(e));
        }
        if let Some(t) = tier {
            claims.insert("tier".into(), json!(t));
        }
        encode(
            &Header::new(Algorithm::HS256),
            &Value::Object(claims),
            &EncodingKey::from_secret(HS_SECRET.as_bytes()),
        )
        .expect("test JWT should encode")
    }

    /// 造 ES256 token（带 kid ⇒ 走 JWKS 轨）。
    fn es_token(sub: &str, aud: &str, kid: Option<&str>) -> String {
        let now = now_secs();
        let mut header = Header::new(Algorithm::ES256);
        if let Some(k) = kid {
            header.kid = Some(k.to_string());
        }
        let claims = json!({
            "sub": sub,
            "email": "es@example.com",
            "tier": "pro",
            "aud": aud,
            "iat": now,
            "exp": now + 3600,
        });
        encode(
            &header,
            &claims,
            &EncodingKey::from_ec_pem(ES_PEM.as_bytes()).expect("test ES256 PEM should parse"),
        )
        .expect("test ES256 JWT should encode")
    }

    // ── 用例 ──

    #[tokio::test]
    async fn hs256_valid_token_is_accepted() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);
        std::env::remove_var("GATEWAY_JWKS_URL");

        let gw = spawn(app().expect("gateway app should build")).await;
        let resp = reqwest::Client::new()
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!(
                    "Bearer {}",
                    hs_token("s1", Some("a@b.com"), Some("pro"), 3600)
                ),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(resp.status().as_u16(), 200);
    }

    #[tokio::test]
    async fn forged_and_expired_tokens_are_rejected() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);
        std::env::remove_var("GATEWAY_JWKS_URL");

        let gw = spawn(app().expect("gateway app should build")).await;
        let client = reqwest::Client::new();

        let r = client
            .get(format!("{}/v1/auth/verify", gw))
            .header("authorization", "Bearer bogus")
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 401, "伪造 token 应 401");

        let r = client
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!("Bearer {}", hs_token("s1", None, None, -600)),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 401, "过期 token 应 401");
    }

    /// HS384 属 HMAC 族但不在白名单内 —— ADR 只提 HS256 轨，其余一律拒。
    #[tokio::test]
    async fn hs384_is_rejected() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);
        std::env::remove_var("GATEWAY_JWKS_URL");

        let now = now_secs();
        let claims = json!({"sub": "s1", "aud": "authenticated", "iat": now, "exp": now + 3600});
        let tok = encode(
            &Header::new(Algorithm::HS384),
            &claims,
            &EncodingKey::from_secret(HS_SECRET.as_bytes()),
        )
        .expect("test JWT should encode");

        let gw = spawn(app().expect("gateway app should build")).await;
        let r = reqwest::Client::new()
            .get(format!("{}/v1/auth/verify", gw))
            .header("authorization", format!("Bearer {}", tok))
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 401);
    }

    /// `/v1/mbti` 不要求 token，转发到 Tatha `POST /v1/mbti/analyze`；
    /// 匿名调用注入 `TATHA_SERVICE_TOKEN` 兜底（本地 dev 栈 Tatha 鉴权）。
    #[tokio::test]
    async fn mbti_anonymous_injects_service_token() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("GATEWAY_JWKS_URL");
        let upstream = spawn(echo_router()).await;
        std::env::set_var("TATHA_BASE_URL", &upstream);
        std::env::set_var("TATHA_SERVICE_TOKEN", "svc-mbti");

        let gw = spawn(app().expect("gateway app should build")).await;
        let body: Value = reqwest::Client::new()
            .post(format!("{}/v1/mbti", gw))
            .body(r#"{"text":"独立思考，注重逻辑和计划"}"#)
            .header("content-type", "application/json")
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .json()
            .await
            .expect("HTTP response body should decode as JSON");

        assert_eq!(
            body.get("path").and_then(|v| v.as_str()),
            Some("/v1/mbti/analyze")
        );
        assert_eq!(
            body.get("auth").and_then(|v| v.as_str()),
            Some("Bearer svc-mbti")
        );
    }

    /// 客户端自带 Authorization → 原样透传（生产按真实身份计量），不被服务 token 覆盖。
    #[tokio::test]
    async fn mbti_passthrough_client_authorization() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("GATEWAY_JWKS_URL");
        let upstream = spawn(echo_router()).await;
        std::env::set_var("TATHA_BASE_URL", &upstream);
        std::env::set_var("TATHA_SERVICE_TOKEN", "svc-mbti");

        let gw = spawn(app().expect("gateway app should build")).await;
        let body: Value = reqwest::Client::new()
            .post(format!("{}/v1/mbti", gw))
            .body(r#"{"text":"我习惯独立思考"}"#)
            .header("content-type", "application/json")
            .header("authorization", "Bearer user-token-1")
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .json()
            .await
            .expect("HTTP response body should decode as JSON");

        assert_eq!(
            body.get("path").and_then(|v| v.as_str()),
            Some("/v1/mbti/analyze")
        );
        assert_eq!(
            body.get("auth").and_then(|v| v.as_str()),
            Some("Bearer user-token-1")
        );
    }

    /// `TATHA_SERVICE_TOKEN` 未配置且匿名 → 不注入 Authorization，仍转发（生产由 Tatha 拒绝）。
    #[tokio::test]
    async fn mbti_anonymous_without_service_token_forwards_bare() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("GATEWAY_JWKS_URL");
        let upstream = spawn(echo_router()).await;
        std::env::set_var("TATHA_BASE_URL", &upstream);
        std::env::remove_var("TATHA_SERVICE_TOKEN");

        let gw = spawn(app().expect("gateway app should build")).await;
        let body: Value = reqwest::Client::new()
            .post(format!("{}/v1/mbti", gw))
            .body(r#"{"text":"我习惯独立思考，注重逻辑"}"#)
            .header("content-type", "application/json")
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .json()
            .await
            .expect("HTTP response body should decode as JSON");

        assert_eq!(
            body.get("path").and_then(|v| v.as_str()),
            Some("/v1/mbti/analyze")
        );
        assert_eq!(body.get("has_auth").and_then(|v| v.as_bool()), Some(false));
    }

    const ASK_SECRET: &str = "ask-test-secret";

    fn looma_token() -> String {
        std::env::set_var("JWT_SECRET", ASK_SECRET);
        let now = now_secs();
        let claims = json!({
            "sub": "ask-user",
            "iss": "looma",
            "iat": now,
            "exp": now + 3600,
            "role": "user",
            "tier": "free",
        });
        encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(ASK_SECRET.as_bytes()),
        )
        .expect("test JWT should encode")
    }

    /// 问答由网关自己回答，不转发到 Tatha / looma。未登录不能打到本机模型。
    #[tokio::test]
    async fn ask_rejects_anonymous() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("JWT_SECRET", ASK_SECRET);
        std::env::set_var("OLLAMA_HOST", "http://127.0.0.1:1");
        let gw = spawn(app().expect("gateway app should build")).await;
        let status = reqwest::Client::new()
            .post(format!("{}/v1/ask", gw))
            .json(&json!({"query": "怎么准备简历"}))
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .status();
        assert_eq!(status.as_u16(), 401);
    }

    #[tokio::test]
    async fn ask_returns_answer_without_upstream() {
        let _g = ENV_LOCK.lock().await;
        std::env::remove_var("TATHA_BASE_URL");
        std::env::set_var("OLLAMA_HOST", "http://127.0.0.1:1");
        let token = looma_token();
        let gw = spawn(app().expect("gateway app should build")).await;
        let body: Value = reqwest::Client::new()
            .post(format!("{}/v1/ask", gw))
            .header("authorization", format!("Bearer {token}"))
            .json(&json!({"query": "怎么准备简历"}))
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .json()
            .await
            .expect("HTTP response body should decode as JSON");
        let answer = body.get("answer").and_then(|v| v.as_str()).unwrap_or("");
        assert!(!answer.is_empty(), "answer 不能空: {body}");
        assert!(body.get("sources").and_then(|v| v.as_array()).is_some());
    }

    #[tokio::test]
    async fn ask_rejects_empty_query() {
        let _g = ENV_LOCK.lock().await;
        let token = looma_token();
        let gw = spawn(app().expect("gateway app should build")).await;
        let status = reqwest::Client::new()
            .post(format!("{}/v1/ask", gw))
            .header("authorization", format!("Bearer {token}"))
            .json(&json!({"query": ""}))
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .status();
        assert_eq!(status.as_u16(), 400);
    }

    #[tokio::test]
    async fn ask_accepts_message_alias() {
        let _g = ENV_LOCK.lock().await;
        std::env::set_var("OLLAMA_HOST", "http://127.0.0.1:1");
        let token = looma_token();
        let gw = spawn(app().expect("gateway app should build")).await;
        let body: Value = reqwest::Client::new()
            .post(format!("{}/v1/ask", gw))
            .header("authorization", format!("Bearer {token}"))
            .json(&json!({"message": "招聘会在哪看企业"}))
            .send()
            .await
            .expect("HTTP request to the test server should succeed")
            .json()
            .await
            .expect("HTTP response body should decode as JSON");
        assert!(body
            .get("answer")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("招聘会"));
    }

    /// ES256（Supabase 原生形态）：mock JWKS + 本地 P-256 密钥端到端验证。
    #[tokio::test]
    async fn es256_valid_token_is_accepted() {
        let _g = ENV_LOCK.lock().await;
        tatha::reset_jwks_cache();

        let counter = Arc::new(AtomicUsize::new(0));
        let jwks_url = format!("{}/jwks.json", spawn(jwks_router(counter.clone())).await);
        std::env::set_var("GATEWAY_JWKS_URL", &jwks_url);
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);

        let gw = spawn(app().expect("gateway app should build")).await;
        let r = reqwest::Client::new()
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!(
                    "Bearer {}",
                    es_token("es-sub-1", "authenticated", Some(ES_KID))
                ),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 200, "ES256 合法 token 应 200");
    }

    /// JWKS 轨校验 `aud=authenticated`（对齐 looma 口径）。
    #[tokio::test]
    async fn es256_wrong_audience_is_rejected() {
        let _g = ENV_LOCK.lock().await;
        tatha::reset_jwks_cache();

        let counter = Arc::new(AtomicUsize::new(0));
        let jwks_url = format!("{}/jwks.json", spawn(jwks_router(counter.clone())).await);
        std::env::set_var("GATEWAY_JWKS_URL", &jwks_url);
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);

        let gw = spawn(app().expect("gateway app should build")).await;
        let r = reqwest::Client::new()
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!(
                    "Bearer {}",
                    es_token("es-sub-1", "someone-else", Some(ES_KID))
                ),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 401);
    }

    /// 防放大（评审第 1 条 / 手测 #13）：构造随机 kid 连打，
    /// 缓存新鲜时命中节流 ⇒ 一次都不该出网。
    #[tokio::test]
    async fn forged_kid_does_not_amplify_jwks_fetches() {
        let _g = ENV_LOCK.lock().await;
        tatha::reset_jwks_cache();

        let counter = Arc::new(AtomicUsize::new(0));
        let jwks_url = format!("{}/jwks.json", spawn(jwks_router(counter.clone())).await);
        std::env::set_var("GATEWAY_JWKS_URL", &jwks_url);
        std::env::set_var("GATEWAY_JWT_SECRET", HS_SECRET);

        let gw = spawn(app().expect("gateway app should build")).await;
        let client = reqwest::Client::new();

        // 先用合法 kid 拉一次，填充缓存并推进 last_attempt_at
        let _ = client
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!(
                    "Bearer {}",
                    es_token("es-sub-1", "authenticated", Some(ES_KID))
                ),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        let after_prime = counter.load(Ordering::SeqCst);

        // 连打 5 次伪造 kid
        for _ in 0..5 {
            let r = client
                .get(format!("{}/v1/auth/verify", gw))
                .header(
                    "authorization",
                    format!(
                        "Bearer {}",
                        es_token("es-sub-1", "authenticated", Some("random-unknown-kid"))
                    ),
                )
                .send()
                .await
                .expect("HTTP request to the test server should succeed");
            assert_eq!(r.status().as_u16(), 401);
        }

        let delta = counter.load(Ordering::SeqCst) - after_prime;
        assert_eq!(delta, 0, "伪造 kid 不应触发 JWKS 出网，实测增量 {}", delta);
    }

    /// 两轨皆未配置 ⇒ 一律 401（fail-closed）。
    #[tokio::test]
    async fn no_track_configured_rejects_everything() {
        let _g = ENV_LOCK.lock().await;
        tatha::reset_jwks_cache();
        std::env::remove_var("GATEWAY_JWT_SECRET");
        std::env::remove_var("GATEWAY_JWKS_URL");
        std::env::remove_var("TATHA_BASE_URL");

        let gw = spawn(app().expect("gateway app should build")).await;
        let r = reqwest::Client::new()
            .get(format!("{}/v1/auth/verify", gw))
            .header(
                "authorization",
                format!("Bearer {}", hs_token("s1", Some("a@b.com"), None, 3600)),
            )
            .send()
            .await
            .expect("HTTP request to the test server should succeed");
        assert_eq!(r.status().as_u16(), 401);
    }
}
