use std::{
    collections::HashMap,
    io,
    sync::{Arc, RwLock, mpsc},
    thread,
    time::{Duration, Instant},
};

mod changes;
mod checkpoints;
mod comments;
pub use changes::{Change, ChangePage, NoteDelta, PropertyChange, TaskChanges};
mod images;
mod media;
mod processing;
pub use processing::{MediaChange, MediaChanges, ProviderBlocks};
mod updates;
pub use updates::MediaUpdates;
mod videos;
use crate::enrichment::Images as Analyzer;
use obsidian_markdown::Structure;
use obsidian_vaults::{FileStamp, MountedVaults, Snapshot, Vault, VaultError};
pub use videos::{VideoLookup, VideoProgress};

mod scan;
use scan::Watcher;

use crate::{FileId, Hit, Index, IndexStatus, index::Metadata};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const AUDIT_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    index: Index,
    search_epoch: std::sync::OnceLock<uuid::Uuid>,
    updates: updates::Publisher,
    processing: processing::Journal,
    saved: HashMap<String, checkpoints::Published>,
    comments: comments::Library,
    journals: HashMap<String, changes::Journal>,
    images: images::Queue,
    videos: videos::Queue,
    status: HashMap<String, IndexStatus>,
}

// Wake an idle poll immediately. If a scan is in progress, allow it to
// release the vault handles without waiting indefinitely on a stuck mount.
enum Command {
    Stop(mpsc::Sender<()>),
    Comment(
        String,
        Box<crate::comments::Edit>,
        mpsc::Sender<Result<(crate::comments::Comment, bool), &'static str>>,
    ),
}
struct Worker(mpsc::SyncSender<Command>);

