use super::ListAttachments;
use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileStamp, MAX_ATTACHMENT_BYTES, Vault};
use rmcp::schemars;
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_READS: usize = 4096;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Duplicates {
    vault: String,
    groups: Vec<Group>,
    /// Matching files above 64 MiB excluded from comparison across all pages.
    skipped_oversized: usize,
    /// A page can be empty if its scan budget was spent ruling out matches.
    next_cursor: Option<String>,
}
#[derive(Serialize, schemars::JsonSchema)]
struct Group {
    sha256: String,
    size_bytes: u64,
    /// Total matching paths in this group, including other pages.
    count: usize,
    /// Zero-based starting position of this slice of paths.
    offset: usize,
    paths: Vec<String>,
}

type Candidates = BTreeMap<u64, Vec<(String, FileStamp)>>;
impl ListAttachments {
    pub fn duplicates(self, vault: &Vault, index: &WatchedIndex) -> Result<Duplicates, String> {
        let (filter, page, limit) = self.start(index, "duplicates")?;
        // Size is a cheap necessary condition. Clone only candidate paths,
        // then release the index lock before any filesystem work.
        let (candidates, skipped_oversized) = index.with_links(&self.vault, |view| {
            let mut counts = BTreeMap::<u64, usize>::new();
            let mut skipped = 0;
            for a in view.attachments().filter(|a| filter.matches(a)) {
                if a.stamp.size_bytes() > MAX_ATTACHMENT_BYTES {
                    skipped += 1;
                } else {
                    *counts.entry(a.stamp.size_bytes()).or_default() += 1;
                }
            }
            let mut buckets = Candidates::new();
            for a in view.attachments() {
                let size = a.stamp.size_bytes();
                if counts.get(&size).is_some_and(|n| *n > 1) && filter.matches(&a) {
                    buckets
                        .entry(size)
                        .or_default()
                        .push((a.path.to_owned(), a.stamp));
                }
            }
            Ok((buckets, skipped))
        })?;
        let mut groups = Vec::new();
        let mut budget = MAX_BYTES;
        let mut reads = MAX_READS;
        let mut remaining = limit;
        let mut response_bytes = 0;
        let mut cursor = 0;
        let total: usize = candidates.values().map(Vec::len).sum();
        // Cursor ranks all candidates by (size, digest, path), including
        // singletons. Never truncate a size bucket before comparing hashes.
        'sizes: for (size, files) in candidates {
            if cursor + files.len() <= page.offset {
                cursor += files.len();
                continue;
            }
            let cost = size.saturating_mul(files.len() as u64);
            if cost > MAX_BYTES || files.len() > MAX_READS {
                return Err("Too many files with the same size to compare safely. Narrow the folder, format or time range.".into());
            }
            if cost > budget || files.len() > reads || remaining == 0 {
                break;
            }
            budget -= cost;
            reads -= files.len();
            let mut by_hash = BTreeMap::<String, Vec<String>>::new();
            for (path, stamp) in files {
                let hash = vault
                    .attachment_digest(&path, stamp, false)
                    .map_err(|_| "Attachment unavailable or changed. Refresh the inventory.")?
                    .sha256;
                by_hash.entry(hash).or_default().push(path);
            }
            for (sha256, paths) in by_hash {
                let count = paths.len();
                if count < 2 || cursor + count <= page.offset {
                    cursor += count;
                    continue;
                }
                let offset = page.offset.saturating_sub(cursor);
                cursor += offset;
                let mut group = Group {
                    sha256,
                    size_bytes: size,
                    count,
                    offset,
                    paths: vec![],
                };
                for path in paths.into_iter().skip(offset) {
                    // Reserve framing and escaping space for both MCP copies.
                    if remaining == 0 || response_bytes + path.len() + 256 > 96 * 1024 {
                        break;
                    }
                    response_bytes += path.len() + 256;
                    group.paths.push(path);
                    remaining -= 1;
                    cursor += 1;
                }
                let full = group.paths.len() + offset == count;
                if !group.paths.is_empty() {
                    groups.push(group);
                }
                if !full {
                    break 'sizes;
                }
            }
        }
        let consumed = cursor - page.offset;
        Ok(Duplicates {
            vault: self.vault.clone(),
            groups,
            skipped_oversized,
            next_cursor: page.finish(consumed, cursor < total)?,
        })
    }
}
