//! Compare explicit offline observations. No network, file paths from
//! evidence, remote approval, automatic merge or mutation retries.
use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    vault: String,
    path: String,
    remote: Remote,
    conflict_copies: Vec<String>,
    indexed_revision: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Remote {
    Present { text: String },
    Deleted,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    Matched,
    Diverged,
    Reconciled,
}

/// Operator-supplied offline evidence only. Absence means unobserved.
/// A local save receipt remains historical even after manual reconciliation.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ObservationResult {
    pub comparison: Comparison,
    pub checked_at_unix: u64,
    pub local_revision: Option<String>,
    pub remote_revision: Option<String>,
    pub conflict_copy_count: usize,
    pub index_matches_local: Option<bool>,
}

impl Receipt {
    pub(super) fn diverged(&self) -> bool {
        self.sync_observation
            .as_ref()
            .is_some_and(|s| s.comparison == Comparison::Diverged)
    }
}

impl Config {
    pub fn observe(
        &self,
        id: &str,
        observation: Observation,
        accept_revision: Option<&str>,
    ) -> Result<Receipt> {
        if self.headless {
            return Err("Use independent Headless verification for this writer");
        }
        let _guard = self.lock()?;
        self.check_workspace()?;
        let mut record = self.lookup(id)?;
        if !record.additional.is_empty()
            || record.receipt.status != Status::SavedLocally
            || record.batch.vault != observation.vault
            || record.batch.destination.path != observation.path
        {
            return Err("Observation must identify the saved destination");
        }
        let remote = match &observation.remote {
            Remote::Present { text } => Some(text),
            Remote::Deleted => None,
        };
        if observation.conflict_copies.len() > 8
            || remote
                .into_iter()
                .chain(&observation.conflict_copies)
                .any(|t| t.len() > 262144 || t.contains('\0'))
        {
            return Err("Invalid or excessive Sync evidence");
        }
        let local = self.checked_destination(&record).ok().map(|(text, _)| text);
        let local_revision = local.as_ref().map(|text| content_revision(text));
        let remote_revision = remote.map(|text| content_revision(text));
        let agree =
            local.is_some() && local.as_ref() == remote && observation.conflict_copies.is_empty();
        let already_reconciled = record.receipt.sync_observation.as_ref().is_some_and(|s| {
            s.comparison == Comparison::Reconciled && s.local_revision == local_revision
        });
        let comparison = if let Some(expected) = accept_revision {
            if !(record.receipt.diverged() || already_reconciled)
                || !agree
                || local_revision.as_deref() != Some(expected)
            {
                return Err(
                    "Reconciliation requires a blocked save and identical verified copies at the chosen revision",
                );
            }
            self.versions(&record)?;
            Comparison::Reconciled
        } else if agree && already_reconciled {
            Comparison::Reconciled
        } else if record.receipt.diverged()
            || !agree
            || local_revision.as_ref() != Some(&record.receipt.preview.after_revision)
        {
            Comparison::Diverged
        } else {
            Comparison::Matched
        };
        let index_matches_local = observation
            .indexed_revision
            .as_ref()
            .zip(local_revision.as_ref())
            .map(|(a, b)| a == b);
        record.receipt.sync_observation = Some(ObservationResult {
            comparison,
            checked_at_unix: now()?,
            local_revision,
            remote_revision,
            conflict_copy_count: observation.conflict_copies.len(),
            index_matches_local,
        });
        // Persist the block before attempting to retain additional evidence.
        // The original before-image and reviewed diff remain independently durable.
        self.save(&record)?;
        if comparison == Comparison::Diverged {
            let path = self.state.join(format!("divergence-{}.json", key(id)?));
            if !path
                .try_exists()
                .map_err(|_| "Cannot inspect conflict evidence")?
            {
                let mut temp = NamedTempFile::new_in(&self.state)
                    .map_err(|_| "Cannot retain conflict evidence")?;
                serde_json::to_writer(
                    &mut temp,
                    &serde_json::json!({"local":local,"observation":observation}),
                )
                .map_err(|_| "Cannot retain conflict evidence")?;
                temp.as_file()
                    .sync_all()
                    .map_err(|_| "Cannot sync conflict evidence")?;
                temp.persist_noclobber(path)
                    .map_err(|_| "Cannot persist conflict evidence")?;
            }
        }
        Ok(record.receipt)
    }
}