impl Drop for Worker {
    fn drop(&mut self) {
        let (finished, wait) = mpsc::channel();
        if self.0.try_send(Command::Stop(finished)).is_ok() {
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
        Self::configured(vaults, POLL_INTERVAL, None, None, Default::default())
    }

    pub fn with_analysis(vaults: Arc<MountedVaults>, analyzer: Analyzer) -> io::Result<Self> {
        Self::configured(
            vaults,
            POLL_INTERVAL,
            Some(analyzer),
            None,
            Default::default(),
        )
    }

    #[cfg(test)]
    fn with_interval(vaults: Arc<MountedVaults>, interval: Duration) -> io::Result<Self> {
        Self::configured(vaults, interval, None, None, Default::default())
    }

    pub fn with_enrichment(
        vaults: Arc<MountedVaults>,
        images: Option<Analyzer>,
        videos: Option<crate::enrichment::Videos>,
    ) -> io::Result<Self> {
        Self::with_comments(vaults, images, videos, Default::default())
    }

    pub fn with_comments(
        vaults: Arc<MountedVaults>,
        images: Option<Analyzer>,
        videos: Option<crate::enrichment::Videos>,
        options: crate::comments::Options,
    ) -> io::Result<Self> {
        Self::configured(vaults, POLL_INTERVAL, images, videos, options)
    }

    fn configured(
        vaults: Arc<MountedVaults>,
        interval: Duration,
        analyzer: Option<Analyzer>,
        videos: Option<crate::enrichment::Videos>,
        options: crate::comments::Options,
    ) -> io::Result<Self> {
        let state = Arc::new(RwLock::new(State {
            comments: comments::Library::new(options),
            ..Default::default()
        }));
        let mut watcher = Watcher::new(Arc::clone(&state));
        watcher.restore(&vaults)?;
        if let Some(analyzer) = analyzer {
            images::start(&state, vaults.clone(), analyzer)?;
        }
        if let Some(fetcher) = videos {
            videos::start(&state, fetcher)?;
        }
        // Make the first query complete, even when the client connects immediately.
        watcher.refresh(&vaults);
        let (sender, receiver) = mpsc::sync_channel(8);
        thread::Builder::new()
            .name("vault-watcher".into())
            .spawn(move || {
                let mut due = Instant::now() + interval;
                loop {
                    if Instant::now() >= due {
                        watcher.refresh(&vaults);
                        due = Instant::now() + interval;
                    }
                    match receiver.recv_timeout(due.saturating_duration_since(Instant::now())) {
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Ok(Command::Comment(vault, edit, reply)) => {
                            let _ = reply.send(watcher.edit_comment(&vault, *edit));
                        }
                        Ok(Command::Stop(finished)) => {
                            watcher.flush_journals();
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

    /// Check and read the same generation under one lock. Restarting the
    /// reader invalidates checkpoints even if the generation number repeats.
    pub fn search_snapshot(
        &self,
        vault: &str,
        query: Option<&str>,
        filters: crate::Filters,
        selector: &str,
        previous: Option<&str>,
    ) -> Result<crate::SearchSnapshot, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let status = state.status.get(vault).ok_or("Unknown vault")?;
        if status.stale() {
            return Err("Search unavailable during an incomplete scan");
        }
        let epoch = state.search_epoch.get_or_init(uuid::Uuid::new_v4);
        let snapshot = obsidian_vaults::content_revision(&format!(
            "{epoch}:{}:{vault}\0{selector}",
            status.generation
        ));
        let unchanged = previous == Some(&snapshot);
        let members = if unchanged {
            Some(Vec::new())
        } else {
            state.index.membership(query, vault, filters)?
        };
        Ok(crate::SearchSnapshot {
            snapshot,
            unchanged,
            overflow: members.is_none(),
            matches: members.unwrap_or_default(),
        })
    }

    pub fn search_filtered(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        limit: usize,
        filters: crate::Filters,
    ) -> Result<Vec<Hit>, &'static str> {
        self.search_with_excerpt(query, vault, limit, filters, None)
    }

    pub fn search_with_excerpt(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        limit: usize,
        filters: crate::Filters,
        excerpt_length: Option<usize>,
    ) -> Result<Vec<Hit>, &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .search_with_excerpt(query, vault, limit, filters, excerpt_length)
    }

    /// Return a page and the full matching count under the same read lock.
    pub fn search_page(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        filters: crate::Filters,
        window: crate::SearchWindow<'_>,
    ) -> Result<(Vec<Hit>, usize), &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .index
            .search_page(query, vault, filters, window)
    }

    pub fn tasks(
        &self,
        vault: &str,
        query: crate::tasks::Query,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<crate::tasks::Item>, bool), &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        if state.status.get(vault).ok_or("Unknown vault")?.stale() {
            return Err("Tasks unavailable during an incomplete scan");
        }
        state.index.tasks(vault, query, offset, limit)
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

    /// Look up an existing caption only. The caller must verify the embed in
    /// the live note and supply that revision, even without a client revision.
    pub fn image_description(
        &self,
        file: &FileId,
        revision: &str,
        image_index: usize,
    ) -> Result<crate::ImageReport<String>, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let report = state.image_description(file, revision, image_index)?;
        Ok(crate::ImageReport {
            metadata: report.metadata,
            description: report.description.map(str::to_owned),
            status: report.status,
            reason: report.reason,
            retryable: report.retryable,
        })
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

    pub fn generation(&self, vault: &str) -> Result<u64, &'static str> {
        self.read_status(vault, |s| s.generation)
    }

    pub fn status(&self, vault: &str) -> Result<IndexStatus, &'static str> {
        self.read_status(vault, Clone::clone)
    }

    fn read_status<T>(
        &self,
        vault: &str,
        read: impl FnOnce(&IndexStatus) -> T,
    ) -> Result<T, &'static str> {
        self.state
            .read()
            .map_err(|_| "Search index unavailable")?
            .status
            .get(vault)
            .map(read)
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
    pub fn cached_note(&self, file: &FileId, text: &str) -> Option<(String, Arc<Structure>)> {
        let state = self.state.read().ok()?;
        let doc = state.index.docs.get(file).filter(|doc| doc.text == text)?;
        Some((
            doc.metadata.revision.clone(),
            doc.metadata.structure.clone()?,
        ))
    }

    pub fn structure(&self, file: &FileId, text: &str) -> Arc<Structure> {
        self.cached_note(file, text)
            .map(|(_, structure)| structure)
            .unwrap_or_else(|| Arc::new(Structure::parse(text)))
    }
}

#[cfg(test)]
mod tests;
