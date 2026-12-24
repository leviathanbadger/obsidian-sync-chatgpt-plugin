//! Group independent approved proposals under one vault-wide Sync exchange.
//! One durable intent per proposal, one backup and proof per changed file.
use super::*;
use crate::workspace::Plan;
use std::{collections::BTreeSet, io::Seek};

// Bound the number of open files, diffs and pending proofs per author turn.
// Take whatever is ready immediately, without adding a batching delay.
const MAX_PUBLICATION: usize = 16;

#[derive(Default)]
struct Files {
    paths: BTreeSet<String>,
    identities: BTreeSet<Identity>,
}

impl Files {
    fn contains(&self, path: &str, identity: &Identity) -> bool {
        self.paths.contains(path) || self.identities.contains(identity)
    }

    fn add(&mut self, path: &str, identity: &Identity) {
        self.paths.insert(path.to_owned());
        self.identities.insert(identity.clone());
    }
}

#[derive(Default)]
struct Dependencies {
    inputs: Files,
    writes: Files,
}

impl Dependencies {
    // Reserve even a deferred proposal's files to prevent a later dependent
    // edit from overtaking it. Shared read-only sources are fine.
    fn reserve(&mut self, record: &Record) -> Result<bool> {
        let mut independent = true;
        for file in record.files() {
            independent &= self.reserve_file(file)?;
        }
        Ok(independent)
    }
    fn reserve_file(&mut self, record: &Record) -> Result<bool> {
        let path = &record.batch.destination.path;
        let identity = record
            .identities
            .get(path)
            .ok_or("Missing destination identity")?;
        let independent = !self.inputs.contains(path, identity)
            && !record
                .identities
                .iter()
                .any(|(p, id)| self.writes.contains(p, id));
        self.writes.add(path, identity);
        for (p, id) in &record.identities {
            self.inputs.add(p, id);
        }
        Ok(independent)
    }
}

struct Prepared {
    record: Record,
    files: Vec<(Plan, File)>,
}

impl Config {
    // Caller holds writer.lock from the preflight pull through the upload.
    // Only the explicitly reviewed proposal may enter from AwaitingApproval.
    pub(super) fn publish_ready(
        &self,
        reviewed: Option<Record>,
        sync: bool,
        mut execute: impl FnMut(Phase) -> Result<()>,
    ) -> Result<Option<Receipt>> {
        let mut dependencies = Dependencies::default();
        let mut ready = Vec::new();
        let mut count = 0;
        if let Some(record) = reviewed {
            dependencies.reserve(&record)?;
            count = 1 + record.additional.len();
            ready.push(
                self.prepare_save(record)?
                    .ok_or("Review changed before publication")?,
            );
        }
        if self.automatic() && (sync || ready.is_empty()) {
            for item in self.queued()? {
                if item.status != Status::Approved {
                    continue;
                }
                let record = self.lookup(&item.proposal_id)?;
                if record.receipt.status == Status::Approved
                    && dependencies.reserve(&record)?
                    && count + record.additional.len() < MAX_PUBLICATION
                    && let Some(prepared) = self.prepare_save(record)?
                {
                    count += prepared.files.len();
                    ready.push(prepared);
                    if !sync || count == MAX_PUBLICATION {
                        break;
                    }
                }
            }
        }
        if ready.is_empty() {
            return Ok(None);
        }

        // All preflights and destination opens precede the first mutation.
        // Retain every guard until the corresponding upload result is durable.
        let mut guards = Vec::with_capacity(ready.len());
        if sync {
            for item in &ready {
                guards.push(self.lock_file(&headless::publication_lock(
                    &item.record.receipt.proposal_id,
                )?)?);
            }
        }
        let mut saved = Vec::with_capacity(ready.len());
        for item in ready {
            match self.save_local(item, sync) {
                Ok(record) => saved.push(record),
                Err(reason) => {
                    // No upload was attempted. Previously staged proposals
                    // cannot be left waiting for proofs that will never arrive.
                    self.abort_staging(&mut saved)?;
                    return Err(reason);
                }
            }
        }

        // Sync uploads the entire replica. Never run it after a staging error
        // or on a changed local file. Recovery must not retry the group.
        let matches = |r: &Record| {
            r.files().all(|file| {
                self.checked_destination(file).is_ok_and(|(text, _)| {
                    content_revision(&text) == file.receipt.preview.after_revision
                })
            })
        };
        if sync && !saved.iter().all(matches) {
            self.abort_staging(&mut saved)?;
            return Err("Destination changed before upload. Check the journal");
        }
        // Never roll back once the first possible remote mutation has started.
        if sync && execute(Phase::Publish).is_ok() {
            let since = now()?;
            for record in &mut saved {
                if matches(record) {
                    record.receipt.transfer = Some(Transfer::Published { since });
                    self.save(record)?;
                }
            }
        }
        drop(guards);
        if (!sync
            || saved
                .iter()
                .all(|r| matches!(r.receipt.transfer, Some(Transfer::Published { .. }))))
            && self.reassess_pending().is_err()
        {
            eprintln!("Queue reassessment deferred until the next refresh");
        }
        Ok(saved.into_iter().next().map(Record::output))
    }

    fn abort_staging(&self, saved: &mut [Record]) -> Result<()> {
        let mut result = Ok(());
        for record in saved.iter_mut().rev() {
            record.local_pending = true;
            record.receipt.status = Status::RecoveryRequired;
            record.receipt.transfer = None;
            // Recovery must know it is safe to restore this group if we
            // crash partway through. Leave unknown bytes for the operator.
            if let Err(reason) = self.save(record).and_then(|_| self.rollback_local(record)) {
                result = Err(reason);
            }
        }
        result
    }

