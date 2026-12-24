use super::*;

fn saved(cfg: &Config, r: Request) -> String {
    let id = cfg.preview(r).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    fs::read_to_string(cfg.root.join("List.md")).unwrap()
}
pub(super) fn selected(p: &BlockPage, k: Kind, line: usize) -> Value {
    let b = p
        .blocks
        .iter()
        .find(|b| b.kind == k && b.start_line == line)
        .unwrap();
    json!({"block_ref":b.block_ref,"content_hash":b.content_hash})
}

#[test]
fn completion_compiles_to_confirmed_removal_and_preserves_siblings() {
    let (_base, cfg) = fixture();
    let p = prepare(
        &cfg,
        "- [ ] Parent\n\t- [/] Child 🏁 delete ^id\n\t  details\n\t- [ ] Next\n- [ ] Later [onCompletion:: delete]\n- [ ] Keep 🏁 keep\n",
    );
    let mut op = json!({"op":"update_task","id":"finish","marker":"X","expected_marker":"/",
        "target":{"block_ref":located(&p,Kind::Task,2)}});
    assert!(matches!(cfg.compile(batch(&p,json!([op]))), Err(e) if e.contains("content_hash")));
    op["target"]["content_hash"] = json!("wrong");
    assert!(matches!(cfg.compile(batch(&p,json!([op]))), Err(e) if e.contains("mismatch")));
    op["target"] = selected(&p, Kind::Task, 2);
    op["expected_marker"] = json!(" ");
    assert!(matches!(cfg.compile(batch(&p,json!([op]))), Err(e) if e.contains("expected_marker")));
    op["expected_marker"] = json!("/");
    let request = batch(
        &p,
        json!([op,
            {"op":"update_task","id":"later","marker":"x","expected_marker":" ","target":selected(&p,Kind::Task,5)},
            {"op":"update_task","id":"keep","marker":"x","expected_marker":" ","target":{"block_ref":located(&p,Kind::Task,6)}}
        ]),
    );
    let (compiled, _, _) = cfg.compile(request.clone()).unwrap();
    assert!(matches!(
        compiled.operations[..],
        [
            obsidian_edits::Operation::RemoveTask {
                line: 2,
                expected_end_line: 3,
                ..
            },
            obsidian_edits::Operation::RemoveTask { line: 5, .. },
            obsidian_edits::Operation::UpdateTask { .. }
        ]
    ));
    assert_eq!(
        saved(&cfg, request),
        "- [ ] Parent\n\t- [ ] Next\n- [x] Keep 🏁 keep\n"
    );
}

#[test]
fn completion_cannot_delete_subtasks_or_bypass_confirmation_in_best_effort() {
    let (_base, cfg) = fixture();
    let p = prepare(
        &cfg,
        "- [ ] Parent 🏁 delete\n\t- [x] Child\n- [ ] Other 🏁 delete\n- [ ] Keep\n",
    );
    let mut req = batch(
        &p,
        json!([
            {"op":"update_task","id":"parent","marker":"x","expected_marker":" ","target":selected(&p,Kind::Task,1)},
            {"op":"update_task","id":"other","marker":"x","expected_marker":" ","target":{"block_ref":located(&p,Kind::Task,3)}},
            {"op":"update_task","id":"keep","marker":"x","expected_marker":" ","target":selected(&p,Kind::Task,4)}
        ]),
    );
    assert!(matches!(cfg.preview(req.clone()),Err(e) if e.contains("subtasks")));
    req.failure_policy = obsidian_edits::Policy::BestEffort;
    let receipt = cfg.preview(req).unwrap();
    let outcomes = &receipt.preview.outcomes;
    assert!(outcomes[0].reason.as_ref().unwrap().contains("subtasks"));
    assert!(
        outcomes[1]
            .reason
            .as_ref()
            .unwrap()
            .contains("content_hash")
    );
    assert_eq!(receipt.preview.inserted, "- [x] Keep\n");
}

#[test]
fn completion_rechecks_subtree_and_cannot_add_delete_to_completed_tasks() {
    let (_base, cfg) = fixture();
    let text = "- [ ] Pending 🏁 delete\n- [X] Done\n";
    let p = prepare(&cfg, text);
    let complete = batch(
        &p,
        json!([{"op":"update_task","id":"finish","marker":"x","expected_marker":" ","target":selected(&p,Kind::Task,1)}]),
    );
    for op in [
        json!({"op":"update_task","id":"set","target":selected(&p,Kind::Task,2),"text":"Done 🏁 delete"}),
        json!({"op":"create_task","id":"add","marker":"x","text":"Bad [onCompletion:: delete]","destination":{"kind":"root"}}),
        json!({"op":"insert_block","id":"list","block":{"kind":"list","tasks":[{"marker":"X","text":"Bad 🏁 delete"}]},"destination":{"kind":"root"}}),
    ] {
        assert!(
            matches!(cfg.preview(batch(&p,json!([op]))),Err(e) if e.contains("already completed"))
        );
    }
    let path = cfg.root.join("List.md");
    fs::write(&path, text.replace("\n- [X]", "\n\t- [ ] New child\n- [X]")).unwrap();
    assert!(matches!(cfg.preview(complete.clone()),Err(e) if e.contains("subtree")));
    fs::write(path, format!("Intro\n\n{text}")).unwrap();
    assert_eq!(saved(&cfg, complete), "Intro\n\n- [X] Done\n");
}

