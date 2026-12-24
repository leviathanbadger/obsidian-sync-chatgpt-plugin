use super::*;
use crate::tests::{fixture, request};
use obsidian_vaults::write_policy::ApprovalMode;
use serde_json::json;
use std::fs;

fn property(cfg: &Config, name: &str) -> String {
    let request = serde_json::from_value(json!({
        "vault":"sample","idempotency_key":name,
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[{"op":"set_property","id":"set","key":name,"value":true}]
    }))
    .unwrap();
    cfg.preview(request).unwrap().proposal_id
}

fn queued(cfg: &Config, name: &str) -> String {
    let id = property(cfg, name);
    cfg.submit(&id).unwrap();
    id
}

#[test]
fn changing_patch_policy_keeps_receipts_and_new_planning_available() {
    let (_base, mut cfg) = fixture();
    let original = request(&cfg);
    let id = cfg.preview(original.clone()).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review_inner(&id, |_, _| Ok(true), true, |_| Ok(()))
        .unwrap();
    let mut saved = cfg.lookup(&id).unwrap();
    saved.receipt.transfer = Some(Transfer::Verified { at: 123 });
    cfg.save(&saved).unwrap();
    let file = cfg.record_path(key(&id).unwrap());
    let bytes = fs::read(&file).unwrap();
    let cancelled = property(&cfg, "other");
    cfg.cancel(&cancelled).unwrap();

    cfg.allow_patches = true;
    assert!(cfg.recover().unwrap().is_empty());
    assert!(cfg.queued().unwrap().is_empty());
    assert_eq!(cfg.status(&cancelled).unwrap().status, Status::Cancelled);
    assert_eq!(cfg.status(&id).unwrap().transfer, saved.receipt.transfer);
    assert_eq!(cfg.preview(original.clone()).unwrap().proposal_id, id);
    assert_eq!(cfg.submit(&id).unwrap().status, Status::SavedLocally);
    assert!(cfg.undo(&id, "inverse".into()).is_err());
    assert_eq!(fs::read(file).unwrap(), bytes);
    let fresh = queued(&cfg, "important");
    assert_eq!(cfg.queued().unwrap()[0].proposal_id, fresh);

    // Removing access to either input must also suppress historical diffs
    // through status and replay, without poisoning unrelated queue scans.
    for source in [true, false] {
        let mut restricted = cfg.clone();
        restricted
            .exclusions
            .insert(if source { "Source.md" } else { "List.md" }.into());
        assert!(restricted.status(&id).is_err());
        assert!(restricted.preview(original.clone()).is_err());
        assert!(restricted.queued().unwrap().is_empty());
    }
    cfg.vault = "other".into();
    assert!(cfg.status(&id).is_err());
    assert!(cfg.queued().is_err());
}

#[test]
fn policy_change_revokes_previews_and_approvals_even_after_rollback() {
    let (_base, mut cfg) = fixture();
    cfg.allow_patches = true;
    let manual = queued(&cfg, "manual");
    let preview = property(&cfg, "draft");
    cfg.approval.mode = ApprovalMode::Automatic;
    let auto = queued(&cfg, "other");
    assert_eq!(cfg.status(&auto).unwrap().status, Status::Approved);
    cfg.allow_patches = false;
    assert!(!cfg.pump(false, true, |_| panic!()).unwrap());
    assert_eq!(cfg.submit(&preview).unwrap().status, Status::Expired);
    assert_eq!(
        cfg.review(&manual, |_, _| panic!()).unwrap().status,
        Status::Expired
    );
    assert!(cfg.rebase(&manual, "rebase".into()).is_err());
    assert!(cfg.recover().unwrap().is_empty());
    cfg.allow_patches = true;
    for id in [manual, preview, auto] {
        let r = cfg.status(&id).unwrap();
        assert_eq!(r.status, Status::Expired);
        assert_eq!(r.conflicts[0].code, "policy_changed");
        assert!(r.approval_since.is_none() && r.approval_preview.is_none());
    }
    assert!(cfg.queued().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        "## Tasks\n- [ ] Temp\n"
    );
}

#[test]
fn changed_policy_never_hides_an_unresolved_save() {
    let (_base, mut cfg) = fixture();
    let id = queued(&cfg, "first");
    cfg.review_inner(&id, |_, _| Ok(true), true, |_| Ok(()))
        .unwrap();
    cfg.allow_patches = true;
    assert_eq!(
        cfg.check_pending(),
        Err("Resolve pending Headless Sync first")
    );
    let mut record = cfg.lookup(&id).unwrap();
    record.receipt.transfer = Some(Transfer::Uncertain { since: 1 });
    cfg.save(&record).unwrap();
    cfg.exclusions.insert("List.md".into());
    assert!(cfg.status(&id).is_err());
    assert_eq!(
        cfg.check_pending(),
        Err("Reconcile uncertain Headless Sync first")
    );
    record.receipt.status = Status::AwaitingApproval;
    record.receipt.transfer = None;
    cfg.save(&record).unwrap();
    // The backup from an interrupted save takes priority over expiry.
    assert_eq!(cfg.recover().unwrap()[0].status, Status::RecoveryRequired);
    assert_eq!(cfg.check_pending(), Err("Reconcile interrupted save first"));
}

