//! Per-vault observations. Only compare revisions across *complete* scans.
use super::{FileId, Index, WatchedIndex};
use std::{
    collections::{BTreeMap, VecDeque},
    hash::{BuildHasher, RandomState},
    time::SystemTime,
};

const CAPACITY: usize = 2048;
const EXPIRED: &str = "Invalid or expired change cursor (restart, wrong vault or history expired). Reconcile current notes and start a new baseline without a cursor.";

#[derive(Clone)]
pub struct Change {
    pub path: String,
    pub kind: &'static str,
    pub observed_at: SystemTime,
    pub previous_revision: Option<String>,
    pub revision: Option<String>,
}

pub struct ChangePage {
    pub changes: Vec<Change>,
    pub next_cursor: String,
    pub has_more: bool,
    pub last_scan_at: SystemTime,
}

#[derive(Default)]
pub(super) struct Journal {
    // Keep the last confirmed revision for paths affected by a failed walk.
    // Subsequent partial scans must not overwrite those original values.
    pending: BTreeMap<FileId, Option<String>>,
    overflow: bool,
    history: VecDeque<Change>,
    sequence: u64,
    keys: RandomState,
}

impl Journal {
    pub fn stage(&mut self, index: &Index, id: &FileId) {
        if self.overflow {
            return;
        }
        self.pending
            .entry(id.clone())
            .or_insert_with(|| revision(index, id));
        if self.pending.len() > CAPACITY {
            self.pending.clear();
            self.overflow = true;
        }
    }

    pub fn confirm(&mut self, index: &Index, observed_at: SystemTime) {
        if self.overflow {
            // A single batch larger than the whole journal cannot be replayed.
            // Expire all checkpoints instead of publishing a partial delta.
            *self = Self::default();
            return;
        }
        for (id, previous_revision) in std::mem::take(&mut self.pending) {
            let revision = revision(index, &id);
            if revision == previous_revision {
                continue;
            }
            let kind = match (&previous_revision, &revision) {
                (None, _) => "created",
                (_, None) => "removed",
                _ => "modified",
            };
            if self.history.len() == CAPACITY {
                self.history.pop_front();
            }
            self.history.push_back(Change {
                path: id.path,
                kind,
                observed_at,
                previous_revision,
                revision,
            });
            self.sequence += 1;
        }
    }

    fn cursor(&self, sequence: u64) -> String {
        format!("{sequence}.{:016x}", self.keys.hash_one(sequence))
    }

    fn page(
        &self,
        cursor: Option<&str>,
        limit: usize,
        last_scan_at: SystemTime,
    ) -> Result<ChangePage, &'static str> {
        let oldest = self.sequence - self.history.len() as u64;
        let position = match cursor {
            None => self.sequence,
            Some(raw) => raw
                .split_once('.')
                .and_then(|(s, _)| s.parse::<u64>().ok())
                .filter(|&n| (oldest..=self.sequence).contains(&n) && self.cursor(n) == raw)
                .ok_or(EXPIRED)?,
        };
        let changes: Vec<_> = self
            .history
            .iter()
            .skip((position - oldest) as usize)
            .take(limit)
            .cloned()
            .collect();
        let end = position + changes.len() as u64;
        Ok(ChangePage {
            changes,
            next_cursor: self.cursor(end),
            has_more: end < self.sequence,
            last_scan_at,
        })
    }
}

fn revision(index: &Index, id: &FileId) -> Option<String> {
    index.docs.get(id).map(|doc| doc.metadata.revision.clone())
}

impl WatchedIndex {
    pub fn changes(
        &self,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<ChangePage, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let status = state.status.get(vault).ok_or("Unknown vault")?;
        if status.stale() {
            return Err("Change history unavailable during an incomplete scan");
        }
        state.journals[vault].page(cursor, limit, status.last_scan_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_retained_checkpoint_is_still_replayable() {
        let now = SystemTime::now();
        let mut journal = Journal::default();
        let index = Index::default();
        let cursor = journal.cursor(0);
        let id = FileId {
            vault: "A".into(),
            path: "X.md".into(),
        };
        for _ in 0..=CAPACITY {
            journal.pending.insert(id.clone(), Some("old".into()));
            journal.confirm(&index, now);
        }
        assert!(journal.page(Some(&cursor), 1, now).is_err());
        let first = journal.cursor(1);
        assert!(journal.page(Some(&first), 1, now).unwrap().has_more);
        for i in 0..=CAPACITY {
            journal.stage(
                &index,
                &FileId {
                    vault: "A".into(),
                    path: format!("{i}.md"),
                },
            );
        }
        journal.confirm(&index, now);
        assert!(journal.page(Some(&first), 1, now).is_err());
        assert!(journal.page(None, 1, now).unwrap().changes.is_empty());
    }
}
