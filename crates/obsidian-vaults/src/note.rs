use std::{fmt::Write, time::SystemTime};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId {
    pub vault: String,
    pub path: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NoteInfo {
    pub size_bytes: usize,
    pub modified_at: SystemTime,
    pub revision: String,
}

/// Hash the original UTF-8 bytes without normalizing line endings or Unicode.
pub fn content_revision(text: &str) -> String {
    let mut revision = String::with_capacity(7 + 64);
    revision.push_str("sha256:");
    for byte in Sha256::digest(text.as_bytes()) {
        write!(revision, "{byte:02x}").expect("writing to a String cannot fail");
    }
    revision
}
