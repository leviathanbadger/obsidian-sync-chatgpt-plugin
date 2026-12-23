//! Private offline journal. Only terminal review can transition a queued
//! proposal to a saved edit. Preserve the semantic request for fresh previews.
mod conflict;
use crate::workspace::{Config, Identity, read};
pub use conflict::Conflict;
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
    io::{Seek, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const TTL: u64 = 600;
const MAX_RECORDS: usize = 256;
fn now() -> Result<u64> {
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
    Denied,
    Expired,
    Superseded,
    RecoveryRequired,
    SavedLocally,
}

#[derive(Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    Rebase { proposal_id: String },
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Receipt {
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    pub proposal_id: String,
    pub expires_at_unix: u64,
    pub status: Status,
    #[serde(default)]
    pub resolution: Resolution,
    pub preview: Preview,
}

#[derive(Serialize, Deserialize)]
struct Record {
    policy: String,
    digest: String,
    #[serde(default)]
    request: Option<Request>,
    batch: Batch,
    identities: BTreeMap<String, Identity>,
    receipt: Receipt,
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
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.state.join("writer.lock"))
            .map_err(|_| "Cannot open private journal")?;
        file.try_lock().map_err(|_| "Writer busy")?;
        Ok(file)
    }

    fn record_path(&self, key: &str) -> PathBuf {
        self.state.join(format!("request-{key}.json"))
    }

    fn save(&self, record: &Record) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.state).map_err(|_| "Journal unavailable")?;
        serde_json::to_writer(&mut temp, record).map_err(|_| "Journal unavailable")?;
        temp.as_file()
            .sync_all()
            .map_err(|_| "Journal unavailable")?;
        temp.persist(self.record_path(key(&record.receipt.proposal_id)?))
            .map_err(|_| "Cannot persist journal")?;
        #[cfg(unix)]
        File::open(&self.state)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| "Cannot sync journal")?;
        Ok(())
    }

    fn load_record(&self, key: &str) -> Result<Record> {
        let path = self.record_path(key);
        let mut record: Record =
            serde_json::from_reader(File::open(path).map_err(|_| "Proposal unavailable")?)
                .map_err(|_| "Invalid journal")?;
        if self.policy() != record.policy {
            return Err("Policy changed. Review the original journal");
        }
        let receipt = &mut record.receipt;
        if matches!(receipt.status, Status::Preview | Status::AwaitingApproval)
            && now()? >= receipt.expires_at_unix
        {
            receipt.status = Status::Expired;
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

    pub fn preview(&self, batch: Request) -> Result<Receipt> {
        let _guard = self.lock()?;
        self.propose(batch, None)
    }

    pub fn rebase(&self, id: &str, new_key: String) -> Result<Receipt> {
        let _guard = self.lock()?;
        let mut original = self.lookup(id)?;
        let mut request = original
            .request
            .clone()
            .ok_or("Original semantic request unavailable. Rediscover and preview")?;
        request.idempotency_key = new_key;
        let next = self.propose(request, Some(&original))?;
        if original.receipt.status != Status::Superseded {
            original.receipt.status = Status::Superseded;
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
        Ok(Some(existing.receipt))
    }

    fn propose(&self, request: Request, original: Option<&Record>) -> Result<Receipt> {
        request.validate()?;
        let hash = content_revision(&request.idempotency_key);
        let key = &hash[7..];
        let origin = original.map(|r| Origin::Rebase {
            proposal_id: r.receipt.proposal_id.clone(),
        });
        let json = serde_json::to_string(&request).map_err(|_| "Invalid request")?;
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
                Status::Preview | Status::AwaitingApproval | Status::Expired
            )
        {
            return Err("Only an unsaved, active or expired proposal can be rebased");
        }
        self.check_capacity()?;
        let (batch, resolution) = self.compile(request.clone())?;
        let plan = self.plan(&batch)?;
        if original.is_some_and(|old| old.identities != plan.identities) {
            return Err("Input identity changed. Rediscover before editing");
        }
        let receipt = Receipt {
            conflicts: Conflict::skipped(&plan.preview),
            origin,
            proposal_id: format!("{key}.{}", Uuid::new_v4()),
            status: if plan.before == plan.after {
                Status::Unchanged
            } else {
                Status::Preview
            },
            expires_at_unix: now()? + TTL,
            resolution,
            preview: plan.preview,
        };
        let record = Record {
            policy: self.policy(),
            digest,
            request: Some(request),
            batch,
            identities: plan.identities,
            receipt,
        };
        self.save(&record)?;
        Ok(record.receipt)
    }

    pub fn status(&self, id: &str) -> Result<Receipt> {
        Ok(self.lookup(id)?.receipt)
    }

    fn check_capacity(&self) -> Result<()> {
        let mut total = 0;
        let mut recent = 0;
        for entry in self
            .state
            .read_dir()
            .map_err(|_| "Cannot inspect private journal")?
        {
            let entry = entry.map_err(|_| "Cannot inspect journal")?;
            if !entry.file_name().to_string_lossy().starts_with("request-") {
                continue;
            }
            total += 1;
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .map_err(|_| "Cannot check request age")?;
            if modified.elapsed().unwrap_or_default().as_secs() < 60 {
                recent += 1
            }
        }
        if total >= MAX_RECORDS {
            return Err(
                "Offline journal full. Review and archive it before starting another fixture",
            );
        }
        if recent >= 20 {
            return Err("Too many previews. Wait a minute before retrying");
        }
        Ok(())
    }

    pub fn submit(&self, id: &str) -> Result<Receipt> {
        let _guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if record.receipt.status == Status::Preview {
            if record.receipt.resolution.rebased
                && record.receipt.resolution.conflict_policy == ConflictPolicy::PreviewOnly
            {
                return Err("Rebased preview only. Refresh list_blocks and submit a new preview");
            }
            if !self.allow_offline_writes {
                return Err("Preview-only policy");
            }
            self.check_pending()?;
            record.receipt.status = Status::AwaitingApproval;
            self.save(&record)?;
        }
        Ok(record.receipt)
    }

    fn check_pending(&self) -> Result<()> {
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
            match self.load_record(key)?.receipt.status {
                Status::RecoveryRequired => return Err("Reconcile interrupted save first"),
                Status::AwaitingApproval => return Err("Another proposal awaits review"),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn review(
        &self,
        id: &str,
        approve: impl FnOnce(&Batch, &Receipt) -> bool,
    ) -> Result<Receipt> {
        let _guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if record.receipt.status != Status::AwaitingApproval {
            return Ok(record.receipt);
        }
        if !approve(&record.batch, &record.receipt) {
            record.receipt.status = Status::Denied;
            self.save(&record)?;
            return Ok(record.receipt);
        }
        let plan = self.plan(&record.batch)?;
        if plan.identities != record.identities || plan.preview != record.receipt.preview {
            return Err("Input identity or proposed edit changed");
        }
        let path = &record.batch.destination.path;
        let mut file = self.locked_destination(path, &plan.identities[path])?;
        if read(&file)? != plan.before || now()? >= record.receipt.expires_at_unix {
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
        if self.revision(path)? != plan.preview.after_revision {
            return Err("Destination changed. Check backup");
        }
        record.receipt.status = Status::SavedLocally;
        self.save(&record)?;
        Ok(record.receipt)
    }
}
