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
    /// Optional image indexing, independent of Sync readiness.
    image_analysis: ImageAnalysis,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ImageAnalysis {
    enabled: bool,
    /// Counts are per Markdown embed, including repeated images.
    references: usize,
    /// Searchable descriptions including cache hits.
    completed: usize,
    /// Waiting or in flight.
    pending: usize,
    /// Unresolved, unsupported or disabled.
    skipped: usize,
    /// All outstanding failures, including terminal ones.
    failed: usize,
    /// Subset of failed with no scheduled retry.
    failed_permanently: usize,
    /// Sanitized reason for the most recent outstanding failure.
    last_error: Option<String>,
    /// Earliest scheduled retry in UTC.
    next_retry_at: Option<String>,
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
        let (status, progress) = search.sync_progress(&vault)?;
        let observed = reader.observe(&vault);
        Ok(Self {
            ready: crate::Server::data_ready(&status, required, &observed),
            vault,
            source: observed.source.map(str::to_owned),
            state: observed.state.to_owned(),
            observed_at: observed.observed_at.map(|t| t.to_string()),
            last_success_at: observed.last_success_at.map(|t| t.to_string()),
            image_analysis: ImageAnalysis {
                enabled: status.image_analysis,
                references: status.image_references,
                completed: status.image_descriptions,
                pending: progress.pending,
                skipped: progress.skipped,
                failed: progress.failed,
                failed_permanently: progress.failed_permanently,
                last_error: progress.last_error,
                next_retry_at: progress.next_retry.map(timestamp).transpose()?,
            },
            index: LocalIndex {
                last_complete_scan_at: status.last_complete_scan_at.map(timestamp).transpose()?,
                generation: status.generation,
                stale: status.stale(),
            },
        })
    }
}
