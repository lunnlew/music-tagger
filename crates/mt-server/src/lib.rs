//! mt-server: axum 路由、静态资源与（后续）鉴权/SSE。spec/SPEC-m-server.md

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::{extract::State, routing::get, Json, Router};
use serde_json::{json, Value};
use tower_http::services::ServeDir;

#[derive(Clone, Debug)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub music_dir: Option<PathBuf>,
    pub read_only: bool,
}

impl AppState {
    pub fn new(data_dir: impl Into<PathBuf>, music_dir: Option<PathBuf>, read_only: bool) -> Self {
        Self {
            data_dir: data_dir.into(),
            music_dir,
            read_only,
        }
    }
}

async fn healthz(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "read_only": st.read_only,
        "data_dir": st.data_dir,
        "music_dir": st.music_dir,
    }))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .with_state(state)
}

/// 若存在 `web/dist` 则顺带把前端产物挂在 `/`（容器与本地开发都可用）。
pub fn router_with_static(state: AppState, dist: impl AsRef<std::path::Path>) -> Router {
    let app = router(state);
    if dist.as_ref().join("index.html").exists() {
        app.fallback_service(ServeDir::new(dist))
    } else {
        app
    }
}

pub async fn run_server(
    addr: SocketAddr,
    data_dir: PathBuf,
    music_dir: Option<PathBuf>,
    read_only: bool,
    dist: PathBuf,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(&data_dir)?;
    let app = router_with_static(AppState::new(data_dir, music_dir, read_only), dist);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "mt-server listening");
    axum::serve(listener, app).await?;
    Ok(())
}