//! 职位服务：职位检索、匹配与招聘会接口。

mod checkin;
mod jobfair;
mod library_match;
mod routes;
mod seeking_window;

use common::looma::AppState;
use std::net::SocketAddr;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    dotenvy::dotenv().ok();
    let state = AppState::connect().await?;
    // 招聘会建表失败不拦整个 job-service 启动：/v1/jobs/*（职位库、入库匹配）不依赖
    // 招聘会那几张表，DB 瞬时抖动或库用户没有 DDL 权限时不该把职位服务一起带崩。
    // 失败只记错误，招聘会接口在那期间按各自的 db_error 返回。
    if let Err(e) = jobfair::ensure_schema(&state).await {
        tracing::error!("jobfair: 建表/初始化失败，招聘会接口在本进程内可能不可用: {e}");
    }
    if let Err(e) = checkin::ensure_schema(&state).await {
        tracing::error!("jobfair check-in: 建表失败，签到接口在本进程内可能不可用: {e}");
    }
    let port: u16 = std::env::var("JOB_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(3004);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    tracing::info!("job-service listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, routes::router(state)).await?;
    Ok(())
}
