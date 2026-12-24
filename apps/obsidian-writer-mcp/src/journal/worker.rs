//! Author-only queue pump. Never retry a save to resolve an uncertain upload.
use super::*;
use std::time::{Duration, Instant};

impl Config {
    /// An explicit submission under automatic policy is the only route to a
    /// prompt-free save. Previewing, polling and refreshing never authorize it.
    pub(super) fn pump(
        &self,
        refresh: bool,
        sync: bool,
        mut execute: impl FnMut(Phase) -> Result<()>,
    ) -> Result<bool> {
        let _guard = self.lock()?;
        let auto = self.automatic();
        if !refresh && !auto {
            return Ok(false);
        }
        self.check_pending()?;
        if !refresh
            && !self
                .queued()?
                .iter()
                .any(|entry| entry.status == Status::Approved)
        {
            return Ok(false);
        }
        if sync {
            execute(Phase::Pull)?;
        }
        self.reassess_pending()?;
        if auto {
            self.publish_ready(None, sync, execute)?;
        }
        Ok(true)
    }

    pub(super) fn verify_published(
        &self,
        mut verify: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let mut published = Vec::new();
        {
            let _guard = self.lock()?;
            self.each_record(|r| {
                if matches!(r.receipt.transfer, Some(Transfer::Published { .. })) {
                    published.push(r.receipt.proposal_id);
                }
                Ok(())
            })?;
        }
        // A missing proof must not prevent another note from being verified.
        // Keep the vault-wide publication gate until every proof succeeds.
        let mut result = Ok(());
        for id in published {
            if let Err(error) = verify(&id) {
                result = Err(error);
            }
        }
        result
    }

    fn tick(&self, refresh: bool) -> Result<bool> {
        self.verify_published(|id| self.verify_sync(id, None).map(|_| ()))?;
        self.pump(refresh, self.headless, |phase| {
            headless::run(phase, self.exclude_templates)
        })
    }

    // The container stays alive during temporary outages. All child commands
    // are bounded. Finish an active transaction before stopping on SIGTERM.
    pub async fn worker(&self) -> Result<()> {
        if !self.headless && !self.allow_offline_writes {
            return Err("Preview-only policy");
        }
        #[cfg(unix)]
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|_| "Cannot handle shutdown")?;
        let interval = Duration::from_secs(self.approval.refresh_interval_seconds.into());
        let mut last = None::<Instant>;
        let mut maintenance = None::<Instant>;
        let mut warned = false;
        let mut idle_since = None;
        let mut next_attempt = None::<Instant>;
        loop {
            let refresh = !interval.is_zero() && last.is_none_or(|t| t.elapsed() >= interval);
            let result = (|| {
                if next_attempt.is_some_and(|t| Instant::now() < t) {
                    return Ok(false);
                }
                // Records are persisted by atomic rename. Avoid reloading
                // retained history on every poll while the journal is idle.
                let revision = self.state.metadata().and_then(|m| m.modified()).ok();
                if !refresh
                    && revision.is_some()
                    && revision == idle_since
                    && maintenance.is_some_and(|t| t.elapsed() < Duration::from_secs(3600))
                {
                    return Ok(false);
                }
                if maintenance.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
                    self.recover()?;
                    let _guard = self.lock()?;
                    {
                        let _planning = self.planning_lock()?;
                        self.prune_history()?;
                        self.prune()?;
                    }
                    if maintenance.is_none() && !self.automatic() {
                        self.demote_automatic()?;
                    }
                    maintenance = Some(Instant::now());
                }
                let pulled = self.tick(refresh)?;
                idle_since = if pulled { None } else { revision };
                Ok(pulled)
            })();
            match result {
                Ok(pulled) => {
                    if pulled {
                        last = Some(Instant::now());
                    }
                    if next_attempt.is_none_or(|t| t <= Instant::now()) {
                        warned = false;
                    }
                }
                Err("Writer busy") => {}
                Err(message) => {
                    if !warned {
                        eprintln!("Author queue waiting: {message}");
                    }
                    if message.starts_with("Headless preflight failed") {
                        next_attempt = Some(Instant::now() + Duration::from_secs(60));
                    }
                    warned = true;
                }
            }
            let pause = tokio::time::sleep(Duration::from_secs(5));
            #[cfg(unix)]
            tokio::select! {
                biased;
                _ = term.recv() => return Ok(()),
                _ = pause => {}
            }
            #[cfg(not(unix))]
            pause.await;
        }
    }
}
