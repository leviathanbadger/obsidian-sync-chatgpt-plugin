mod operations;
mod sections;
use super::*;
use obsidian_markdown::catalog::Kind;
use serde_json::Value;

const PLAN: &str = "## Tasks\nFirst\n\n- [ ] Early\n- [ ] Soon\n\nLater\n\n- [ ] Middle\n\nSomeday\n\n- [ ] Last\n\t- [ ] Child\n";
fn located(p: &BlockPage, kind: Kind, line: usize) -> &str {
    &p.blocks
        .iter()
        .find(|b| b.kind == kind && b.start_line == line)
        .unwrap()
        .block_ref
}

fn batch(p: &BlockPage, ops: Value) -> Request {
    serde_json::from_value(json!({"vault":"sample","idempotency_key":"blocks",
        "destination":{"path":"List.md","revision":p.revision},"operations":ops}))
    .unwrap()
}
fn insert(p: &BlockPage) -> Request {
    batch(
        p,
        json!([{"id":"add","op":"create_task","text":"New","destination":{"kind":"list","block_ref":located(p,Kind::List,13)}}]),
    )
}
fn prepare(cfg: &Config, text: &str) -> BlockPage {
    fs::write(cfg.root.join("List.md"), text).unwrap();
    blocks(cfg, "List.md")
}

#[test]
fn updates_of_new_paragraphs_and_tasks_explain_the_original_target_requirement() {
    for (create, update, hint) in [
        (
            json!({"op":"insert_block","id":"a","destination":{"kind":"root"},"position":{"kind":"first"},
                "block":{"kind":"paragraph","text":"Example"}}),
            "update_block",
            "insert_block.block.text",
        ),
        (
            json!({"op":"create_task","id":"a","destination":{"kind":"root"},"text":"Example"}),
            "update_task",
            "create_task",
        ),
    ] {
        let (_base, cfg) = fixture();
        let page = prepare(&cfg, "");
        let request = batch(
            &page,
            json!([create, {
                "op":update,"id":"b","target":{"operation_ref":"a"},"text":"Revised example"
            }]),
        );
        let conflicts = cfg.conflicts(request.clone()).unwrap();
        assert_eq!(conflicts.len(), 1);
        let conflict = &conflicts[0];
        assert_eq!(conflict.operation_id.as_deref(), Some("b"));
        assert_eq!(conflict.code, "invalid_operation_ref");
        assert!(conflict.reason.contains(update) && conflict.reason.contains(hint));
        assert!(matches!(cfg.preview(request.clone()), Err(reason) if reason == conflict.reason));

        let mut partial = request;
        partial.failure_policy = obsidian_edits::Policy::BestEffort;
        let preview = cfg.preview(partial).unwrap().preview;
        assert_eq!(preview.outcomes[0].status, "planned");
        assert_eq!(preview.outcomes[1].status, "skipped");
        assert!(preview.inserted.contains("Example"));
        assert!(!preview.inserted.contains("Revised"));
    }
}

#[test]
fn earlier_results_support_section_targets_parent_tasks_and_sibling_placement() {
    let (_base, cfg) = fixture();
    let page = prepare(&cfg, "");
    let request = batch(
        &page,
        json!([
            {"op":"ensure_section","id":"section","title":"Plans","destination":{"kind":"root"}},
            {"op":"update_section","id":"rename","title":"Tasks","target":{"operation_ref":"section"}},
            {"op":"ensure_section","id":"child","title":"Home","destination":{"kind":"section","operation_ref":"rename"}},
            {"op":"create_task","id":"parent","text":"Dinner","destination":{"kind":"section","operation_ref":"child"}},
            {"op":"create_task","id":"first","text":"Bring dessert","destination":{"kind":"task","operation_ref":"parent"}},
            {"op":"create_task","id":"second","text":"Share","destination":{"kind":"task","operation_ref":"parent"},
             "position":{"kind":"after","operation_ref":"first"}}
        ]),
    );
    let preview = cfg.preview(request).unwrap().preview;
    assert_eq!(preview.outcomes.len(), 6);
    assert!(preview.inserted.starts_with("## Tasks\n### Home"));
    assert!(
        preview
            .inserted
            .contains("- [ ] Dinner\n\t- [ ] Bring dessert\n\t- [ ] Share")
    );
}

