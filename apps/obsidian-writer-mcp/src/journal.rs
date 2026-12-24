//! Persist proposals independently. Only the author can serialize a save and Sync publication.
mod approval;
mod changes;
pub(crate) use changes::EXPIRED;
pub use changes::{ChangePage, ChangeQuery};
mod desktop;
mod frontmatter;
mod notifications;
use crate::media;
mod queue;
pub(crate) use notifications::Watches;
mod files;
#[cfg(test)]
mod media_tests;
mod publication;
use files::FilePreview;
#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod queue_tests;
mod worker;
pub use queue::{QueuePage, QueueQuery};
mod conflict;
mod headless;
use headless::{Phase, Transfer};
mod recovery;
mod sync;
mod undo;
use crate::workspace::{Config, Identity, read};
pub use conflict::{Conflict, SubmissionError};
type Submission<T> = std::result::Result<T, SubmissionError>;
use obsidian_edits::{
    Batch, Preview, Result,
    request::{ConflictPolicy, Request, Resolution},
};
use obsidian_vaults::content_revision;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const MAX_PREVIEWS: usize = 256;
const POLICY_CHANGED: &str =
    "Writer policy changed. Rediscover and preview with a fresh idempotency key";
pub(crate) fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Invalid clock")?
        .as_secs())
}

#[derive(Serialize, Deserialize, JsonSchema, PartialEq, Debug, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Preview,
    Unchanged,
    AwaitingApproval,
    /// Submitted under automatic policy. Publication still requires author preflight.
    Approved,
    /// Cannot safely refresh this proposal. Replan or deny it.
    Conflicted,
    Denied,
    Cancelled,
    Expired,
    Superseded,
    /// Active local write during Headless publication. Poll this proposal.
    Saving,
    RecoveryRequired,
    OriginalIntact,
    SavedLocally,
}

#[derive(Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    Rebase { proposal_id: String },
    Undo { proposal_id: String },
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Receipt {
    /// First destination. preview describes this file. Review every additional_files entry as well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Further destinations in the same decision, each with its own diff and screening.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_files: Vec<FilePreview>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// A replacement never inherits the original's approval.
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub sync_observation: Option<sync::ObservationResult>,
    #[serde(default)]
    pub transfer: Option<Transfer>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    pub proposal_id: String,
    /// Untrusted correlation label supplied at preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_reference: Option<String>,
    /// Null for queued proposals retained indefinitely.
    pub expires_at_unix: Option<u64>,
    #[serde(default)]
    pub queued_at_unix_ms: Option<u64>,
    /// Increments when the queued diff is recomputed. Review the latest preview.
    #[serde(default)]
    pub preview_version: u64,
    /// A preview is provisional. Sync can change its inputs before submission.
    pub status: Status,
    #[serde(default)]
    pub resolution: Resolution,
    /// Pending in a preview. A warning always needs human approval, even
    /// in automatic mode. Descriptions are untrusted, not safety verdicts.
    #[serde(default)]
    pub media_review: Vec<media::Review>,
    #[serde(default)]
    pub approval_history: Vec<approval::Assessment>,
    /// Policy forecast for this preview before screening. Simulation always
    /// requires human approval. Check approval_history after submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_preview: Option<approval::Assessment>,
    #[serde(default)]
    pub screening: approval::Screening,
    #[serde(default)]
    pub approval_since: Option<u64>,
    pub preview: Preview,
}

#[derive(Serialize, Deserialize)]
struct Record {
    // Only the primary record owns lifecycle state. Other files are embedded
    // in the same atomic journal replacement, never independently addressable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional: Vec<Record>,
    #[serde(default)]
    slot: usize,
    #[serde(default)]
    local_pending: bool,
    policy: String,
    #[serde(default)]
    created_at_unix: u64,
    // Durable distinction between a crash before save intent and a
    // potentially interrupted mutation, including on repeated recovery.
    #[serde(default)]
    backup_only: bool,
    digest: String,
    #[serde(default)]
    request: Option<Request>,
    batch: Batch,
    identities: BTreeMap<String, Identity>,
    #[serde(default)]
    image_digests: BTreeMap<String, [u8; 32]>,
    receipt: Receipt,
}

