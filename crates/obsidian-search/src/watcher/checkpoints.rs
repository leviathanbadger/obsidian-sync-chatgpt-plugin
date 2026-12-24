//! The watcher is the sole checkpoint writer. Publish cursors only after
//! Redis acknowledges the history and corresponding complete file baseline.
use super::{
    Index, MountedVaults, State, Watcher,
    changes::{self, Journal},
    processing::History,
};
use obsidian_cache::{CacheError, JournalStore, ResultCache};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::RwLock,
};

const UNAVAILABLE: &str = "Change history temporarily unavailable. Retry with the same cursor.";

#[derive(Default)]
pub(super) struct Published {
    notes: Option<Journal>,
    media: Option<History>,
    failed: bool,
}

impl Published {
    pub(super) fn media(&self) -> Result<&History, &'static str> {
        self.media
            .as_ref()
            .filter(|_| !self.failed)
            .ok_or(UNAVAILABLE)
    }
}

impl State {
    pub(super) fn published(&self, vault: &str) -> Result<&Journal, &'static str> {
        match self.saved.get(vault) {
            None => Ok(&self.journals[vault]),
            Some(s) => s.notes.as_ref().filter(|_| !s.failed).ok_or(UNAVAILABLE),
        }
    }
}

pub(super) struct Checkpoint {
    store: JournalStore,
    restore: Option<BTreeMap<String, changes::Snapshot>>,
    reset: bool,
    dirty: BTreeSet<String>,
}

// The reader and Redis start independently. Retry only the read-only restore
// before starting any watcher, serving a cursor, or publishing a checkpoint.
// The whole startup shares one backoff budget, even with many vaults.
fn restore_when_available(
    mut open: impl FnMut() -> Result<(), CacheError>,
    delays: &mut impl Iterator<Item = u64>,
    mut sleep: impl FnMut(std::time::Duration),
) -> Result<(), CacheError> {
    loop {
        match open() {
            Err(CacheError::Unavailable) => {
                let ms = delays.next().ok_or(CacheError::Unavailable)?;
                sleep(std::time::Duration::from_millis(ms));
            }
            other => return other,
        }
    }
}

