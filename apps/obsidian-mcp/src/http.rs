use std::{io, net::Ipv4Addr, path::Path};

use obsidian_mcp_server::Server;
use obsidian_sync::StatusReader;
use obsidian_vaults::MountedVaults;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::net::TcpListener;

pub(super) async fn serve(ip: Ipv4Addr, vaults: MountedVaults) -> io::Result<()> {
    let status = StatusReader::open(Path::new("/sync-status"))?;
    let server = Server::new(vaults)?.with_sync_status(status);
    let http = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(64 * 1024)
        .enforce_origin_validation();
    let mcp: StreamableHttpService<Server, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), http);
    let app = axum::Router::new().route_service("/mcp", mcp);
    let listener = TcpListener::bind((ip, 8765)).await?;
    axum::serve(listener, app).await
}
