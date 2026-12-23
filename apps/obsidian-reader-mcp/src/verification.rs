//! Private author proof endpoint. Authenticate the exact challenge and bind
//! each success to a fresh author nonce, vault, note, revision and lower time bound.
use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use base64::prelude::*;
use obsidian_mcp_server::Server;
use ring::hmac;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    vault: String,
    path: String,
    revision: String,
    since: u64,
    nonce: String,
}

pub fn router(server: Server) -> axum::Router {
    let slots = Arc::new(tokio::sync::Semaphore::new(2));
    axum::Router::new()
        .route(
            "/v1/verify",
            post(move |headers: HeaderMap, body: Bytes| {
                let server = server.clone();
                let slots = slots.clone();
                async move {
                    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
                    let permit = slots.try_acquire_owned().map_err(|_| unavailable)?;
                    let key = tokio::fs::read("/run/verify/verification")
                        .await
                        .map_err(|_| unavailable)?;
                    if key.len() != 64 {
                        return Err(unavailable);
                    }
                    let key = hmac::Key::new(hmac::HMAC_SHA256, &key);
                    let signature = headers
                        .get("x-verification")
                        .and_then(|h| BASE64_STANDARD.decode(h.as_bytes()).ok())
                        .ok_or(StatusCode::UNAUTHORIZED)?;
                    hmac::verify(&key, &[b"request:".as_slice(), &body].concat(), &signature)
                        .map_err(|_| StatusCode::UNAUTHORIZED)?;
                    let q: Challenge =
                        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
                    if q.nonce.len() != 64 || !q.nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    let confirmed = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        server.confirm_pull(&q.vault, &q.path, &q.revision, q.since)
                    })
                    .await
                    .map_err(|_| unavailable)?;
                    if !confirmed {
                        return Err(StatusCode::CONFLICT);
                    }
                    Ok(BASE64_STANDARD.encode(
                        hmac::sign(&key, &[b"confirmed:".as_slice(), &body].concat()).as_ref(),
                    ))
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(32768))
}
