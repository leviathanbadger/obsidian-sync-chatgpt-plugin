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
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Approve,
    Deny,
}

impl Config {
    pub(crate) fn desktop_review(&self, raw: &[u8]) -> Result<Value> {
        if raw.len() > 4096 {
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
                json!({"pending": pending})
            }
            Action::Inspect { proposal_id } => {
                let _guard = self.lock()?;
                let record = self.lookup(&proposal_id)?;
                json!({"path":record.batch.destination.path, "receipt":record.receipt,
                    "media_warning":record.receipt.review_warning()})
            }
            Action::Decide {
                proposal_id,
                preview_version,
                status,
                decision,
            } => {
                let result = self.review_checked(&proposal_id, |_, shown| {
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
                    Err(reason) => return Ok(json!({"vault":self.vault, "error":reason})),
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
