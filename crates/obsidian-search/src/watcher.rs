use std::{
    collections::HashMap,
    fmt::Write,
    io,
    sync::{Arc, RwLock, mpsc},
    thread,
    time::{Duration, Instant},
};

mod images;
use obsidian_images::Analyzer;
use obsidian_markdown::Structure;
use obsidian_vaults::{FileStamp, MountedVaults, Snapshot, Vault, VaultError};

use sha2::{Digest, Sha256};

use crate::{FileId, Hit, Index, IndexStatus, index::Metadata};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const AUDIT_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    index: Index,
    images: images::Queue,
    status: HashMap<String, IndexStatus>,
}

// Wake an idle poll immediately. If a scan is in progress, allow it to
// release the vault handles without waiting indefinitely on a stuck mount.
struct Worker(mpsc::Sender<mpsc::Sender<()>>);

impl Drop for Worker {
    fn drop(&mut self) {
        let (finished, wait) = mpsc::channel();
        if self.0.send(finished).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(1));
        }
    }
}

/// One watcher per server. Dropping the last handle stops the worker.
#[derive(Clone)]
pub struct WatchedIndex {
    state: Arc<RwLock<State>>,
    _lifetime: Arc<Worker>,
}

impl WatchedIndex {
    /// All paths, revisions and excerpts in one response share one read lock.
    pub fn with_links<T>(
        &self,
        vault: &str,
        read: impl FnOnce(crate::links::View<'_>) -> Result<T, &'static str>,
    ) -> Result<T, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let graph = state.index.graphs.get(vault).ok_or("Unknown vault")?;
        if state.status[vault].stale() {
            return Err("Link index unavailable during an incomplete scan");
        }
        read(crate::links::View::new(&state.index, graph))
    }

    pub fn start(vaults: Arc<MountedVaults>) -> io::Result<Self> {
        Self::configured(vaults, POLL_INTERVAL, None)
    }

    pub fn with_analysis(vaults: Arc<MountedVaults>, analyzer: Analyzer) -> io::Result<Self> {
        Self::configured(vaults, POLL_INTERVAL, Some(analyzer))
    }

    #[cfg(test)]
    fn with_interval(vaults: Arc<MountedVaults>, interval: Duration) -> io::Result<Self> {
        Self::configured(vaults, interval, None)
    }

    fn configured(
        vaults: Arc<MountedVaults>,
        interval: Duration,
        analyzer: Option<Analyzer>,
    ) -> io::Result<Self> {
        let state = Arc::new(RwLock::new(State::default()));
        if let Some(analyzer) = analyzer {
            images::start(&state, vaults.clone(), analyzer)?;
        }
        let mut watcher = Watcher::new(Arc::clone(&state));
        // Make the first query complete, even when the client connects immediately.
        watcher.refresh(&vaults);
        let (sender, receiver) = mpsc::channel::<mpsc::Sender<()>>();
        thread::Builder::new()
            .name("vault-watcher".into())
            .spawn(move || {
                loop {
                    match receiver.recv_timeout(interval) {
                        Err(mpsc::RecvTimeoutError::Timeout) => watcher.refresh(&vaults),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Ok(finished) => {
                            drop(vaults);
                            drop(watcher);
                            let _ = finished.send(());
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            state,
            _lifetime: Arc::new(Worker(sender)),
        })
    }

    pub fn search(
        &self,
        query: &str,
        vault: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .search(query, vault, limit)
    }

    pub fn search_filtered(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        limit: usize,
        filters: crate::Filters,
    ) -> Result<Vec<Hit>, &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .search_filtered(query, vault, limit, filters)
    }

    pub fn inventory(
        &self,
        vault: &str,
        what: crate::Inventory,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<crate::Count>, bool), &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .inventory(vault, what, offset, limit)
    }

    pub fn discover(
        &self,
        vault: &str,
        request: crate::Discovery<'_>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<crate::NoteMatch>, bool), &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .discover(vault, request, offset, limit)
    }

    pub fn sync_progress(
        &self,
        vault: &str,
    ) -> Result<(IndexStatus, crate::ImageProgress), &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let status = state
            .status
            .get(vault)
            .ok_or("Unknown vault. Use list_vaults to see configured names.")?;
        Ok((status.clone(), state.images.progress(vault, status)))
    }

    pub fn status(&self, vault: &str) -> Result<IndexStatus, &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .status
            .get(vault)
            .cloned()
            .ok_or("Unknown vault. Use list_vaults to see configured names.")
    }

    pub fn indexed_revision(&self, file: &FileId) -> Result<Option<String>, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        Ok(state
            .index
            .docs
            .get(file)
            .map(|doc| doc.metadata.revision.clone()))
    }

    /// Readers must first open the current file through the vault. A cached
    /// structure is usable only for the very same bytes, even between polls.
    pub fn structure(&self, file: &FileId, text: &str) -> Arc<Structure> {
        let cached = self.state.read().ok().and_then(|state| {
            state
                .index
                .docs
                .get(file)
                .filter(|doc| doc.text == text)
                .and_then(|doc| doc.metadata.structure.clone())
        });
        cached.unwrap_or_else(|| Arc::new(Structure::parse(text)))
    }
}