impl Record {
    // Policy changes revoke authorization, not history. Never hide an
    // interrupted save or outstanding transfer from recovery and Sync gates.
    fn expire(&mut self, policy: &str, at: u64) -> bool {
        let r = &mut self.receipt;
        if r.status != Status::Preview && !r.status.pending() {
            return false;
        }
        if self.policy != policy {
            r.status = Status::Expired;
            r.expires_at_unix = Some(r.expires_at_unix.unwrap_or(at).min(at));
            r.approval_since = None;
            r.approval_preview = None;
            r.conflicts = vec![Conflict::new(None, POLICY_CHANGED)];
            return true;
        }
        if r.expired(at) {
            r.status = Status::Expired;
        }
        false
    }
}

fn key(id: &str) -> Result<&str> {
    let (key, token) = id.split_once('.').ok_or("Invalid proposal ID")?;
    if key.len() != 64
        || !key.bytes().all(|b| b.is_ascii_hexdigit())
        || Uuid::parse_str(token).is_err()
    {
        return Err("Invalid proposal ID");
    }
    Ok(key)
}

impl Config {
    pub(crate) fn lock(&self) -> Result<File> {
        self.lock_file("writer.lock")
    }

    fn open_lock(&self, name: &str) -> Result<File> {
        File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.state.join(name))
            .map_err(|_| "Cannot open private journal")
    }

    // Only new proposal keys, capacity checks and snapshot eviction share this
    // lock. Never hold it during Sync or acquire writer.lock while holding it.
    pub(crate) fn planning_lock(&self) -> Result<File> {
        let file = self.open_lock("planning.lock")?;
        file.lock().map_err(|_| "Cannot lock planning journal")?;
        Ok(file)
    }

    fn lock_file(&self, name: &str) -> Result<File> {
        let file = self.open_lock(name)?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => "Writer busy",
            std::fs::TryLockError::Error(_) => "Cannot lock private journal",
        })?;
        Ok(file)
    }

    fn record_path(&self, key: &str) -> PathBuf {
        self.state.join(format!("request-{key}.json"))
    }

    fn persist(&self, path: PathBuf, bytes: &[u8]) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.state).map_err(|_| "Journal unavailable")?;
        temp.write_all(bytes).map_err(|_| "Journal unavailable")?;
        temp.as_file()
            .sync_all()
            .map_err(|_| "Journal unavailable")?;
        temp.persist(path).map_err(|_| "Cannot persist journal")?;
        #[cfg(unix)]
        File::open(&self.state)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| "Cannot sync journal")?;
        Ok(())
    }

    fn stored_record(&self, token: &str) -> Result<Record> {
        let path = self.record_path(token);
        let bytes = std::fs::read(path).map_err(|_| "Proposal unavailable")?;
        let record = files::decode(&bytes)?;
        if key(&record.receipt.proposal_id)? != token || record.batch.vault != self.vault {
            return Err("Journal identity mismatch");
        }
        record.validate_files()?;
        Ok(record)
    }

    // Direct lookups and idempotency replays can return a diff. Journal-wide
    // scans must still see blockers when a grant has been withdrawn.
    fn load_record(&self, token: &str) -> Result<Record> {
        let mut record = self.stored_record(token)?;
        let policy = self.policy();
        record.expire(&policy, now()?);
        if record.policy != policy {
            self.check_workspace()?;
            for member in record.files() {
                if !self.access(&member.batch.destination.path)?.destination {
                    return Err("Historical proposal outside current writer grants");
                }
                for source in member.batch.sources.values() {
                    if !self.access(&source.path)?.source {
                        return Err("Historical proposal outside current writer grants");
                    }
                }
            }
        }
        Ok(record)
    }

    fn lookup(&self, id: &str) -> Result<Record> {
        let record = self.load_record(key(id)?)?;
        if record.receipt.proposal_id != id {
            return Err("Unknown proposal");
        }
        Ok(record)
    }

    #[cfg(test)]
    pub fn preview(&self, batch: Request) -> Result<Receipt> {
        self.preview_files(vec![batch])
    }

    pub fn preview_files(&self, files: Vec<Request>) -> Result<Receipt> {
        // Offline CLI installations have no worker to expire old journal
        // entries. Skip housekeeping if an author is already active.
        if !self.headless
            && let Ok(_guard) = self.lock()
        {
            let _planning = self.planning_lock()?;
            self.prune_history()?;
        }
        self.propose(files, None)
    }

    pub fn rebase(&self, id: &str, new_key: String) -> Result<Receipt> {
        let _guard = self.lock()?;
        let mut original = self.lookup(id)?;
        if original.policy != self.policy() {
            return Err(POLICY_CHANGED);
        }
        let requests = original
            .files()
            .map(|f| {
                let mut req = f
                    .request
                    .clone()
                    .ok_or("Original semantic request unavailable. Rediscover and preview")?;
                req.idempotency_key = new_key.clone();
                Ok(req)
            })
            .collect::<Result<Vec<_>>>()?;
        let next = self.propose(requests, Some(&original))?;
        if matches!(
            original.receipt.status,
            Status::Preview | Status::Expired | Status::AwaitingApproval | Status::Conflicted
        ) {
            original.receipt.status = Status::Superseded;
            original.receipt.superseded_by = Some(next.proposal_id.clone());
            self.save(&original)?;
        }
        Ok(next)
    }

    fn replay(&self, key: &str, digest: &str) -> Result<Option<Receipt>> {
        if !self
            .record_path(key)
            .try_exists()
            .map_err(|_| "Journal unavailable")?
        {
            return Ok(None);
        }
        let existing = self.load_record(key)?;
        if existing.digest != digest {
            return Err("Idempotency key already used for another batch");
        }
        self.visible_receipt(existing.output()).map(Some)
    }

    fn propose(&self, requests: Vec<Request>, original: Option<&Record>) -> Result<Receipt> {
        for req in &requests {
            req.validate()?;
        }
        let request = requests.first().ok_or("Expected at least one file")?;
        let _planning = self.planning_lock()?;
        let hash = content_revision(&request.idempotency_key);
        let key = &hash[7..];
        let origin = original.map(|r| Origin::Rebase {
            proposal_id: r.receipt.proposal_id.clone(),
        });
        let json = (if requests.len() == 1 {
            serde_json::to_string(request)
        } else {
            serde_json::to_string(&requests)
        })
        .map_err(|_| "Invalid request")?;
        let digest = match original {
            None => content_revision(&json),
            Some(record) => {
                content_revision(&format!("rebase/{}/{json}", record.receipt.proposal_id))
            }
        };
        if let Some(receipt) = self.replay(key, &digest)? {
            return Ok(receipt);
        }
        if let Some(old) = original
            && !matches!(
                old.receipt.status,
                Status::Preview | Status::AwaitingApproval | Status::Conflicted | Status::Expired
            )
        {
            return Err("Only an unsaved, active or expired proposal can be rebased");
        }
        self.check_capacity()?;
        self.prune()?;
        let id = format!("{key}.{}", Uuid::new_v4());
        let expires = self.preview_expiry()?;
        let created = now()?;
        let mut records = Vec::new();
        let mut plans = Vec::new();
        let mut limits = media::Limits::default();
        let compiled = self.compile_files(&requests)?;
        for (slot, (request, (batch, resolution, plan))) in
            requests.into_iter().zip(compiled).enumerate()
        {
            limits.include(&plan)?;
            if original.is_some_and(|old| {
                old.files().nth(slot).is_none_or(|f| {
                    f.identities != plan.identities || f.image_digests != plan.image_digests
                })
            }) {
                return Err("Input identity changed. Rediscover before editing");
            }
            let receipt = Receipt {
                path: Some(batch.destination.path.clone()),
                additional_files: vec![],
                client_reference: request.client_reference.clone(),
                conflicts: Conflict::skipped(&plan.preview),
                origin: None,
                superseded_by: None,
                sync_observation: None,
                transfer: None,
                proposal_id: id.clone(),
                status: if plan.before == plan.after {
                    Status::Unchanged
                } else {
                    Status::Preview
                },
                expires_at_unix: expires,
                queued_at_unix_ms: None,
                preview_version: 1,
                approval_history: vec![],
                approval_preview: None,
                screening: Default::default(),
                approval_since: None,
                resolution,
                media_review: media::pending(&plan.review),
                preview: plan.preview,
            };
            let record = Record {
                additional: vec![],
                slot,
                local_pending: false,
                policy: self.policy(),
                created_at_unix: created,
                backup_only: false,
                digest: digest.clone(),
                request: Some(request),
                batch,
                identities: plan.identities,
                image_digests: plan.image_digests,
                receipt,
            };
            records.push(record);
            plans.push((plan.before, plan.after));
        }
        let mut record = records.remove(0);
        record.additional = records;
        record.receipt.origin = origin;
        record.validate_files()?;
        if record.files().any(|f| f.receipt.status == Status::Preview) {
            record.receipt.status = Status::Preview;
            let documents = plans
                .iter()
                .map(|p| (p.0.as_str(), p.1.as_str()))
                .collect::<Vec<_>>();
            record.receipt.approval_preview = Some(self.assess_files(&record, &documents));
        }
        self.save(&record)?;
        Ok(record.output())
    }

    pub fn status(&self, id: &str) -> Result<Receipt> {
        let mut record = self.lookup(id)?;
        if matches!(
            record.receipt.status,
            Status::Preview | Status::AwaitingApproval | Status::Approved
        ) {
            self.check_workspace()?;
            let mut conflicts = vec![];
            for part in record.files() {
                for note in part.batch.sources.values().chain([&part.batch.destination]) {
                    let issue = match self.snapshot(&note.path) {
                        Ok((_, identity)) if Some(&identity) != part.identities.get(&note.path) => {
                            Some("Input identity changed")
                        }
                        Ok((text, _)) if content_revision(&text) != note.revision => {
                            Some("Input revision changed")
                        }
                        Err(_) => Some("Input missing or inaccessible"),
                        _ => None,
                    };
                    if let Some(reason) = issue {
                        let mut conflict = Conflict::input(reason, &record, self.tunnel_session);
                        conflict.path = Some(note.path.clone());
                        conflicts.push(conflict);
                        break;
                    }
                }
            }
            record.receipt.conflicts.extend(conflicts);
        }
        self.visible_receipt(record.output())
    }

    fn check_capacity(&self) -> Result<()> {
        let mut previews = 0;
        let mut recent = 0;
        self.each_record(|r| {
            if r.receipt.status == Status::Preview {
                previews += 1;
            }
            if now()?.saturating_sub(r.created_at_unix) < 60 {
                recent += 1;
            }
            Ok(())
        })?;
        if previews >= MAX_PREVIEWS {
            return Err("Too many unsubmitted previews");
        }
        if recent >= 20 {
            return Err("Too many previews. Wait a minute before retrying");
        }
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<Receipt> {
        let _guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if self.tunnel_session && record.receipt.origin.is_some() {
            return Err("Recovery proposals require the local planner");
        }
        match record.receipt.status {
            Status::Cancelled => {}
            Status::Preview | Status::AwaitingApproval | Status::Conflicted => {
                record.receipt.status = Status::Cancelled;
                self.save(&record)?;
            }
            _ => {
                return Err(
                    "Only unapproved previews, pending requests and conflicts can be cancelled. Check get_edit_status",
                );
            }
        }
        Ok(record.output())
    }

    pub fn submit(&self, id: &str) -> Submission<Receipt> {
        self.submit_with(id, |job| media::send(self, job))
    }

    fn check_submission(&self, record: &Record) -> Submission<Vec<queue::Summary>> {
        let id = &record.receipt.proposal_id;
        if self.tunnel_session && record.receipt.origin.is_some() {
            return Err("Only a local planner may submit a recovery proposal".into());
        }
        if record.rebased()
            && record.receipt.resolution.conflict_policy == ConflictPolicy::PreviewOnly
        {
            return Err(if self.tunnel_session {
                "Rebased preview only. Refresh list_edit_blocks and use preview_edits with a fresh idempotency_key"
            } else {
                "Rebased preview only. Refresh list_blocks and submit a new preview"
            }.into());
        }
        if !(self.allow_offline_writes || self.headless) {
            return Err("Preview-only policy".into());
        }
        // The new preview and the supersession are separate durable
        // records. A crash between them must leave the child unqueueable.
        if let Some(Origin::Rebase { proposal_id }) = &record.receipt.origin {
            let parent = self.lookup(proposal_id)?.receipt;
            if parent.status != Status::Superseded || parent.superseded_by.as_deref() != Some(id) {
                return Err("Incomplete rebase. Retry rebase_edits with the original key".into());
            }
        }
        self.check_blocker(Some(record))?;
        let pending = self.queued()?;
        if pending.len() >= self.approval.max_pending {
            return Err("Approval queue full. Review or deny pending edits".into());
        }
        Ok(pending)
    }

    fn stamp_submission(&self, receipt: &mut Receipt, pending: &[queue::Summary]) -> Result<()> {
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Invalid clock")?
            .as_millis() as u64;
        let next = pending
            .last()
            .and_then(|r| r.queued_at_unix_ms)
            .unwrap_or(0)
            .saturating_add(1);
        receipt.queued_at_unix_ms = Some(at.max(next));
        receipt.expires_at_unix = self.expiration(now()?);
        Ok(())
    }

    fn submit_with(
        &self,
        id: &str,
        mut send: impl FnMut(obsidian_review::Request) -> std::io::Result<Vec<obsidian_review::Outcome>>,
    ) -> Submission<Receipt> {
        let mut guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if record.receipt.status != Status::Preview {
            return Ok(record.output());
        }
        let mut pending = self.check_submission(&record)?;
        // Preview creation can overlap a pull or publication. Reconcile only
        // after taking the author lock, before any screening or approval.
        let relocated = match self.reassess(&mut record) {
            Ok(_) if record.receipt.status == Status::Unchanged => {
                self.save(&record)?;
                return Ok(record.output());
            }
            Ok(changed) => changed,
            Err(reason) => {
                record.receipt.status = Status::Conflicted;
                record.receipt.conflicts = vec![Conflict::new(None, reason)];
                record.receipt.approval_preview = None;
                record.receipt.preview_version += 1;
                self.stamp_submission(&mut record.receipt, &pending)?;
                self.save(&record)?;
                return Ok(record.output());
            }
        };
        let mut plans = self.preflight_files(&record)?;
        let screening = plans
            .iter()
            .any(|p| !p.review.is_empty() || self.inserted(p).is_some());
        if screening {
            // Keep one cancellation window across all provider calls. A decision
            // applies to the entire reviewed set, never an individual file.
            let _review_lock = self.lock_file("media-review.lock")?;
            drop(guard);
            let subjects = record
                .files()
                .zip(&plans)
                .map(|(part, plan)| (part.batch.destination.path.as_str(), &plan.review));
            let results = media::run(self, subjects, &mut send)?;
            for (i, plan) in plans.iter().enumerate() {
                let part = record.file_mut(i);
                for item in &mut part.receipt.media_review {
                    item.analysis = results
                        .get(&item.subject)
                        .ok_or("Incomplete media review")?
                        .clone();
                }
                part.receipt.screening =
                    self.screen(&part.receipt.media_review, self.inserted(plan), &mut send);
            }
            guard = self.lock()?;
            let latest = self.lookup(id)?;
            if latest.receipt.status != Status::Preview {
                return Ok(latest.output());
            }
            pending = self.check_submission(&record)?;
            plans = self.preflight_files(&record)?;
        } else {
            for i in 0..plans.len() {
                record.file_mut(i).receipt.screening.settings = self.moderation.fingerprint();
            }
        }
        if record
            .files()
            .any(|f| !media::complete(&f.receipt.media_review))
        {
            return Err("Incomplete media review".into());
        }
        self.stamp_submission(&mut record.receipt, &pending)?;
        self.evaluate(&mut record, &plans, relocated);
        record.receipt.status = if record
            .receipt
            .last_assessment()
            .is_some_and(approval::Assessment::automatic)
        {
            Status::Approved
        } else {
            Status::AwaitingApproval
        };
        self.save(&record)?;
        drop(guard);
        Ok(record.output())
    }

    fn check_pending(&self) -> Result<()> {
        self.check_blocker(None).map_err(|e| e.reason)
    }

    // Publication and refresh always wait for the entire vault. Queueing
    // may proceed during verification only for independent inputs. Check
    // identities too, so aliases of the same file cannot bypass the gate.
    fn check_blocker(&self, candidate: Option<&Record>) -> Submission<()> {
        let mut blocker = None;
        let mut waiting = None;
        self.each_record(|record| {
            let receipt = &record.receipt;
            let reason = match receipt.transfer {
                _ if receipt.status == Status::RecoveryRequired => {
                    "Reconcile interrupted save first"
                }
                _ if receipt.diverged() => "Reconcile Sync divergence first",
                Some(Transfer::Uncertain { .. } | Transfer::Publishing { .. }) => {
                    "Reconcile uncertain Headless Sync first"
                }
                Some(Transfer::Published { .. }) => {
                    if candidate.is_some_and(|next| {
                        record.files().all(|file| {
                            let path = &file.batch.destination.path;
                            next.files().all(|input| {
                                !input.identities.contains_key(path)
                                    && file.identities.get(path).is_some_and(|identity| {
                                        !input.identities.values().any(|id| id == identity)
                                    })
                            })
                        })
                    }) {
                        return Ok(());
                    }
                    // Keep looking: another member of this upload may need
                    // operator recovery, which takes priority over retry advice.
                    waiting = Some(receipt.proposal_id.clone());
                    return Ok(());
                }
                _ => return Ok(()),
            };
            blocker = Some(receipt.proposal_id.clone());
            Err(reason)
        })
        .map_err(|reason| SubmissionError { reason, blocker })?;
        if waiting.is_some() {
            return Err(SubmissionError {
                reason: "Resolve pending Headless Sync first",
                blocker: waiting,
            });
        }
        Ok(())
    }

    pub fn review(
        &self,
        id: &str,
        approve: impl FnOnce(&Batch, &Receipt) -> bool,
    ) -> Result<Receipt> {
        self.review_checked(id, |batch, receipt| Ok(approve(batch, receipt)))
    }

    fn review_checked(
        &self,
        id: &str,
        approve: impl FnOnce(&Batch, &Receipt) -> Result<bool>,
    ) -> Result<Receipt> {
        self.review_inner(id, approve, self.headless, |phase| {
            headless::run(phase, self.exclude_templates)
        })
    }

    fn review_inner(
        &self,
        id: &str,
        approve: impl FnOnce(&Batch, &Receipt) -> Result<bool>,
        sync: bool,
        mut execute: impl FnMut(Phase) -> Result<()>,
    ) -> Result<Receipt> {
        // A person reading a diff must never hold the vault lock.
        let (shown_batch, shown) = {
            let _guard = self.lock()?;
            self.lookup(id)?.into_review()
        };
        if !matches!(shown.status, Status::AwaitingApproval | Status::Conflicted) {
            return Ok(shown);
        }
        let accepted = approve(&shown_batch, &shown)?;
        let _guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if !record.receipt.status.pending() {
            return Ok(record.output());
        }
        if record.receipt.status != shown.status
            || !record.receipt.accepts_version(
                shown.preview_version,
                !accepted || self.approval.reapprove_after_rebase,
            )
        {
            return Err("Proposal changed. Inspect the current preview");
        }
        if !accepted {
            record.receipt.status = Status::Denied;
            self.save(&record)?;
            return Ok(record.output());
        }
        if record.receipt.status != Status::AwaitingApproval {
            return Err("Proposal changed or conflicted. Inspect the current preview");
        }
        self.check_pending()?;
        if sync {
            execute(Phase::Pull)?;
        }
        self.reassess_pending()?;
        let current = self.lookup(id)?;
        if current.receipt.status != Status::AwaitingApproval
            || !current
                .receipt
                .accepts_version(shown.preview_version, self.approval.reapprove_after_rebase)
        {
            return Err("Inputs changed. Inspect the updated proposal before approving");
        }
        self.publish_ready(Some(current), sync, execute)?
            .ok_or("Reviewed proposal unavailable")
    }

    fn preflight(&self, record: &Record, submitted: bool) -> Result<crate::workspace::Plan> {
        if record.policy != self.policy() {
            return Err(POLICY_CHANGED);
        }
        let plan = match &record.receipt.origin {
            Some(Origin::Undo { proposal_id }) => self.inverse(&self.lookup(proposal_id)?)?,
            _ => self.plan(&record.batch)?,
        };
        if !media::matches(&plan.review, &record.receipt.media_review) {
            return Err("Review targets or policy changed. Replan the batch");
        }
        if plan.identities != record.identities
            || plan.image_digests != record.image_digests
            || plan.preview != record.receipt.preview
        {
            return Err("Input identity or proposed edit changed");
        }
        if submitted {
            self.check_screening(&record.receipt, &plan)?;
        }
        Ok(plan)
    }
}
