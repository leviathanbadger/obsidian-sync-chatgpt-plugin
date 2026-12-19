//! Local, in-memory full-text search. No file or network access is needed to query.

mod discovery;
mod index;
mod language;
mod ranking;
mod status;
mod watcher;

pub use discovery::{Discovery, NoteMatch};
pub use index::{FileId, Index};
pub use ranking::Hit;
pub use status::{ImageProgress, IndexStatus};
pub use watcher::WatchedIndex;
