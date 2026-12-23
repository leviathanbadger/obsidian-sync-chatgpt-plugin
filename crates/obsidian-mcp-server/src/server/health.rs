use obsidian_search::IndexStatus;
use obsidian_sync::Observation;

use super::Server;

const UNAVAILABLE: &str =
    "Vault data temporarily unavailable. Check get_sync_status and get_index_status, then retry.";

impl Server {
    /// Confirm a specific independent pull. No note content leaves the reader.
    pub fn confirm_pull(&self, vault: &str, path: &str, revision: &str, since: u64) -> bool {
        let Some(mount) = self.vaults.get(vault) else {
            return false;
        };
        if !self.headless.contains(vault) || !obsidian_vaults::is_markdown(path) {
            return false;
        }
        let first = self.sync_status.observe(vault);
        if first.state != "synced"
            || first.export_revision.is_none()
            || !first
                .last_success_at
                .is_some_and(|t| i128::from(t.as_second()) > i128::from(since))
        {
            return false;
        }
        self.guard(Some(vault), || {
            Ok(mount.export_clean()
                && mount
                    .note_info(path)
                    .is_ok_and(|note| note.revision == revision))
        })
        .unwrap_or(false)
            && {
                let last = self.sync_status.observe(vault);
                last.state == "synced"
                    && last.export_revision == first.export_revision
                    && last.last_success_at == first.last_success_at
            }
    }

    pub fn live(&self) -> bool {
        self.vaults
            .keys()
            .all(|name| self.search.status(name).is_ok_and(|s| !s.stalled()))
    }

    pub fn ready(&self) -> bool {
        self.checkpoint(None).is_some()
    }

    pub(crate) fn data_ready(index: &IndexStatus, required: bool, report: &Observation) -> bool {
        !index.stale() && (!required || report.export_revision.as_ref() == Some(&index.revision))
    }

    // A port-forward can still reach an unready pod. Each tool checks just the
    // vaults it uses, including every vault for an unscoped search.
    fn checkpoint(&self, scope: Option<&str>) -> Option<Vec<String>> {
        let mut revisions = Vec::new();
        for name in self
            .vaults
            .keys()
            .filter(|name| scope.is_none_or(|v| v == *name))
        {
            let index = self.search.status(name).ok()?;
            let required = self.headless.contains(name);
            if !Self::data_ready(&index, required, &self.sync_status.observe(name)) {
                return None;
            }
            if required {
                revisions.push(index.revision);
            }
        }
        Some(revisions)
    }

    pub(super) fn guard<T>(
        &self,
        scope: Option<&str>,
        run: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let before = self.checkpoint(scope).ok_or(UNAVAILABLE)?;
        let result = run();
        // Discard even "file missing" if an export raced this operation.
        if self.checkpoint(scope).as_ref() != Some(&before) {
            return Err(UNAVAILABLE.into());
        }
        result
    }
}
