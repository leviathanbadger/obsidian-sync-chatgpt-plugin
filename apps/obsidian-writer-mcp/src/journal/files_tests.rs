use super::*;
use crate::{proposal::ProposalInput, tests::fixture};
use serde_json::{Value, json};
use std::fs;

fn pair() -> (tempfile::TempDir, Config) {
    let (base, mut cfg) = fixture();
    cfg.destinations.insert("Source.md".into());
    (base, cfg)
}

fn batch(cfg: &Config) -> Value {
    json!({"vault":"sample","idempotency_key":"multi",
    "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
    "operations":[
        {"op":"add_tag","id":"a","tag":"first"},
        {"op":"set_property","id":"b","key":"state","value":"done","path":"Source.md","revision":cfg.revision("Source.md").unwrap()},
        {"op":"add_tag","id":"c","tag":"second","path":"Source.md"}
    ]})
}

fn plan(cfg: &Config, input: Value) -> Result<Receipt> {
    cfg.preview_files(ProposalInput(input).split()?)
}

#[test]
fn paths_must_be_pinned_and_ids_unique_even_without_a_default() {
    let (_base, cfg) = pair();
    let mut input = batch(&cfg);
    let default = input
        .as_object_mut()
        .unwrap()
        .remove("destination")
        .unwrap();
    assert!(ProposalInput(input.clone()).split().is_err());
    input["operations"][0]["path"] = default["path"].clone();
    assert!(ProposalInput(input.clone()).split().is_err());
    input["operations"][0]["revision"] = default["revision"].clone();
    let receipt = plan(&cfg, input.clone()).unwrap();
    assert_eq!(
        receipt.proposal_id,
        plan(&cfg, batch(&cfg)).unwrap().proposal_id
    );
    assert_eq!(receipt.additional_files[0].preview.outcomes.len(), 2);
    for (field, value) in [("revision", json!("different")), ("id", json!("a"))] {
        let mut bad = input.clone();
        bad["operations"][2][field] = value;
        assert!(ProposalInput(bad).split().is_err());
    }
    input["operations"][1]["value"] = json!("another");
    assert!(plan(&cfg, input).is_err());
}

#[test]
fn most_restrictive_file_controls_the_whole_decision() {
    let (_base, mut cfg) = pair();
    cfg.approval=serde_json::from_value(json!({"mode":"conditional","conditional":{
        "default":"automatic","rules":[{"name":"second","destinations":["Source.md"],"action":"manual"}]
    }})).unwrap();
    let r = plan(&cfg, batch(&cfg)).unwrap();
    let id = r.proposal_id;
    assert!(!r.approval_preview.as_ref().unwrap().would_auto_approve);
    let pending = cfg.submit(&id).unwrap();
    assert_eq!(pending.status, Status::AwaitingApproval);
    assert_eq!(cfg.queued().unwrap().len(), 1);
    let mut decision = json!({"vault":"sample","action":{"kind":"decide","proposal_id":id,"preview_version":pending.preview_version,"status":"awaiting_approval","decision":"approve"}});
    let decide = |v: &Value| cfg.desktop_review(&serde_json::to_vec(v).unwrap());
    assert!(
        decide(&decision).unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("Review every file")
    );
    assert_eq!(cfg.status(&id).unwrap().status, Status::AwaitingApproval);
    decision["action"]["reviewed_paths"] = json!(["List.md", "Source.md"]);
    assert_eq!(
        decide(&decision).unwrap()["result"]["status"],
        "saved_locally"
    );
    let saved = cfg.lookup(&id).unwrap();
    assert_eq!(saved.receipt.status, Status::SavedLocally);
    assert!(serde_json::from_slice::<Record>(&files::encode(&saved).unwrap()).is_err());
    for file in saved.files() {
        assert_eq!(
            cfg.revision(&file.batch.destination.path).unwrap(),
            file.receipt.preview.after_revision
        );
        assert_eq!(
            content_revision(&fs::read_to_string(file.backup(&cfg).unwrap()).unwrap()),
            file.receipt.preview.before_revision
        );
    }
}

