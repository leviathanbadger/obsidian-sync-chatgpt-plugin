use super::note::Note;
use obsidian_search::{VideoLookup, WatchedIndex};
use obsidian_vaults::{FileId, Vault, is_markdown};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetVideoMetadata {
    /// Maximum time to wait for pending processing, in whole seconds. Zero (default) returns immediately.
    #[serde(default)]
    #[schemars(range(min = 0, max = 30))]
    pub max_wait_seconds: u8,
    pub vault: String,
    /// Vault-relative path of the Markdown note containing the video.
    path: String,
    /// Zero-based video link or embed index from get_outline or search_notes.
    video_index: usize,
    /// Reject the lookup if the note has changed.
    revision: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct VideoMetadata {
    vault: String,
    path: String,
    revision: String,
    video_index: usize,
    line: usize,
    provider: &'static str,
    video_id: String,
    #[serde(flatten)]
    result: VideoLookup,
}

impl super::MediaResponse for VideoMetadata {
    fn version(&self) -> &str {
        &self.revision
    }
    fn pending_path(&self) -> Option<&str> {
        self.result.pending().then_some(&self.path)
    }
}

impl GetVideoMetadata {
    pub fn run(self, vault: &Vault, search: &WatchedIndex) -> Result<VideoMetadata, String> {
        if !is_markdown(&self.path) {
            return Err(
                "Use a Markdown note path and video_index from get_outline or search_notes.".into(),
            );
        }
        let file = FileId {
            vault: self.vault,
            path: self.path,
        };
        let note = Note::read(vault, search, file.clone(), self.revision)?;
        let video = note
            .structure
            .videos
            .get(self.video_index)
            .ok_or("Unknown video index")?;
        let result = search.video_metadata(&file, &note.revision, self.video_index, &video.id)?;
        Ok(VideoMetadata {
            vault: file.vault,
            path: file.path,
            revision: note.revision,
            video_index: self.video_index,
            line: video.lines.start,
            provider: video.id.provider(),
            video_id: video.id.id().to_owned(),
            result,
        })
    }
}
