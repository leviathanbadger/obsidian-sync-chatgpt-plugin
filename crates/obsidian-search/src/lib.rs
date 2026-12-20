//! Local, in-memory full-text search. No file or network access is needed to query.

pub mod comments;
mod discovery;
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
pub use ranking::{Hit, Origin, Provenance};
pub use status::{DescriptionStatus, ImageProgress, IndexStatus};
pub use watcher::{Change, ChangePage, MediaUpdates, VideoLookup, VideoProgress, WatchedIndex};
