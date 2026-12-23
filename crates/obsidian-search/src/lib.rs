//! Local, in-memory full-text search. No file or network access is needed to query.

pub mod comments;
mod discovery;
pub mod enrichment;
mod filters;
mod index;
mod inventory;
mod language;
pub mod links;
mod ranking;
mod spelling;
mod status;
pub mod tasks;
mod watcher;

pub use discovery::{Discovery, NoteMatch};
pub use filters::Filters;
pub use index::{FileId, Index};
pub use inventory::{Count, Inventory};
pub use ranking::{Hit, Origin, Provenance, SearchMember, SearchOrder, SearchWindow};

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct SearchSnapshot {
    pub snapshot: String,
    /// Reuse the previous complete set. Matches are omitted when unchanged.
    pub unchanged: bool,
    /// Too many results. Matches are empty. Narrow the search before comparing.
    pub overflow: bool,
    pub matches: Vec<SearchMember>,
}
pub use status::{DescriptionStatus, ImageProgress, IndexStatus};

pub struct ImageReport<T> {
    pub metadata: Option<obsidian_images::ImageMetadata>,
    pub status: DescriptionStatus,
    pub description: Option<T>,
    pub reason: Option<&'static str>,
    pub retryable: bool,
}
pub use watcher::{
    Change, ChangePage, MediaChange, MediaChanges, MediaUpdates, NoteDelta, PropertyChange,
    ProviderBlocks, TaskChanges, VideoLookup, VideoProgress, WatchedIndex,
};