    fn prepare_save(&self, mut record: Record) -> Result<Option<Prepared>> {
        if record.files().any(|file| {
            !media::complete(&file.receipt.media_review)
                || (record.receipt.status == Status::Approved
                    && media::warned(&file.receipt.media_review))
        }) {
            return Err("Media requires human review");
        }
        let plans = match self.preflight_files(&record) {
            Ok(plan) => plan,
            Err(reason) => {
                // A withdrawn grant or swapped image may invalidate the
                // preview even when the Markdown revision hasn't changed.
                // Do not keep retrying it ahead of the other approvals.
                let unattended = record.receipt.status == Status::Approved;
                record.receipt.status = Status::Conflicted;
                record.receipt.conflicts = vec![Conflict::new(None, reason)];
                record.receipt.preview_version += 1;
                self.save(&record)?;
                return if unattended { Ok(None) } else { Err(reason) };
            }
        };
        if record.receipt.status == Status::Approved {
            self.evaluate(&mut record, &plans, false);
            if record.receipt.status != Status::Approved {
                self.save(&record)?;
                return Ok(None);
            }
        }
        let mut files = vec![];
        for (member, mut plan) in record.files().zip(plans) {
            plan.review.clear();
            let path = &member.batch.destination.path;
            let mut file = self.locked_destination(path, &plan.identities[path])?;
            if read(&file)? != plan.before || record.receipt.expired(now()?) {
                return Err("Stale or expired approval");
            }
            file.rewind().map_err(|_| "Unreadable note")?;
            files.push((plan, file));
        }
        Ok(Some(Prepared { record, files }))
    }

    fn save_local(&self, prepared: Prepared, sync: bool) -> Result<Record> {
        let Prepared { mut record, files } = prepared;
        // Back up every file and persist a single intent before touching any
        // destination. Recovery can distinguish local staging from possible Sync.
        for (member, (plan, file)) in record.files().zip(&files) {
            if read(file)? != plan.before || record.receipt.expired(now()?) {
                return Err("Stale or expired approval");
            }
            let mut original = NamedTempFile::new_in(&self.state).map_err(|_| "Cannot back up")?;
            original
                .write_all(plan.before.as_bytes())
                .and_then(|_| original.as_file().sync_all())
                .map_err(|_| "Cannot back up")?;
            original
                .persist_noclobber(member.backup(self)?)
                .map_err(|_| "Check existing backup")?;
        }
        record.receipt.status = Status::RecoveryRequired;
        record.local_pending = !record.additional.is_empty();
        if sync {
            record.receipt.transfer = Some(Transfer::Uncertain { since: now()? });
        }
        self.save(&record)?;
        if let Err(error) = self.write_files(&record, files) {
            if record.local_pending {
                self.rollback_local(&mut record)?;
            }
            return Err(error);
        }
        record.local_pending = false;
        record.receipt.status = Status::SavedLocally;
        if let Err(error) = self.save(&record) {
            // No upload has started. If rollback itself fails, leave the
            // durable intent blocking further Sync until recovery.
            if !record.additional.is_empty() {
                self.rollback_local(&mut record)?;
            }
            return Err(error);
        }
        Ok(record)
    }

    fn write_files(&self, record: &Record, files: Vec<(Plan, File)>) -> Result<()> {
        for (member, (plan, mut file)) in record.files().zip(files) {
            if plan.before == plan.after {
                continue;
            }
            file.rewind().map_err(|_| "Unreadable note")?;
            if read(&file)? != plan.before {
                return Err("Destination changed before save");
            }
            replace_bytes(file, &plan.after)?;
            if self.checked_destination(member)?.0 != plan.after {
                return Err("Destination changed. Check backup");
            }
            if self
                .remember_frontmatter(&member.batch.destination.path, &plan)
                .is_err()
            {
                eprintln!("Could not update frontmatter ownership in the private journal");
            }
        }
        if record.files().any(|f| {
            !self
                .checked_destination(f)
                .is_ok_and(|(text, _)| content_revision(&text) == f.receipt.preview.after_revision)
        }) {
            return Err("Destination changed. Check backup");
        }
        Ok(())
    }

    pub(super) fn rollback_local(&self, record: &mut Record) -> Result<()> {
        let mut failed = false;
        for member in record.files() {
            // Never overwrite an unrecognized edit or follow a replaced file.
            // Continue restoring the remaining known files even on an error.
            let restore = || -> Result<()> {
                let (before, after) = self.versions(member)?;
                let (current, id) = self.checked_destination(member)?;
                if current == before {
                    return Ok(());
                }
                if current != after {
                    return Err("Unrecognized local bytes");
                }
                let file = self.locked_destination(&member.batch.destination.path, &id)?;
                if read(&file)? != after {
                    return Err("Destination changed during rollback");
                }
                replace_bytes(file, &before)
            };
            failed |= restore().is_err();
        }
        if failed {
            return Err("Incomplete local rollback. Preserve backups and reconcile before Sync");
        }
        record.local_pending = false;
        record.receipt.status = Status::OriginalIntact;
        record.receipt.transfer = None;
        self.save(record)
    }
}

// Always write through the validated handle. A rename could recreate a deleted file.
fn replace_bytes(mut file: File, text: &str) -> Result<()> {
    file.rewind()
        .and_then(|_| file.write_all(text.as_bytes()))
        .and_then(|_| file.set_len(text.len() as u64))
        .and_then(|_| file.sync_all())
        .and_then(|_| file.rewind())
        .map_err(|_| "Save interrupted. Check backup")?;
    if read(&file)? != text {
        return Err("Verification failed. Check backup");
    }
    Ok(())
}
