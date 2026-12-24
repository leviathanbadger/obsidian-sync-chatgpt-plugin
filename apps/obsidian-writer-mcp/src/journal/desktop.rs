//! One local operator request over authenticated exec. Never register this as an MCP tool.
use super::*;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    vault: String,
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    List,
    Inspect {
        proposal_id: String,
    },
    Decide {
        proposal_id: String,
        preview_version: u64,
        status: Status,
        decision: Decision,
        #[serde(default)]
        reviewed_paths: Vec<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Approve,
    Deny,
}

impl Config {
    // Called under writer.lock. Report only the vault-wide publication gate,
    // never another proposal's identity or diff. Review and denial stay available.
    fn publication_blocker(&self) -> Result<Option<String>> {
        match self.check_blocker(None) {
            Ok(()) => Ok(None),
            Err(error) if error.blocker.is_some() => {
                Ok(Some(Conflict::new(None, error.reason).code))
            }
            Err(error) => Err(error.reason),
        }
    }

    pub(crate) fn desktop_review(&self, raw: &[u8]) -> Result<Value> {
        if raw.len() > 65536 {
            return Err("Desktop request too large");
        }
        let request: Request =
            serde_json::from_slice(raw).map_err(|_| "Invalid desktop request")?;
        // The container index can be reassigned to a different vault on rollout.
        if request.vault != self.vault {
            return Err("Wrong author vault");
        }
        let result = match request.action {
            Action::List => {
                let _guard = self.lock()?;
                // A single snapshot avoids missed or double-counted approvals while paging.
                let mut pending = self.queued()?;
                pending.retain(|item| item.status != Status::Approved);
                let blocker = if pending.is_empty() {
                    None
                } else {
                    self.publication_blocker()?
                };
                json!({"pending": pending, "publication_blocker": blocker})
            }
            Action::Inspect { proposal_id } => {
                let _guard = self.lock()?;
                let record = self.lookup(&proposal_id)?;
                let blocker = if record.receipt.status == Status::AwaitingApproval {
                    self.publication_blocker()?
                } else {
                    None
                };
                let warning = record.warning();
                let (batch, receipt) = record.into_review();
                json!({"path":batch.destination.path, "receipt":receipt,
                    "publication_blocker":blocker,
                    "media_warning":warning})
            }
            Action::Decide {
                proposal_id,
                preview_version,
                status,
                decision,
                reviewed_paths,
            } => {
                let result = self.review_checked(&proposal_id, |batch, shown| {
                    if !shown.additional_files.is_empty()
                        && reviewed_paths
                            .iter()
                            .ne(std::iter::once(&batch.destination.path)
                                .chain(shown.additional_files.iter().map(|f| &f.path)))
                    {
                        return Err(
                            "Review every file with an updated approval client before deciding",
                        );
                    }
                    // Never translate stale UI, cancel or transport failure into a denial.
                    if !shown.accepts_version(
                        preview_version,
                        self.approval.reapprove_after_rebase || matches!(decision, Decision::Deny),
                    ) || shown.status != status
                    {
                        return Err("Proposal changed. Inspect the current preview");
                    }
                    match decision {
                        Decision::Deny => Ok(false),
                        Decision::Approve if status == Status::AwaitingApproval => Ok(true),
                        Decision::Approve => Err("Conflicted proposals can only be dismissed"),
                    }
                });
                let receipt = match result {
                    Ok(receipt) => self.wait_for_reader(receipt),
                    Err(reason) => {
                        return Ok(json!({"vault":self.vault, "error":reason,
                        "error_code":Conflict::new(None, reason).code}));
                    }
                };
                json!({"status": receipt.status, "transfer":receipt.transfer})
            }
        };
        Ok(json!({"vault":self.vault, "result":result}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{fixture, request};

    #[test]
    fn previous_publication_blocks_approval_but_allows_inspection_and_denial() {
        let (_dir, cfg) = fixture();
        let mut previous = request(&cfg);
        previous.idempotency_key = "first".into();
        let first = cfg.preview(previous).unwrap().proposal_id;
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        let version = cfg.submit(&id).unwrap().preview_version;
        let call = |action: Value| {
            cfg.desktop_review(
                &serde_json::to_vec(&json!({
                    "vault":cfg.vault,"action":action
                }))
                .unwrap(),
            )
            .unwrap()
        };
        let list = || call(json!({"kind":"list"}))["result"].clone();
        let inspect = || call(json!({"kind":"inspect","proposal_id":id}))["result"].clone();
        let decide = |decision: &str| {
            call(json!({"kind":"decide","decision":decision,
            "proposal_id":id,"preview_version":version,"status":"awaiting_approval"}))
        };
        assert!(inspect()["publication_blocker"].is_null());
        let mut saved = cfg.lookup(&first).unwrap();
        saved.receipt.status = Status::SavedLocally;
        saved.receipt.transfer = Some(Transfer::Published { since: 1 });
        cfg.save(&saved).unwrap();
        assert_eq!(list()["publication_blocker"], "sync_pending");
        assert_eq!(inspect()["publication_blocker"], "sync_pending");
        assert_eq!(decide("approve")["error_code"], "sync_pending");
        assert_eq!(cfg.status(&id).unwrap().status, Status::AwaitingApproval);
        saved.receipt.transfer = Some(Transfer::Verified { at: 2 });
        cfg.save(&saved).unwrap();
        assert!(list()["publication_blocker"].is_null());
        assert!(inspect()["publication_blocker"].is_null());
        saved.receipt.transfer = Some(Transfer::Uncertain { since: 3 });
        cfg.save(&saved).unwrap();
        assert_eq!(inspect()["publication_blocker"], "recovery_required");
        assert_eq!(decide("deny")["result"]["status"], "denied");
    }

    #[test]
    fn desktop_decisions_are_bound_to_the_displayed_vault_and_revision() {
        let (_dir, cfg) = fixture();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        let version = cfg.submit(&id).unwrap().preview_version;
        let call = |action: Value| {
            cfg.desktop_review(
                &serde_json::to_vec(&json!({
                    "vault":cfg.vault,"action":action
                }))
                .unwrap(),
            )
        };
        assert_eq!(
            call(json!({"kind":"list"})).unwrap()["result"]["pending"][0]["proposal_id"],
            id
        );
        assert_eq!(
            call(json!({"kind":"inspect","proposal_id":id})).unwrap()["result"]["receipt"]["preview_version"],
            version
        );
        let mut action = json!({"kind":"decide","proposal_id":id,"preview_version":version,
            "status":"awaiting_approval","decision":"approve"});
        assert!(
            cfg.desktop_review(
                &serde_json::to_vec(&json!({"vault":"other","action":action})).unwrap()
            )
            .is_err()
        );
        assert!(call(json!({"kind":"decide","proposal_id":id})).is_err());
        action["preview_version"] = json!(version + 1);
        for decision in ["approve", "deny"] {
            action["decision"] = json!(decision);
            assert!(call(action.clone()).unwrap()["error"].is_string());
            assert_eq!(cfg.status(&id).unwrap().status, Status::AwaitingApproval);
        }
        action["preview_version"] = json!(version);
        assert_eq!(call(action.clone()).unwrap()["result"]["status"], "denied");
        action["decision"] = json!("approve");
        assert_eq!(call(action).unwrap()["result"]["status"], "denied");
    }

    #[test]
    fn desktop_does_not_approve_conflicts_or_list_automatic_publications() {
        let (_dir, cfg) = fixture();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        let mut record = cfg.lookup(&id).unwrap();
        record.receipt.status = Status::Approved;
        cfg.save(&record).unwrap();
        let call = |action: Value| {
            cfg.desktop_review(
                &serde_json::to_vec(&json!({
                    "vault":cfg.vault,"action":action
                }))
                .unwrap(),
            )
            .unwrap()["result"]
                .clone()
        };
        assert_eq!(call(json!({"kind":"list"}))["pending"], json!([]));
        record.receipt.status = Status::Conflicted;
        cfg.save(&record).unwrap();
        let mut action = json!({"kind":"decide","proposal_id":id,"preview_version":record.receipt.preview_version,
            "status":"conflicted","decision":"approve"});
        assert!(call(action.clone()).is_null());
        assert_eq!(cfg.status(&id).unwrap().status, Status::Conflicted);
        action["decision"] = json!("deny");
        assert_eq!(call(action)["status"], "denied");
    }

    #[test]
    fn desktop_can_accept_equivalent_relocations_unless_strict() {
        for strict in [false, true] {
            let (_dir, mut cfg) = fixture();
            cfg.approval.reapprove_after_rebase = strict;
            let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
            let version = cfg.submit(&id).unwrap().preview_version;
            std::fs::write(cfg.root.join("List.md"), "Intro\n\n## Tasks\n- [ ] Temp\n").unwrap();
            cfg.reassess_pending().unwrap();
            assert!(cfg.status(&id).unwrap().preview_version > version);
            let decide = |decision: &str| {
                cfg.desktop_review(&serde_json::to_vec(&json!({
                "vault":cfg.vault, "action":{"kind":"decide","proposal_id":id,"preview_version":version,"status":"awaiting_approval","decision":decision}
            })).unwrap()).unwrap()
            };
            assert!(decide("deny")["error"].is_string());
            let reply = decide("approve");
            assert_eq!(reply["error"].is_string(), strict, "{reply:?}");
            assert_eq!(
                cfg.status(&id).unwrap().status == Status::AwaitingApproval,
                strict
            );
        }
    }
}
