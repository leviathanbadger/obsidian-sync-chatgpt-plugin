mod config;
mod http;

use std::{error::Error, fs, path::Path, process::ExitCode};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("obsidian-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let yaml = fs::read_to_string("/etc/obsidian-mcp/config.yaml")?;
    let vaults = config::parse(&yaml)?.mount(Path::new("/vaults"))?;

    let ip = std::env::var("MCP_BIND_IP").unwrap_or_else(|_| "127.0.0.1".into());
    http::serve(ip.parse()?, vaults).await?;
    Ok(())
}
