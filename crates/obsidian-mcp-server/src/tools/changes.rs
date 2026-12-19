use super::status::timestamp;
use obsidian_search::WatchedIndex;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListChanges {
    pub vault: String,
    /// Omit to establish a baseline at the latest complete scan. Save next_cursor for later.
    cursor: Option<String>,
    /// Events per call, default 20.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Observation {
    path: String,
    /// created, modified or removed from the visible Markdown index.
    kind: &'static str,
    /// UTC scan time, independent of file modification time.
    observed_at: String,
    previous_revision: Option<String>,
    revision: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Changes {
    vault: String,
    /// True when this call established a new starting point without replaying history.
    baseline: bool,
    last_scan_at: String,
    changes: Vec<Observation>,
    /// True if more events are already available. Otherwise save the cursor for later.
    has_more: bool,
    next_cursor: String,
}

impl ListChanges {
    pub fn run(self, index: &WatchedIndex) -> Result<Changes, String> {
        let page = index.changes(
            &self.vault,
            self.cursor.as_deref(),
            self.limit.unwrap_or(20),
        )?;
        let mut changes = Vec::with_capacity(page.changes.len());
        for item in page.changes {
            changes.push(Observation {
                path: item.path,
                kind: item.kind,
                observed_at: timestamp(item.observed_at)?,
                previous_revision: item.previous_revision,
                revision: item.revision,
            });
        }
        Ok(Changes {
            vault: self.vault,
            baseline: self.cursor.is_none(),
            last_scan_at: timestamp(page.last_scan_at)?,
            changes,
            has_more: page.has_more,
            next_cursor: page.next_cursor,
        })
    }
}