#[test]
fn build_three_priority_groups_in_one_review() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "## Tasks\n### Other\n");
    let section = json!({"kind":"section","block_ref":located(&p,Kind::Section,1)});
    let mut operations = vec![];
    for (name, task) in [
        ("Urgent", "Today"),
        ("Later", "Tomorrow"),
        ("Optional", "Eventually"),
    ] {
        operations.push(json!({"op":"insert_block","id":name,"destination":section,"block":{"kind":"paragraph","text":name}}));
        operations.push(json!({"op":"insert_block","id":task,"destination":section,"position":{"kind":"after","operation_ref":name},
            "block":{"kind":"list","tasks":[{"text":task}]}}));
    }
    operations.push(json!({"op":"create_task","id":"extra","text":"Too","destination":{"kind":"list","operation_ref":"Tomorrow"}}));
    let after = saved(&cfg, batch(&p, json!(operations)));
    assert_eq!(
        after,
        "## Tasks\n\nUrgent\n\n- [ ] Today\n\nLater\n\n- [ ] Tomorrow\n- [ ] Too\n\nOptional\n\n- [ ] Eventually\n\n### Other\n"
    );
    assert_eq!(
        blocks(&cfg, "List.md")
            .blocks
            .iter()
            .filter(|b| b.kind == Kind::List)
            .count(),
        3
    );
}

#[test]
fn paragraph_update_preserves_id_bom_crlf_and_rebases() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "\u{feff}Title\r\n=====\r\n\r\nBefore ^intro\r\n");
    let r = batch(
        &p,
        json!([{"op":"update_block","id":"update","target":{"block_id":"intro"},"text":"First\nSecond"}]),
    );
    fs::write(
        cfg.root.join("List.md"),
        "\u{feff}Title\r\n=====\r\n\r\nNew\r\n\r\nBefore ^intro\r\n",
    )
    .unwrap();
    assert_eq!(
        saved(&cfg, r),
        "\u{feff}Title\r\n=====\r\n\r\nNew\r\n\r\nFirst\r\nSecond ^intro\r\n"
    );
}

#[test]
fn move_list_across_sections_and_keep_the_whole_subtree() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, &format!("{PLAN}\n## Archive\n\nEnd\n"));
    let r = batch(
        &p,
        json!([{"id":"move","op":"move_block","target":selected(&p,Kind::List,13),
        "destination":{"kind":"section","block_ref":located(&p,Kind::Section,16)},
        "position":{"kind":"before","block_ref":located(&p,Kind::Paragraph,18)}}]),
    );
    let after = saved(&cfg, r);
    assert!(
        after.ends_with("## Archive\n\n- [ ] Last\n\t- [ ] Child\n\nEnd\n"),
        "{after:?}"
    );
    assert_eq!(after.matches("Last").count(), 1);
}

#[test]
fn remove_requires_hash_and_refuses_changed_descendants() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let remove = |target: Value| {
        batch(
            &p,
            json!([{"id":"remove","op":"remove_block","target":target}]),
        )
    };
    assert!(
        cfg.preview(remove(json!({"block_ref":located(&p,Kind::List,13)})))
            .is_err()
    );
    let target = selected(&p, Kind::List, 13);
    fs::write(cfg.root.join("List.md"), PLAN.replace("Child", "Modified")).unwrap();
    assert!(cfg.preview(remove(target.clone())).is_err());
    fs::write(cfg.root.join("List.md"), PLAN).unwrap();
    let after = saved(&cfg, remove(target));
    assert!(!after.contains("Last") && !after.contains("Child"));
}

