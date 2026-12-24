//! Undo can invert a verified save, never accept caller-provided replacement bytes.
use super::*;
use crate::workspace::Plan;
use obsidian_edits::{Note, Outcome, Policy};

impl Config {
    pub(super) fn inverse(&self, saved: &Record) -> Result<Plan> {
        if saved.policy != self.policy() {
            return Err(POLICY_CHANGED);
        }
        if saved.receipt.status != Status::SavedLocally {
            return Err("Undo requires a verified local save");
        }
        let (original, expected) = self.versions(saved)?;
        let (current, identity) = self.checked_destination(saved)?;
        if current != expected {
            return Err("Destination changed since save. Review manually before undo");
        }
        let mut images = crate::images::Verifier::default();
        obsidian_edits::validate_restore(
            &current,
            &original,
            |key| self.check_property(key),
            |target| images.check(self, &saved.batch.destination.path, target),
        )?;
        let diff = &saved.receipt.preview;
        Ok(Plan {
            // The exact inverse can restore a user-written YAML header.
            writer_frontmatter: false,
            before: current,
            after: original,
            image_digests: images.digests,
            review: images.review,
            unreviewed: images.unreviewed,
            identities: BTreeMap::from([(saved.batch.destination.path.clone(), identity)]),
            preview: Preview {
                before_revision: diff.after_revision.clone(),
                after_revision: diff.before_revision.clone(),
                offset: diff.offset,
                removed: diff.inserted.clone(),
                inserted: diff.removed.clone(),
                outcomes: vec![Outcome {
                    id: "undo".into(),
                    status: "planned".into(),
                    reason: None,
                    line: None,
                    heading_level: None,
                }],
            },
        })
    }

    pub fn undo(&self, id: &str, idempotency_key: String) -> Result<Receipt> {
        let _guard = self.lock()?;
        let _planning = self.planning_lock()?;
        if !obsidian_edits::valid_id(&idempotency_key) {
            return Err("Invalid idempotency key");
        }
        let saved = self.lookup(id)?;
        if !saved.additional.is_empty() {
            return Err("Use a new multi-note proposal to reverse a multi-note edit");
        }
        let hash = content_revision(&idempotency_key);
        let key = &hash[7..];
        let digest = content_revision(&format!("undo/{id}"));
        if let Some(receipt) = self.replay(key, &digest)? {
            return Ok(receipt);
        }
        self.check_capacity()?;
        let plan = self.inverse(&saved)?;
        // Header for terminal review only. No inverse operation is exposed
        // in the public batch language, even when patches are enabled.
        let batch = Batch {
            vault: self.vault.clone(),
            idempotency_key,
            destination: Note {
                path: saved.batch.destination.path,
                revision: plan.preview.before_revision.clone(),
            },
            sources: BTreeMap::new(),
            failure_policy: Policy::AllOrNothing,
            operations: vec![],
        };
        let receipt = Receipt {
            path: Some(batch.destination.path.clone()),
            additional_files: vec![],
            client_reference: saved.receipt.client_reference,
            sync_observation: None,
            transfer: None,
            superseded_by: None,
            proposal_id: format!("{key}.{}", Uuid::new_v4()),
            origin: Some(Origin::Undo {
                proposal_id: id.into(),
            }),
            status: Status::Preview,
            media_review: crate::media::pending(&plan.review),
            expires_at_unix: self.preview_expiry()?,
            queued_at_unix_ms: None,
            preview_version: 1,
            approval_history: vec![],
            approval_preview: None,
            screening: Default::default(),
            approval_since: None,
            resolution: Resolution::default(),
            conflicts: vec![],
            preview: plan.preview,
        };
        let mut record = Record {
            slot: 0,
            additional: vec![],
            local_pending: false,
            policy: self.policy(),
            created_at_unix: now()?,
            backup_only: false,
            digest,
            batch,
            request: None,
            identities: plan.identities,
            image_digests: plan.image_digests,
            receipt,
        };
        if record.receipt.status == Status::Preview {
            record.receipt.approval_preview =
                Some(self.assess(&record, Some((&plan.before, &plan.after))));
        }
        self.save(&record)?;
        Ok(record.receipt)
    }
}
