//! Reconcile the durable intent with the existing file. Never attempt a save.
use super::*;
use obsidian_fs::{open_file, open_root};

#[derive(Serialize)]
pub struct Recovery {
    pub proposal_id: String,
    pub status: Status,
    pub reason: Option<&'static str>,
}

impl Config {
    pub(super) fn each_record(&self, mut visit: impl FnMut(Record) -> Result<()>) -> Result<()> {
        let policy = self.policy();
        let at = now()?;
        self.each_stored(|mut record| {
            record.expire(&policy, at);
            visit(record)
        })
    }

    fn each_stored(&self, mut visit: impl FnMut(Record) -> Result<()>) -> Result<()> {
        for entry in self
            .state
            .read_dir()
            .map_err(|_| "Cannot inspect private journal")?
        {
            let name = entry.map_err(|_| "Cannot inspect journal")?.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|s| s.strip_prefix("request-"))
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Invalid journal filename");
            }
            visit(self.stored_record(key)?)?;
        }
        Ok(())
    }

    // Reconstruct the exact two authorized versions without trusting a path
    // from the client, an unchecked backup or an arbitrary replacement diff.
    pub(super) fn versions(&self, record: &Record) -> Result<(String, String)> {
        let backup = record.backup(self)?;
        let name = backup
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("Invalid backup")?;
        let dir = open_root(&self.state).map_err(|_| "Private state unavailable")?;
        let (file, _) = open_file(&dir, name).map_err(|_| "Backup unavailable")?;
        let before = read(&file.into_std())?;
        let diff = &record.receipt.preview;
        let end = diff
            .offset
            .checked_add(diff.removed.len())
            .ok_or("Invalid recovery range")?;
        if content_revision(&before) != diff.before_revision
            || before.get(diff.offset..end) != Some(&diff.removed)
            || diff.before_revision != record.batch.destination.revision
        {
            return Err("Backup or journal mismatch");
        }
        let mut after = before.clone();
        after.replace_range(diff.offset..end, &diff.inserted);
        if after.len() > 262144 || content_revision(&after) != diff.after_revision {
            return Err("Invalid saved revision");
        }
        Ok((before, after))
    }

    pub(super) fn checked_destination(&self, record: &Record) -> Result<(String, Identity)> {
        self.check_workspace()?;
        let path = &record.batch.destination.path;
        if record.batch.vault != self.vault || !self.access(path)?.destination {
            return Err("Destination outside operator policy");
        }
        let (text, identity) = self.snapshot(path)?;
        if record.identities.get(path) != Some(&identity) {
            return Err("Input identity changed. Rediscover before editing");
        }
        Ok((text, identity))
    }

    fn classify(&self, record: &Record) -> Result<Status> {
        let (before, after) = self.versions(record)?;
        let (current, _) = self.checked_destination(record)?;
        if current == after && !record.backup_only {
            Ok(Status::SavedLocally)
        } else if current == before {
            Ok(Status::OriginalIntact)
        } else {
            Err("Unrecognized bytes. Preserve the file and reconcile manually")
        }
    }

    pub fn recover(&self) -> Result<Vec<Recovery>> {
        let _guard = self.lock()?;
        let policy = self.policy();
        let at = now()?;
        let mut reports = Vec::new();
        self.each_stored(|mut record| {
            let revoked = record.expire(&policy, at);
            // A crash may also occur between persisting the backup and the
            // recovery marker. Such an approval must never be executed again.
            let status = record.receipt.status;
            let id = &record.receipt.proposal_id;
            if status != Status::RecoveryRequired
                && !((status.pending() || status == Status::Expired)
                    && self
                        .state
                        .join(format!("before-{}.bak", key(id)?))
                        .try_exists()
                        .map_err(|_| "Cannot check backup")?)
            {
                // Persist revocation so restoring a previous policy cannot
                // resurrect an automatic approval. Leave finished records intact.
                if revoked {
                    self.save(&record)?;
                }
                return Ok(());
            }
            if record.local_pending {
                let result = self.rollback_local(&mut record);
                reports.push(Recovery {
                    proposal_id: record.receipt.proposal_id.clone(),
                    status: record.receipt.status,
                    reason: result.err(),
                });
                return Ok(());
            }
            if status != Status::RecoveryRequired {
                record.backup_only = true;
            }
            let result = if record.additional.is_empty() {
                self.classify(&record)
            } else if record.files().all(|f| {
                self.checked_destination(f).is_ok_and(|(text, _)| {
                    content_revision(&text) == f.receipt.preview.before_revision
                })
            }) {
                Ok(Status::OriginalIntact)
            } else {
                Err("Unrecognized file group. Preserve all backups and reconcile manually")
            };
            let resolved = result.unwrap_or(Status::RecoveryRequired);
            if status != resolved {
                record.receipt.status = resolved;
                if resolved == Status::OriginalIntact {
                    record.receipt.transfer = None;
                }
                self.save(&record)?;
            }
            reports.push(Recovery {
                proposal_id: id.clone(),
                status: resolved,
                reason: result.err(),
            });
            Ok(())
        })?;
        Ok(reports)
    }
}