#[test]
fn split_and_merge_preserve_children_and_protect_intervening_prose() {
    for prose in [Some("Later"), None] {
        let (_base, cfg) = fixture();
        let original = "- [ ] One\n\t- [x] Sub\n- [/] Two\n\t- [ ] Another\n- [ ] Three\n";
        let p = prepare(&cfg, original);
        let split = |line| {
            batch(
                &p,
                json!([{"id":"divide","op":"split_list","target":selected(&p,Kind::List,1),
            "before":{"block_ref":located(&p,Kind::Task,line)},"text":prose}]),
            )
        };
        for invalid in [1, 2] {
            assert!(cfg.preview(split(invalid)).is_err());
        }
        let after = saved(&cfg, split(3));
        let p = blocks(&cfg, "List.md");
        let lists: Vec<_> = p
            .blocks
            .iter()
            .filter(|b| b.kind == Kind::List && b.parent_ref.is_none())
            .collect();
        assert_eq!(lists.len(), 2, "{after}");
        let merge = |separator: Value| {
            let mut r = batch(
                &p,
                json!([{"id":"join","op":"merge_lists","target":{"block_ref":lists[0].block_ref},
                "second":{"block_ref":lists[1].block_ref},"separator":separator}]),
            );
            r.idempotency_key = "merge".into();
            r
        };
        let separator = if prose.is_some() {
            assert!(cfg.preview(merge(Value::Null)).is_err());
            assert!(
                cfg.preview(merge(json!({"block_ref":located(&p,Kind::Paragraph,4)})))
                    .is_err()
            );
            selected(&p, Kind::Paragraph, 4)
        } else {
            Value::Null
        };
        assert_eq!(saved(&cfg, merge(separator)), original);
    }
}

#[test]
fn no_silent_merges_structural_injection_or_cross_section_anchors() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    assert!(
        cfg.preview(batch(
            &p,
            json!([{"id":"remove","op":"remove_block","target":selected(&p,Kind::Paragraph,7)}])
        ))
        .is_err()
    );
    for text in [
        "# Heading",
        "- [ ] New",
        "New\n\nOther",
        "<% command %>",
        "---",
        "New ^id",
        "    code",
        "%% hidden %%",
        "[ref]: https://example.org",
        "$math$",
    ] {
        let edit = json!([{"id":"change","op":"update_block","target":selected(&p,Kind::Paragraph,7),"text":text}]);
        assert!(cfg.preview(batch(&p, edit)).is_err(), "{text}");
    }
    let r = batch(
        &p,
        json!([{"id":"bad","op":"insert_block","block":{"kind":"paragraph","text":"Other"},"destination":{"kind":"root"},
        "position":{"kind":"after","block_ref":located(&p,Kind::List,4)}}]),
    );
    assert!(cfg.preview(r).is_err());
}

#[test]
fn conflicting_operations_skip_both_sides_in_best_effort() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let mut r = batch(
        &p,
        json!([
            {"id":"remove","op":"remove_block","target":selected(&p,Kind::List,13)},
            {"id":"change","op":"update_task","target":selected(&p,Kind::Task,14),"text":"New"},
            {"id":"ok","op":"update_block","target":selected(&p,Kind::Paragraph,2),"text":"Updated"}
        ]),
    );
    r.failure_policy = obsidian_edits::Policy::BestEffort;
    assert_eq!(saved(&cfg, r), PLAN.replace("First", "Updated"));
}

#[test]
fn moving_a_paragraph_preserves_spacing_and_inline_ids() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "One\n\nTwo ^move\n\nThree\n");
    let r = batch(
        &p,
        json!([{"id":"move","op":"move_block","target":{"block_id":"move"},
        "destination":{"kind":"root"},"position":{"kind":"after","block_ref":located(&p,Kind::Paragraph,5)}}]),
    );
    assert_eq!(saved(&cfg, r), "One\n\nThree\n\nTwo ^move\n");
}

#[test]
fn removing_a_saved_intro_restores_the_original_frontmatter_spacing() {
    for original in [
        "---\nstatus: draft\n---\nOriginal\n",
        "---\nstatus: draft\n---\n\nOriginal",
        "---\nstatus: draft\n---\n\n\n# Title\n",
        "---\nstatus: draft\n---\n",
        "---\nstatus: draft\n---\n\n",
        "\u{feff}---\r\nstatus: draft\r\n---\r\n## Tasks\r\n",
        "---\nstatus: draft\n---\n  \n- [ ] Task\n",
    ] {
        let (_base, cfg) = fixture();
        let page = prepare(&cfg, original);
        let insert = batch(
            &page,
            json!([{
                "op":"insert_block","id":"intro","block":{"kind":"paragraph","text":"Temporary\nintro"},
                "destination":{"kind":"root"},"position":{"kind":"first"}
            }]),
        );
        let after = saved(&cfg, insert);
        let line = after.lines().position(|s| s == "Temporary").unwrap() + 1;
        let page = blocks(&cfg, "List.md");
        let mut remove = batch(
            &page,
            json!([{
                "op":"remove_block","id":"remove","target":selected(&page, Kind::Paragraph, line)
            }]),
        );
        remove.idempotency_key = "remove-intro".into();
        assert_eq!(saved(&cfg, remove), original, "after insertion: {after:?}");
    }
}

