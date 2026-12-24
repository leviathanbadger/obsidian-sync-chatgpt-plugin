//! Stage filesystem changes before publishing a consistent vault snapshot.
use super::*;
use obsidian_sync::{export_leaf, export_revision};
use std::time::SystemTime;

#[derive(Clone, Copy)]
struct Observed {
    stamp: FileStamp,
    digest: Option<[u8; 32]>,
}

pub(super) struct Watcher {
    pub(super) state: Arc<RwLock<State>>,
    previous: HashMap<String, HashMap<String, Observed>>,
    pub(super) checkpoints: HashMap<String, checkpoints::Checkpoint>,
    pub(super) last_audit: Instant,
}

impl Watcher {
    pub(super) fn new(state: Arc<RwLock<State>>) -> Self {
        Self {
            state,
            previous: HashMap::new(),
            checkpoints: HashMap::new(),
            last_audit: Instant::now(),
        }
    }

    pub(super) fn refresh(&mut self, vaults: &MountedVaults) {
        // Docker bind mounts can miss OS events. Compare metadata on every
        // pass and periodically compare content for timestamp-preserving saves.
        let audit = self.previous.is_empty() || self.last_audit.elapsed() >= AUDIT_INTERVAL;
        for (name, vault) in vaults {
            self.scan(name, vault, vault.snapshot(), audit);
        }
        if audit {
            self.last_audit = Instant::now();
        }
    }

    pub(super) fn scan(&mut self, name: &str, vault: &Vault, snapshot: Snapshot, audit: bool) {
        let previous = self.previous.entry(name.to_owned()).or_default();
        let Staged {
            current,
            changes,
            touched,
            failures,
        } = Staged::read(&self.state, previous, name, vault, snapshot.files, audit);
        let failures = snapshot.failures + failures;

        // Publish the vault and its status together. Unconfirmed paths disappear
        // from search immediately, but an incomplete scan never advances generation.
        let eligible = current
            .values()
            .filter(|item| item.digest.is_some())
            .count();
        // An unchanged file count with no additions or edits also rules
        // out deletions. Avoid another pass over all paths on idle polls.
        let (cached_revision, attachments_changed, paths_changed) = {
            let state = self.state.read().unwrap();
            let cached = state
                .status
                .get(name)
                .filter(|last| changes.is_empty() && last.eligible_files == eligible)
                .map(|last| last.revision.clone());
            let graph = state.index.graphs.get(name);
            let attachments_changed = graph.is_none_or(|g| g.attachments != snapshot.attachments);
            let paths_changed = attachments_changed
                && graph.is_none_or(|g| !g.attachments.keys().eq(snapshot.attachments.keys()));
            (cached, attachments_changed, paths_changed)
        };
        let mut removed = Vec::new();
        let revision = cached_revision.unwrap_or_else(|| {
            for (path, old) in previous.iter() {
                if old.digest.is_some() && current.get(path).and_then(|item| item.digest).is_none()
                {
                    removed.push(file(name, path));
                }
            }
            export_revision(current.values().filter_map(|item| item.digest).collect())
        });
        let notes_changed = changes.iter().any(|(_, _, meta)| meta.structure.is_some())
            || removed
                .iter()
                .any(|id| obsidian_vaults::is_markdown(&id.path));
        let changed = !changes.is_empty()
            || !touched.is_empty()
            || !removed.is_empty()
            || attachments_changed;
        // Only the watcher changes the document set. Concurrent caption
        // updates cannot affect link resolution.
        let mut attachments = snapshot.attachments;
        let graph = if notes_changed || paths_changed {
            let mut notes: HashMap<_, _> = self
                .state
                .read()
                .unwrap()
                .index
                .docs
                .iter()
                .filter(|(id, _)| {
                    id.vault == name && current.get(&id.path).is_some_and(|e| e.digest.is_some())
                })
                .filter_map(|(id, doc)| Some((id.clone(), doc.metadata.structure.clone()?)))
                .collect();
            for (id, _, metadata) in &changes {
                if let Some(structure) = &metadata.structure {
                    notes.insert(Arc::new(id.clone()), structure.clone());
                }
            }
            Some(crate::links::Graph::build(
                notes.into_iter(),
                std::mem::take(&mut attachments),
            ))
        } else {
            None
        };
        *previous = current;
        let loaded = if failures == 0 {
            self.load_comments(name)
        } else {
            None
        };
        let mut state = self.state.write().unwrap();
        let initialized = state
            .status
            .get(name)
            .is_some_and(|s| s.last_complete_scan_at.is_some());
        if initialized && notes_changed {
            let State {
                journals, index, ..
            } = &mut *state;
            let journal = journals.get_mut(name).unwrap();
            for id in removed.iter().chain(changes.iter().map(|(id, _, _)| id)) {
                if obsidian_vaults::is_markdown(&id.path) {
                    journal.stage(index, id);
                }
            }
        }
        if attachments_changed && graph.is_none() {
            // A binary replacement changes inventory cursors but not link resolution.
            std::mem::swap(
                &mut state.index.graphs.get_mut(name).unwrap().attachments,
                &mut attachments,
            );
        }
        let retired = graph.and_then(|g| state.index.graphs.insert(name.to_owned(), g));
        for (id, modified) in touched {
            if let Some(doc) = state.index.docs.get_mut(&id) {
                doc.metadata.modified = Some(modified);
            }
        }
        for id in removed {
            state.index.remove(&id);
        }
        let catalog = obsidian_images::Catalog::new(&snapshot.images);
        for (id, text, mut metadata) in changes {
            state
                .images
                .retain_captions(&state.index, &id, &mut metadata, &catalog);
            state.index.insert_prepared(id, text, metadata);
        }
        let mut status = IndexStatus::after_scan(
            state.status.get(name),
            eligible,
            failures,
            audit,
            changed,
            revision,
        );
        let mut comments_changed = false;
        if failures == 0 {
            let State {
                journals, index, ..
            } = &mut *state;
            let journal = journals.entry(name.to_owned()).or_default();
            if let Some(checkpoint) = self.checkpoints.get_mut(name) {
                checkpoint.stage(name, index, journal);
            }
            let overflow = journal.overflowing();
            let cursor = journal.published();
            journal.confirm(index, status.last_scan_at, Instant::now());
            let events = journal.published_since(cursor);
            let refresh = notes_changed
                || !initialized
                || state.status.get(name).is_some_and(|s| s.failures > 0);
            comments_changed = state.reconcile_comments(name, loaded, events, refresh, overflow);
        }
        if comments_changed && !changed {
            status.generation += 1;
        }
        state.status.insert(name.to_owned(), status);
        let State {
            images,
            index,
            status,
            ..
        } = &mut *state;
        let notes_changed = notes_changed || comments_changed;
        images.refresh(
            name,
            index,
            status.get_mut(name).unwrap(),
            snapshot.images,
            notes_changed,
        );
        if notes_changed {
            state.refresh_videos(name);
        }
        if changed || comments_changed || failures > 0 {
            state.updates.vault(name);
        }
        // Reclaim the old graph and file stamps outside the write lock.
        drop(state);
        drop(retired);
        if failures == 0 {
            self.flush_comments(name);
            if let Some(checkpoint) = self.checkpoints.get_mut(name) {
                checkpoint.flush(name, &self.state);
            }
        }
    }
}

