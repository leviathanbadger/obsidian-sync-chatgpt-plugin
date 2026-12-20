use super::{Json, Server, Vault, WatchedIndex};
use crate::tools::{
    MediaResponse,
    analysis::{Enriched, Options, Page, Sources},
};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};

// Bound parked HTTP requests independently of the worker queues. Immediate
// lookups never need permits and cancellation drops the permit and receiver.
static WAITERS: Semaphore = Semaphore::const_new(64);

struct Wait {
    deadline: Instant,
    permit: Option<tokio::sync::SemaphorePermit<'static>>,
}

impl Wait {
    fn new(seconds: u8) -> Result<Self, String> {
        if seconds > 30 {
            return Err("Use max_wait_seconds from 0 to 30".into());
        }
        Ok(Self {
            deadline: Instant::now() + Duration::from_secs(seconds.into()),
            permit: None,
        })
    }

    async fn pause(
        &mut self,
        changed: impl Future<Output = Result<(), &'static str>>,
    ) -> Result<(), String> {
        if self.permit.is_none() {
            self.permit = Some(
                WAITERS
                    .try_acquire()
                    .map_err(|_| "Too many waiting requests. Retry without max_wait_seconds.")?,
            );
        }
        if let Ok(status) = timeout_at(self.deadline, changed).await {
            status?;
        }
        Ok(())
    }
}

impl Server {
    pub(super) async fn read_notes<T, F>(
        &self,
        vault: String,
        options: Options,
        read: F,
    ) -> Result<Json<Enriched<T>>, String>
    where
        T: Sources + Serialize + Send + 'static,
        F: FnOnce(&Vault, &WatchedIndex) -> Result<T, String> + Send + 'static,
    {
        let search = self.search.clone();
        let lookup = self.in_vault(vault.clone(), move |source| read(source, &search));
        self.enrich(Some(vault), options, lookup).await
    }

    // Keep the exact files and revisions returned by this request. Never rerun
    // ranking or advance a discovery cursor when a worker finishes.
    pub(super) async fn enrich<T: Sources + Serialize + Send + 'static>(
        &self,
        scope: Option<String>,
        options: Options,
        lookup: impl Future<Output = Result<Json<T>, String>>,
    ) -> Result<Json<Enriched<T>>, String> {
        let mut wait = Wait::new(options.max_wait_seconds)?;
        if !options.include_analysis
            && (options.analysis_offset.is_some()
                || options.analysis_snapshot.is_some()
                || options.max_wait_seconds > 0)
        {
            return Err(
                "Use include_analysis with analysis_offset, analysis_snapshot or max_wait_seconds"
                    .into(),
            );
        }
        let Json(result) = lookup.await?;
        let mut response = Enriched {
            result,
            analysis: None,
        };
        if !options.include_analysis {
            return Ok(Json(response));
        }
        let offset = options.analysis_offset.unwrap_or_default();
        let mut sources = None;
        loop {
            let server = self.clone();
            let name = scope.clone();
            let expected = options.analysis_snapshot.clone();
            let (prepared, targets, updates) = tokio::task::spawn_blocking(move || {
                let targets = sources.unwrap_or_else(|| {
                    Arc::new(response.result.sources(name.as_deref().unwrap_or_default()))
                });
                server.guard(name.as_deref(), || -> Result<_, String> {
                    let updates = (options.max_wait_seconds > 0)
                        .then(|| server.search.media_updates())
                        .transpose()?;
                    let page = Page::read(&targets, &server.vaults, &server.search, offset)?;
                    if expected.as_deref().is_some_and(|s| s != page.snapshot) {
                        return Err("Analysis snapshot changed. Restart at offset zero.".into());
                    }
                    response.analysis = Some(page);
                    response.limit(offset)?;
                    Ok((response, targets, updates))
                })
            })
            .await
            .map_err(|_| "Analysis read failed")??;
            response = prepared;
            let Some(mut updates) = updates else {
                return Ok(Json(response));
            };
            if Instant::now() >= wait.deadline
                || !response.analysis.as_ref().is_some_and(Page::pending)
            {
                return Ok(Json(response));
            }
            wait.pause(updates.changed_matching(|name, path| {
                targets
                    .iter()
                    .any(|s| s.file.vault == name && path.is_none_or(|p| p == s.file.path))
            }))
            .await?;
            sources = Some(targets);
        }
    }

    pub(super) async fn read_media<T, F>(
        &self,
        vault: String,
        seconds: u8,
        read: F,
    ) -> Result<Json<T>, String>
    where
        T: MediaResponse + Send + 'static,
        F: FnOnce(&Vault, &WatchedIndex) -> Result<T, String> + Send + Clone + 'static,
    {
        let mut wait = Wait::new(seconds)?;
        let mut pinned = None;
        loop {
            let search = self.search.clone();
            let lookup = read.clone();
            let Json((result, updates)) = self
                .in_vault(vault.clone(), move |source| {
                    // Subscribe before the lookup. No guard, thread or lock is held
                    // while waiting. Every wake and timeout rechecks live access.
                    let updates = (seconds > 0).then(|| search.media_updates()).transpose()?;
                    Ok((lookup(source, &search)?, updates))
                })
                .await?;
            if pinned.as_deref().is_some_and(|v| v != result.version()) {
                return Err(
                    "Note or comment changed while waiting. Refresh before retrying.".into(),
                );
            }
            let Some(path) = result.pending_path() else {
                return Ok(Json(result));
            };
            let Some(mut updates) = updates else {
                return Ok(Json(result));
            };
            if Instant::now() >= wait.deadline {
                return Ok(Json(result));
            }
            pinned.get_or_insert_with(|| result.version().to_owned());
            wait.pause(updates.changed(&vault, path)).await?;
        }
    }
}
