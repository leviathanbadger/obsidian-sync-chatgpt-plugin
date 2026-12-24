//! The operator can review independent proposals in any order. Only a
//! successful submission under automatic policy authorizes unattended work.
use super::*;
use obsidian_vaults::write_policy::ApprovalMode;
use std::collections::BTreeSet;

impl Status {
    pub(super) fn pending(self) -> bool {
        matches!(
            self,
            Self::AwaitingApproval | Self::Approved | Self::Conflicted
        )
    }
}

impl Receipt {
    pub(super) fn expired(&self, at: u64) -> bool {
        self.expires_at_unix.is_some_and(|expires| expires <= at)
    }
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueQuery {
    pub vault: String,
    pub offset: Option<usize>,
    /// 1 to 100. Defaults to 50.
    pub limit: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
pub struct QueuePage {
    pub pending: Vec<Summary>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
pub struct Summary {
    /// Content requires inspection due to a media warning, unavailable check or moderation flag.
    pub media_warning: bool,
    pub proposal_id: String,
    pub client_reference: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    pub status: Status,
    pub queued_at_unix_ms: Option<u64>,
    pub expires_at_unix: Option<u64>,
    pub preview_version: u64,
    pub rebased: bool,
    pub conflicts: Vec<Conflict>,
}

impl Config {
    pub fn automatic(&self) -> bool {
        self.approval.mode != ApprovalMode::Manual && !self.approval.simulate
    }

    pub(super) fn expiration(&self, start: u64) -> Option<u64> {
        let hours = self.approval.expiration_hours;
        (hours != 0).then_some(start + u64::from(hours) * 3600)
    }

    pub(super) fn preview_expiry(&self) -> Result<Option<u64>> {
        let start = now()?;
        // Never let abandoned, unsubmitted previews fill the journal forever.
        Ok(self.expiration(start).or(Some(start + 7 * 86400)))
    }

    pub fn queue_page(&self, query: QueueQuery) -> Result<QueuePage> {
        let limit = query.limit.unwrap_or(50);
        if query.vault != self.vault || !(1..=100).contains(&limit) {
            return Err("Expected the configured vault and limit 1 to 100");
        }
        let _guard = self.lock()?;
        let mut pending = self.queued()?;
        let total = pending.len();
        let offset = query.offset.unwrap_or_default().min(total);
        let end = (offset + limit).min(total);
        pending.truncate(end);
        pending.drain(..offset);
        Ok(QueuePage {
            pending,
            total,
            next_offset: (end < total).then_some(end),
        })
    }

    pub(super) fn queued(&self) -> Result<Vec<Summary>> {
        let mut items = Vec::new();
        self.each_record(|record| {
            if record.receipt.status.pending() {
                let warning = record.warning();
                let rebased = record.rebased();
                let paths = record.multi_paths();
                let r = record.receipt;
                items.push(Summary {
                    media_warning: warning,
                    paths,
                    proposal_id: r.proposal_id,
                    client_reference: r.client_reference,
                    path: record.batch.destination.path,
                    status: r.status,
                    queued_at_unix_ms: r.queued_at_unix_ms,
                    expires_at_unix: r.expires_at_unix,
                    preview_version: r.preview_version,
                    rebased,
                    conflicts: r.conflicts,
                });
            }
            Ok(())
        })?;
        items.sort_by(|a, b| {
            (a.queued_at_unix_ms, &a.proposal_id).cmp(&(b.queued_at_unix_ms, &b.proposal_id))
        });
        Ok(items)
    }

    // Keep the original request and structural baseline across multiple
    // re-plans. Never turn a changed identity into a new target.
    pub(super) fn reassess(&self, record: &mut Record) -> Result<bool> {
        let submitting = record.receipt.status == Status::Preview;
        // Resolve every file before replacing any part of the approved diff.
        let mut changed = BTreeSet::new();
        let mut grouped = BTreeSet::new();
        for (slot, file) in record.files().enumerate() {
            if self.needs_relocation(file)? {
                changed.insert(slot);
            }
            if !file.receipt.resolution.atomic_groups.is_empty() {
                grouped.insert(slot);
            }
        }
        if changed.is_empty() {
            return Ok(false);
        }
        // A skip in one file can suppress peers in otherwise unchanged files.
        if !changed.is_disjoint(&grouped) {
            changed.extend(grouped);
        }
        let affected = record
            .files()
            .enumerate()
            .filter_map(|(slot, file)| changed.contains(&slot).then_some(file))
            .collect::<Vec<_>>();
        let requests = affected
            .iter()
            .map(|file| file.request.as_ref().ok_or("Cannot relocate an undo"))
            .collect::<Result<Vec<_>>>()?;
        let updates = self.compile_files(requests)?;
        for (file, (batch, _, plan)) in affected.into_iter().zip(&updates) {
            self.check_relocation(file, submitting, batch, plan)?;
        }
        for (slot, (batch, resolution, plan)) in changed.into_iter().zip(updates) {
            let file = record.file_mut(slot);
            file.batch = batch;
            file.receipt.resolution = resolution;
            file.receipt.conflicts = Conflict::skipped(&plan.preview);
            file.receipt.preview = plan.preview;
        }
        if record
            .files()
            .all(|f| f.receipt.preview.before_revision == f.receipt.preview.after_revision)
        {
            record.receipt.status = Status::Unchanged;
        }
        record.receipt.preview_version += 1;
        if submitting {
            record.receipt.approval_preview = None
        } else {
            let plans = self.preflight_files(record)?;
            self.evaluate(record, &plans, true);
        }
        Ok(true)
    }

    fn needs_relocation(&self, record: &Record) -> Result<bool> {
        let mut changed = false;
        for note in record
            .batch
            .sources
            .values()
            .chain([&record.batch.destination])
        {
            let (text, identity) = self.snapshot(&note.path)?;
            if record.identities.get(&note.path) != Some(&identity) {
                return Err("Input identity changed");
            }
            changed |= content_revision(&text) != note.revision;
        }
        if changed {
            let request = record.request.as_ref().ok_or("Cannot relocate an undo")?;
            if request.conflict_policy != ConflictPolicy::RebaseSafe {
                return Err("Strict or preview-only revision changed");
            }
        }
        Ok(changed)
    }

    fn check_relocation(
        &self,
        record: &Record,
        submitting: bool,
        batch: &Batch,
        plan: &crate::workspace::Plan,
    ) -> Result<()> {
        // A first submission screens the relocated diff before evaluating policy.
        // Queued work must still match the screening that already took place.
        if !submitting {
            self.check_screening(&record.receipt, plan)?;
        }
        if !media::matches(&plan.review, &record.receipt.media_review) {
            return Err("Review targets changed. Replan the batch");
        }
        if plan.identities != record.identities || plan.image_digests != record.image_digests {
            return Err("Input identity changed");
        }
        // A best-effort batch must never gain or lose operations under
        // an earlier submission. Convergence to unchanged is harmless.
        for (old, new) in record
            .receipt
            .preview
            .outcomes
            .iter()
            .zip(&plan.preview.outcomes)
        {
            if (old.status == "skipped") != (new.status == "skipped")
                || old.status == "unchanged" && new.status == "planned"
            {
                return Err("Operation eligibility changed. Replan the batch");
            }
        }
        if record
            .batch
            .operations
            .iter()
            .map(|o| o.effects())
            .ne(batch.operations.iter().map(|o| o.effects()))
        {
            return Err("Effective operation changed. Replan the batch");
        }
        Ok(())
    }

    pub(super) fn demote_automatic(&self) -> Result<()> {
        for entry in self.queued()? {
            if entry.status == Status::Approved {
                let mut record = self.lookup(&entry.proposal_id)?;
                record.receipt.status = Status::AwaitingApproval;
                record.receipt.preview_version += 1;
                let plans = self.preflight_files(&record).unwrap_or_default();
                self.evaluate(&mut record, &plans, false);
                record.receipt.approval_since = Some(record.receipt.preview_version);
                self.save(&record)?;
            }
        }
        Ok(())
    }

    pub(super) fn reassess_pending(&self) -> Result<()> {
        for item in self.queued()? {
            let mut record = self.lookup(&item.proposal_id)?;
            if !matches!(
                record.receipt.status,
                Status::AwaitingApproval | Status::Approved
            ) {
                continue;
            }
            match self.reassess(&mut record) {
                Ok(false) => continue,
                Ok(_) => {}
                Err(reason) => {
                    record.receipt.status = Status::Conflicted;
                    record.receipt.conflicts = vec![Conflict::new(None, reason)];
                }
            }
            if record.receipt.status == Status::Conflicted {
                record.receipt.preview_version += 1;
                record.receipt.approval_since = None;
            }
            self.save(&record)?;
        }
        Ok(())
    }

    pub(crate) fn pinned_snapshots(&self) -> Result<BTreeSet<PathBuf>> {
        let mut pins = BTreeSet::new();
        self.each_record(|record| {
            if record.receipt.status.pending() || record.receipt.status == Status::Preview {
                for part in record.files() {
                    let Some(request) = &part.request else {
                        continue;
                    };
                    for note in request.sources.values().chain([&request.destination]) {
                        if let Some(id) = part.identities.get(&note.path) {
                            pins.insert(self.snapshot_path(&note.path, &note.revision, id));
                        }
                    }
                }
            }
            Ok(())
        })?;
        Ok(pins)
    }

    pub(super) fn prune_history(&self) -> Result<()> {
        self.checkpoint_changes()?;
        let cutoff = now()?.saturating_sub(u64::from(self.approval.history_retention_days) * 86400);
        let mut keep = BTreeSet::new();
        let mut expired = Vec::new();
        self.each_record(|record| {
            let r = &record.receipt;
            if r.status.pending()
                || matches!(r.status, Status::Preview | Status::RecoveryRequired)
                || r.diverged()
                || r.transfer.is_some_and(Transfer::outstanding)
            {
                if let Some(Origin::Undo { proposal_id } | Origin::Rebase { proposal_id }) =
                    &r.origin
                {
                    keep.insert(proposal_id.clone());
                }
                return Ok(());
            }
            let k = key(&r.proposal_id)?;
            let backups = record
                .files()
                .map(|f| f.backup(self))
                .collect::<Result<Vec<_>>>()?;
            if r.status == Status::Expired
                && (r.expires_at_unix.is_none_or(|at| at >= cutoff)
                    || backups.iter().any(|p| p.try_exists().unwrap_or(true)))
            {
                return Ok(());
            }
            let path = self.record_path(k);
            let updated = path
                .metadata()
                .and_then(|m| m.modified())
                .map_err(|_| "Cannot check history")?
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "Invalid clock")?
                .as_secs();
            if updated < cutoff {
                expired.push((r.proposal_id.clone(), path, backups));
            }
            Ok(())
        })?;
        for (id, path, backups) in expired {
            if !keep.contains(&id) {
                if let Err(e) =
                    std::fs::remove_file(self.state.join(headless::publication_lock(&id)?))
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err("Cannot expire publication guard");
                }
                std::fs::remove_file(path).map_err(|_| "Cannot expire history")?;
                for backup in backups {
                    if let Err(e) = std::fs::remove_file(backup)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        return Err("Cannot expire backup");
                    }
                }
            }
        }
        Ok(())
    }
}
