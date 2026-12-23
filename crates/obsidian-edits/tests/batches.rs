use obsidian_edits::{Batch, Policy, Preview, Result};
use obsidian_vaults::content_revision;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn batch(text: &str, ops: Value) -> Batch {
    serde_json::from_value(json!({"vault":"fixture","idempotency_key":"one","destination":{"path":"List.md","revision":content_revision(text)},"operations":ops})).unwrap()
}
fn plan(text: &str, ops: Value) -> Result<(Preview, String)> {
    batch(text, ops).plan(text, &BTreeMap::new(), &[2, 3, 4, 5, 6])
}

#[test]
fn pinned_marker_batches_and_undo_cannot_bypass_delete_confirmation() {
    let text = "- [ ] A 🏁 delete\n- [ ] B\n";
    let ops = json!([
        {"id":"a","op":"update_task","line":1,"expected_marker":" ","marker":"x"},
        {"id":"b","op":"update_task","line":2,"expected_marker":" ","marker":"x"}
    ]);
    assert!(matches!(plan(text,ops), Err(e) if e.contains("content_hash")));
    let restore = |before: &str, after: &str| {
        obsidian_edits::validate_restore(before, after, |_| Ok(()), |_| Ok(()))
    };
    let legacy = "- [x] A 🏁 delete\n";
    assert!(restore(text, legacy).is_err());
    assert!(restore(legacy, &format!("Intro\n\n{legacy}")).is_ok());
    assert!(restore(legacy, &legacy.repeat(2)).is_err());
}

#[test]
fn completion_of_a_parent_and_child_keeps_other_lines_out_of_review() {
    let text = "## Plan\r\n- [ ] Café\r\n\t- [⭐] Tea\r\n- [ ] Other\r\n";
    let (preview, after) = plan(
        text,
        json!([
            {"op":"update_task","line":2,"id":"p","expected_marker":" ","marker":"x"},
            {"op":"update_task","line":3,"id":"c","expected_marker":"⭐","marker":"x"}
        ]),
    )
    .unwrap();
    assert_eq!(preview.removed, "- [ ] Café\r\n\t- [⭐] Tea\r\n");
    assert_eq!(preview.inserted, "- [x] Café\r\n\t- [x] Tea\r\n");
    assert_eq!(
        after,
        "## Plan\r\n- [x] Café\r\n\t- [x] Tea\r\n- [ ] Other\r\n"
    );
}

#[test]
fn stable_lines_repeated_priorities_and_refs() {
    let text = "## Chores\r\n- [ ] Paint\r\n\t- [x] Prime\r\n- [ ] Clean";
    let (preview,result)=plan(text,json!([
        {"op":"create_task","id":"a","heading_line":1,"text":"A","position":{"kind":"first"}},
        {"op":"create_task","id":"b","heading_line":1,"text":"B","position":{"kind":"first"}},
        {"op":"create_task","id":"c","heading_line":1,"text":"C","position":{"kind":"after","task_line":2}},
        {"op":"create_task","id":"d","heading_line":1,"text":"D","position":{"kind":"after","task_line":2}},
        {"op":"create_task","id":"e","parent_ref":"c","text":"E"},
        {"op":"update_task","id":"done","line":4,"marker":"x","expected_marker":" "}
    ])).unwrap();
    assert_eq!(
        result,
        "## Chores\r\n- [ ] A\r\n- [ ] B\r\n- [ ] Paint\r\n\t- [x] Prime\r\n- [ ] C\r\n\t- [ ] E\r\n- [ ] D\r\n- [x] Clean"
    );
    assert_eq!(preview.outcomes[3].line, Some(8));
    let mut replay = text.to_owned();
    replay.replace_range(
        preview.offset..preview.offset + preview.removed.len(),
        &preview.inserted,
    );
    assert_eq!(result, replay);
}

#[test]
fn move_with_continuations_and_remove() {
    let text = "- [ ] Last\n- [/] Parent\n  details\n\t- [x] Child\n- [ ] Remove\n\t- [ ] Also";
    let (_,result)=plan(text,json!([
        {"id":"prioritize","op":"update_task","line":2,"text":"New","position":{"kind":"before","task_line":1}},
        {"id":"remove","op":"remove_task","line":5,"expected_end_line":6}
    ])).unwrap();
    assert_eq!(result, "- [/] New\n  details\n\t- [x] Child\n- [ ] Last");
    let (_,result)=plan(&result,json!([{"id":"move","op":"move_task","line":4,"parent_line":1,"position":{"kind":"first"}}])).unwrap();
    assert_eq!(result, "- [/] New\n  details\n\t- [ ] Last\n\t- [x] Child");
}

