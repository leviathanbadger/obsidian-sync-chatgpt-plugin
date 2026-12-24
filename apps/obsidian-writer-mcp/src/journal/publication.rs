//! Group independent approved proposals under one vault-wide Sync exchange.
//! Each file still has its own save intent, backup, publication guard and proof.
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
    plan: Plan,
    file: File,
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
        if let Some(record) = reviewed {
            dependencies.reserve(&record)?;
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
                    && let Some(prepared) = self.prepare_save(record)?
                {
                    ready.push(prepared);
                    if !sync || ready.len() == MAX_PUBLICATION {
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
        let mut saved = ready
            .into_iter()
            .map(|item| self.save_local(item, sync))
            .collect::<Result<Vec<_>>>()?;

        // Sync uploads the entire replica. Never run it after a staging error
        // or on a changed local file. Recovery must not retry the group.
        let matches = |r: &Record| {
            self.checked_destination(r)
                .is_ok_and(|(text, _)| content_revision(&text) == r.receipt.preview.after_revision)
        };
        if sync && saved.iter().all(matches) && execute(Phase::Publish).is_ok() {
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
        Ok(saved.into_iter().next().map(|r| r.receipt))
    }

    fn prepare_save(&self, mut record: Record) -> Result<Option<Prepared>> {
        if !media::complete(&record.receipt.media_review)
            || (record.receipt.status == Status::Approved
                && media::warned(&record.receipt.media_review))
        {
            return Err("Media requires human review");
        }
        let mut plan = match self.preflight(&record) {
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
            self.evaluate(&mut record, Some(&plan), false);
            if record.receipt.status != Status::Approved {
                self.save(&record)?;
                return Ok(None);
            }
        }
        // Discard any large review inputs once the manifest has been checked.
        plan.review.clear();
        let path = &record.batch.destination.path;
        let mut file = self.locked_destination(path, &plan.identities[path])?;
        if read(&file)? != plan.before || record.receipt.expired(now()?) {
            return Err("Stale or expired approval");
        }
        file.rewind().map_err(|_| "Unreadable note")?;
        Ok(Some(Prepared { record, plan, file }))
    }

    fn save_local(&self, prepared: Prepared, sync: bool) -> Result<Record> {
        let Prepared {
            mut record,
            plan,
            mut file,
        } = prepared;
        let id = &record.receipt.proposal_id;
        let path = &record.batch.destination.path;
        if read(&file)? != plan.before || record.receipt.expired(now()?) {
            return Err("Stale or expired approval");
        }
        let backup = self.state.join(format!("before-{}.bak", key(id)?));
        let mut original = NamedTempFile::new_in(&self.state).map_err(|_| "Cannot back up")?;
        original
            .write_all(plan.before.as_bytes())
            .and_then(|_| original.as_file().sync_all())
            .map_err(|_| "Cannot back up")?;
        original
            .persist_noclobber(backup)
            .map_err(|_| "Check existing backup")?;
        record.receipt.status = Status::RecoveryRequired;
        if sync {
            record.receipt.transfer = Some(Transfer::Uncertain { since: now()? });
        }
        self.save(&record)?;
        // Keep the checked handle throughout. No rename, create or path reopen
        // for writing. An interrupted in-place write leaves a durable backup.
        file.rewind()
            .and_then(|_| file.write_all(plan.after.as_bytes()))
            .and_then(|_| file.set_len(plan.after.len() as u64))
            .and_then(|_| file.sync_all())
            .and_then(|_| file.rewind())
            .map_err(|_| "Save interrupted. Check backup")?;
        if read(&file)? != plan.after {
            return Err("Verification failed. Check backup");
        }
        drop(file);
        if self.checked_destination(&record)?.0 != plan.after {
            return Err("Destination changed. Check backup");
        }
        record.receipt.status = Status::SavedLocally;
        self.save(&record)?;
        // Missing evidence only disables future cleanup. It cannot undo a
        // successful save or prevent its one authorized Sync publication.
        if self.remember_frontmatter(path, &plan).is_err() {
            eprintln!("Could not update frontmatter ownership in the private journal");
        }
        Ok(record)
    }
}
