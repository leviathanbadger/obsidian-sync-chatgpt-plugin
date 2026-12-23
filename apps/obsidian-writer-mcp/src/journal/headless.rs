//! Only the operator container can run the Headless client. All CLI
//! commands and journal transitions are serialized with the same lock.
use super::*;
use std::process::{Command, Stdio};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Transfer {
    /// An interrupted or unconfirmed publication must never be replayed.
    Uncertain {
        since: u64,
    },
    /// Author reported completion. Await an independent pull of these bytes.
    Published {
        since: u64,
    },
    Verified {
        at: u64,
    },
    Reconciled {
        at: u64,
    },
}

impl Transfer {
    pub(super) fn outstanding(self) -> bool {
        matches!(self, Self::Uncertain { .. } | Self::Published { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Phase {
    Pull,
    Publish,
    Verify(u64),
}

pub(super) fn run(phase: Phase, exclude_templates: bool) -> Result<()> {
    execute(phase, exclude_templates, None)
}

fn execute(phase: Phase, exclude_templates: bool, proof: Option<(&str, &str)>) -> Result<()> {
    if std::env::var("OBSIDIAN_WRITER_ROLE").as_deref() != Ok("author") {
        return Err("Use the private author container for Sync and approval");
    }
    // An orphaned CLI must finish before another process uses the replica.
    let mut cmd = Command::new("/usr/bin/flock");
    cmd.args([
        "-n",
        "/private/author.lock",
        "/usr/local/bin/node",
        "/opt/author.mjs",
    ]);
    let message = match phase {
        Phase::Pull => {
            cmd.arg("pull");
            cmd.env(
                "EXCLUDE_TEMPLATES",
                if exclude_templates { "1" } else { "0" },
            );
            "Headless preflight failed. No edit applied"
        }
        Phase::Publish => {
            cmd.arg("publish");
            "Upload uncertain. Inspect the replica before reconciliation"
        }
        Phase::Verify(since) => {
            cmd.arg("verify").arg(since.to_string());
            "Waiting for an independent clean pull"
        }
    };
    let mut child = cmd
        .stdin(if proof.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| message)?;
    if let Some((path, revision)) = proof {
        let input = child.stdin.take().ok_or(message)?;
        if serde_json::to_writer(input, &serde_json::json!({"path":path,"revision":revision}))
            .is_err()
        {
            let _ = child.wait();
            return Err(message);
        }
    }
    if child.wait().is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(message)
    }
}

impl Config {
    // Wait outside the writer lock. This loop only observes published
    // transfers and can never issue another upload.
    pub fn wait_for_reader(&self, receipt: Receipt) -> Receipt {
        if !matches!(receipt.transfer, Some(Transfer::Published { .. })) {
            return receipt;
        }
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_secs(self.verification_wait_seconds.into());
        while std::time::Instant::now() < deadline {
            if let Ok(verified) = self.verify_sync(&receipt.proposal_id, None) {
                return verified;
            }
            std::thread::sleep(
                deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .min(std::time::Duration::from_secs(2)),
            );
        }
        receipt
    }

    pub fn refresh(&self) -> Result<()> {
        if !self.headless {
            return Err("Headless writes disabled");
        }
        let _guard = self.lock()?;
        self.check_pending()?;
        run(Phase::Pull, self.exclude_templates)?;
        self.reassess_pending()
    }

    // The reader's pull-only export is an independent observation. Do not
    // infer remote acceptance from the upload exit code or a local hash.
    pub fn verify_sync(&self, id: &str, accept: Option<&str>) -> Result<Receipt> {
        if !self.headless {
            return Err("Headless writes disabled");
        }
        let _guard = self.lock()?;
        let mut record = self.lookup(id)?;
        if record.receipt.status != Status::SavedLocally {
            return Err("Resolve local recovery first");
        }
        let Some(transfer) = record.receipt.transfer else {
            return Err("No Sync publication");
        };
        let since = match transfer {
            Transfer::Uncertain { since } | Transfer::Published { since } => since,
            _ => return Ok(record.receipt),
        };
        self.versions(&record)?;
        let (local, _) = self.checked_destination(&record)?;
        let expected = accept.unwrap_or(&record.receipt.preview.after_revision);
        if content_revision(&local) != expected {
            return Err(
                "Author and independently pulled revisions do not agree with the selected revision",
            );
        }
        execute(
            Phase::Verify(since),
            self.exclude_templates,
            Some((&record.batch.destination.path, expected)),
        )?;
        record.receipt.transfer = Some(if accept.is_some() {
            Transfer::Reconciled { at: now()? }
        } else {
            Transfer::Verified { at: now()? }
        });
        self.save(&record)?;
        Ok(record.receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{fixture, request};

    #[test]
    fn only_reviewed_batches_attempt_one_preflight_and_one_publication() {
        for failure in [None, Some(Phase::Pull), Some(Phase::Publish)] {
            let (_base, cfg) = fixture();
            let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
            cfg.submit(&id).unwrap();
            let before = cfg.revision("List.md").unwrap();
            let mut calls = Vec::new();
            let result = cfg.review_inner(
                &id,
                |_, _| Ok(true),
                true,
                |phase| {
                    calls.push(phase);
                    if Some(phase) == failure {
                        Err("simulated failure")
                    } else {
                        Ok(())
                    }
                },
            );
            if failure == Some(Phase::Pull) {
                assert!(result.is_err());
                assert_eq!(calls, [Phase::Pull]);
                assert_eq!(cfg.revision("List.md").unwrap(), before);
                continue;
            }
            assert_eq!(calls, [Phase::Pull, Phase::Publish]);
            let saved = result.unwrap();
            assert_eq!(saved.status, Status::SavedLocally);
            assert_eq!(
                matches!(saved.transfer, Some(Transfer::Uncertain { .. })),
                failure.is_some()
            );
            let replay = cfg
                .review_inner(&id, |_, _| panic!(), true, |_| panic!())
                .unwrap();
            assert_eq!(replay.transfer, saved.transfer);
            let undo = cfg.undo(&id, "undo".into()).unwrap();
            assert!(cfg.submit(&undo.proposal_id).is_err());
        }
    }
}
