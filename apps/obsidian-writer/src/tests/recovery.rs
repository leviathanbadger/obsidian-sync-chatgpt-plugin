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
    let next = cfg.rebase(&old, "new".into()).unwrap();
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
fn diagnose_reports_both_sides_and_does_not_issue_a_receipt() {
    let (_base, cfg) = fixture();
    let mut r = request(&cfg);
    let mut op = r.operations[1].clone();
    if let obsidian_edits::request::Edit::UpdateTask { id, .. } = &mut op {
        *id = "duplicate".into()
    }
    r.operations.push(op);
    let errors = cfg.conflicts(r);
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
        assert_eq!(cfg.rebase(&id, "next".into()).is_ok(), case == "shifted");
    }
}
