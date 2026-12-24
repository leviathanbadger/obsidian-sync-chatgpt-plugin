use super::operations::selected;
use super::*;

fn removal(p: &BlockPage, line: usize, op: &str) -> Request {
    batch(
        p,
        json!([{"id":"remove","op":op,"target":selected(p,Kind::Section,line)}]),
    )
}

#[test]
fn confirmed_removal_covers_descendants_and_preserves_neighbors() {
    let (_base, cfg) = fixture();
    let original = "## Keep\r\nIntroduction\r\n\r\n## Delete\r\nBody\r\n#### Nested\r\n- [ ] Parent\r\n\t- [x] Child\r\n\r\n## Later\r\nMore";
    let p = prepare(&cfg, original);
    assert!(
        matches!(cfg.preview(removal(&p,4,"remove_empty_section")),Err(e) if e.contains("child headings"))
    );
    let id = cfg
        .preview(removal(&p, 4, "remove_section"))
        .unwrap()
        .proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        "## Keep\r\nIntroduction\r\n\r\n## Later\r\nMore"
    );
    let undo = cfg.undo(&id, "restore".into()).unwrap();
    cfg.submit(&undo.proposal_id).unwrap();
    cfg.review(&undo.proposal_id, |_, _| true).unwrap();
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        original
    );
}

#[test]
fn empty_section_accepts_blank_lines_and_setext_but_never_a_child() {
    for header in ["## Blank", "Blank\n-----"] {
        let (_base, cfg) = fixture();
        let p = prepare(&cfg, &format!("{header}\n \t\n## Next\n"));
        let preview = cfg
            .preview(removal(&p, 1, "remove_empty_section"))
            .unwrap()
            .preview;
        assert_eq!(
            preview.after_revision,
            obsidian_vaults::content_revision("## Next\n")
        );
    }
    for body in ["### Child", "Something", "- [ ] Task"] {
        let (_base, cfg) = fixture();
        let p = prepare(&cfg, &format!("## Parent\n{body}\n"));
        assert!(cfg.preview(removal(&p, 1, "remove_empty_section")).is_err());
    }
}

#[test]
fn deletion_requires_current_hash_and_conflicts_with_child_edits_and_anchors() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "## A\n### B\n- [ ] Example\n");
    for op in ["remove_empty_section", "remove_section"] {
        for target in [
            json!({"block_ref":located(&p,Kind::Section,2)}),
            json!({"block_ref":located(&p,Kind::Section,2),"content_hash":"wrong"}),
            json!({"operation_ref":"a","content_hash":"wrong"}),
        ] {
            assert!(
                cfg.compile(batch(&p, json!([{"id":"del","op":op,"target":target}])))
                    .is_err()
            );
        }
    }
    for other in [
        json!({"id":"edit","op":"update_task","target":{"block_ref":located(&p,Kind::Task,3)},"text":"New"}),
        json!({"id":"edit","op":"create_task","destination":{"kind":"section","block_ref":located(&p,Kind::Section,2)},"text":"New"}),
        json!({"id":"edit","op":"remove_section","target":selected(&p,Kind::Section,2)}),
    ] {
        let r = batch(
            &p,
            json!([{"id":"del","op":"remove_section","target":selected(&p,Kind::Section,1)},other]),
        );
        let issues = cfg.conflicts(r).unwrap();
        assert_eq!(issues.len(), 2);
        assert!(issues.iter().all(|e| e.code == "overlap"));
    }
    let r = removal(&p, 1, "remove_section");
    fs::write(
        cfg.root.join("List.md"),
        "Intro\n## A\n### B\n- [ ] Example\n",
    )
    .unwrap();
    assert!(cfg.preview(r.clone()).unwrap().resolution.rebased);
    fs::write(
        cfg.root.join("List.md"),
        "Intro\n## A\n### B\n- [x] Example\n",
    )
    .unwrap();
    assert!(cfg.compile(r).is_err());
}

#[test]
fn protected_content_blocks_removal_even_in_a_descendant() {
    for protected in [
        "```dataview\nLIST\n```",
        "    indented code",
        "Inline `code`",
        "<% script %>",
        "%% comment %%",
        "<div>HTML</div>",
    ] {
        let (_base, cfg) = fixture();
        let p = prepare(
            &cfg,
            &format!("## Parent\n### Child\n{protected}\n## Keep\n"),
        );
        let r = removal(&p, 1, "remove_section");
        assert!(
            matches!(cfg.preview(r.clone()),Err(e) if e.contains("protected")),
            "{protected}"
        );
        assert_eq!(
            cfg.conflicts(r).unwrap()[0].operation_id.as_deref(),
            Some("remove")
        );
    }
}

#[test]
fn conditional_rules_distinguish_empty_and_full_removals_and_cover_descendants() {
    for (op, body, rule, auto) in [
        (
            "remove_empty_section",
            "",
            json!({"operations":["remove_section"]}),
            true,
        ),
        (
            "remove_section",
            "",
            json!({"operations":["remove_section"]}),
            false,
        ),
        (
            "remove_section",
            "### Nested\n",
            json!({"headingPath":["A","Nested"]}),
            false,
        ),
        (
            "remove_section",
            "### Nested\n- [ ] Task\n",
            json!({"operations":["remove_task"],"headingPath":["A","Nested"]}),
            false,
        ),
        (
            "remove_section",
            "Prose\n",
            json!({"operations":["remove_block"]}),
            false,
        ),
        (
            "remove_section",
            "Prose\n",
            json!({"operations":["remove_task"]}),
            true,
        ),
    ] {
        let (_base, mut cfg) = fixture();
        let mut rule = rule;
        rule["action"] = json!("manual");
        cfg.approval = serde_json::from_value(
            json!({"mode":"conditional","conditional":{"default":"automatic","rules":[rule]}}),
        )
        .unwrap();
        let p = prepare(&cfg, &format!("## A\n{body}"));
        let r = cfg.preview(removal(&p, 1, op)).unwrap();
        assert_eq!(r.approval_preview.unwrap().would_auto_approve, auto);
        assert_eq!(
            cfg.submit(&r.proposal_id).unwrap().status == Status::Approved,
            auto
        );
    }
}
