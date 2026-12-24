//! A proposal has one journal key and one lifecycle. Preserve the original
//! single-note receipt shape and expose the other files in operation order.
use super::*;
use crate::workspace::Plan;

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FilePreview {
    pub path: String,
    pub preview: Preview,
    pub resolution: Resolution,
    pub conflicts: Vec<Conflict>,
    pub screening: approval::Screening,
    pub media_review: Vec<media::Review>,
}

// Older authors must fail closed on downgrade, never deserialize just the
// first destination of a group and publish it independently.
#[derive(Serialize, Deserialize)]
struct Group<T> {
    multi_note_v1: T,
}

pub(super) fn encode(record: &Record) -> Result<Vec<u8>> {
    if record.additional.is_empty() {
        serde_json::to_vec(record)
    } else {
        serde_json::to_vec(&Group {
            multi_note_v1: record,
        })
    }
    .map_err(|_| "Journal unavailable")
}

pub(super) fn decode(bytes: &[u8]) -> Result<Record> {
    let grouped = bytes.starts_with(br#"{"multi_note_v1":"#);
    let record = if grouped {
        serde_json::from_slice::<Group<Record>>(bytes).map(|g| g.multi_note_v1)
    } else {
        serde_json::from_slice::<Record>(bytes)
    }
    .map_err(|_| "Invalid journal")?;
    if grouped == record.additional.is_empty() {
        return Err("Invalid journal file group");
    }
    Ok(record)
}

impl Record {
    pub(super) fn files(&self) -> impl Iterator<Item = &Record> {
        std::iter::once(self).chain(&self.additional)
    }
    pub(super) fn file_mut(&mut self, index: usize) -> &mut Record {
        if index == 0 {
            self
        } else {
            &mut self.additional[index - 1]
        }
    }
    pub(super) fn multi_paths(&self) -> Vec<String> {
        if self.additional.is_empty() {
            return vec![];
        }
        self.files()
            .map(|r| r.batch.destination.path.clone())
            .collect()
    }
    pub(super) fn warning(&self) -> bool {
        self.files().any(|f| f.receipt.review_warning())
    }
    pub(super) fn rebased(&self) -> bool {
        self.files().any(|f| f.receipt.resolution.rebased)
    }
    pub(super) fn into_review(mut self) -> (Batch, Receipt) {
        self.receipt.path = Some(self.batch.destination.path.clone());
        self.receipt.resolution.rebased = self.rebased();
        self.receipt.additional_files = self
            .additional
            .into_iter()
            .map(|file| {
                let r = file.receipt;
                FilePreview {
                    path: file.batch.destination.path,
                    preview: r.preview,
                    resolution: r.resolution,
                    conflicts: r.conflicts,
                    screening: r.screening,
                    media_review: r.media_review,
                }
            })
            .collect();
        (self.batch, self.receipt)
    }
    pub(super) fn output(self) -> Receipt {
        self.into_review().1
    }

    pub(super) fn backup(&self, cfg: &Config) -> Result<PathBuf> {
        let suffix = if self.slot == 0 {
            String::new()
        } else {
            format!("-{}", self.slot)
        };
        Ok(cfg.state.join(format!(
            "before-{}{suffix}.bak",
            key(&self.receipt.proposal_id)?
        )))
    }

    pub(super) fn validate_files(&self) -> Result<()> {
        if self.slot != 0 || self.additional.len() >= crate::proposal::MAX_FILES {
            return Err("Invalid file group");
        }
        let mut destinations = std::collections::BTreeSet::new();
        let mut group_skips = BTreeMap::new();
        for (i, f) in self.files().enumerate() {
            if i != f.slot
                || i != 0 && !f.additional.is_empty()
                || f.batch.vault != self.batch.vault
                || f.policy != self.policy
                || f.receipt.proposal_id != self.receipt.proposal_id
            {
                return Err("Invalid proposal file identity");
            }
            // Check the decision across the entire journal, independently of
            // the per-file preflight that reproduces each saved diff.
            if let Some(request) = &f.request {
                if request.atomic_groups != f.receipt.resolution.atomic_groups {
                    return Err("Atomic group membership changed");
                }
                for (id, group) in &request.atomic_groups {
                    let outcome = f
                        .receipt
                        .preview
                        .outcomes
                        .iter()
                        .find(|o| &o.id == id)
                        .ok_or("Missing atomic group outcome")?;
                    let skipped = outcome.status == "skipped";
                    if group_skips
                        .insert(group, skipped)
                        .is_some_and(|old| old != skipped)
                    {
                        return Err("Inconsistent atomic group decision");
                    }
                }
            }
            let identity = f
                .identities
                .get(&f.batch.destination.path)
                .ok_or("Missing destination identity")?;
            if !destinations.insert(identity) {
                return Err("Destination aliases the same file twice");
            }
        }
        for file in self.files() {
            for source in file.batch.sources.values() {
                if file
                    .identities
                    .get(&source.path)
                    .is_some_and(|id| destinations.contains(id))
                {
                    return Err("A read-only source cannot also be edited in the same proposal");
                }
            }
        }
        Ok(())
    }
}

impl Config {
    pub(super) fn preflight_files(&self, record: &Record) -> Result<Vec<Plan>> {
        let mut limits = media::Limits::default();
        record
            .files()
            .map(|file| {
                let plan = self.preflight(file, record.receipt.status != Status::Preview)?;
                limits.include(&plan)?;
                Ok(plan)
            })
            .collect()
    }
    pub(super) fn assess_files(
        &self,
        record: &Record,
        plans: &[(&str, &str)],
    ) -> approval::Assessment {
        let mut result = self.assess(record, plans.first().copied());
        if !record.additional.is_empty() {
            for (index, file) in record.additional.iter().enumerate() {
                let next = self.assess(file, plans.get(index + 1).copied());
                result.would_auto_approve &= next.would_auto_approve;
                result.reasons.extend(
                    next.reasons
                        .into_iter()
                        .map(|reason| format!("File {} - {reason}", index + 2)),
                );
            }
        }
        result
    }
}
