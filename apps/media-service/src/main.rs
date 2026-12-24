mod engine;
mod queue;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::prelude::*;
use media_client::{Input, Job, Operation, Priority, Request};
use obsidian_cache::{ResultCache, budget::Meter};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

struct App {
    workers: Vec<tokio::task::AbortHandle>,
    queue: Arc<queue::Queue>,
    profiles: Value,
    meters: BTreeMap<String, Meter>,
    cache: ResultCache,
    slots: Arc<tokio::sync::Semaphore>,
}

fn response(v: impl serde::Serialize) -> Response {
    (
        [
            (axum::http::header::CONTENT_TYPE, "application/json"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        serde_json::to_vec(&v).unwrap(),
    )
        .into_response()
}
async fn wait(mut ticket: tokio::sync::watch::Receiver<Job>, seconds: u32) -> Response {
    let _ = tokio::time::timeout(
        Duration::from_secs(seconds.min(30).into()),
        ticket.wait_for(|j| j.result.is_some()),
    )
    .await;
    let job = ticket.borrow();
    let mut reply = response(&*job);
    if job.result.is_none() {
        *reply.status_mut() = StatusCode::ACCEPTED;
    }
    reply
}

async fn submit(app: Arc<App>, op: Operation, headers: HeaderMap, body: Bytes) -> Response {
    let mime = headers
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let parsed = if mime.starts_with("image/") && body.len() <= 8 * 1024 * 1024 {
        let header = |key: &str| headers.get(key).and_then(|s| s.to_str().ok()).unwrap_or("");
        Some(Request {
            profile: header("x-media-profile").into(),
            priority: Priority::Normal,
            max_wait_seconds: 0,
            moderate: false,
            input: Input::Image {
                mime: mime.into(),
                base64: BASE64_STANDARD.encode(&body),
            },
        })
    } else if mime.split(';').next() == Some("application/json") {
        serde_json::from_slice(&body).ok()
    } else {
        None
    };
    let Some(r) = parsed.filter(|r| app.meters.contains_key(&r.profile) && engine::valid(op, r))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let seconds = r.max_wait_seconds;
    let q = app.queue.clone();
    match tokio::task::spawn_blocking(move || q.submit(op, r)).await {
        Ok(Ok(Some(ticket))) => wait(ticket, seconds).await,
        Ok(Ok(None)) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
// Both lanes are long-lived. A stopped worker can otherwise leave the
// queue accepting jobs forever while Redis continues to answer probes.
fn liveness(workers: &[tokio::task::AbortHandle]) -> StatusCode {
    if workers.iter().all(|worker| !worker.is_finished()) {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

async fn health(State(app): State<Arc<App>>) -> StatusCode {
    if !liveness(&app.workers).is_success() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if tokio::task::spawn_blocking(move || app.cache.healthy())
        .await
        .unwrap_or(false)
    {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
async fn usage(app: Arc<App>, metrics: bool) -> Response {
    tokio::task::spawn_blocking(move || {
        let mut counters = serde_json::Map::new();
        let mut text = app.queue.metrics();
        for (i, (name, meter)) in app.meters.iter().enumerate() {
            for global in [false, true] {
                if global && i != 0 {
                    continue;
                }
                let Ok(counts) = meter.usage(global) else {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                };
                let label = if global { "global" } else { name };
                for (k, v) in &counts {
                    if k.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
                        text.push_str(&format!("media_daily_{k}{{profile=\"{label}\"}} {v}\n"));
                    }
                }
                counters.insert(
                    label.into(),
                    json!({"used":counts,"limits":if global{meter.global}else{meter.limits}}),
                );
            }
        }
        if metrics {
            text.into_response()
        } else {
            response(counters)
        }
    })
    .await
    .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}
fn routes(app: Arc<App>) -> Router {
    let mut router = Router::new()
        .route("/metrics", get(|State(a)| usage(a, true)))
        .route("/v1/usage", get(|State(a)| usage(a, false)))
        .route(
            "/v1/profiles",
            get(|State(a): State<Arc<App>>| async move { response(&a.profiles) }),
        )
        .route(
            "/v1/jobs/{id}",
            get(
                |State(a): State<Arc<App>>, Path(id): Path<String>, RawQuery(query)| async move {
                    let seconds = query
                        .as_deref()
                        .and_then(|s| s.strip_prefix("max_wait_seconds="))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    match a.queue.get(&id) {
                        Some(t) => wait(t, seconds).await,
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .route(
            "/v1/jobs/{id}/cancel",
            post(
                |State(a): State<Arc<App>>, Path(id): Path<String>| async move {
                    match a.queue.cancel(&id) {
                        Some(job) => response(job),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        );
    for op in [
        Operation::Image,
        Operation::Inspect,
        Operation::Metadata,
        Operation::CachedMetadata,
        Operation::Video,
        Operation::Moderate,
    ] {
        router = router.route(
            &format!("/v1/{}", op.route()),
            post(move |State(app), headers, body| submit(app, op, headers, body)),
        );
    }
    let slots = app.slots.clone();
    router
        .layer(DefaultBodyLimit::max(12 * 1024 * 1024))
        .layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let permit = slots.clone().try_acquire_owned();
                async move {
                    let Ok(_permit) = permit else {
                        return StatusCode::TOO_MANY_REQUESTS.into_response();
                    };
                    tokio::time::timeout(Duration::from_secs(45), next.run(req))
                        .await
                        .unwrap_or_else(|_| StatusCode::REQUEST_TIMEOUT.into_response())
                }
            },
        ))
        .route(
            "/openapi.yaml",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "application/yaml")],
                    include_str!("../openapi.yaml"),
                )
            }),
        )
        .route(
            "/livez",
            get(|State(app): State<Arc<App>>| async move { liveness(&app.workers) }),
        )
        .route("/readyz", get(health))
        .with_state(app)
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).unwrap();
        tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = std::fs::read("/etc/media/config.json")?;
    let cache = ResultCache::configured()?;
    let queue = queue::Queue::open(
        "/jobs".into(),
        BASE64_STANDARD.encode(Sha256::digest(&config)),
    )?;
    let general = engine::build(&config, &cache)?;
    let priority = engine::build(&config, &cache)?;
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
    let profiles = Value::Object(
        general
            .iter()
            .map(|(n, e)| (n.clone(), e.capabilities()))
            .collect(),
    );
    let meters = general
        .iter()
        .map(|(n, e)| (n.clone(), e.meter.clone()))
        .collect();
    let mut workers = vec![];
    for (engines, reserved) in [(general, false), (priority, true)] {
        let q = queue.clone();
        workers.push(tokio::task::spawn_blocking(move || {
            q.worker(engines, reserved)
        }));
    }
    let app = Arc::new(App {
        workers: workers.iter().map(|w| w.abort_handle()).collect(),
        profiles,
        meters,
        cache,
        queue: queue.clone(),
        slots: Arc::new(tokio::sync::Semaphore::new(12)),
    });
    let stop = queue.clone();
    let result = axum::serve(listener, routes(app))
        .with_graceful_shutdown(async move {
            shutdown().await;
            stop.stop()
        })
        .await;
    queue.stop();
    for w in workers {
        w.await?;
    }
    Ok(result?)
}

#[tokio::test(flavor = "current_thread")]
async fn a_stopped_worker_fails_the_probe_even_if_the_other_lane_is_alive() {
    let running = tokio::spawn(std::future::pending::<()>());
    let finished = tokio::spawn(async {});
    let workers = [running.abort_handle(), finished.abort_handle()];
    assert_eq!(liveness(&workers), StatusCode::OK);
    finished.await.unwrap();
    assert_eq!(liveness(&workers), StatusCode::SERVICE_UNAVAILABLE);
    running.abort();
}

#[test]
fn documents_every_job_operation() {
    let api: Value = yaml_serde::from_str(include_str!("../openapi.yaml")).unwrap();
    for op in [
        Operation::Image,
        Operation::Inspect,
        Operation::Metadata,
        Operation::CachedMetadata,
        Operation::Video,
        Operation::Moderate,
    ] {
        let path = format!("/v1/{}", op.route());
        assert!(api["paths"][path]["post"]["responses"]["202"].is_object());
    }
}
