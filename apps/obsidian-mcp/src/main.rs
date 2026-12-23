mod config;
mod http;
mod review;

use std::{error::Error, fs, io, path::Path, process::ExitCode, time::Duration};

fn main() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("create Tokio runtime");
    let result = runtime.block_on(run());
    // A blocked filesystem read cannot be cancelled by dropping its request.
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("obsidian-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let shutdown = shutdown_signal()?;
    let yaml = fs::read_to_string("/etc/obsidian-mcp/config.yaml")?;
    if std::env::args().nth(1).as_deref() == Some("review-media") {
        let vault = std::env::var("VAULT").map_err(|_| "Missing reviewer vault")?;
        let providers = config::review(&yaml, &vault)?;
        tokio::select! {
            result=review::run(vault,providers)=>result?,
            _=shutdown=>{}
        }
        return Ok(());
    }
    let config::Parsed {
        vaults,
        headless,
        providers,
        remote,
        metrics,
    } = config::parse(&yaml)?;
    let vaults = vaults.mount(Path::new("/vaults"))?;

    let ip = std::env::var("MCP_BIND_IP").unwrap_or_else(|_| "127.0.0.1".into());
    http::serve(
        ip.parse()?,
        vaults,
        headless,
        providers,
        remote,
        metrics,
        shutdown,
    )
    .await?;
    Ok(())
}

// Register before initial indexing. The reader is PID 1 in the Linux image.
#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => (),
            _ = interrupt.recv() => (),
        }
    })
}

#[cfg(windows)]
fn shutdown_signal() -> io::Result<impl Future<Output = ()>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}