#[test]
fn approve_c_then_rebase_a_even_while_the_original_prompt_is_open() {
    let (_base, cfg) = fixture();
    let a = cfg.preview(request(&cfg)).unwrap().proposal_id;
    cfg.submit(&a).unwrap();
    let c = queued(&cfg, "other");
    let list = cfg
        .queue_page(QueueQuery {
            vault: "sample".into(),
            limit: Some(1),
            offset: None,
        })
        .unwrap();
    assert_eq!((list.total, list.next_offset), (2, Some(1)));
    let stale = cfg.review(&a, |_, _| {
        assert_eq!(
            cfg.review(&c, |_, _| true).unwrap().status,
            Status::SavedLocally
        );
        true
    });
    assert_eq!(stale.unwrap().status, Status::SavedLocally);
    let receipt = cfg.status(&a).unwrap();
    assert!(receipt.resolution.rebased);
    assert_eq!(receipt.preview_version, 2);
    assert_eq!(receipt.status, Status::SavedLocally);
    let result = fs::read_to_string(cfg.root.join("List.md")).unwrap();
    assert!(result.contains("other: true") && result.contains("[x] Temp"));
}

#[test]
fn queue_limits_indefinite_retention_and_expiry_survive_restart() {
    let (base, mut cfg) = fixture();
    assert!(!cfg.automatic());
    assert_eq!(cfg.expiration(1), Some(1 + 168 * 3600));
    cfg.approval.max_pending = 1;
    cfg.approval.expiration_hours = 0;
    let a = queued(&cfg, "a");
    assert!(cfg.status(&a).unwrap().expires_at_unix.is_none());
    let b = property(&cfg, "b");
    assert!(cfg.submit(&b).is_err());
    let cfg = Config::load(&base.path().join("policy.json")).unwrap();
    assert_eq!(cfg.queued().unwrap().len(), 1);
    let mut r = cfg.lookup(&a).unwrap();
    r.receipt.expires_at_unix = Some(0);
    cfg.save(&r).unwrap();
    assert!(cfg.queued().unwrap().is_empty());
    assert_eq!(
        cfg.review(&a, |_, _| panic!()).unwrap().status,
        Status::Expired
    );
    assert_eq!(cfg.submit(&b).unwrap().status, Status::AwaitingApproval);
}

#[test]
fn pinned_baselines_survive_discovery_eviction_and_can_be_released() {
    let (_base, cfg) = fixture();
    let a = queued(&cfg, "important");
    let pin = cfg.pinned_snapshots().unwrap().into_iter().next().unwrap();
    let age = SystemTime::now() - std::time::Duration::from_secs(7200);
    let age_pin = || {
        File::options()
            .write(true)
            .open(&pin)
            .unwrap()
            .set_modified(age)
            .unwrap()
    };
    age_pin();
    cfg.prune().unwrap();
    assert!(pin.exists());
    fs::write(cfg.root.join("List.md"), "New introduction\n").unwrap();
    cfg.reassess_pending().unwrap();
    assert!(cfg.status(&a).unwrap().resolution.rebased);
    assert!(cfg.pinned_snapshots().unwrap().contains(&pin));
    cfg.review(&a, |_, _| false).unwrap();
    cfg.prune_history().unwrap();
    assert!(cfg.status(&a).is_ok());
    assert!(!cfg.pinned_snapshots().unwrap().contains(&pin));
    cfg.prune().unwrap();
    assert!(!pin.exists());
}

#[test]
fn automatic_requires_submission_and_ignores_manual_backlog_and_conflicts() {
    let (_base, mut cfg) = fixture();
    let manual = queued(&cfg, "manual");
    cfg.approval.mode = ApprovalMode::Automatic;
    let draft = property(&cfg, "draft");
    assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
    let conflict = queued(&cfg, "locked");
    let ready = queued(&cfg, "ready");
    fs::write(
        cfg.root.join("List.md"),
        "---\nlocked: changed\n---\nBody\n",
    )
    .unwrap();
    cfg.pump(false, false, |_| panic!()).unwrap();
    assert_eq!(
        cfg.status(&manual).unwrap().status,
        Status::AwaitingApproval
    );
    assert_eq!(cfg.status(&draft).unwrap().status, Status::Preview);
    assert_eq!(cfg.status(&conflict).unwrap().status, Status::Conflicted);
    assert_eq!(cfg.status(&ready).unwrap().status, Status::SavedLocally);
    let text = fs::read_to_string(cfg.root.join("List.md")).unwrap();
    assert!(text.contains("locked: changed") && text.contains("ready: true"));
    assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
    cfg.review(&conflict, |_, _| false).unwrap();
    assert_eq!(cfg.status(&conflict).unwrap().status, Status::Denied);
}