#[test]
fn rebase_last_list_across_unrelated_paragraphs_and_growing_list() {
    let (base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let current = PLAN.replace("First", "Extra paragraph\n\nFirst") + "- [ ] Another\n";
    fs::write(cfg.root.join("List.md"), &current).unwrap();
    let cfg = Config::load(&base.path().join("policy.json")).unwrap();
    let mut strict = insert(&p);
    strict.conflict_policy = obsidian_edits::request::ConflictPolicy::Strict;
    assert!(cfg.preview(strict).is_err());
    let mut limited = insert(&p);
    limited.conflict_policy = obsidian_edits::request::ConflictPolicy::PreviewOnly;
    limited.idempotency_key = "limited".into();
    let preview = cfg.preview(limited).unwrap();
    assert!(cfg.submit(&preview.proposal_id).is_err());
    let r = cfg.preview(insert(&p)).unwrap();
    assert!(r.resolution.rebased);
    assert_eq!(r.resolution.revisions[0].original_revision, p.revision);
    let loc = &r.resolution.locations[0];
    assert_eq!((loc.original_line, loc.resolved_line), (13, 15));
    assert_eq!(r.preview.inserted, "- [ ] New\n");
    cfg.submit(&r.proposal_id).unwrap();
    cfg.review(&r.proposal_id, |_, _| true).unwrap();
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        current + "- [ ] New\n"
    );
    assert_eq!(
        cfg.preview(insert(&p)).unwrap().status,
        Status::SavedLocally
    );
}

#[test]
fn disappearing_prose_cannot_silently_merge_two_list_destinations() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let merged = PLAN.replace("\n\nSomeday\n\n", "\n");
    fs::write(cfg.root.join("List.md"), merged).unwrap();
    assert!(matches!(cfg.preview(insert(&p)),Err(e) if e.contains("merge")));
    let edit = batch(
        &p,
        json!([{"id":"first","op":"update_task","target":{"block_ref":located(&p,Kind::Task,13)},"position":{"kind":"first"}}]),
    );
    assert!(matches!(cfg.preview(edit),Err(e) if e.contains("merge")));
}

#[test]
fn strict_reapproval_requires_fresh_review() {
    let (_base, mut cfg) = fixture();
    cfg.approval.reapprove_after_rebase = true;
    let p = prepare(&cfg, PLAN);
    let path = cfg.root.join("List.md");
    fs::write(&path, format!("New\n\n{PLAN}")).unwrap();
    let id = cfg.preview(insert(&p)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    fs::write(&path, format!("Later\n\n{PLAN}")).unwrap();
    assert!(cfg.review(&id, |_, _| true).is_err());
}

#[test]
fn wrong_ambiguous_missing_and_moved_targets_fail_closed() {
    for current in [
        PLAN.replace("Last", "Changed"),
        PLAN.replace("## Tasks", "## Elsewhere"),
        PLAN.to_owned() + "\nMore\n\n- [ ] Last\n",
        PLAN.replace("- [ ] Last\n\t- [ ] Child\n", ""),
    ] {
        let (_base, cfg) = fixture();
        let p = prepare(&cfg, PLAN);
        fs::write(cfg.root.join("List.md"), current).unwrap();
        assert!(cfg.preview(insert(&p)).is_err());
    }
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let other = blocks(&cfg, "Source.md");
    for selector in [
        json!({"block_ref":located(&other,Kind::Task,1)}),
        json!({"block_ref":located(&p,Kind::List,13)}),
        json!({"block_ref":located(&p,Kind::Task,13),"content_hash":"wrong"}),
        json!({"operation_ref":"x"}),
    ] {
        assert!(
            cfg.preview(batch(
                &p,
                json!([{"op":"update_task","id":"x","target":selector,"text":"Edit"}])
            ))
            .is_err()
        );
    }
    for file in fs::read_dir(&cfg.state).unwrap().flatten() {
        if file.file_name().to_string_lossy().starts_with("blocks-") {
            assert!(!fs::read_to_string(file.path()).unwrap().contains("Someday"));
            fs::remove_file(file.path()).unwrap();
        }
    }
    fs::write(cfg.root.join("List.md"), format!("New\n{PLAN}")).unwrap();
    assert!(matches!(cfg.preview(insert(&p)),Err(e) if e.contains("snapshot unavailable")));
}

#[test]
fn stale_marker_replay_is_unchanged_and_new_descendants_block_removal() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let target = p
        .blocks
        .iter()
        .find(|b| b.kind == Kind::Task && b.start_line == 13)
        .unwrap();
    let complete = || {
        batch(
            &p,
            json!([{"id":"tick","op":"update_task","target":{"block_ref":target.block_ref},"expected_marker":" ","marker":"x"}]),
        )
    };
    let path = cfg.root.join("List.md");
    fs::write(&path, PLAN.replace("[ ] Last", "[/] Last")).unwrap();
    assert!(cfg.preview(complete()).is_err());
    fs::write(&path, format!("{PLAN}\t- [ ] New child\n")).unwrap();
    let remove = batch(
        &p,
        json!([{"id":"delete","op":"remove_task","target":{"content_hash":target.content_hash}}]),
    );
    assert!(cfg.preview(remove).is_err());
    fs::write(path, PLAN.replace("[ ] Last", "[x] Last")).unwrap();
    assert_eq!(cfg.preview(complete()).unwrap().status, Status::Unchanged);
}