impl Watcher {
    pub(super) fn restore(&mut self, vaults: &MountedVaults) -> io::Result<()> {
        let cache = match ResultCache::configured() {
            Ok(cache) => cache,
            Err(CacheError::Disabled) => return Ok(()),
            Err(error) => return Err(io::Error::other(error)),
        };
        let mut delays = [250, 500, 1000, 2000, 4000, 4000, 4000, 4000, 4000, 4000].into_iter();
        for name in vaults.keys() {
            restore_when_available(
                || self.open_journal(&cache, name),
                &mut delays,
                std::thread::sleep,
            )
            .map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub(super) fn open_journal(
        &mut self,
        cache: &ResultCache,
        name: &str,
    ) -> Result<(), CacheError> {
        let (store, mut fields) = cache.open_journal(name)?;
        let mut checkpoint = Checkpoint {
            store,
            restore: None,
            reset: fields.is_empty(),
            dirty: BTreeSet::new(),
        };
        let mut notes = Journal::default();
        let mut media = None;
        if !fields.is_empty() {
            notes = decode(&fields.remove("notes").ok_or(CacheError::Invalid)?)?;
            media = Some(decode(&fields.remove("media").ok_or(CacheError::Invalid)?)?);
            let mut files = BTreeMap::new();
            for (key, bytes) in fields {
                let path = key.strip_prefix("file:").ok_or(CacheError::Invalid)?;
                files.insert(path.to_string(), decode(&bytes)?);
            }
            checkpoint.restore = Some(files);
        }
        let mut state = self.state.write().map_err(|_| CacheError::Unavailable)?;
        state.processing.initialize(name, media);
        state.journals.insert(name.into(), notes);
        state.saved.insert(name.into(), Published::default());
        self.checkpoints.insert(name.into(), checkpoint);
        Ok(())
    }

    pub(super) fn flush_journals(&mut self) {
        for (name, checkpoint) in &mut self.checkpoints {
            if self
                .state
                .read()
                .is_ok_and(|s| s.status.get(name).is_some_and(|v| !v.stale()))
            {
                checkpoint.flush(name, &self.state);
            }
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, CacheError> {
    serde_json::from_slice(bytes).map_err(|_| CacheError::Invalid)
}

impl Checkpoint {
    pub(super) fn stage(&mut self, vault: &str, index: &Index, journal: &mut Journal) {
        if let Some(files) = self.restore.take() {
            journal.resume(vault, index, files);
        }
        self.reset |= journal.overflowing();
        if !self.reset {
            self.dirty.extend(journal.pending_paths().cloned());
        }
    }

    pub(super) fn flush(&mut self, vault: &str, shared: &RwLock<State>) {
        let Ok(state) = shared.read() else { return };
        let old = &state.saved[vault];
        let live = &state.journals[vault];
        let history = state.processing.history(vault);
        let notes = (old.notes.as_ref().map(Journal::version) != Some(live.version()))
            .then(|| live.clone());
        let media = (old.media.as_ref().map(History::tail) != Some(history.tail()))
            .then(|| history.clone());
        if !self.reset && self.dirty.is_empty() && notes.is_none() && media.is_none() {
            return;
        }
        // Snapshot only changed paths. Do not hold the search lock across
        // JSON serialization, network I/O or the AOF fsync.
        if self.reset {
            self.dirty.clear();
            self.dirty.extend(
                state
                    .index
                    .docs
                    .keys()
                    .filter(|id| id.vault == vault && obsidian_vaults::is_markdown(&id.path))
                    .map(|id| id.path.clone()),
            );
        }
        let files: Vec<_> = self
            .dirty
            .iter()
            .map(|path| {
                let id = super::FileId {
                    vault: vault.into(),
                    path: path.clone(),
                };
                (
                    format!("file:{path}"),
                    changes::snapshot(&state.index, &id, usize::MAX),
                )
            })
            .collect();
        drop(state);
        let result = (|| {
            let mut fields = Vec::new();
            for (key, file) in files {
                let value = file
                    .map(|f| serde_json::to_vec(&f))
                    .transpose()
                    .map_err(|_| CacheError::Invalid)?
                    .unwrap_or_default();
                fields.push((key, value));
            }
            if let Some(journal) = &notes {
                fields.push((
                    "notes".into(),
                    serde_json::to_vec(journal).map_err(|_| CacheError::Invalid)?,
                ));
            }
            if let Some(history) = &media {
                fields.push((
                    "media".into(),
                    serde_json::to_vec(history).map_err(|_| CacheError::Invalid)?,
                ));
            }
            self.store.save(self.reset, &fields)
        })();
        let Ok(mut state) = shared.write() else {
            return;
        };
        let saved = state.saved.get_mut(vault).unwrap();
        if let Err(error) = result {
            if !saved.failed {
                eprintln!("Change checkpoint unavailable ({error}). Retrying on complete scans.");
            }
            saved.failed = true;
            return;
        }
        saved.failed = false;
        if notes.is_some() {
            saved.notes = notes;
        }
        if media.is_some() {
            saved.media = media;
        }
        self.reset = false;
        self.dirty.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FileId,
        comments::MediaStatus,
        index::Passage,
        watcher::{processing::Outcome, tests::fixture},
    };
    use std::fs;

    #[test]
    fn startup_waits_for_redis_without_retrying_invalid_journals_or_resetting_the_budget() {
        let mut delays = [1, 2, 3].into_iter();
        let mut waited = 0;
        let mut attempts = [Err(CacheError::Unavailable), Ok(())].into_iter();
        restore_when_available(
            || attempts.next().unwrap(),
            &mut delays,
            |t| waited += t.as_millis(),
        )
        .unwrap();
        assert_eq!(waited, 1);
        assert_eq!(
            restore_when_available(|| Err(CacheError::Invalid), &mut delays, |_| panic!()),
            Err(CacheError::Invalid)
        );
        assert_eq!(
            restore_when_available(|| Err(CacheError::Busy), &mut delays, |_| panic!()),
            Err(CacheError::Busy)
        );
        assert_eq!(
            restore_when_available(
                || Err(CacheError::Unavailable),
                &mut delays,
                |t| waited += t.as_millis()
            ),
            Err(CacheError::Unavailable)
        );
        assert_eq!(waited, 6);
    }

    #[test]
    #[ignore = "tests/redis_cache.py provides a disposable Redis"]
    fn redis_journal_recovers_offline_diffs_and_continuations() {
        let cache = ResultCache::test_instance();
        let (tmp, vaults, mut watcher, first) = fixture();
        let path = tmp.path().join("A/Plan.md");
        fs::write(
            &path,
            "---\nphase: initial\n---\n## Plans\n- [ ] One\n- [ ] Two\n![](art.png)",
        )
        .unwrap();
        watcher.open_journal(&cache, "A").unwrap();
        watcher.refresh(&vaults);
        let before = first.changes("A", None, 1).unwrap().next_cursor;
        let heading = ["Plans".to_string()];
        let tasks = first
            .task_changes("A", None, 1, Some(&heading), None)
            .unwrap()
            .next_cursor;
        let media = first.media_changes("A", None, 1).unwrap().next_cursor;
        assert!(first.changes("B", Some(&before), 1).is_err());

        // Change both tasks and one property while the reader is down.
        fs::write(
            &path,
            "---\nphase: final\n---\n## Plans\n- [x] One\n- [x] Two\n![](art.png)",
        )
        .unwrap();
        let (_, _, mut second, search) = fixture();
        second.open_journal(&cache, "A").unwrap();
        let failed = crate::watcher::Snapshot {
            failures: 1,
            ..Default::default()
        };
        second.scan("A", &vaults["A"], failed, true);
        assert!(search.changes("A", Some(&before), 10).is_err());
        second.refresh(&vaults);
        let page = search.changes("A", Some(&before), 10).unwrap();
        assert_eq!(page.changes.len(), 1);
        let change = &page.changes[0];
        assert_eq!(change.kind, "modified");
        assert!(
            change
                .property_change("phase", Some(&"initial".into()), Some(&"final".into()))
                .is_some()
        );
        let task = search
            .task_changes("A", Some(&tasks), 1, Some(&heading), None)
            .unwrap();
        assert!(task.has_more);
        assert_eq!(task.changes[0].kind, "completed");
        let record = |reader: &Watcher| {
            let mut state = reader.state.write().unwrap();
            let State {
                index, processing, ..
            } = &mut *state;
            processing.record(
                index,
                &FileId {
                    vault: "A".into(),
                    path: "Plan.md".into(),
                },
                Passage::Image(0),
                Outcome {
                    stage: "analysis",
                    status: MediaStatus::Ready,
                    reason: None,
                },
            );
        };
        record(&second);
        assert!(
            search
                .media_changes("A", Some(&media), 10)
                .unwrap()
                .changes
                .is_empty()
        );
        second.flush_journals();
        let (_, fields) = cache.open_journal("A").unwrap();
        assert!(
            fields
                .values()
                .all(|v| !String::from_utf8_lossy(v).contains("Plans"))
        );
        let (_, _, mut third, restarted) = fixture();
        third.open_journal(&cache, "A").unwrap();
        third.refresh(&vaults);
        let last = restarted
            .task_changes("A", Some(&task.next_cursor), 1, Some(&heading), None)
            .unwrap();
        assert_eq!(last.changes[0].kind, "completed");
        assert!(!last.has_more);
        assert!(
            restarted
                .task_changes("A", Some(&task.next_cursor), 1, None, None)
                .is_err()
        );
        record(&third);
        third.flush_journals();
        let results = restarted.media_changes("A", Some(&media), 10).unwrap();
        assert_eq!(results.changes.len(), 1);
        assert_eq!(results.changes[0].path, "Plan.md");
        assert!(
            restarted
                .changes("A", Some(&page.next_cursor), 1)
                .unwrap()
                .changes
                .is_empty()
        );
        // Rename offline, then replace the reader again before the matching window closes.
        fs::rename(&path, tmp.path().join("A/Moved.md")).unwrap();
        let (_, _, mut fourth, _) = fixture();
        fourth.open_journal(&cache, "A").unwrap();
        fourth.refresh(&vaults);
        let (_, fields) = cache.open_journal("A").unwrap();
        assert!(fields.contains_key("file:Moved.md") && !fields.contains_key("file:Plan.md"));
        let (_, _, mut fifth, recovered) = fixture();
        fifth.open_journal(&cache, "A").unwrap();
        fifth.refresh(&vaults);
        std::thread::sleep(std::time::Duration::from_millis(4100));
        fifth.refresh(&vaults);
        let moved = recovered.changes("A", Some(&page.next_cursor), 10).unwrap();
        assert_eq!(moved.changes.len(), 1);
        assert_eq!(moved.changes[0].kind, "renamed");
        assert_eq!(moved.changes[0].previous_path.as_deref(), Some("Plan.md"));
        assert_eq!(moved.changes[0].path, "Moved.md");

        // An old reader cannot overwrite the new checkpoint or issue unsafe cursors.
        fs::write(&path, "stale writer").unwrap();
        watcher.refresh(&vaults);
        assert!(first.changes("A", None, 1).is_err());
        assert!(first.media_changes("A", None, 1).is_err());
    }
}