#[test]
fn worker_verifies_before_any_more_uploads_and_never_retries_uncertainty() {
    for success in [true, false] {
        let (_base, mut cfg) = fixture();
        cfg.approval.mode = ApprovalMode::Automatic;
        let id = queued(&cfg, "first");
        let _second = queued(&cfg, "second");
        let mut calls = vec![];
        cfg.pump(false, true, |phase| {
            calls.push(phase);
            if !success && phase == Phase::Publish {
                return Err("Simulated loss");
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [Phase::Pull, Phase::Publish]);
        assert!(cfg.pump(true, true, |_| panic!()).is_err());
        assert_eq!(cfg.queued().unwrap().len(), 1);
        assert!(matches!(
            cfg.status(&id).unwrap().status,
            Status::SavedLocally
        ));
    }
}

#[test]
fn history_collection_preserves_live_undo_dependencies_and_unverified_transfers() {
    let (_base, cfg) = fixture();
    let saved = queued(&cfg, "original");
    cfg.review(&saved, |_, _| true).unwrap();
    let undo = cfg.undo(&saved, "undo".into()).unwrap().proposal_id;
    let path = cfg.record_path(key(&saved).unwrap());
    let backup = cfg
        .state
        .join(format!("before-{}.bak", key(&saved).unwrap()));
    let age = || {
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(31 * 86400))
            .unwrap()
    };
    age();
    cfg.prune_history().unwrap();
    assert!(path.exists() && backup.exists());
    cfg.submit(&undo).unwrap();
    cfg.review(&undo, |_, _| false).unwrap();
    let mut r = cfg.lookup(&saved).unwrap();
    r.receipt.transfer = Some(Transfer::Uncertain {
        since: now().unwrap(),
    });
    let guard = cfg.state.join(headless::publication_lock(&saved).unwrap());
    File::create(&guard).unwrap();
    cfg.save(&r).unwrap();
    age();
    cfg.prune_history().unwrap();
    assert!(path.exists() && backup.exists() && guard.exists());
    r.receipt.transfer = Some(Transfer::Verified { at: now().unwrap() });
    cfg.save(&r).unwrap();
    age();
    cfg.prune_history().unwrap();
    assert!(!path.exists() && !backup.exists() && !guard.exists());
}

#[test]
fn manual_startup_demotes_unpublished_automatic_work() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    let a = queued(&cfg, "backlog");
    cfg.approval.mode = ApprovalMode::Manual;
    cfg.demote_automatic().unwrap();
    let r = cfg.status(&a).unwrap();
    assert_eq!(r.last_assessment().unwrap().mode, "manual");
    assert!(!r.accepts_version(1, false));
    assert_eq!(cfg.status(&a).unwrap().status, Status::AwaitingApproval);
    cfg.approval.mode = ApprovalMode::Automatic;
    assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
}

#[test]
fn refresh_preserves_strict_and_preview_only_limits() {
    for policy in [ConflictPolicy::Strict, ConflictPolicy::PreviewOnly] {
        let (_base, cfg) = fixture();
        let mut r = request(&cfg);
        r.conflict_policy = policy;
        let id = cfg.preview(r).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        let previous = fs::read_to_string(cfg.root.join("List.md")).unwrap();
        cfg.pump(true, true, |phase| {
            assert_eq!(phase, Phase::Pull);
            fs::write(cfg.root.join("List.md"), format!("Intro\n\n{previous}")).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(cfg.status(&id).unwrap().status, Status::Conflicted);
        assert!(cfg.review(&id, |_, _| true).is_err());
    }
}

#[test]
fn automatic_rebase_must_not_follow_a_task_into_a_template() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    let mut request = crate::tests::request(&cfg);
    request.operations.remove(0);
    let id = cfg.preview(request).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    let changed = "## Tasks\n<%*\n- [ ] Temp\n%>\n";
    fs::write(cfg.root.join("List.md"), changed).unwrap();
    cfg.pump(false, false, |_| panic!()).unwrap();
    assert_eq!(cfg.status(&id).unwrap().status, Status::Conflicted);
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        changed
    );
}

