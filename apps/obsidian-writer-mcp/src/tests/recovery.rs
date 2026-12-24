use super::*;

#[test]
fn rebase_replaces_queued_review_without_carrying_over_approval() {
    let (_base, cfg) = fixture();
    let r = request(&cfg);
    let old = cfg.preview(r.clone()).unwrap().proposal_id;
    cfg.submit(&old).unwrap();
    let path = cfg.root.join("List.md");
    let changed = "Intro\n\n## Tasks\n- [ ] Temp\n";
    fs::write(&path, changed).unwrap();
    let active = cfg.status(&old).unwrap();
    assert_eq!(active.conflicts[0].code, "stale_input");
    assert!(active.conflicts[0].next_step.contains("rebase_edits"));
    let next = cfg.rebase(&old, "new".into()).unwrap();
    assert_eq!(
        cfg.status(&old).unwrap().superseded_by.as_deref(),
        Some(next.proposal_id.as_str())
    );
    assert!(next.resolution.rebased);
    assert_eq!(next.status, Status::Preview);
    assert_eq!(cfg.status(&old).unwrap().status, Status::Superseded);
    assert_eq!(
        cfg.review(&old, |_, _| panic!()).unwrap().status,
        Status::Superseded
    );
    assert_eq!(
        cfg.rebase(&old, "new".into()).unwrap().proposal_id,
        next.proposal_id
    );
    assert!(cfg.rebase(&old, "other".into()).is_err());
    assert_eq!(cfg.preview(r).unwrap().status, Status::Superseded);
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    let mut tunnel = cfg.clone();
    tunnel.tunnel_session = true;
    assert!(tunnel.submit(&next.proposal_id).is_err());
    cfg.submit(&next.proposal_id).unwrap();
    assert_eq!(
        cfg.review(&next.proposal_id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    assert!(
        fs::read_to_string(path)
            .unwrap()
            .starts_with("Intro\n\n## Tasks\n- [x] Temp")
    );
    assert!(cfg.rebase(&next.proposal_id, "again".into()).is_err());
}

#[test]
fn stale_tunnel_guidance_tracks_submission_state_and_available_tools() {
    for status in [Status::Preview, Status::AwaitingApproval, Status::Approved] {
        let (_base, mut cfg) = fixture();
        cfg.tunnel_session = true;
        if status == Status::Approved {
            cfg.approval.mode = obsidian_vaults::write_policy::ApprovalMode::Automatic;
        }
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        if status != Status::Preview {
            assert_eq!(cfg.submit(&id).unwrap().status, status);
        }
        fs::write(
            cfg.root.join("List.md"),
            "## Tasks\n- [ ] Temp\n\nMore context\n",
        )
        .unwrap();
        let receipt = cfg.status(&id).unwrap();
        assert_eq!(receipt.status, status);
        let issue = &receipt.conflicts[0];
        assert_eq!(issue.code, "stale_input");
        let hint = &issue.next_step;
        assert!(!hint.contains("rebase_edits") && !hint.contains("list_blocks"));
        if status == Status::Preview {
            for tool in [
                "cancel_edits",
                "list_edit_blocks",
                "preview_edits",
                "apply_edits",
            ] {
                assert!(hint.contains(tool));
            }
            assert!(hint.contains("fresh idempotency_key"));
            assert_eq!(cfg.cancel(&id).unwrap().status, Status::Cancelled);
            let mut replacement = request(&cfg);
            replacement.idempotency_key = "replacement".into();
            assert_eq!(cfg.preview(replacement).unwrap().status, Status::Preview);
        } else {
            assert!(hint.contains("get_edit_status"));
            assert!(!hint.contains("apply_edits") && !hint.contains("cancel_edits"));
        }
    }
}

#[test]
fn diagnose_reports_both_sides_and_does_not_issue_a_receipt() {
    let (_base, cfg) = fixture();
    let mut r = request(&cfg);
    let mut op = r.operations[1].clone();
    if let obsidian_edits::request::Edit::UpdateTask { id, .. } = &mut op {
        *id = "duplicate".into()
    }
    r.operations.push(op);
    let errors = cfg.conflicts(r).unwrap();
    assert_eq!(errors.len(), 2);
    assert!(
        errors
            .iter()
            .all(|c| c.code == "overlap" && c.operation_id.is_some())
    );
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    fs::write(cfg.root.join("List.md"), "## Tasks\n- [/] Temp\n").unwrap();
    assert!(cfg.rebase(&id, "new".into()).is_err());
    assert_eq!(cfg.status(&id).unwrap().status, Status::Preview);
}

#[test]
fn revision_only_preview_is_rebasable_but_strict_policy_and_replacement_are_respected() {
    for case in ["strict", "replaced", "shifted"] {
        let (_base, cfg) = fixture();
        let path = cfg.root.join("List.md");
        let mut r: Request =
            serde_json::from_value(json!({"vault":"sample","idempotency_key":"fields",
            "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
            "operations":[{"op":"set_property","id":"a","key":"status","value":"done"}]}))
            .unwrap();
        if case == "strict" {
            r.conflict_policy = obsidian_edits::request::ConflictPolicy::Strict;
        }
        let id = cfg.preview(r).unwrap().proposal_id;
        if case == "replaced" {
            fs::rename(&path, cfg.root.join("Moved.md")).unwrap();
        }
        fs::write(&path, "New intro\n## Tasks\n- [ ] Temp\n").unwrap();
        let mut tunnel = cfg.clone();
        tunnel.tunnel_session = true;
        let current = tunnel.status(&id).unwrap();
        let hint = &current.conflicts[0].next_step;
        assert!(!hint.contains("rebase_edits"));
        assert_eq!(hint.contains("apply_edits"), case == "shifted");
        assert_eq!(cfg.rebase(&id, "next".into()).is_ok(), case == "shifted");
    }
}

fn saved(cfg: &Config) -> String {
    let id = cfg.preview(request(cfg)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    assert_eq!(
        cfg.review(&id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    id
}

fn interrupt(cfg: &Config, id: &str, state: &str) {
    let key = id.split_once('.').unwrap().0;
    let path = cfg.state.join(format!("request-{key}.json"));
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["receipt"]["status"] = json!(state);
    fs::write(path, record.to_string()).unwrap();
}

#[test]
fn interrupted_saves_reconcile_only_verified_versions_and_never_write() {
    for case in [
        "before",
        "backup_only",
        "after",
        "partial",
        "corrupt",
        "replaced",
        "missing",
    ] {
        let (_base, cfg) = fixture();
        let note = cfg.root.join("List.md");
        let before = fs::read(&note).unwrap();
        let id = saved(&cfg);
        interrupt(
            &cfg,
            &id,
            if case == "backup_only" {
                "awaiting_approval"
            } else {
                "recovery_required"
            },
        );
        let status = match case {
            "before" | "backup_only" => {
                fs::write(&note, before).unwrap();
                Status::OriginalIntact
            }
            "after" => Status::SavedLocally,
            "partial" => {
                fs::write(&note, "## Tasks\n- [x] Te").unwrap();
                Status::RecoveryRequired
            }
            "corrupt" => {
                fs::write(
                    cfg.state
                        .join(format!("before-{}.bak", id.split_once('.').unwrap().0)),
                    "broken",
                )
                .unwrap();
                Status::RecoveryRequired
            }
            _ => {
                let other = cfg.root.join("Other.md");
                fs::rename(&note, &other).unwrap();
                if case == "replaced" {
                    fs::copy(other, &note).unwrap();
                }
                Status::RecoveryRequired
            }
        };
        let bytes = fs::read(&note).ok();
        let report = cfg.recover().unwrap();
        assert_eq!(report[0].status, status, "{case}");
        assert_eq!(cfg.review(&id, |_, _| panic!()).unwrap().status, status);
        assert_eq!(
            cfg.recover().unwrap().len(),
            usize::from(status == Status::RecoveryRequired)
        );
        assert_eq!(fs::read(&note).ok(), bytes);
    }
}

#[test]
fn undo_is_exact_reviewed_and_idempotent() {
    let (_base, cfg) = fixture();
    let note = cfg.root.join("List.md");
    let original = fs::read(&note).unwrap();
    let id = saved(&cfg);
    let changed = fs::read(&note).unwrap();
    let undo = cfg.undo(&id, "undo".into()).unwrap();
    assert_eq!(undo.status, Status::Preview);
    assert_eq!(
        undo.preview.removed,
        cfg.status(&id).unwrap().preview.inserted
    );
    assert_eq!(fs::read(&note).unwrap(), changed);
    let mut tunnel = cfg.clone();
    tunnel.tunnel_session = true;
    assert!(tunnel.submit(&undo.proposal_id).is_err());
    cfg.submit(&undo.proposal_id).unwrap();
    assert_eq!(
        cfg.review(&undo.proposal_id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    assert_eq!(fs::read(&note).unwrap(), original);
    assert_eq!(
        cfg.undo(&id, "undo".into()).unwrap().status,
        Status::SavedLocally
    );
    assert!(cfg.undo(&id, "other".into()).is_err());
    assert!(cfg.rebase(&undo.proposal_id, "retry".into()).is_err());
}

#[test]
fn undo_rechecks_destination_and_backup_after_preview() {
    for corrupt in [true, false] {
        let (_base, cfg) = fixture();
        let id = saved(&cfg);
        let undo = cfg.undo(&id, "undo".into()).unwrap();
        cfg.submit(&undo.proposal_id).unwrap();
        let note = cfg.root.join("List.md");
        let target = if corrupt {
            cfg.state
                .join(format!("before-{}.bak", id.split_once('.').unwrap().0))
        } else {
            note.clone()
        };
        fs::write(target, "Someone else changed it").unwrap();
        let expected = fs::read(&note).unwrap();
        assert!(cfg.review(&undo.proposal_id, |_, _| true).is_err());
        assert_eq!(fs::read(&note).unwrap(), expected);
    }
}

#[test]
fn offline_divergence_preserves_evidence_and_blocks_existing_and_future_approvals() {
    let (_base, cfg) = fixture();
    let id = saved(&cfg);
    let path = cfg.root.join("List.md");
    let content = fs::read_to_string(&path).unwrap();
    let rev = cfg.revision("List.md").unwrap();
    let observe = |text: &str, copies: Vec<&str>, accept: Option<&str>| {
        cfg.observe(
            &id,
            serde_json::from_value(json!({
                "vault":"sample","path":"List.md","remote":{"state":"present","text":text},
                "conflict_copies":copies,"indexed_revision":rev
            }))
            .unwrap(),
            accept,
        )
    };
    let matched = observe(&content, vec![], None).unwrap();
    assert_eq!(
        matched.sync_observation.unwrap().index_matches_local,
        Some(true)
    );
    let queued = cfg.undo(&id, "revert".into()).unwrap().proposal_id;
    cfg.submit(&queued).unwrap();
    let blocked = observe("Other version", vec!["Conflict text"], None).unwrap();
    assert_eq!(blocked.status, Status::SavedLocally);
    let public = serde_json::to_string(&blocked).unwrap();
    assert!(!public.contains("Other version") && !public.contains("Conflict text"));
    assert!(public.contains("diverged"));
    assert!(cfg.review(&queued, |_, _| true).is_err());
    assert_eq!(
        cfg.review(&queued, |_, _| false).unwrap().status,
        Status::Denied
    );
    let fresh = cfg.undo(&id, "later".into()).unwrap().proposal_id;
    assert!(cfg.submit(&fresh).is_err());
    assert!(observe("Other version", vec![], Some(&rev)).is_err());
    assert!(observe(&content, vec!["extra"], Some(&rev)).is_err());
    assert!(observe(&content, vec![], Some("wrong")).is_err());
    observe(&content, vec![], None).unwrap();
    assert!(cfg.submit(&fresh).is_err());
    let evidence = fs::read_to_string(
        cfg.state
            .join(format!("divergence-{}.json", id.split_once('.').unwrap().0)),
    )
    .unwrap();
    assert!(evidence.contains("Other version") && evidence.contains("Conflict text"));
    let resolved = observe(&content, vec![], Some(&rev)).unwrap();
    assert!(
        serde_json::to_string(&resolved)
            .unwrap()
            .contains("reconciled")
    );
    assert_eq!(cfg.submit(&fresh).unwrap().status, Status::AwaitingApproval);
    assert_eq!(fs::read_to_string(path).unwrap(), content);
}

#[test]
fn deletion_conflict_copy_and_wrong_note_do_not_confirm_a_save() {
    let (_base, cfg) = fixture();
    let id = saved(&cfg);
    let content = fs::read_to_string(cfg.root.join("List.md")).unwrap();
    let evidence = |path: &str, remote: serde_json::Value, copies: Vec<&str>| {
        serde_json::from_value(json!({
            "vault":"sample","path":path,"remote":remote,"conflict_copies":copies
        }))
        .unwrap()
    };
    let missing = json!({"state":"deleted"});
    assert!(
        cfg.observe(&id, evidence("Other.md", missing.clone(), vec![]), None)
            .is_err()
    );
    assert!(cfg.status(&id).unwrap().sync_observation.is_none());
    let copies = cfg
        .observe(
            &id,
            evidence(
                "List.md",
                json!({"state":"present","text":content}),
                vec!["other"],
            ),
            None,
        )
        .unwrap();
    assert_eq!(copies.sync_observation.unwrap().conflict_copy_count, 1);
    let result = cfg
        .observe(&id, evidence("List.md", missing, vec![]), None)
        .unwrap();
    assert!(result.sync_observation.unwrap().remote_revision.is_none());
    let next = cfg.undo(&id, "unavailable".into()).unwrap();
    assert!(cfg.submit(&next.proposal_id).is_err());
}
#[test]
fn a_backup_without_save_intent_cannot_confirm_a_mutation_on_retry() {
    let (_base, cfg) = fixture();
    let id = saved(&cfg);
    interrupt(&cfg, &id, "awaiting_approval");
    for _ in 0..2 {
        assert_eq!(cfg.recover().unwrap()[0].status, Status::RecoveryRequired);
    }
    fs::write(cfg.root.join("List.md"), "## Tasks\n- [ ] Temp\n").unwrap();
    assert_eq!(cfg.recover().unwrap()[0].status, Status::OriginalIntact);
}

#[test]
fn interrupted_supersession_needs_an_idempotent_retry() {
    let (_base, cfg) = fixture();
    let old = cfg.preview(request(&cfg)).unwrap().proposal_id;
    let parent = cfg
        .state
        .join(format!("request-{}.json", old.split_once('.').unwrap().0));
    let original = fs::read(&parent).unwrap();
    let next = cfg.rebase(&old, "new".into()).unwrap().proposal_id;
    // Simulate a crash between persisting the replacement and retiring its parent.
    fs::write(parent, original).unwrap();
    assert!(cfg.submit(&next).is_err());
    assert_eq!(cfg.rebase(&old, "new".into()).unwrap().proposal_id, next);
    assert_eq!(cfg.submit(&next).unwrap().status, Status::AwaitingApproval);
}

#[test]
fn undo_uses_all_inverse_effects_and_saved_heading_locations() {
    for (heading, manual_undo, expected) in [
        ("Tasks", false, Status::Approved),
        ("Elsewhere", false, Status::AwaitingApproval),
        ("Tasks", true, Status::AwaitingApproval),
    ] {
        let (_base, mut cfg) = fixture();
        let id = saved(&cfg); // A copied subtree and a completion.
        cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
            "default":"manual","rules":[
                {"action":"automatic","operations":["remove_task"],"headingPath":[heading]},
                {"action":"automatic","operations":["update_task"],"headingPath":["Tasks"]},
                {"action":if manual_undo {"manual"} else {"automatic"},"operations":["undo"]}
            ]
        }}))
        .unwrap();
        let undo = cfg.undo(&id, "undo".into()).unwrap();
        let forecast = undo.approval_preview.unwrap();
        assert_eq!(
            forecast.would_auto_approve,
            expected == Status::Approved,
            "{forecast:?}"
        );
        let result = cfg.submit(&undo.proposal_id).unwrap();
        assert_eq!(result.status, expected);
        assert_eq!(result.last_assessment(), Some(&forecast));
    }
}

#[test]
fn undo_cannot_bypass_restricted_deletions_or_unclassified_section_removal() {
    for (op, manual) in [
        (
            json!({"op":"insert_block","destination":{"kind":"root"},"block":{"kind":"paragraph","text":"Draft"}}),
            true,
        ),
        (json!({"op":"add_tag","tag":"Sample"}), true),
        (json!({"op":"set_property","key":"new","value":true}), true),
        (
            json!({"op":"set_property","key":"state","value":"changed"}),
            false,
        ),
        (
            json!({"op":"ensure_section","title":"New","destination":{"kind":"root"}}),
            true,
        ),
    ] {
        let (_base, mut cfg) = fixture();
        cfg.allowed_properties.insert("new".into());
        fs::write(
            cfg.root.join("List.md"),
            "---\nstate: initial\n---\n\n## Tasks\n- [ ] Temp\n",
        )
        .unwrap();
        let mut operation = op;
        operation["id"] = json!("edit");
        let batch = serde_json::from_value(json!({
            "vault":"sample","idempotency_key":"save",
            "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
            "operations":[operation]
        }))
        .unwrap();
        let id = cfg.preview(batch).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        assert_eq!(
            cfg.review(&id, |_, _| true).unwrap().status,
            Status::SavedLocally
        );
        cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
            "default":"automatic","rules":[
                {"action":"automatic","operations":["undo"]},
                {"action":"manual","operations":["remove_block"]},
                {"action":"manual","operations":["remove_property","remove_tag"],"properties":["new","state","tags"]}
            ]
        }})).unwrap();
        let undo = cfg.undo(&id, "undo".into()).unwrap();
        let result = cfg.submit(&undo.proposal_id).unwrap();
        assert_eq!(
            result.status,
            if manual {
                Status::AwaitingApproval
            } else {
                Status::Approved
            },
            "{operation:?} {:?}",
            result.last_assessment()
        );
    }
}
