//! Only the operator container can run the Headless client. All CLI
//! Pulls and uploads may change any note. Verification only observes.
use super::*;
use std::process::{Command, Stdio};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Transfer {
    /// The author is actively publishing this proposal. Poll without resubmitting.
    Publishing {
        since: u64,
    },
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
        matches!(
            self,
            Self::Publishing { .. } | Self::Uncertain { .. } | Self::Published { .. }
        )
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

pub(super) fn publication_lock(id: &str) -> Result<String> {
    Ok(format!("publishing-{}.lock", key(id)?))
}

impl Config {
    // Only the publisher owns this proposal-specific lock. A leftover file
    // after process death cannot announce progress. Keep the durable recovery
    // intent independent of the advisory status shown to callers.
    pub(super) fn visible_receipt(&self, mut receipt: Receipt) -> Result<Receipt> {
        let Some(Transfer::Uncertain { since }) = receipt.transfer else {
            return Ok(receipt);
        };
        let id = &receipt.proposal_id;
        if !self.publication_active(id)? {
            return Ok(self.lookup(id)?.output());
        }
        if receipt.status == Status::RecoveryRequired {
            receipt.status = Status::Saving;
        }
        receipt.transfer = Some(Transfer::Publishing { since });
        Ok(receipt)
    }

    pub(super) fn publication_active(&self, id: &str) -> Result<bool> {
        let dir = obsidian_fs::open_root(&self.state).map_err(|_| "Private state unavailable")?;
        let active = match obsidian_fs::open_file(&dir, &publication_lock(id)?) {
            Ok((file, _)) => match file.into_std().try_lock_shared() {
                Err(std::fs::TryLockError::WouldBlock) => true,
                Ok(()) => false,
                Err(_) => return Err("Cannot check publication guard"),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err("Cannot inspect publication guard"),
        };
        Ok(active)
    }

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
        self.verify_with(id, accept, |since, path, revision| {
            execute(
                Phase::Verify(since),
                self.exclude_templates,
                Some((path, revision)),
            )
        })
    }

    fn verify_with(
        &self,
        id: &str,
        accept: Option<&str>,
        mut verify: impl FnMut(u64, &str, &str) -> Result<()>,
    ) -> Result<Receipt> {
        // Only verification can clear an outstanding transfer. Serialize
        // observers separately so the network round trip never stalls planning.
        let _observer = self.lock_file("verification.lock")?;
        let guard = self.lock()?;
        let record = self.lookup(id)?;
        if record.receipt.status != Status::SavedLocally {
            return Err("Resolve local recovery first");
        }
        let Some(transfer) = record.receipt.transfer else {
            return Err("No Sync publication");
        };
        let since = match transfer {
            Transfer::Publishing { .. } => return Err("Publication in progress"),
            Transfer::Uncertain { since } | Transfer::Published { since } => since,
            _ => return Ok(record.output()),
        };
        // Operator reconciliation pins every destination in review order.
        // A single revision must never stand in for an entire group.
        let selected: Vec<&str> = match accept {
            Some(list) => list.split(',').collect(),
            None => record
                .files()
                .map(|file| file.receipt.preview.after_revision.as_str())
                .collect(),
        };
        if selected.len() != 1 + record.additional.len() {
            return Err("Supply one comma-separated revision per destination in review order");
        }
        let check = |file: &Record, revision: &str| -> Result<()> {
            self.versions(file)?;
            let (local, _) = self.checked_destination(file)?;
            if content_revision(&local) != revision {
                return Err(
                    "Author and independently pulled revisions do not agree with the selected revision",
                );
            }
            Ok(())
        };
        for (file, revision) in record.files().zip(&selected) {
            check(file, revision)?;
        }
        drop(guard);
        for (file, revision) in record.files().zip(&selected) {
            if accept.is_some()
                || file.receipt.preview.before_revision != file.receipt.preview.after_revision
            {
                verify(since, &file.batch.destination.path, revision)?;
            }
        }
        let _guard = self.lock()?;
        let mut current = self.lookup(id)?;
        if current.receipt.status != Status::SavedLocally
            || current.receipt.transfer != Some(transfer)
            || current
                .files()
                .map(|f| (&f.batch.destination.path, &f.receipt.preview.after_revision))
                .ne(record
                    .files()
                    .map(|f| (&f.batch.destination.path, &f.receipt.preview.after_revision)))
        {
            return Err("Author changed during verification. Check get_edit_status");
        }
        for (file, revision) in current.files().zip(&selected) {
            check(file, revision)?;
        }
        current.receipt.transfer = Some(if accept.is_some() {
            Transfer::Reconciled { at: now()? }
        } else {
            Transfer::Verified { at: now()? }
        });
        self.save(&current)?;
        Ok(current.output())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{fixture, request};

    fn proposal(cfg: &Config, path: &str, key: &str) -> Request {
        serde_json::from_value(serde_json::json!({
            "vault":"sample","idempotency_key":key,
            "destination":{"path":path, "revision":cfg.revision(path).unwrap()},
            "operations":[{"op":"add_tag","id":"tag","tag":key}]
        }))
        .unwrap()
    }

    fn submit(cfg: &Config, request: Request) -> String {
        let id = cfg.preview(request).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        id
    }

    fn automatic_fixture() -> (tempfile::TempDir, Config) {
        let (base, mut cfg) = fixture();
        cfg.approval.mode = obsidian_vaults::write_policy::ApprovalMode::Automatic;
        cfg.destinations.insert("Source.md".into());
        cfg.destinations.insert("Other.md".into());
        std::fs::write(cfg.root.join("Other.md"), "Other\\n").unwrap();
        (base, cfg)
    }

    #[test]
    fn grouped_approval_requires_all_proofs_and_blocks_overlapping_submissions() {
        let (_base, cfg) = automatic_fixture();
        let input = crate::proposal::ProposalInput(serde_json::json!({
            "vault":"sample","idempotency_key":"group",
            "operations":[
                {"op":"add_tag","id":"a","tag":"first","path":"List.md","revision":cfg.revision("List.md").unwrap()},
                {"op":"add_tag","id":"b","tag":"second","path":"Other.md","revision":cfg.revision("Other.md").unwrap()}
            ]
        }));
        let preview = cfg.preview_files(input.split().unwrap()).unwrap();
        let id = preview.proposal_id;
        assert_eq!(cfg.submit(&id).unwrap().status, Status::Approved);
        let mut calls = vec![];
        cfg.pump(false, true, |phase| {
            calls.push(phase);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [Phase::Pull, Phase::Publish]);
        let later = cfg.preview(proposal(&cfg, "Other.md", "later")).unwrap();
        assert!(cfg.submit(&later.proposal_id).is_err());
        let first = preview.preview.after_revision;
        let second = &preview.additional_files[0].preview.after_revision;
        assert!(
            cfg.verify_with(&id, Some(&first), |_, _, _| panic!())
                .is_err()
        );
        assert!(
            cfg.verify_with(&id, None, |_, path, _| if path == "List.md" {
                Ok(())
            } else {
                Err("missing")
            })
            .is_err()
        );
        assert!(matches!(
            cfg.status(&id).unwrap().transfer,
            Some(Transfer::Published { .. })
        ));
        let mut proofs = vec![];
        let confirmed = cfg
            .verify_with(&id, Some(&format!("{first},{second}")), |_, path, _| {
                proofs.push(path.to_owned());
                Ok(())
            })
            .unwrap();
        assert_eq!(proofs, ["List.md", "Other.md"]);
        assert!(matches!(
            confirmed.transfer,
            Some(Transfer::Reconciled { .. })
        ));
        assert!(cfg.submit(&later.proposal_id).is_ok());
    }

    #[test]
    fn independent_destinations_share_sync_and_verify_even_when_one_proof_is_missing() {
        let (_base, cfg) = automatic_fixture();
        let first = submit(&cfg, request(&cfg));
        let mut other = proposal(&cfg, "Other.md", "other");
        other.sources = request(&cfg).sources;
        let second = submit(&cfg, other);
        let mut calls = vec![];
        cfg.pump(false, true, |phase| {
            calls.push(phase);
            if phase == Phase::Publish {
                for id in [&first, &second] {
                    assert!(matches!(
                        cfg.status(id)?.transfer,
                        Some(Transfer::Publishing { .. })
                    ));
                    let record = cfg.lookup(id)?;
                    let (before, after) = cfg.versions(&record)?;
                    assert_ne!(before, after);
                    assert_eq!(cfg.checked_destination(&record)?.0, after);
                }
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [Phase::Pull, Phase::Publish]);
        let published = cfg.status(&first).unwrap().transfer;
        assert!(matches!(published, Some(Transfer::Published { .. })));
        assert_eq!(cfg.status(&second).unwrap().transfer, published);

        let mut observed = vec![];
        assert!(
            cfg.verify_published(|id| {
                cfg.verify_with(id, None, |_, path, revision| {
                    observed.push(path.to_owned());
                    assert_eq!(cfg.revision(path)?, revision);
                    if id == first {
                        Err("Not yet visible")
                    } else {
                        Ok(())
                    }
                })
                .map(|_| ())
            })
            .is_err()
        );
        assert_eq!(observed.len(), 2);
        assert!(matches!(
            cfg.status(&second).unwrap().transfer,
            Some(Transfer::Verified { .. })
        ));
        assert_eq!(cfg.status(&first).unwrap().transfer, published);
        assert!(cfg.pump(true, true, |_| panic!()).is_err());
        cfg.verify_published(|id| {
            assert_eq!(id, first);
            cfg.verify_with(id, None, |_, _, _| Ok(())).map(|_| ())
        })
        .unwrap();
        assert!(!cfg.pump(false, true, |_| panic!()).unwrap());
    }

    #[test]
    fn source_dependencies_in_either_order_wait_but_unrelated_work_can_join() {
        for source_first in [false, true] {
            let (_base, cfg) = automatic_fixture();
            let mut requests = [request(&cfg), proposal(&cfg, "Source.md", "source")];
            if source_first {
                requests.reverse();
            }
            let [first, deferred] = requests.map(|request| submit(&cfg, request));
            let other = submit(&cfg, proposal(&cfg, "Other.md", "other"));
            cfg.pump(false, true, |_| Ok(())).unwrap();
            for id in [&first, &other] {
                assert!(matches!(
                    cfg.status(id).unwrap().transfer,
                    Some(Transfer::Published { .. })
                ));
            }
            assert!(cfg.status(&deferred).unwrap().transfer.is_none());
            assert!(
                !cfg.state
                    .join(format!("before-{}.bak", key(&deferred).unwrap()))
                    .exists()
            );
        }
    }

    #[test]
    fn explicitly_reviewed_save_can_include_automatic_work_but_no_other_manual_requests() {
        let (_base, mut cfg) = automatic_fixture();
        cfg.approval.mode = obsidian_vaults::write_policy::ApprovalMode::Manual;
        let manual = submit(&cfg, proposal(&cfg, "List.md", "manual"));
        let waiting = submit(&cfg, proposal(&cfg, "Other.md", "waiting"));
        cfg.approval.mode = obsidian_vaults::write_policy::ApprovalMode::Automatic;
        let auto = submit(&cfg, proposal(&cfg, "Source.md", "ready"));
        let mut calls = vec![];
        let result = cfg
            .review_inner(
                &manual,
                |_, _| Ok(true),
                true,
                |phase| {
                    calls.push(phase);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(result.proposal_id, manual);
        assert_eq!(calls, [Phase::Pull, Phase::Publish]);
        assert!(matches!(result.transfer, Some(Transfer::Published { .. })));
        assert_eq!(cfg.status(&auto).unwrap().transfer, result.transfer);
        assert_eq!(
            cfg.status(&waiting).unwrap().status,
            Status::AwaitingApproval
        );
        assert_eq!(
            std::fs::read_to_string(cfg.root.join("Other.md")).unwrap(),
            "Other\\n"
        );
    }

    #[test]
    fn unavailable_second_guard_stops_before_either_local_save() {
        let (_base, cfg) = automatic_fixture();
        let first = submit(&cfg, proposal(&cfg, "List.md", "first"));
        let second = submit(&cfg, proposal(&cfg, "Other.md", "second"));
        let guard = cfg.lock_file(&publication_lock(&second).unwrap()).unwrap();
        let mut calls = vec![];
        assert_eq!(
            cfg.pump(false, true, |phase| {
                calls.push(phase);
                Ok(())
            }),
            Err("Writer busy")
        );
        assert_eq!(calls, [Phase::Pull]);
        drop(guard);
        for id in [&first, &second] {
            let r = cfg.lookup(id).unwrap();
            assert_eq!(r.receipt.status, Status::Approved);
            assert_eq!(
                r.batch.destination.revision,
                cfg.revision(&r.batch.destination.path).unwrap()
            );
            assert!(
                !cfg.state
                    .join(format!("before-{}.bak", key(id).unwrap()))
                    .exists()
            );
        }
    }

    #[test]
    fn failure_staging_a_later_proposal_restores_prior_files_without_upload() {
        let (_base, cfg) = automatic_fixture();
        let first = submit(&cfg, proposal(&cfg, "List.md", "first"));
        let second = submit(&cfg, proposal(&cfg, "Other.md", "second"));
        let original = cfg.revision("List.md").unwrap();
        let other = cfg.lookup(&second).unwrap();
        let backup = other.backup(&cfg).unwrap();
        std::fs::write(&backup, "preserve").unwrap();
        let mut calls = vec![];
        assert_eq!(
            cfg.pump(false, true, |phase| {
                calls.push(phase);
                Ok(())
            }),
            Err("Check existing backup")
        );
        assert_eq!(calls, [Phase::Pull]);
        assert_eq!(cfg.revision("List.md").unwrap(), original);
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "preserve");
        let r = cfg.status(&first).unwrap();
        assert_eq!(r.status, Status::OriginalIntact);
        assert!(r.transfer.is_none());
        cfg.recover().unwrap();
        // The unrelated, unrecognized backup still needs operator attention.
        assert_eq!(
            cfg.status(&second).unwrap().status,
            Status::RecoveryRequired
        );
        assert_eq!(cfg.status(&first).unwrap().status, Status::OriginalIntact);
        assert!(cfg.check_pending().is_err());
    }

    #[test]
    fn failed_or_partially_diverged_upload_never_retries_the_group() {
        for diverged in [false, true] {
            let (_base, cfg) = automatic_fixture();
            let first = submit(&cfg, proposal(&cfg, "List.md", "first"));
            let second = submit(&cfg, proposal(&cfg, "Other.md", "second"));
            cfg.pump(false, true, |phase| {
                if phase == Phase::Publish {
                    if !diverged {
                        return Err("Lost connection");
                    }
                    std::fs::write(cfg.root.join("Other.md"), "Changed during Sync").unwrap();
                }
                Ok(())
            })
            .unwrap();
            assert!(matches!(
                cfg.status(&second).unwrap().transfer,
                Some(Transfer::Uncertain { .. })
            ));
            if diverged {
                assert!(matches!(
                    cfg.status(&first).unwrap().transfer,
                    Some(Transfer::Published { .. })
                ));
            } else {
                assert!(matches!(
                    cfg.status(&first).unwrap().transfer,
                    Some(Transfer::Uncertain { .. })
                ));
            }
            assert_eq!(
                cfg.check_pending(),
                Err("Reconcile uncertain Headless Sync first")
            );
            assert!(cfg.recover().unwrap().is_empty());
            assert!(cfg.pump(true, true, |_| panic!()).is_err());
        }
    }

    #[test]
    fn independent_submission_during_verification_cannot_publish_early() {
        let (_base, mut cfg) = fixture();
        cfg.destinations.insert("Source.md".into());
        let id = cfg
            .preview(proposal(&cfg, "Source.md", "original"))
            .unwrap()
            .proposal_id;
        cfg.submit(&id).unwrap();
        let other = proposal(&cfg, "List.md", "other");
        cfg.review_inner(
            &id,
            |_, _| Ok(true),
            true,
            |phase| {
                // Repeat the concurrent MCP workload during both pull and upload.
                let mut batch = other.clone();
                if phase == Phase::Publish {
                    batch.idempotency_key = "during-upload".into();
                }
                std::thread::scope(|scope| {
                    for _ in 0..4 {
                        scope.spawn(|| assert!(cfg.conflicts(batch.clone()).unwrap().is_empty()));
                    }
                    assert_eq!(cfg.preview(batch.clone()).unwrap().status, Status::Preview);
                });
                Ok(())
            },
        )
        .unwrap();

        let mut blocked = Vec::new();
        let receipt = cfg
            .verify_with(&id, None, |_, _, _| {
                assert!(cfg.conflicts(other.clone())?.is_empty());
                let independent = cfg.preview(other.clone())?.proposal_id;
                assert_eq!(
                    cfg.submit(&independent).unwrap().status,
                    Status::AwaitingApproval
                );
                assert!(
                    cfg.review_inner(&independent, |_, _| Ok(true), true, |_| panic!())
                        .is_err()
                );
                assert!(matches!(
                    cfg.verify_with(&id, None, |_, _, _| panic!()),
                    Err("Writer busy")
                ));
                for batch in [proposal(&cfg, "Source.md", "same"), request(&cfg)] {
                    let next = cfg.preview(batch)?.proposal_id;
                    let error = cfg.submit(&next).err().unwrap().into_rpc();
                    assert_eq!(error.code.0, -32042);
                    let data = error.data.unwrap();
                    assert_eq!(data["code"], "sync_pending");
                    assert_eq!(data["blocking_proposal_id"], id);
                    assert_eq!(data["retryable"], true);
                    assert_eq!(data["retry_after_seconds"], 5);
                    assert_eq!(cfg.status(&next)?.status, Status::Preview);
                    blocked.push(next);
                }
                Ok(())
            })
            .unwrap();
        assert!(matches!(receipt.transfer, Some(Transfer::Verified { .. })));
        for next in blocked {
            assert_eq!(cfg.submit(&next).unwrap().status, Status::AwaitingApproval);
        }
    }

    #[test]
    fn concurrent_previews_during_sync_reserve_each_key_once() {
        let (_base, cfg) = fixture();
        let _author = cfg.lock().unwrap();
        let batch = request(&cfg);
        let winner = std::thread::scope(|scope| {
            let callers: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| cfg.preview(batch.clone()).unwrap().proposal_id))
                .collect();
            let mut ids = callers.into_iter().map(|caller| caller.join().unwrap());
            let first = ids.next().unwrap();
            assert!(ids.all(|id| id == first));
            first
        });
        let mut changed = batch;
        changed.operations.pop();
        assert!(matches!(
            cfg.preview(changed),
            Err("Idempotency key already used for another batch")
        ));
        assert_eq!(cfg.status(&winner).unwrap().status, Status::Preview);
    }

    #[test]
    fn preview_during_pull_relocates_at_submit_or_becomes_cancellable_conflict() {
        for (policy, removed) in [
            (ConflictPolicy::RebaseSafe, false),
            (ConflictPolicy::RebaseSafe, true),
            (ConflictPolicy::Strict, false),
            (ConflictPolicy::PreviewOnly, false),
        ] {
            let (_base, mut cfg) = fixture();
            cfg.approval.mode = obsidian_vaults::write_policy::ApprovalMode::Automatic;
            let mut preview = None;
            let path = cfg.root.join("List.md");
            let after_pull = if removed {
                "Other\n"
            } else {
                "Intro\n\n## Tasks\n- [ ] Temp\n"
            };
            cfg.pump(true, true, |phase| {
                assert_eq!(phase, Phase::Pull);
                let mut batch = request(&cfg);
                batch.conflict_policy = policy;
                preview = Some(cfg.preview(batch)?.proposal_id);
                std::fs::write(&path, after_pull).unwrap();
                Ok(())
            })
            .unwrap();
            let id = preview.unwrap();
            let result = cfg.submit(&id).unwrap();
            assert_eq!(result.preview_version, 2);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), after_pull);
            if !removed && policy == ConflictPolicy::RebaseSafe {
                assert_eq!(result.status, Status::Approved);
                assert!(result.resolution.rebased);
                cfg.pump(false, false, |_| panic!()).unwrap();
                let saved = std::fs::read_to_string(&path).unwrap();
                assert!(saved.starts_with("Intro\n") && saved.contains("[x] Temp"));
            } else {
                assert_eq!(result.status, Status::Conflicted);
                assert!(!result.conflicts.is_empty());
                assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
                assert_eq!(cfg.cancel(&id).unwrap().status, Status::Cancelled);
            }
        }
    }

    #[test]
    fn completed_elsewhere_does_not_submit_a_redundant_edit() {
        let (_base, cfg) = fixture();
        let id = cfg
            .preview(proposal(&cfg, "List.md", "existing"))
            .unwrap()
            .proposal_id;
        let path = cfg.root.join("List.md");
        let pulled = "---\ntags: [existing]\n---\n## Tasks\n- [ ] Temp\n";
        std::fs::write(&path, pulled).unwrap();
        let result = cfg.submit(&id).unwrap();
        assert_eq!(result.status, Status::Unchanged);
        assert!(cfg.queued().unwrap().is_empty());
        assert_eq!(cfg.status(&id).unwrap().status, Status::Unchanged);
        assert_eq!(std::fs::read_to_string(path).unwrap(), pulled);
    }

    #[test]
    fn changed_local_file_invalidates_verification_in_flight() {
        let (_base, cfg) = fixture();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        cfg.review_inner(&id, |_, _| Ok(true), true, |_| Ok(()))
            .unwrap();
        assert!(
            cfg.verify_with(&id, None, |_, path, _| {
                std::fs::write(cfg.root.join(path), "Different").unwrap();
                Ok(())
            })
            .is_err()
        );
        assert!(matches!(
            cfg.status(&id).unwrap().transfer,
            Some(Transfer::Published { .. })
        ));
        assert!(cfg.check_pending().is_err());
    }

    #[test]
    fn uncertain_upload_blocks_even_unrelated_submissions_without_a_retry_hint() {
        let (_base, mut cfg) = fixture();
        cfg.destinations.insert("Source.md".into());
        let id = cfg
            .preview(proposal(&cfg, "Source.md", "original"))
            .unwrap()
            .proposal_id;
        cfg.submit(&id).unwrap();
        cfg.review_inner(
            &id,
            |_, _| Ok(true),
            true,
            |phase| match phase {
                Phase::Publish => Err("simulated failure"),
                _ => Ok(()),
            },
        )
        .unwrap();
        let next = cfg
            .preview(proposal(&cfg, "List.md", "other"))
            .unwrap()
            .proposal_id;
        let error = cfg.submit(&next).err().unwrap().into_rpc();
        assert_eq!(error.code.0, -32043);
        let data = error.data.unwrap();
        assert_eq!(data["blocking_proposal_id"], id);
        assert_eq!(data["code"], "recovery_required");
        assert_eq!(data["retryable"], false);
        assert!(data.get("retry_after_seconds").is_none());
    }

    #[test]
    fn dry_runs_ignore_both_locks_and_never_write_snapshots() {
        let (_base, cfg) = fixture();
        let batch = proposal(&cfg, "List.md", "check");
        let _journal = cfg.lock().unwrap();
        let _planning = cfg.planning_lock().unwrap();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| assert!(cfg.conflicts(batch.clone()).unwrap().is_empty()));
            }
        });
        assert!(!cfg.state.read_dir().unwrap().any(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "json")
        }));
    }

    #[test]
    fn publication_progress_requires_a_live_owner_and_rechecks_completion() {
        let (_base, cfg) = fixture();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        let mut record = cfg.lookup(&id).unwrap();
        let guard = cfg.lock_file(&publication_lock(&id).unwrap()).unwrap();
        let resource_state = || {
            let raw = cfg
                .resource(&format!("obsidian-edit://proposal/{id}"))
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["transfer"]["state"].clone()
        };
        record.receipt.status = Status::RecoveryRequired;
        record.receipt.transfer = Some(Transfer::Uncertain { since: 123 });
        cfg.save(&record).unwrap();
        let progress = cfg.status(&id).unwrap();
        assert_eq!(resource_state(), "publishing");
        assert_eq!(progress.status, Status::Saving);
        assert_eq!(progress.transfer, Some(Transfer::Publishing { since: 123 }));

        // Simulate a crash: file left behind, OS lock released. A different
        // author operation must not hide this interrupted save.
        drop(guard);
        let _busy = cfg.lock().unwrap();
        let interrupted = cfg.status(&id).unwrap();
        assert_eq!(resource_state(), "uncertain");
        assert_eq!(interrupted.status, Status::RecoveryRequired);
        assert_eq!(
            interrupted.transfer,
            Some(Transfer::Uncertain { since: 123 })
        );

        // A slow poll read the initial intent just before a successful upload.
        record.receipt.status = Status::SavedLocally;
        record.receipt.transfer = Some(Transfer::Published { since: 124 });
        cfg.save(&record).unwrap();
        assert_eq!(
            cfg.visible_receipt(interrupted).unwrap().transfer,
            record.receipt.transfer
        );
    }

    #[test]
    fn only_reviewed_batches_attempt_one_preflight_and_one_publication() {
        for failure in [None, Some(Phase::Pull), Some(Phase::Publish)] {
            let (_base, cfg) = fixture();
            let batch = request(&cfg);
            let id = cfg.preview(batch.clone()).unwrap().proposal_id;
            cfg.submit(&id).unwrap();
            let before = cfg.revision("List.md").unwrap();
            let mut calls = Vec::new();
            let result = cfg.review_inner(
                &id,
                |_, _| Ok(true),
                true,
                |phase| {
                    calls.push(phase);
                    if phase == Phase::Publish {
                        let active = cfg.status(&id).unwrap();
                        assert_eq!(active.status, Status::SavedLocally);
                        assert!(matches!(active.transfer, Some(Transfer::Publishing { .. })));
                        assert_eq!(
                            cfg.preview(batch.clone()).unwrap().transfer,
                            active.transfer
                        );
                        assert!(matches!(
                            cfg.lookup(&id).unwrap().receipt.transfer,
                            Some(Transfer::Uncertain { .. })
                        ));
                    }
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
            assert_eq!(cfg.status(&id).unwrap().transfer, saved.transfer);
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
