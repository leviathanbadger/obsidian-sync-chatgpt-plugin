use std::{
    collections::BTreeSet, future::IntoFuture, io, net::Ipv4Addr, path::Path, time::Duration,
};

use axum::{http::StatusCode, routing::get};

use obsidian_cache::{CacheError, ResultCache};
use obsidian_mcp_server::Server;
use obsidian_sync::StatusReader;
use obsidian_vaults::MountedVaults;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};

async fn health(server: Server, check: fn(&Server) -> bool) -> StatusCode {
    if tokio::task::spawn_blocking(move || check(&server))
        .await
        .unwrap_or(false)
    {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

// Probe the actual reader-to-Redis socket independently of vault readiness.
async fn cache_health() -> StatusCode {
    tokio::task::spawn_blocking(|| match ResultCache::configured() {
        Ok(cache) if cache.healthy() => StatusCode::OK,
        Err(CacheError::Disabled) => StatusCode::NOT_FOUND,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })
    .await
    .unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
}

pub(super) async fn serve(
    ip: Ipv4Addr,
    vaults: MountedVaults,
    headless: BTreeSet<String>,
    analyzer: Option<obsidian_images::Analyzer>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let status = StatusReader::open(Path::new("/sync-status"))?;
    tokio::pin!(shutdown);
    let server = tokio::select! {
        () = &mut shutdown => return Ok(()),
        result = tokio::task::spawn_blocking(move || Server::with_analysis(vaults,analyzer)) => result??,
    }
    .with_sync_status(status, headless);
    let live = server.clone();
    let ready = server.clone();
    let http = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(64 * 1024)
        .enforce_origin_validation();
    // Cancel remaining MCP sessions only after HTTP requests have drained.
    let _sessions = http.cancellation_token.clone().drop_guard();
    let mcp: StreamableHttpService<Server, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), http);
    let app = axum::Router::new()
        .route_service("/mcp", mcp)
        .route("/cachez", get(cache_health))
        .route("/livez", get(move || health(live, Server::live)))
        .route("/readyz", get(move || health(ready, Server::ready)));
    let listener = TcpListener::bind((ip, 8765)).await?;
    let (stop, stopped) = oneshot::channel();
    let serving = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .into_future();
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => return result,
        () = shutdown => { let _ = stop.send(()); }
    }
    // A stalled HTTP body or long-lived connection must not consume the
    // entire pod grace period before Kubernetes can stop the sidecars.
    match timeout(Duration::from_secs(5), serving).await {
        Ok(result) => result,
        Err(_) => {
            eprintln!("obsidian-mcp: HTTP drain deadline reached");
            Ok(())
        }
    }
}
