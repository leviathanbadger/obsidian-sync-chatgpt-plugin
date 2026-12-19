//! Local, in-memory full-text search. No file or network access is needed to query.

mod index;
mod language;
mod ranking;
mod watcher;

pub use index::{FileId, Index};
pub use ranking::Hit;
pub use watcher::WatchedIndex;
