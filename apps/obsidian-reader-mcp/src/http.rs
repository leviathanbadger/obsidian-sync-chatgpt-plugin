use std::{
    collections::BTreeSet, future::IntoFuture, io, net::Ipv4Addr, path::Path, time::Duration,
};

use axum::{
    http::{StatusCode, header::CONTENT_TYPE},
    response::IntoResponse,
    routing::get,
};

use obsidian_cache::{CacheError, ResultCache};
use obsidian_mcp_server::Server;
use obsidian_sync::StatusReader;
use obsidian_vaults::MountedVaults;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::{net::TcpListener, sync::watch, time::timeout};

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

// This listener must never carry the MCP router or grant access to its probes.
fn metrics_router(server: Server) -> axum::Router {
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
    axum::Router::new().route(
        "/metrics",
        get(move || async move {
            let permit = gate
                .try_acquire_owned()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            let text = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                server.metrics_text()
            })
            .await
            .ok()
            .flatten()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            Ok::<_, StatusCode>(
                (
                    [(CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
                    text,
                )
                    .into_response(),
            )
        }),
    )
}

pub(super) async fn serve(
    ip: Ipv4Addr,
    vaults: MountedVaults,
    headless: BTreeSet<String>,
    providers: super::config::Providers,
    remote: Option<obsidian_images::RemoteImages>,
    metrics: bool,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let status = StatusReader::open(Path::new("/sync-status"))?;
    tokio::pin!(shutdown);
    let server = tokio::select! {
        () = &mut shutdown => return Ok(()),
        result = tokio::task::spawn_blocking(move || {
            Server::with_comments(vaults, providers.images, providers.videos,providers.comments)
        }) => result??,
    }
    .with_sync_status(status, headless)
    .with_remote_images(remote);
    let (server, monitor) = if metrics {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 9091)).await?;
        let server = server.with_metrics().map_err(io::Error::other)?;
        let monitor = axum::serve(listener, metrics_router(server.clone()));
        (server, Some(monitor))
    } else {
        (server, None)
    };
    let verifier = if std::env::var("VERIFY_EXPORT").as_deref() == Ok("1") {
        let socket = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 9092)).await?;
        Some(axum::serve(
            socket,
            super::verification::router(server.clone()),
        ))
    } else {
        None
    };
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
    let (stop, mut stopped) = watch::channel(());
    let mut metrics_stop = stopped.clone();
    let mut verify_stop = stopped.clone();
    let serving = async move {
        let main = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = stopped.changed().await;
        });
        let metrics = async move {
            if let Some(monitor) = monitor {
                monitor
                    .with_graceful_shutdown(async move {
                        let _ = metrics_stop.changed().await;
                    })
                    .await?;
            }
            Ok(())
        };
        let verify = async move {
            if let Some(verifier) = verifier {
                verifier
                    .with_graceful_shutdown(async move {
                        let _ = verify_stop.changed().await;
                    })
                    .await?;
            }
            Ok(())
        };
        tokio::try_join!(main.into_future(), metrics, verify)?;
        Ok(())
    };
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => return result,
        () = shutdown => {
            let _ = stop.send(());
        }
    }
    // A stalled HTTP body or long-lived connection must not consume the
    // entire pod grace period before Kubernetes can stop the sidecars.
    match timeout(Duration::from_secs(5), serving).await {
        Ok(result) => result,
        Err(_) => {
            eprintln!("obsidian-reader-mcp: HTTP drain deadline reached");
            Ok(())
        }
    }
}
