//! Per-vault observations. Only compare revisions across *complete* scans.
use super::{FileId, Index, WatchedIndex};
use crate::index::Fingerprint;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

mod properties;
mod renames;
mod tasks;
use properties::Properties;
pub use properties::PropertyChange;
pub use tasks::TaskChanges;

const CAPACITY: usize = 2048;
const WINDOW: Duration = Duration::from_secs(4);
const EXPIRED: &str = "Invalid or expired change cursor (wrong vault, missing checkpoint or history expired). Reconcile current notes and start a new baseline without a cursor.";

/// Net change in indexed Markdown structure, without content or field values.
#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub struct NoteDelta {
    pub bytes: i64,
    pub lines: i64,
    pub headings: i64,
    pub tasks: i64,
    pub links: i64,
    pub tags: i64,
    pub images: i64,
    pub videos: i64,
}

impl std::ops::Sub for NoteDelta {
    type Output = Self;
    fn sub(self, old: Self) -> Self {
        Self {
            bytes: self.bytes - old.bytes,
            lines: self.lines - old.lines,
            headings: self.headings - old.headings,
            tasks: self.tasks - old.tasks,
            links: self.links - old.links,
            tags: self.tags - old.tags,
            images: self.images - old.images,
            videos: self.videos - old.videos,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub(super) before: Properties,
    pub(super) after: Properties,
    pub delta: Option<NoteDelta>,
    pub path: String,
    pub previous_path: Option<String>,
    #[serde(skip)]
    pub rename_basis: Option<&'static str>,
    pub similarity: Option<f64>,
    #[serde(deserialize_with = "label")]
    pub kind: Label,
    pub observed_at: SystemTime,
    pub previous_revision: Option<String>,
    pub revision: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Snapshot {
    tasks: Option<Vec<tasks::Stamp>>,
    properties: Properties,
    counts: Option<NoteDelta>,
    revision: String,
    fingerprint: Option<Arc<Fingerprint>>,
    nonempty: bool,
}

pub(super) fn snapshot(index: &Index, id: &FileId, budget: usize) -> Option<Snapshot> {
    index.docs.get(id).map(|doc| Snapshot {
        tasks: doc.metadata.structure.as_ref().map_or_else(
            || Some(Vec::new()),
            |note| tasks::capture(note, &doc.text, budget),
        ),
        properties: doc
            .metadata
            .structure
            .as_ref()
            .map_or(Properties::Unknown, |note| {
                Properties::capture(&note.frontmatter)
            }),
        counts: doc.metadata.structure.as_ref().map(|note| NoteDelta {
            bytes: doc.text.len() as i64,
            lines: note.line_count() as i64,
            headings: note.headings.len() as i64,
            tasks: note.tasks.len() as i64,
            links: note.links.len() as i64,
            tags: note.tags.len() as i64,
            images: note.images.len() as i64,
            videos: note.videos.len() as i64,
        }),
        revision: doc.metadata.revision.clone(),
        fingerprint: doc.metadata.fingerprint.clone(),
        nonempty: !doc.text.trim().is_empty(),
    })
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Waiting {
    #[serde(skip, default = "Instant::now")]
    at: Instant,
    candidate: bool,
    fingerprint: Option<Arc<Fingerprint>>,
    event: Event,
}

// A pair occupies the later position. Keep the raw second event for clients
// whose baseline fell between the two observations.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Event {
    tasks: tasks::Edits,
    position: u64,
    change: Change,
    partner: Option<Partner>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Partner {
    tasks: tasks::Edits,
    properties: Properties,
    position: u64,
    path: String,
    revision: String,
    similarity: f64,
}

impl Event {
    fn since(&self, baseline: u64) -> Change {
        let mut change = self.change.clone();
        if let Some(first) = self.partner.as_ref().filter(|p| p.position > baseline) {
            if change.kind == "created" {
                change.before = first.properties.clone();
                change.previous_path = Some(first.path.clone());
                change.previous_revision = Some(first.revision.clone());
            } else {
                change.after = first.properties.clone();
                change.previous_path =
                    Some(std::mem::replace(&mut change.path, first.path.clone()));
                change.revision = Some(first.revision.clone());
            }
            change.kind = "renamed";
            change.rename_basis = Some(if change.previous_revision == change.revision {
                "exact"
            } else {
                "similar"
            });
            change.similarity = Some(first.similarity);
        }
        change
    }
}

pub struct ChangePage {
    pub changes: Vec<Change>,
    pub next_cursor: String,
    pub has_more: bool,
    pub last_scan_at: SystemTime,
}

// Hashes must match between processes for the same checkpoint format.
fn fingerprint(value: impl serde::Serialize) -> u64 {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(&value).expect("journal fingerprints use JSON values");
    let hash = Sha256::digest(bytes);
    u64::from_be_bytes(hash[..8].try_into().unwrap())
}

type Label = &'static str;

fn label<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let raw = <String as serde::Deserialize>::deserialize(d)?;
    [
        "created",
        "modified",
        "removed",
        "added",
        "completed",
        "reopened",
        "updated",
        "moved",
        "null",
        "boolean",
        "number",
        "string",
        "array",
        "object",
    ]
    .into_iter()
    .find(|s| *s == raw)
    .ok_or_else(|| serde::de::Error::custom("Unknown journal label"))
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Epoch(String);

impl Default for Epoch {
    fn default() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Journal {
    // Keep the last confirmed revision for paths affected by a failed walk.
    // Subsequent partial scans must not overwrite those original values.
    #[serde(skip)]
    pending: BTreeMap<FileId, Option<Snapshot>>,
    #[serde(skip)]
    pending_tasks: usize,
    retained_tasks: usize,
    #[serde(skip)]
    overflow: bool,
    waiting: VecDeque<Waiting>,
    history: VecDeque<Event>,
    evicted_through: u64,
    sequence: u64,
    epoch: Epoch,
}

impl Journal {
    pub(super) fn version(&self) -> (&str, u64, u64, usize) {
        (
            &self.epoch.0,
            self.sequence,
            self.published(),
            self.waiting.len(),
        )
    }

    pub(super) fn pending_removal(&self, path: &str) -> bool {
        self.waiting.iter().any(|w| {
            let event = &w.event;
            (event.change.kind == "removed" && event.change.path == path)
                || (event.change.kind == "created"
                    && event.partner.as_ref().is_some_and(|p| p.path == path))
        })
    }

    pub(super) fn resume(
        &mut self,
        vault: &str,
        index: &Index,
        mut files: BTreeMap<String, Snapshot>,
    ) {
        let now = Instant::now();
        for item in &mut self.waiting {
            let age = item.event.change.observed_at.elapsed().unwrap_or_default();
            item.at = now
                .checked_sub(age.min(WINDOW + Duration::from_secs(1)))
                .unwrap_or(now);
        }
        for (id, doc) in &index.docs {
            if id.vault != vault || !obsidian_vaults::is_markdown(&id.path) {
                continue;
            }
            let previous = files.remove(&id.path);
            if previous
                .as_ref()
                .is_none_or(|s| s.revision != doc.metadata.revision)
            {
                self.pending.insert(id.as_ref().clone(), previous);
            }
        }
        for (path, old) in files {
            self.pending.insert(
                FileId {
                    vault: vault.into(),
                    path,
                },
                Some(old),
            );
        }
        self.overflow = self.pending.len() > CAPACITY;
    }

    pub(super) fn pending_paths(&self) -> impl Iterator<Item = &String> {
        self.pending.keys().map(|id| &id.path)
    }

    pub(super) fn overflowing(&self) -> bool {
        self.overflow
    }

    pub(super) fn published(&self) -> u64 {
        self.history.back().map_or(0, |event| event.position)
    }

    pub(super) fn published_since(&self, cursor: u64) -> Vec<Change> {
        let start = self.history.partition_point(|e| e.position <= cursor);
        self.history.range(start..).map(|e| e.since(0)).collect()
    }

    pub fn stage(&mut self, index: &Index, id: &FileId) {
        if self.overflow {
            return;
        }
        self.pending.entry(id.clone()).or_insert_with(|| {
            let old = snapshot(index, id, tasks::CAPACITY - self.pending_tasks);
            self.pending_tasks += tasks::stamps(&old).map_or(0, <[_]>::len);
            old
        });
        if self.pending.len() > CAPACITY {
            self.pending.clear();
            self.overflow = true;
        }
    }

    pub fn confirm(&mut self, index: &Index, observed_at: SystemTime, now: Instant) {
        if self.overflow {
            // A single batch larger than the whole journal cannot be replayed.
            // Expire all checkpoints instead of publishing a partial delta.
            *self = Self::default();
            return;
        }
        // Close old windows before adding unrelated observations. Exactly
        // four seconds apart still counts as a possible match.
        if !self.pending.is_empty() {
            let expired = self
                .waiting
                .partition_point(|w| now.duration_since(w.at) > WINDOW);
            self.flush(expired);
        }
        // Under memory pressure, publish the older batch without guessing.
        if self.waiting.len() + self.pending.len() > CAPACITY {
            self.publish(self.waiting.len());
        }
        self.pending_tasks = 0;
        let mut waiting_tasks = self
            .waiting
            .iter()
            .map(|w| w.event.task_count())
            .sum::<usize>();
        for (id, before) in std::mem::take(&mut self.pending) {
            let after = snapshot(index, &id, tasks::CAPACITY);
            let (kind, candidate) = match (&before, &after) {
                (None, Some(new)) => ("created", Some(new)),
                (Some(old), None) => ("removed", Some(old)),
                (Some(old), Some(new)) if old.revision != new.revision => ("modified", None),
                _ => continue,
            };
            let edits = tasks::compare(tasks::stamps(&before), tasks::stamps(&after))
                .filter(|edits| waiting_tasks + edits.len() <= tasks::CAPACITY);
            waiting_tasks += edits.as_ref().map_or(0, Vec::len);
            self.sequence += 1;
            self.waiting.push_back(Waiting {
                at: now,
                candidate: candidate.is_some_and(|s| s.nonempty),
                fingerprint: candidate.and_then(|s| s.fingerprint.clone()),
                event: Event {
                    tasks: edits,
                    position: self.sequence,
                    partner: None,
                    change: Change {
                        before: before
                            .as_ref()
                            .map(|s| s.properties.clone())
                            .unwrap_or_default(),
                        after: after
                            .as_ref()
                            .map(|s| s.properties.clone())
                            .unwrap_or_default(),
                        path: id.path,
                        previous_path: None,
                        rename_basis: None,
                        similarity: None,
                        kind,
                        observed_at,
                        delta: before
                            .as_ref()
                            .and_then(|s| s.counts)
                            .zip(after.as_ref().and_then(|s| s.counts))
                            .map(|(old, new)| new - old),
                        previous_revision: before.map(|s| s.revision),
                        revision: after.map(|s| s.revision),
                    },
                },
            });
        }
        // Even an idle complete scan must drain expired observations. Keep
        // intervening edits ordered behind any unresolved create/remove.
        let due = self
            .waiting
            .partition_point(|w| now.duration_since(w.at) >= WINDOW);
        self.flush(due);
    }

    fn flush(&mut self, due: usize) {
        if due > 0 {
            renames::reconcile(&mut self.waiting, due);
        }
        let ready = self.waiting.iter().take_while(|w| !w.candidate).count();
        self.publish(ready);
    }

    fn publish(&mut self, count: usize) {
        for item in self.waiting.drain(..count) {
            if self.history.len() == CAPACITY {
                let oldest = self.history.pop_front().unwrap();
                self.evicted_through = oldest.position;
                self.retained_tasks -= oldest.task_count();
            }
            self.retained_tasks += item.event.task_count();
            self.history.push_back(item.event);
        }
        if self.retained_tasks > tasks::CAPACITY {
            // An oversized task burst only expires task history, never note cursors.
            for event in &mut self.history {
                let count = event.task_count();
                if count > 0 {
                    event.discard_tasks();
                    self.retained_tasks -= count;
                    if self.retained_tasks <= tasks::CAPACITY {
                        break;
                    }
                }
            }
        }
    }

    fn cursor(&self, baseline: u64, position: u64) -> String {
        format!(
            "{baseline}.{position}.{:016x}",
            fingerprint((&self.epoch.0, baseline, position))
        )
    }

    fn page(
        &self,
        cursor: Option<&str>,
        limit: usize,
        last_scan_at: SystemTime,
    ) -> Result<ChangePage, &'static str> {
        // The baseline is fixed across pages, even if a page ends between
        // the two raw positions of a rename.
        let (baseline, position) = match cursor {
            None => (self.sequence, self.sequence),
            Some(raw) => raw
                .split_once('.')
                .and_then(|(start, rest)| {
                    Some((start.parse().ok()?, rest.split_once('.')?.0.parse().ok()?))
                })
                .filter(|&(b, p)| p >= self.evicted_through && self.cursor(b, p) == raw)
                .ok_or(EXPIRED)?,
        };
        let start = self.history.partition_point(|e| e.position <= position);
        let end = (start + limit).min(self.history.len());
        let changes = self
            .history
            .range(start..end)
            .map(|e| e.since(baseline))
            .collect();
        let next = if start == end {
            position
        } else {
            self.history[end - 1].position
        };
        Ok(ChangePage {
            changes,
            next_cursor: self.cursor(baseline, next),
            has_more: end < self.history.len(),
            last_scan_at,
        })
    }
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
        state
            .published(vault)?
            .page(cursor, limit, status.last_scan_at)
    }
}

#[cfg(test)]
mod scenarios;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_retained_checkpoint_is_still_replayable() {
        let now = SystemTime::now();
        let mut journal = Journal::default();
        let index = Index::default();
        let cursor = journal.cursor(0, 0);
        let id = FileId {
            vault: "A".into(),
            path: "X.md".into(),
        };
        let tick = Instant::now();
        for _ in 0..=CAPACITY {
            journal.pending.insert(
                id.clone(),
                Some(Snapshot {
                    tasks: Some(Vec::new()),
                    properties: Properties::default(),
                    counts: None,
                    revision: "old".into(),
                    fingerprint: None,
                    nonempty: false,
                }),
            );
            journal.confirm(&index, now, tick);
        }
        assert!(journal.page(Some(&cursor), 1, now).is_err());
        let first = journal.cursor(0, 1);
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
        journal.confirm(&index, now, tick);
        assert!(journal.page(Some(&first), 1, now).is_err());
        assert!(journal.page(None, 1, now).unwrap().changes.is_empty());
    }
}