#[test]
fn cancel_is_terminal_and_never_undoes_a_save() {
    let (_base, mut cfg) = fixture();
    let id = property(&cfg, "draft");
    assert_eq!(cfg.cancel(&id).unwrap().status, Status::Cancelled);
    assert_eq!(cfg.submit(&id).unwrap().status, Status::Cancelled);
    let id = queued(&cfg, "manual");
    for _ in 0..2 {
        assert_eq!(cfg.cancel(&id).unwrap().status, Status::Cancelled);
    }
    assert_eq!(
        cfg.review(&id, |_, _| panic!()).unwrap().status,
        Status::Cancelled
    );
    assert!(cfg.queued().unwrap().is_empty());
    cfg.approval.mode = ApprovalMode::Automatic;
    let id = queued(&cfg, "ready");
    assert!(cfg.cancel(&id).is_err());
    cfg.pump(false, false, |_| panic!()).unwrap();
    assert!(cfg.cancel(&id).is_err());
}

#[test]
fn rules_use_the_fallback_only_for_unmatched_effects_and_manual_wins() {
    let (_base, mut cfg) = fixture();
    cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
    "default":"automatic","rules":[
        {"operations":["set_property"],"destinations":["**/*.md"],"action":"automatic"},
        {"properties":["manual"],"name":"special","action":"manual"}
    ]}}))
    .unwrap();
    assert!(cfg.approval.valid());
    let manual = queued(&cfg, "manual");
    let r = cfg.status(&manual).unwrap();
    assert_eq!(r.status, Status::AwaitingApproval);
    assert_eq!(r.last_assessment().unwrap().reasons.len(), 2);
    let mut req = request(&cfg);
    req.operations.push(
        serde_json::from_value(
            json!({"op":"set_property","key":"manual","id":"prop","value":true}),
        )
        .unwrap(),
    );
    let id = cfg.preview(req).unwrap().proposal_id;
    assert_eq!(cfg.submit(&id).unwrap().status, Status::AwaitingApproval);
    let id = queued(&cfg, "ready");
    assert_eq!(cfg.status(&id).unwrap().status, Status::Approved);
    cfg.approval.conditional.as_mut().unwrap().rules.clear();
    cfg.approval.simulate = true;
    let simulated = queued(&cfg, "other");
    let r = cfg.status(&simulated).unwrap();
    assert!(r.last_assessment().unwrap().would_auto_approve);
    assert_eq!(r.status, Status::AwaitingApproval);
    assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
    cfg.approval.simulate = false;
    cfg.approval.conditional.as_mut().unwrap().default =
        obsidian_vaults::write_policy::Action::Manual;
    cfg.pump(false, false, |_| panic!()).unwrap();
    assert_eq!(cfg.status(&id).unwrap().status, Status::AwaitingApproval);
}

#[test]
fn conditional_checks_every_operation_and_heading() {
    for (heading, expected) in [
        ("Tasks", Status::Approved),
        ("Other", Status::AwaitingApproval),
    ] {
        let (_base, mut cfg) = fixture();
        cfg.approval=serde_json::from_value(json!({"mode":"conditional","conditional":{
            "default":"manual","rules":[{"operations":["copy_task","complete_task"],"headingPath":[heading],"action":"automatic"}]
        }})).unwrap();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        let r = cfg.submit(&id).unwrap();
        assert_eq!(r.status, expected, "{:?}", r.approval_history);
    }
}

#[test]
fn automatic_relocation_can_be_sent_to_a_person() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.approval.reapprove_after_rebase = true;
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    fs::write(
        cfg.root.join("List.md"),
        "New intro\n\n## Tasks\n- [ ] Temp\n",
    )
    .unwrap();
    cfg.pump(false, false, |_| panic!()).unwrap();
    let r = cfg.status(&id).unwrap();
    assert_eq!(r.status, Status::AwaitingApproval);
    assert!(!r.accepts_version(1, false));
    assert!(!r.last_assessment().unwrap().would_auto_approve);
}

#[test]
fn deletion_on_completion_is_classified_as_a_removal() {
    let (_base, mut cfg) = fixture();
    cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
        "default":"automatic","rules":[{"operations":["remove_task"],"action":"manual"}]
    }}))
    .unwrap();
    fs::write(
        cfg.root.join("List.md"),
        "## Tasks\n- [ ] Temp [onCompletion:: delete]\n",
    )
    .unwrap();
    let page = crate::tests::blocks(&cfg, "List.md");
    let target = &page.blocks[2];
    let edit=serde_json::from_value(json!({"vault":"sample","idempotency_key":"remove",
        "destination":{"path":"List.md","revision":page.revision},
        "operations":[{"id":"finish","op":"update_task","target":{"block_ref":target.block_ref,"content_hash":target.content_hash},"expected_marker":" ","marker":"x"}]})).unwrap();
    let id = cfg.preview(edit).unwrap().proposal_id;
    let r = cfg.submit(&id).unwrap();
    assert_eq!(r.status, Status::AwaitingApproval);
    assert!(r.last_assessment().unwrap().reasons[0].contains("remove_task"));
}