#[test]
fn best_effort_skips_a_bad_selector_but_never_bypasses_grants() {
    let (_base, cfg) = pair();
    let mut input = batch(&cfg);
    input["failure_policy"] = json!("best_effort");
    input["operations"][2] = json!({"op":"update_block","id":"missing","target":{"block_id":"missing"},"path":"Source.md","text":"Revised"});
    let r = plan(&cfg, input.clone()).unwrap();
    assert_eq!(r.additional_files[0].preview.outcomes[1].status, "skipped");
    cfg.submit(&r.proposal_id).unwrap();
    cfg.cancel(&r.proposal_id).unwrap();
    assert_eq!(
        cfg.status(&r.proposal_id).unwrap().status,
        Status::Cancelled
    );
    input["idempotency_key"] = json!("denied");
    input["operations"][1]["key"] = json!("forbidden");
    assert!(plan(&cfg, input).is_err());
    let (_base, cfg) = fixture();
    assert!(plan(&cfg, batch(&cfg)).is_err());
}

#[test]
fn best_effort_can_leave_the_first_destination_untouched() {
    let (_base, cfg) = pair();
    let mut input = batch(&cfg);
    let first = cfg.revision("List.md").unwrap();
    input["operations"][0] =
        json!({"op":"update_block","id":"missing","target":{"block_id":"absent"},"text":"Revised"});
    assert!(plan(&cfg, input.clone()).is_err());
    input["failure_policy"] = json!("best_effort");
    let preview = plan(&cfg, input).unwrap();
    assert_eq!(preview.status, Status::Preview);
    assert_eq!(preview.preview.outcomes[0].status, "skipped");
    let id = preview.proposal_id;
    cfg.submit(&id).unwrap();
    let saved = cfg.review(&id, |_, _| true).unwrap();
    assert_eq!(saved.status, Status::SavedLocally);
    assert_eq!(cfg.revision("List.md").unwrap(), first);
    assert_eq!(
        cfg.revision("Source.md").unwrap(),
        saved.additional_files[0].preview.after_revision
    );
}

#[test]
fn refresh_of_second_note_rebases_or_conflicts_as_one_unit() {
    for strict in [false, true] {
        let (_base, cfg) = pair();
        let mut input = batch(&cfg);
        if strict {
            input["conflict_policy"] = json!("strict");
        }
        let id = plan(&cfg, input).unwrap().proposal_id;
        let pending = cfg.submit(&id).unwrap();
        let primary = cfg.revision("List.md").unwrap();
        cfg.pump(true, true, |phase| {
            assert_eq!(phase, Phase::Pull);
            fs::write(
                cfg.root.join("Source.md"),
                "Introduction\n\n- [x] One\n\t- [ ] Two\n",
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let current = cfg.status(&id).unwrap();
        if strict {
            assert_eq!(current.status, Status::Conflicted);
            assert!(cfg.review(&id, |_, _| true).is_err());
        } else {
            assert_eq!(current.status, Status::AwaitingApproval);
            assert!(current.preview_version > pending.preview_version);
            assert!(current.additional_files[0].resolution.rebased);
        }
        assert_eq!(cfg.revision("List.md").unwrap(), primary);
    }
}

#[test]
fn crash_before_upload_rolls_back_only_identifiable_bytes() {
    for foreign in [false, true] {
        let (_base, cfg) = pair();
        let id = plan(&cfg, batch(&cfg)).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        let mut record = cfg.lookup(&id).unwrap();
        let plans = cfg.preflight_files(&record).unwrap();
        for (file, plan) in record.files().zip(&plans) {
            fs::write(file.backup(&cfg).unwrap(), &plan.before).unwrap();
        }
        record.local_pending = true;
        record.receipt.status = Status::RecoveryRequired;
        record.receipt.transfer = Some(Transfer::Uncertain { since: 123 });
        cfg.save(&record).unwrap();
        fs::write(cfg.root.join("List.md"), &plans[0].after).unwrap();
        if foreign {
            fs::write(cfg.root.join("Source.md"), "External edit").unwrap();
        }
        cfg.recover().unwrap();
        assert_eq!(
            fs::read_to_string(cfg.root.join("List.md")).unwrap(),
            plans[0].before
        );
        if foreign {
            assert_eq!(
                fs::read_to_string(cfg.root.join("Source.md")).unwrap(),
                "External edit"
            );
            assert_eq!(cfg.status(&id).unwrap().status, Status::RecoveryRequired);
        } else {
            assert_eq!(cfg.status(&id).unwrap().status, Status::OriginalIntact);
        }
    }
}
