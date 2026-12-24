//! Authenticated loopback transport for Docker Gateway. Resolve an exact
//! vault on every request, including proposal lookups. No author methods.
mod schema;
#[cfg(test)]
mod tests;

use super::Config;
use axum::{
    body::Body,
    http::{Request, StatusCode},
    middleware::Next,
    response::Response,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::*,
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use std::{collections::BTreeMap, sync::Arc};
use subtle::ConstantTimeEq;

#[derive(Clone)]
struct Planner(Arc<BTreeMap<String, Config>>);

fn by_id(name: &str) -> bool {
    matches!(name, "apply_edits" | "get_edit_status" | "cancel_edits")
}

impl ServerHandler for Planner {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let config = self
            .0
            .values()
            .max_by_key(|c| c.allow_patches)
            .expect("nonempty planners");
        let mut list = config.list_tools(params, ctx).await?;
        for tool in &mut list.tools {
            if matches!(tool.name.as_ref(), "preview_edits" | "check_edit_conflicts") {
                schema::for_gateway(Arc::make_mut(&mut tool.input_schema));
            }
            if tool.name == "list_blocks" {
                tool.name = "list_edit_blocks".into();
            }
            if let Some(description) = &tool.description {
                tool.description = Some(
                    description
                        .replace("list_blocks", "list_edit_blocks")
                        .into(),
                );
            }
            if by_id(&tool.name) {
                let schema = Arc::make_mut(&mut tool.input_schema);
                schema["properties"]["vault"] =
                    serde_json::json!({"type":"string","description":"Original proposal vault."});
                schema["required"]
                    .as_array_mut()
                    .expect("required proposal ID")
                    .push("vault".into());
            }
            if tool.name == "get_edit_status" {
                tool.description=Some("Poll with the original vault and proposal ID for the latest diff, conflicts, approval_history, screening and transfer status. For transfer.state publishing (active) or published (awaiting independent verification), keep polling. Verified confirms Sync. Uncertain means the attempt stopped without confirmation and requires operator attention. Never retry a save.".into());
            }
        }
        Ok(list)
    }
    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let missing = || ErrorData::invalid_params("Enabled writer vault required", None);
        let args = request.arguments.as_mut().ok_or_else(missing)?;
        let config = args
            .get("vault")
            .and_then(|v| v.as_str())
            .and_then(|v| self.0.get(v))
            .ok_or_else(missing)?
            .clone();
        if by_id(&request.name) {
            args.remove("vault");
        }
        match request.name.as_ref() {
            "list_blocks" => return Err(ErrorData::invalid_params("Use list_edit_blocks", None)),
            "list_edit_blocks" => request.name = "list_blocks".into(),
            _ => {}
        }
        // Existing handlers may block on journal locks or media screening.
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(config.call_tool(request, ctx))
        })
        .await
        .map_err(|_| ErrorData::internal_error("Planner unavailable", None))?
        .or_else(gateway_error)
    }
}

// Docker Gateway drops JSON-RPC error.data. Preserve writer state failures in
// both MCP result formats without changing stdio or protocol-level errors.
fn gateway_error(mut error: ErrorData) -> Result<CallToolResponse, ErrorData> {
    if !matches!(error.code.0, -32043..=-32041) {
        return Err(error);
    }
    let Some(serde_json::Value::Object(fields)) = &mut error.data else {
        return Err(error);
    };
    fields.insert("rpc_code".into(), error.code.0.into());
    Ok(CallToolResult::structured_error(serde_json::json!({"error": fields})).into())
}

impl Config {
    pub(crate) fn operation_guide(&self) -> Vec<String> {
        let router = self.exposed_tools();
        let preview = router.get("preview_edits").expect("writer preview tool");
        schema::guide(&preview.input_schema)
    }
}

// The event relay never needs a credential that authorizes tool calls.
fn feed_key(key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::new()
        .chain_update(b"obsidian-edit-feed-v1\0")
        .chain_update(key)
        .finalize();
    let mut hex = String::with_capacity(64);
    use std::fmt::Write;
    for byte in hash {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

async fn changes(
    uri: axum::http::Uri,
    axum::extract::State(planner): axum::extract::State<Planner>,
    axum::Json(query): axum::Json<crate::journal::ChangeQuery>,
) -> Result<Response, StatusCode> {
    let config = planner
        .0
        .get(&query.vault)
        .ok_or(StatusCode::FORBIDDEN)?
        .clone();
    tokio::task::spawn_blocking(move || {
        use axum::response::IntoResponse;
        if uri.path() == "/attachment-changes" {
            config
                .attachment_page(query)
                .map(|page| axum::Json(page).into_response())
        } else {
            config
                .change_page(query)
                .map(|page| axum::Json(page).into_response())
        }
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|error| match error {
        crate::journal::EXPIRED | crate::staging::EXPIRED => StatusCode::CONFLICT,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })
}

async fn authorize(request: Request<Body>, next: Next) -> Result<Response, StatusCode> {
    let key = tokio::fs::read("/run/planner/token")
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if key.len() != 64 || !key.iter().all(u8::is_ascii_hexdigit) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let authorization = request
        .headers()
        .get("authorization")
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "));
    let expected = if matches!(
        request.uri().path(),
        "/edit-changes" | "/attachment-changes"
    ) {
        feed_key(&key).into_bytes()
    } else {
        key
    };
    if !authorization.is_some_and(|v| bool::from(v.ct_eq(&expected))) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    // Absorb short bursts (for example four dry runs and a preview) without
    // increasing the number of concurrent planners or buffering request bodies.
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _slot = tokio::time::timeout(std::time::Duration::from_secs(5), SLOTS.acquire())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(next.run(request).await)
}

fn http_config() -> StreamableHttpServerConfig {
    StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(512 * 1024)
        .enforce_origin_validation()
}

pub async fn serve() -> obsidian_edits::Result<()> {
    let planner = Planner(Arc::new(Config::planners()?));
    for config in planner.0.values() {
        crate::staging::maintain(config.clone());
    }
    let feed = axum::routing::post(changes).with_state(planner.clone());
    let http = http_config();
    let _sessions = http.cancellation_token.clone().drop_guard();
    let mcp: StreamableHttpService<Planner, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(planner.clone()), Default::default(), http);
    let app = axum::Router::new()
        .route_service("/mcp", mcp)
        .route("/attachment-changes", feed.clone())
        .route("/edit-changes", feed)
        .route_layer(axum::middleware::from_fn(authorize))
        .route("/livez", axum::routing::get(|| async { StatusCode::OK }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:8766")
        .await
        .map_err(|_| "Cannot bind planner")?;
    axum::serve(socket, app)
        .with_graceful_shutdown(async {
            #[cfg(unix)]
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
                return;
            }
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|_| "Planner stopped")
}
