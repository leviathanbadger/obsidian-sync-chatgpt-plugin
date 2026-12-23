//! Local stdio only. No listener, reader router, remote approval or Sync.
mod journal;
#[cfg(test)]
mod tests;
mod workspace;
use journal::Receipt;
use obsidian_edits::Batch;
use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{
    io::{self, IsTerminal, Read, Write},
    path::Path,
};
use workspace::Config;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Proposal {
    proposal_id: String,
}

#[tool_router]
impl Config {
    #[tool(
        description = "Plan explicit edits to one allowlisted, existing offline note. Prefer task and section operations whenever possible. Use patch only for exact body text changes. Patches cannot resolve conflicts. Reread and replan on mismatch. Use the original revision and 1-based lines. Copy preserves descendants and status. Review the diff, skipped operations and final lines. No note is saved. Reusing an idempotency key returns the historical receipt.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    fn preview_edits(
        &self,
        Parameters(batch): Parameters<Batch>,
    ) -> std::result::Result<Json<Receipt>, String> {
        self.preview(batch).map(Json).map_err(Into::into)
    }
    #[tool(
        description = "Queue this exact preview for separate local human review. Awaiting approval does not mean saved. Check get_edit_status. Never retry with a fresh key to resolve an uncertain result.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn apply_edits(
        &self,
        Parameters(p): Parameters<Proposal>,
    ) -> std::result::Result<Json<Receipt>, String> {
        self.submit(&p.proposal_id).map(Json).map_err(Into::into)
    }
    #[tool(
        description = "Get the historical proposal and local save status. No Sync or reader index confirmation is implied.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn get_edit_status(
        &self,
        Parameters(p): Parameters<Proposal>,
    ) -> std::result::Result<Json<Receipt>, String> {
        self.status(&p.proposal_id).map(Json).map_err(Into::into)
    }
}

#[tool_handler]
impl ServerHandler for Config {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

fn show_review(mut out: impl Write, batch: &Batch, receipt: &Receipt) -> io::Result<()> {
    // Never interpret untrusted Markdown or terminal controls.
    let preview = &receipt.preview;
    writeln!(
        out,
        "Vault {:?}, destination {:?}, revision {:?}",
        batch.vault, batch.destination.path, preview.before_revision
    )?;
    for item in &preview.outcomes {
        write!(out, "  {:?}  {:?}", item.id, item.status)?;
        if let Some(n) = item.line {
            write!(out, "  line {n}")?;
        }
        if let Some(n) = item.heading_level {
            write!(out, "  H{n}")?;
        }
        if let Some(reason) = &item.reason {
            write!(out, "  {reason:?}")?;
        }
        writeln!(out)?;
    }
    writeln!(out, "Replace at byte {}", preview.offset)?;
    for (prefix, text) in [("-", &preview.removed), ("+", &preview.inserted)] {
        for line in text.split_inclusive('\n') {
            writeln!(out, "{prefix} {line:?}")?;
        }
    }
    writeln!(out, "Type APPROVE to save this offline edit.")?;
    out.flush()
}

fn confirm(batch: &Batch, receipt: &Receipt) -> bool {
    let out = io::stdout().lock();
    if !io::stdin().is_terminal() || !out.is_terminal() || show_review(out, batch, receipt).is_err()
    {
        return false;
    }
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).is_ok() && answer.trim() == "APPROVE"
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> obsidian_edits::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, path] if cmd == "serve" => {
            Config::load(Path::new(path))?
                .serve(stdio())
                .await
                .map_err(|_| "Cannot start stdio")?
                .waiting()
                .await
                .map_err(|_| "Stdio stopped")?;
        }
        [cmd, path, note] if cmd == "revision" => {
            println!("{}", Config::load(Path::new(path))?.revision(note)?)
        }
        [cmd, path] if cmd == "queue" => {
            let config = Config::load(Path::new(path))?;
            let mut raw = Vec::new();
            io::stdin()
                .take(65537)
                .read_to_end(&mut raw)
                .map_err(|_| "Cannot read batch")?;
            if raw.len() > 65536 {
                return Err("Request exceeds 64 KiB");
            }
            let batch = serde_json::from_slice(&raw).map_err(|_| "Invalid batch JSON")?;
            let preview = config.preview(batch)?;
            let queued = config.submit(&preview.proposal_id)?;
            if queued.status != journal::Status::AwaitingApproval {
                return Err("No pending change to approve");
            }
            println!("{}", queued.proposal_id)
        }
        [cmd, path, id] if cmd == "review" => println!(
            "{:?}",
            Config::load(Path::new(path))?.review(id, confirm)?.status
        ),
        _ => {
            return Err(
                "Use serve POLICY, queue POLICY, revision POLICY NOTE, or review POLICY PROPOSAL_ID",
            );
        }
    }
    Ok(())
}