#[test]
fn removing_multiple_intro_paragraphs_preserves_the_body_boundary() {
    let (_base, cfg) = fixture();
    let original = "---\nstatus: draft\n---\nOriginal\n";
    let page = prepare(&cfg, original);
    let intro = |text: &str| {
        json!({
            "op":"insert_block","id":text,"block":{"kind":"paragraph","text":text},
            "destination":{"kind":"root"},"position":{"kind":"first"}
        })
    };
    let after = saved(&cfg, batch(&page, json!([intro("One"), intro("Two")])));
    assert_eq!(after, "---\nstatus: draft\n---\nOne\n\nTwo\n\nOriginal\n");
    let page = blocks(&cfg, "List.md");
    let mut remove = batch(
        &page,
        json!([
            {"op":"remove_block","id":"a","target":selected(&page, Kind::Paragraph, 4)},
            {"op":"remove_block","id":"b","target":selected(&page, Kind::Paragraph, 6)}
        ]),
    );
    remove.idempotency_key = "remove-both".into();
    assert_eq!(saved(&cfg, remove), original);
}

#[test]
fn first_respects_yaml_and_setext_headers() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "---\nkey: value\n---\nTitle\n=====\n\nText\n");
    let r = batch(
        &p,
        json!([
            {"id":"intro","op":"insert_block","block":{"kind":"paragraph","text":"Introduction"},"destination":{"kind":"root"},"position":{"kind":"first"}},
            {"id":"first","op":"insert_block","block":{"kind":"paragraph","text":"First"},"destination":{"kind":"section","block_ref":located(&p,Kind::Section,4)},"position":{"kind":"first"}}
        ]),
    );
    assert_eq!(
        saved(&cfg, r),
        "---\nkey: value\n---\nIntroduction\n\nTitle\n=====\n\nFirst\n\nText\n"
    );
}

#[test]
fn adjacent_insert_uses_the_parent_bullet_and_has_a_typed_result() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, "- [ ] One\n\t- [ ] Child\n");
    let insert = json!({"id":"list","op":"insert_block","destination":{"kind":"root"},"block":{"kind":"list","tasks":[{"text":"Two"}]}});
    let r = |kind| {
        batch(
            &p,
            json!([insert,{"op":"create_task","id":"add","destination":{"kind":kind,"operation_ref":"list"},"text":"Three"}]),
        )
    };
    assert!(cfg.preview(r("task")).is_err());
    assert_eq!(
        saved(&cfg, r("list")),
        "- [ ] One\n\t- [ ] Child\n\n* [ ] Two\n* [ ] Three\n"
    );
}

#[test]
fn protected_content_and_standalone_ids_cannot_be_detached() {
    for body in [
        "\u{60}code\u{60}\n",
        "%%\nHidden\n%%\n",
        "Text\n\n^native\n",
        "One ^first\nTwo ^second\n",
    ] {
        let (_base, cfg) = fixture();
        let p = prepare(&cfg, body);
        if let Some(b) = p.blocks.iter().find(|b| b.kind == Kind::Paragraph) {
            let r = batch(
                &p,
                json!([{"op":"remove_block","id":"remove","target":{"block_ref":b.block_ref,"content_hash":b.content_hash}}]),
            );
            if !body.contains("^first") {
                assert!(cfg.preview(r).is_err(), "{body}");
            }
            if body.contains("^first") {
                let r = batch(
                    &p,
                    json!([{"op":"update_block","id":"update","target":{"block_ref":b.block_ref},"text":"Replacement"}]),
                );
                assert!(cfg.preview(r).is_err());
            }
        }
    }
}

#[test]
fn moving_a_group_next_to_another_list_keeps_both_lists_distinct() {
    let (_base, cfg) = fixture();
    let p = prepare(&cfg, PLAN);
    let r = batch(
        &p,
        json!([{"id":"move","op":"move_block","target":selected(&p,Kind::List,13),
        "destination":{"kind":"section","block_ref":located(&p,Kind::Section,1)},
        "position":{"kind":"before","block_ref":located(&p,Kind::List,4)}}]),
    );
    let after = saved(&cfg, r);
    assert!(
        after.contains("* [ ] Last\n\t- [ ] Child\n\n- [ ] Early"),
        "{after}"
    );
    assert_eq!(
        blocks(&cfg, "List.md")
            .blocks
            .iter()
            .filter(|b| b.kind == Kind::List)
            .count(),
        4
    );
}
