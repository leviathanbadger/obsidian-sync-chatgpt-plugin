use super::{Json, Server, Vault, WatchedIndex};
use crate::tools::MediaResponse;
use std::time::Duration;
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};

// Bound parked HTTP requests independently of the worker queues. Immediate
// lookups never need permits and cancellation drops the permit and receiver.
static WAITERS: Semaphore = Semaphore::const_new(64);

impl Server {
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
        if seconds > 30 {
            return Err("Use max_wait_seconds from 0 to 30".into());
        }
        let deadline = Instant::now() + Duration::from_secs(seconds.into());
        let mut pinned = None;
        let mut permit = None;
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
            if Instant::now() >= deadline {
                return Ok(Json(result));
            }
            if permit.is_none() {
                permit =
                    Some(WAITERS.try_acquire().map_err(
                        |_| "Too many waiting requests. Retry without max_wait_seconds.",
                    )?);
                pinned = Some(result.version().to_owned());
            }
            if let Ok(status) = timeout_at(deadline, updates.changed(&vault, path)).await {
                status?;
            }
        }
    }
}