#[derive(Clone, Copy)]
struct Observed {
    stamp: FileStamp,
    digest: Option<[u8; 32]>,
}

struct Watcher {
    state: Arc<RwLock<State>>,
    previous: HashMap<String, HashMap<String, Observed>>,
    last_audit: Instant,
}

impl Watcher {
    fn new(state: Arc<RwLock<State>>) -> Self {
        Self {
            state,
            previous: HashMap::new(),
            last_audit: Instant::now(),
        }
    }

    fn refresh(&mut self, vaults: &MountedVaults) {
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

    fn scan(&mut self, name: &str, vault: &Vault, snapshot: Snapshot, audit: bool) {
        let previous = self.previous.entry(name.to_owned()).or_default();
        let mut failures = snapshot.failures;
        let mut current = HashMap::with_capacity(snapshot.files.len());
        let mut changes = Vec::new();
        let mut touched = Vec::new();
        let file = |path: &str| FileId {
            vault: name.to_owned(),
            path: path.to_owned(),
        };
        for (path, stamp) in snapshot.files {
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
                    // Same framing as tools/headless/export.mjs. Cache each leaf
                    // alongside its stamp so idle polls never reread the note.
                    let digest = Sha256::new()
                        .chain_update(path.as_bytes())
                        .chain_update([0])
                        .chain_update(text.as_bytes())
                        .finalize();
                    let id = file(&path);
                    let indexed = self
                        .state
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
                    } else {
                        let mut metadata = Metadata::prepare(&path, &text);
                        metadata.modified = Some(stamp.modified);
                        changes.push((id, text, metadata));
                    }
                    Some(digest.into())
                }
                Err(VaultError::NotText) => None,
                Err(_) => {
                    failures += 1;
                    continue; // No cached stamp, so the next poll retries the read.
                }
            };
            current.insert(path, Observed { stamp, digest });
        }

        // Publish the vault and its status together. Unconfirmed paths disappear
        // from search immediately, but an incomplete scan never advances generation.
        let eligible = current
            .values()
            .filter(|item| item.digest.is_some())
            .count();
        let revision = if changes.is_empty()
            && let Some(last) = self.state.read().unwrap().status.get(name)
            && last.eligible_files == eligible
        {
            last.revision.clone()
        } else {
            let mut leaves: Vec<_> = current.values().filter_map(|item| item.digest).collect();
            leaves.sort_unstable();
            let mut hex = String::with_capacity(64);
            for byte in Sha256::digest(leaves.as_flattened()) {
                write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
            }
            hex
        };
        let mut changed = !changes.is_empty() || !touched.is_empty();
        // Only this watcher changes the document set. The image worker can
        // update captions concurrently without affecting link resolution.
        let rebuild = {
            let state = self.state.read().unwrap();
            !changes.is_empty()
                || state
                    .status
                    .get(name)
                    .is_none_or(|s| s.eligible_files != eligible)
                || state
                    .index
                    .graphs
                    .get(name)
                    .is_none_or(|g| g.attachments != snapshot.attachments)
        };
        let graph = if rebuild {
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
                snapshot.attachments,
            ))
        } else {
            None
        };
        let mut state = self.state.write().unwrap();
        if let Some(graph) = graph {
            changed |= state.index.graphs.contains_key(name);
            state.index.graphs.insert(name.to_owned(), graph);
        }
        for (id, modified) in touched {
            if let Some(doc) = state.index.docs.get_mut(&id) {
                doc.metadata.modified = Some(modified);
            }
        }
        for (path, old) in previous.iter() {
            if old.digest.is_some() && current.get(path).and_then(|item| item.digest).is_none() {
                state.index.remove(&file(path));
                changed = true;
            }
        }
        let catalog = obsidian_images::Catalog::new(&snapshot.images);
        for (id, text, mut metadata) in changes {
            state
                .images
                .retain_captions(&state.index, &id, &mut metadata, &catalog);
            state.index.insert_prepared(id, text, metadata);
        }
        let status = IndexStatus::after_scan(
            state.status.get(name),
            eligible,
            failures,
            audit,
            changed,
            revision,
        );
        state.status.insert(name.to_owned(), status);
        let State {
            images,
            index,
            status,
        } = &mut *state;
        images.refresh(
            name,
            index,
            status.get_mut(name).unwrap(),
            snapshot.images,
            changed,
        );
        *previous = current;
    }
}

#[cfg(test)]
mod tests;
