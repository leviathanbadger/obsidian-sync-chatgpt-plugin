use obsidian_search::WatchedIndex;
use obsidian_vaults::{Vault, is_markdown};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDirectory {
    pub vault: String,
    /// Vault-relative folder with / separators. Omit for the root.
    #[serde(default)]
    path: String,
    /// Use the previous response's next_offset for the next page.
    #[serde(default)]
    offset: usize,
    /// Page size, defaults to 100.
    #[schemars(range(min = 1, max = 500))]
    limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct DirectoryPage {
    entries: Vec<DirectoryEntry>,
    next_offset: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct DirectoryEntry {
    /// Indexed comments on Markdown notes. Use list_comments with the path to read them.
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_count: Option<usize>,
    path: String,
    is_directory: bool,
}

impl ListDirectory {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<DirectoryPage, String> {
        let limit = self.limit.unwrap_or(100);
        if !(1..=500).contains(&limit) {
            return Err("Expected a limit from 1 to 500".into());
        }
        let entries = vault
            .list_directory(&self.path)
            .map_err(|e| e.to_string())?;
        let end = self.offset.saturating_add(limit);
        Ok(
            index.with_comment_counts(&self.vault, |count| DirectoryPage {
                next_offset: (end < entries.len()).then_some(end),
                entries: entries
                    .into_iter()
                    .skip(self.offset)
                    .take(limit)
                    .map(|entry| DirectoryEntry {
                        comment_count: (!entry.is_directory && is_markdown(&entry.path))
                            .then(|| count(&entry.path)),
                        path: entry.path,
                        is_directory: entry.is_directory,
                    })
                    .collect(),
            })?,
        )
    }
}
