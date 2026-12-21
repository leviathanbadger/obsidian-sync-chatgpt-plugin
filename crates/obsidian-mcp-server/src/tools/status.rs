use super::analysis::{Source, Sources};
use std::time::SystemTime;

use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileId, Vault};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

pub(super) fn timestamp(value: SystemTime) -> Result<String, String> {
    jiff::Timestamp::try_from(value)
        .map(|time| time.to_string())
        .map_err(|_| "Timestamp out of range".to_owned())
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetIndexStatus {
    pub vault: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct IndexStatus {
    /// Effective Redis comment availability, media policy and per-note limits.
    comments: obsidian_search::comments::Capabilities,
    vault: String,
    /// UTC end of the latest local scan, including a partial one.
    last_scan_at: String,
    last_complete_scan_at: Option<String>,
    /// Last successful full content check, including initial indexing.
    last_audit_at: Option<String>,
    /// Last complete local index version. Zero until the first complete scan.
    generation: u64,
    /// Visible UTF-8 files currently searchable, including non-Markdown text.
    eligible_files: usize,
    /// Failed directory walks, metadata lookups and reads in the latest scan.
    failures: usize,
    /// True on an incomplete scan or after a minute without a scan result.
    stale: bool,
    /// Image analysis is optional and runs independently of text readiness.
    image_analysis: bool,
    image_references: usize,
    image_descriptions: usize,
    video_metadata: obsidian_search::VideoProgress,
    /// Outstanding provider-related failures by safe reason and provider. Counts image references
    /// or distinct videos, including comment media. A denial can be specific to a single video.
    provider_blocks: obsidian_search::ProviderBlocks,
}

impl GetIndexStatus {
    pub fn run(self, search: &WatchedIndex) -> Result<IndexStatus, String> {
        let status = search.status(&self.vault)?;
        Ok(IndexStatus {
            comments: search.comment_capabilities(&self.vault)?,
            video_metadata: search.video_progress(&self.vault)?,
            provider_blocks: search.provider_blocks(&self.vault)?,
            vault: self.vault,
            last_scan_at: timestamp(status.last_scan_at)?,
            last_complete_scan_at: status.last_complete_scan_at.map(timestamp).transpose()?,
            last_audit_at: status.last_audit_at.map(timestamp).transpose()?,
            generation: status.generation,
            eligible_files: status.eligible_files,
            failures: status.failures,
            stale: status.stale(),
            image_analysis: status.image_analysis,
            image_references: status.image_references,
            image_descriptions: status.image_descriptions,
        })
    }
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct NoteInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<super::comments::CommentPage>,
    vault: String,
    path: String,
    size_bytes: usize,
    /// UTC modification time reported by the filesystem.
    modified_at: String,
    /// SHA-256 of the exact UTF-8 bytes read from disk.
    revision: String,
    /// Revision currently searchable, or null if the index has no entry.
    indexed_revision: Option<String>,
    aliases: Vec<String>,
    /// Distinct, lower-case frontmatter and inline tags without the leading hash.
    tags: Vec<String>,
    /// YAML properties as JSON, preserving numbers, booleans, nulls, lists and maps.
    properties: std::collections::BTreeMap<String, serde_json::Value>,
    /// Set when metadata was invalid or exceeded a parser limit.
    warning: Option<&'static str>,
}

impl NoteInfo {
    pub fn read(
        vault: &Vault,
        file: FileId,
        search: &WatchedIndex,
        include_comments: bool,
    ) -> Result<Self, String> {
        // Validate the live path and file before disclosing any indexed metadata.
        let (text, info) = vault
            .read_note_with_info(&file.path)
            .map_err(|e| e.to_string())?;
        let structure =
            obsidian_vaults::is_markdown(&file.path).then(|| search.structure(&file, &text));
        let meta = structure.as_ref().map(|s| &s.frontmatter);
        let indexed_revision = search.indexed_revision(&file)?;
        Ok(Self {
            comments: super::comments::include(search, &file.vault, &file.path, include_comments)?,
            vault: file.vault,
            path: file.path,
            size_bytes: info.size_bytes,
            modified_at: timestamp(info.modified_at)?,
            revision: info.revision,
            indexed_revision,
            aliases: meta.map(|m| m.aliases.clone()).unwrap_or_default(),
            tags: structure
                .iter()
                .flat_map(|s| s.tags.iter().cloned())
                .collect(),
            properties: meta
                .into_iter()
                .flat_map(|m| m.properties.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            warning: meta.and_then(|m| m.warning),
        })
    }
}

impl Sources for NoteInfo {
    fn sources(&self, vault: &str) -> Vec<Source> {
        vec![Source::new(
            vault,
            &self.path,
            &self.revision,
            &self.comments,
        )]
    }
}