#[test]
fn best_effort_keeps_independent_edits_but_never_relocates_a_patch() {
    let (_base, mut cfg) = fixture();
    cfg.allow_patches = true;
    let p = prepare(&cfg, PLAN);
    let ops = json!([
        {"id":"bad","op":"update_task","text":"Edit","target":{"block_ref":located(&p,Kind::Task,4)}},
        {"id":"depends","op":"create_task","text":"Child","destination":{"kind":"task","operation_ref":"bad"}},
        {"id":"patch","op":"patch","target":{"block_ref":located(&p,Kind::Paragraph,2)},"old_lines":["First"],"new_lines":["Other"]},
        {"id":"ok","op":"create_task","text":"New","destination":{"kind":"list","block_ref":located(&p,Kind::List,13)}}
    ]);
    fs::write(cfg.root.join("List.md"), PLAN.replace("Early", "Changed")).unwrap();
    assert!(cfg.preview(batch(&p, ops.clone())).is_err());
    let mut request = batch(&p, ops);
    request.failure_policy = obsidian_edits::Policy::BestEffort;
    let result = cfg.preview(request).unwrap();
    assert_eq!(
        result
            .preview
            .outcomes
            .iter()
            .map(|o| o.status.as_str())
            .collect::<Vec<_>>(),
        ["skipped", "skipped", "skipped", "planned"]
    );
    assert!(
        result.preview.outcomes[2]
            .reason
            .as_ref()
            .unwrap()
            .contains("Stale patch")
    );
    assert_eq!(result.preview.inserted, "- [ ] New\n");
}

#[test]
fn native_id_hash_and_relative_anchor_select_the_right_group() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, &PLAN.replace("Middle", "Middle ^unique"));
    let r = batch(
        &p,
        json!([
            {"id":"place","op":"move_task","target":{"block_id":"^unique"},"destination":{"kind":"list","block_ref":located(&p,Kind::List,4)},
            "position":{"kind":"after","block_ref":located(&p,Kind::Task,4)}},
            {"id":"remove","op":"remove_task","target":{"content_hash":obsidian_vaults::content_revision("- [ ] Last\n\t- [ ] Child")}}
        ]),
    );
    let id = cfg.preview(r).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    let after = fs::read_to_string(cfg.root.join("List.md")).unwrap();
    assert!(after.contains("Early\n- [ ] Middle ^unique\n- [ ] Soon"));
    assert!(!after.contains("Child"));
}

#[test]
fn native_ids_survive_text_edits_and_duplicate_ids_are_rejected() {
    let (_base, cfg) = fixture();
    for text in ["- [ ] Task ^one\n- [ ] More ^one\n", "- [ ] Task ^one\n"] {
        let p = prepare(&cfg, text);
        let result = cfg.preview(batch(
            &p,
            json!([{"id":"change","op":"update_task","target":{"block_id":"one"},"text":"Edited"}]),
        ));
        if text.contains("More") {
            assert!(result.is_err())
        } else {
            assert_eq!(result.unwrap().preview.inserted, "- [ ] Edited ^one\n")
        }
    }
}

#[test]
fn reject_legacy_semantic_coordinates_and_mixed_anchors() {
    for op in [
        json!({"op":"update_task","id":"edit","line":1,"text":"Oops"}),
        json!({"op":"ensure_section","id":"edit","parent_heading_line":0,"title":"New"}),
        json!({"op":"create_task","id":"edit","destination":{"kind":"list","block_ref":"r","line":4},"text":"Oops"}),
        json!({"op":"create_task","id":"edit","destination":{"kind":"root"},"position":{"kind":"first","block_ref":"r"},"text":"Oops"}),
    ] {
        assert!(serde_json::from_value::<obsidian_edits::request::Edit>(op).is_err())
    }
}
#[test]
fn concurrent_checkbox_change_survives_independent_text_edit() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let r = batch(
        &p,
        json!([{"op":"update_task","id":"change","target":{"block_ref":located(&p,Kind::Task,4)},"text":"Reworded"}]),
    );
    fs::write(
        cfg.root.join("List.md"),
        PLAN.replace("[ ] Early", "[x] Early"),
    )
    .unwrap();
    let preview = cfg.preview(r).unwrap().preview;
    assert_eq!(preview.inserted, "- [x] Reworded\n");
}