#[test]
fn inferred_sections_and_read_only_sources() {
    let text = "# Tasks\n### Old\n## Other\n";
    let source = "* [/] A 📅 2031-05-01\n\t* [x] B\n* [ ] Unselected";
    let ops = json!([
        {"id":"new","op":"ensure_section","parent_heading_line":1,"title":"New"},
        {"id":"tree","op":"copy_task","section_ref":"new","source":"in","line":1}
    ]);
    assert!(plan(text, ops.clone()).unwrap_err().contains("Mixed"));
    let text = "# Tasks\n### Old\n# Other\n";
    let mut b = batch(text, ops);
    b.sources.insert(
        "in".into(),
        obsidian_edits::Note {
            path: "Source.md".into(),
            revision: content_revision(source),
        },
    );
    assert!(
        b.plan(
            text,
            &BTreeMap::from([("in".into(), "stale".into())]),
            &[2, 3]
        )
        .is_err()
    );
    let (p, result) = b
        .plan(
            text,
            &BTreeMap::from([("in".into(), source.into())]),
            &[2, 3],
        )
        .unwrap();
    assert_eq!(p.outcomes[0].heading_level, Some(3));
    assert_eq!(
        result,
        "# Tasks\n### Old\n### New\n* [/] A 📅 2031-05-01\n\t* [x] B\n# Other\n"
    );
}

#[test]
fn failure_policy_and_empty_sections() {
    let text = "- [ ] Good\n";
    let mut b = batch(
        text,
        json!([
            {"op":"ensure_section","id":"section","parent_heading_line":0,"title":"New"},
            {"op":"create_task","id":"bad","section_ref":"section","text":"<% unsafe %>"},
            {"op":"create_task","id":"dependent","parent_ref":"bad","text":"Child"},
            {"op":"update_task","id":"one","line":1,"text":"Changed"}
        ]),
    );
    assert!(b.plan(text, &BTreeMap::new(), &[2]).is_err());
    b.failure_policy = Policy::BestEffort;
    let (p, result) = b.plan(text, &BTreeMap::new(), &[2]).unwrap();
    assert_eq!(result, "- [ ] Changed\n");
    assert!(p.outcomes[..3].iter().all(|o| o.status == "skipped"));
    assert!(b.plan("stale", &BTreeMap::new(), &[2]).is_err());
}

#[test]
fn invalid_selectors_unsafe_text_and_overlaps_are_rejected() {
    let text = "## Tasks\n- [ ] A\n\t- [ ] Child\n\nProse\n\n- [ ] B\n";
    for op in [
        json!({"op":"create_task","heading_line":1,"text":"Ambiguous list"}),
        json!({"op":"move_task","line":2,"parent_line":3}),
        json!({"op":"update_task","line":2,"position":{"kind":"before","task_line":2}}),
        json!({"op":"update_task","line":2,"marker":"x"}),
        json!({"op":"update_task","line":2,"marker":"x","expected_marker":"/"}),
        json!({"op":"update_task","line":2,"text":"line\n# Heading"}),
        json!({"op":"update_task","line":2,"text":"![[embed]]"}),
        json!({"op":"remove_task","line":2,"expected_end_line":2}),
        json!({"op":"create_task","parent_line":9,"text":"Bad"}),
        json!({"op":"update_task","line":2,"position":{"kind":"after","task_line":3}}),
    ] {
        let mut op = op;
        op["id"] = json!("item");
        assert!(plan(text, json!([op])).is_err(), "{op}");
    }
    assert!(
        plan(
            text,
            json!([
                {"op":"remove_task","line":2,"expected_end_line":3,"id":"remove"},
                {"op":"update_task","line":3,"text":"Changed","id":"child"}
            ])
        )
        .is_err()
    );
}

#[test]
fn new_headings_keep_original_hierarchy() {
    let ops = json!([
        {"op":"ensure_section","id":"root","parent_heading_line":0,"title":"Tasks"},
        {"op":"ensure_section","id":"sub","section_ref":"root","title":"Home"},
        {"op":"create_task","id":"item","section_ref":"sub","text":"Repair"}
    ]);
    let (_, result) = plan("---\ntags: [a]\n---\n", ops).unwrap();
    assert_eq!(
        result,
        "---\ntags: [a]\n---\n## Tasks\n### Home\n- [ ] Repair\n"
    );
    for text in ["###### Tasks\n", "## Tasks\n### Old\n"] {
        assert!(plan(text,json!([{"op":"ensure_section","id":"x","parent_heading_line":1,"title":"New","level":4}])).is_err());
    }
}

