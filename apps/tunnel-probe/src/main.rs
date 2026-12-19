//! A separate stdio process with no vault, search, or HTTP server dependencies.
use std::{error::Error, fs::File, io::Write};

use mcp_probe::{Probe, Receipt};
use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::stdio,
};

struct ProbeServer {
    receipts: File,
}

#[tool_router]
impl ProbeServer {
    #[tool(
        description = "Echo a non-sensitive nonce of 1 to 64 characters and return a fresh local \
                       receipt ID.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn echo_probe(&self, Parameters(probe): Parameters<Probe>) -> Result<Json<Receipt>, String> {
        let receipt = probe.run()?;
        // The tunnel client can capture child stderr. Keep an independent local record.
        let line = format!("{}\n", receipt.log_entry());
        (&self.receipts)
            .write_all(line.as_bytes())
            .map_err(|_| "Failed to record receipt")?;
        Ok(Json(receipt))
    }
}

#[tool_handler]
impl ServerHandler for ProbeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::current_exe()?.with_extension("receipts.log");
    let receipts = File::options().create(true).append(true).open(path)?;
    let service = ProbeServer { receipts }.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