fn file(vault: &str, path: &str) -> FileId {
    FileId {
        vault: vault.into(),
        path: path.into(),
    }
}

struct Staged {
    current: HashMap<String, Observed>,
    changes: Vec<(FileId, String, Metadata)>,
    touched: Vec<(FileId, SystemTime)>,
    failures: usize,
}

impl Staged {
    fn read(
        state: &RwLock<State>,
        previous: &HashMap<String, Observed>,
        name: &str,
        vault: &Vault,
        files: Vec<(String, FileStamp)>,
        audit: bool,
    ) -> Self {
        let mut failures = 0;
        let mut current = HashMap::with_capacity(files.len());
        let mut changes = Vec::new();
        let mut touched = Vec::new();
        for (path, stamp) in files {
            if !audit
                && let Some(old) = previous.get(&path)
                && old.stamp == stamp
            {
                current.insert(path, *old);
                continue;
            }
            // Stage only changed text. Never hold the index lock across filesystem I/O.
            let digest = match vault.read_file(&path) {
                Ok(text) => {
                    let id = file(name, &path);
                    let indexed = state
                        .read()
                        .unwrap()
                        .index
                        .docs
                        .get(&id)
                        .filter(|doc| doc.text == text)
                        .and_then(|doc| doc.metadata.modified);
                    if let Some(old) = indexed {
                        if old != stamp.modified {
                            touched.push((id, stamp.modified));
                        }
                        Some(
                            previous
                                .get(&path)
                                .and_then(|o| o.digest)
                                .unwrap_or_else(|| export_leaf(&path, &text)),
                        )
                    } else {
                        let digest = export_leaf(&path, &text);
                        let mut metadata = Metadata::prepare(&path, &text);
                        metadata.modified = Some(stamp.modified);
                        changes.push((id, text, metadata));
                        Some(digest)
                    }
                }
                Err(VaultError::NotText) => None,
                Err(_) => {
                    failures += 1;
                    continue; // No cached stamp, so the next poll retries the read.
                }
            };
            current.insert(path, Observed { stamp, digest });
        }

        Self {
            current,
            changes,
            touched,
            failures,
        }
    }
}