#[test]
fn cannot_swallow_unrelated_text_or_insert_into_code() {
    assert!(
        plan(
            "## Tasks\n```\n",
            json!([{"op":"create_task","id":"x","heading_line":1,"text":"X"}])
        )
        .is_err()
    );
    let text = "## Tasks\n### Section\n- [ ] B\n";
    let (_, after) = plan(
        text,
        json!([{"op":"create_task","id":"x","heading_line":1,"text":"X"}]),
    )
    .unwrap();
    assert_eq!(after, "## Tasks\n- [ ] X\n### Section\n- [ ] B\n");
}

#[test]
fn protected_regions_cover_semantic_edits_and_grouped_markers() {
    for (open, close) in [
        ("<%*", "%>"),
        ("{{", "}}"),
        ("%%", "%%"),
        ("~~~dataviewjs", "~~~"),
        ("<!--", "-->"),
        ("<%", ""),
    ] {
        let text = format!("{open}\n## Tasks\n- [ ] One\n- [ ] Two\n{close}\n");
        for ops in [
            json!([{"id":"a","op":"update_task","line":3,"expected_marker":" ","marker":"x"}]),
            json!([{"id":"a","op":"update_task","line":3,"expected_marker":" ","marker":"x"},
                   {"id":"b","op":"update_task","line":4,"expected_marker":" ","marker":"x"}]),
            json!([{"id":"a","op":"remove_task","line":3,"expected_end_line":3}]),
            json!([{"id":"a","op":"update_section","heading_line":2,"title":"Renamed"}]),
            json!([{"id":"a","op":"create_task","heading_line":2,"text":"Injected","position":{"kind":"first"}}]),
            json!([{"id":"a","op":"ensure_section","parent_heading_line":2,"title":"Injected","position":{"kind":"first"}}]),
        ] {
            assert!(plan(&text, ops.clone()).is_err(), "{open} {ops}");
        }
    }
}

#[test]
fn best_effort_can_shift_protected_rows_but_never_change_them() {
    let text = "- [ ] Plain\n\n<%*\n- [ ] Hidden\n%>\n";
    let mut b = batch(
        text,
        json!([
            {"id":"one","op":"update_task","line":1,"expected_marker":" ","marker":"x"},
            {"id":"two","op":"update_task","line":4,"expected_marker":" ","marker":"x"}
        ]),
    );
    b.failure_policy = Policy::BestEffort;
    let (preview, after) = b.plan(text, &BTreeMap::new(), &[2, 3]).unwrap();
    assert_eq!(after, text.replacen("[ ]", "[x]", 1));
    assert_eq!(preview.outcomes[1].status, "skipped");
    assert!(
        obsidian_edits::validate_restore(
            text,
            &text.replace("Hidden", "Edited"),
            |_| Ok(()),
            |_| Ok(())
        )
        .is_err()
    );
    assert!(
        obsidian_edits::validate_restore(text, &format!("Intro\n{text}"), |_| Ok(()), |_| Ok(()))
            .is_ok()
    );
}

#[test]
fn cannot_copy_a_plain_looking_task_out_of_a_template() {
    let text = "## Plan\n";
    let source = "{{\n- [ ] Inside\n}}\n";
    let mut b = batch(
        text,
        json!([{"id":"copy","op":"copy_task","source":"s","line":2,"heading_line":1}]),
    );
    b.sources.insert(
        "s".into(),
        obsidian_edits::Note {
            path: "Source.md".into(),
            revision: content_revision(source),
        },
    );
    assert!(
        b.plan(
            text,
            &BTreeMap::from([("s".into(), source.into())]),
            &[2, 3]
        )
        .is_err()
    );
}

#[test]
fn edits_inside_dataview_or_templates_are_blocked_even_when_replacing_the_whole_task() {
    for existing in [
        "Inline \x60= this.status\x60",
        "obsidian://run?example",
        "Unclosed \x60= query",
        "<% expression %>",
        "{{variable}}",
        "![img](https://example.org/image.png)",
    ] {
        let text = format!("- [ ] {existing}\n");
        let ops = json!([{"op":"update_task","id":"task","line":1,"text":"replacement"}]);
        assert!(plan(&text, ops).is_err());
    }
}

#[test]
fn undo_checks_restored_property_grants_and_values() {
    let restore = |yaml: &str| {
        obsidian_edits::validate_restore(
            "Body\n",
            &format!("---\n{yaml}\n---\nBody\n"),
            |key| {
                if key == "publish" {
                    Err("denied")
                } else {
                    Ok(())
                }
            },
            |_| Err("unexpected image"),
        )
    };
    assert_eq!(restore("publish: true"), Err("denied"));
    assert!(restore("cssclasses: ['bad class']").is_err());
    assert!(restore("cssclasses: ['wide-view']").is_ok());
}
