use obsidian_search::WatchedIndex;
use obsidian_sync::StatusReader;
use rmcp::schemars;
use serde::Serialize;

use super::status::timestamp;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct SyncStatus {
    vault: String,
    /// Whether the reader can serve data for this vault now.
    ready: bool,
    /// The configured observer, or null if no valid observation exists.
    source: Option<String>,
    /// Last observation, never inferred from local file timestamps.
    state: String,
    observed_at: Option<String>,
    last_success_at: Option<String>,
    /// Independent local search progress. This cannot prove cloud synchronization.
    index: LocalIndex,
}

#[derive(Serialize, schemars::JsonSchema)]
struct LocalIndex {
    last_complete_scan_at: Option<String>,
    generation: u64,
    stale: bool,
}

impl SyncStatus {
    pub fn read(
        vault: String,
        reader: &StatusReader,
        search: &WatchedIndex,
        required: bool,
    ) -> Result<Self, String> {
        let status = search.status(&vault)?;
        let observed = reader.observe(&vault);
        Ok(Self {
            ready: crate::Server::data_ready(&status, required, &observed),
            vault,
            source: observed.source.map(str::to_owned),
            state: observed.state.to_owned(),
            observed_at: observed.observed_at.map(|t| t.to_string()),
            last_success_at: observed.last_success_at.map(|t| t.to_string()),
            index: LocalIndex {
                last_complete_scan_at: status.last_complete_scan_at.map(timestamp).transpose()?,
                generation: status.generation,
                stale: status.stale(),
            },
        })
    }
}
