use obsidian_edits::{Batch, Preview, Result};
use obsidian_vaults::content_revision;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn plan(text: &str, ops: Value, policy: &str) -> Result<(Preview, String)> {
    let batch: Batch = serde_json::from_value(json!({
        "vault":"fixture","destination":{"path":"Plan.md","revision":content_revision(text)},
        "idempotency_key":"a","operations":ops,"failure_policy":policy
    }))
    .unwrap();
    batch.plan(text, &BTreeMap::new(), &[2, 3, 4, 5, 6])
}

#[test]
fn ensure_places_new_headings_among_direct_children_in_request_order() {
    let text = "# Plan\nIntro\n### A\n#### A1\nText\n### B\n# End\n";
    let (preview,after)=plan(text,json!([
        {"id":"x","op":"ensure_section","title":"X","parent_heading_line":1,"position":{"kind":"first"}},
        {"id":"y","op":"ensure_section","title":"Y","parent_heading_line":1,"position":{"kind":"first"}},
        {"id":"one","op":"ensure_section","title":"One","parent_heading_line":1,"position":{"kind":"after","heading_line":3}},
        {"id":"two","op":"ensure_section","title":"Two","parent_heading_line":1,"position":{"kind":"after","heading_line":3}},
        {"id":"before","op":"ensure_section","title":"Before","parent_heading_line":1,"position":{"kind":"before","section_ref":"two"}},
        {"id":"last","op":"ensure_section","title":"Last","parent_heading_line":1,"position":{"kind":"last"}},
        {"id":"existing","op":"ensure_section","title":"B","parent_heading_line":1,"position":{"kind":"first"}},
        {"id":"task","op":"create_task","text":"New","section_ref":"one"}
    ]),"all_or_nothing").unwrap();
    assert_eq!(
        after,
        "# Plan\nIntro\n### X\n### Y\n### A\n#### A1\nText\n### One\n- [ ] New\n### Before\n### Two\n### B\n### Last\n# End\n"
    );
    assert_eq!(preview.outcomes[6].status, "unchanged");
    assert_eq!(preview.outcomes[6].line, Some(12));
}

#[test]
fn moves_whole_tree_in_both_directions_with_root_intro_and_original_newlines() {
    let original = "\u{feff}---\r\ntags: [demo]\r\n---\r\nIntro\r\n## A\r\nBody\r\n#### Child\r\n- [ ] Task\r\n\t- [x] Nested\r\n## B\r\nMore";
    let swapped = "\u{feff}---\r\ntags: [demo]\r\n---\r\nIntro\r\n## B\r\nMore\r\n## A\r\nBody\r\n#### Child\r\n- [ ] Task\r\n\t- [x] Nested";
    for (line, position) in [
        (5, json!({"kind":"last"})),
        (5, json!({"kind":"after","heading_line":10})),
        (10, json!({"kind":"first"})),
        (10, json!({"kind":"before","heading_line":5})),
    ] {
        let (_, after) = plan(
            original,
            json!([{"op":"move_section","id":"move","heading_line":line,"position":position}]),
            "all_or_nothing",
        )
        .unwrap();
        assert_eq!(after, swapped);
    }
}

#[test]
fn reparent_shifts_levels_uniformly_and_chains_by_ref() {
    let text = "## A\nBody\n#### Child\n- [ ] Example\n## B\n";
    let (preview, after) = plan(
        text,
        json!([
        {"op":"ensure_section","id":"target","title":"Target","parent_heading_line":5,"level":3},
            {"op":"move_section","id":"moved","heading_line":1,"parent_section_ref":"target"},
            {"op":"update_section","id":"rename","section_ref":"moved","title":"Renamed"},
            {"op":"create_task","id":"add","text":"First","section_ref":"rename"}
        ]),
        "all_or_nothing",
    )
    .unwrap();
    assert_eq!(
        after,
        "## B\n### Target\n#### Renamed\nBody\n- [ ] First\n###### Child\n- [ ] Example\n"
    );
    assert_eq!(preview.outcomes[1].heading_level, Some(4));
    assert_eq!(preview.outcomes[1].line, Some(3));
    assert_eq!(preview.outcomes[2].line, Some(3));
}

#[test]
fn reorder_keeps_separator_lines_and_no_final_newline() {
    for (line, kind) in [(1, "last"), (4, "first")] {
        let (_, after) = plan(
            "## A\nText\n\n## B\nMore",
            json!([
                {"id":"move","op":"move_section","heading_line":line,"position":{"kind":kind}}
            ]),
            "all_or_nothing",
        )
        .unwrap();
        assert_eq!(after, "## B\nMore\n\n## A\nText");
    }
}

#[test]
fn repositioning_an_earlier_result_releases_its_original_gap() {
    let (_,after)=plan("## A\n## B",json!([
        {"id":"c","op":"ensure_section","parent_heading_line":0,"title":"C","position":{"kind":"first"}},
        {"id":"move","op":"move_section","section_ref":"c","position":{"kind":"last"}},
        {"id":"d","op":"ensure_section","parent_heading_line":0,"title":"D","position":{"kind":"first"}}
    ]),"all_or_nothing").unwrap();
    assert_eq!(after, "## D\n## A\n## B\n## C");
}

#[test]
fn promotion_to_root_and_relative_section_reference() {
    let text = "## A\n### Child\n#### Detail\n## B";
    let (_,after)=plan(text,json!([
        {"op":"ensure_section","id":"new","parent_heading_line":0,"title":"New","position":{"kind":"before","heading_line":4}},
        {"op":"move_section","id":"move","heading_line":2,"parent_heading_line":0,"position":{"kind":"after","section_ref":"new"}}
    ]),"all_or_nothing").unwrap();
    assert_eq!(after, "## A\n## New\n## Child\n### Detail\n## B");
}

#[test]
fn rename_changes_only_literal_title() {
    let text = "  ##   Old   ##  \nSee [[#Old]].\n\nNext\n----\nMore";
    let (_, after) = plan(
        text,
        json!([
            {"op":"update_section","id":"rename","heading_line":1,"title":"New name"},
            {"op":"update_section","id":"setext","heading_line":4,"title":"Later"}
        ]),
        "all_or_nothing",
    )
    .unwrap();
    assert_eq!(
        after,
        "  ##   New name   ##  \nSee [[#Old]].\n\nLater\n----\nMore"
    );
}

#[test]
fn rejects_invalid_or_ambiguous_edits() {
    let text = "## A\n### Child\n###### Deep\n## B\n## **Styled**\n";
    for mut op in [
        json!({"op":"move_section","heading_line":1,"parent_heading_line":2}),
        json!({"op":"move_section","heading_line":1,"parent_heading_line":4}),
        json!({"op":"move_section","heading_line":1,"position":{"kind":"before","heading_line":1}}),
        json!({"op":"move_section","heading_line":4,"position":{"kind":"after","heading_line":2}}),
        json!({"op":"move_section","heading_line":4}),
        json!({"op":"ensure_section","parent_heading_line":1,"title":"X","position":{"kind":"after"}}),
        json!({"op":"ensure_section","parent_heading_line":1,"title":"X","position":{"kind":"before","heading_line":4}}),
        json!({"op":"ensure_section","parent_heading_line":1,"title":"X","position":{"kind":"before","heading_line":2,"section_ref":"other"}}),
        json!({"op":"update_section","heading_line":1,"title":"B"}),
        json!({"op":"update_section","heading_line":1,"title":"Injected\n## Title"}),
        json!({"op":"update_section","heading_line":1,"title":"<% code %>"}),
        json!({"op":"update_section","heading_line":5,"title":"Plain"}),
    ] {
        op["id"] = json!("edit");
        assert!(plan(text, json!([op]), "all_or_nothing").is_err(), "{op}");
    }
}

#[test]
fn best_effort_keeps_independent_sections_and_skips_both_overlaps() {
    let text = "## A\nText\n## B\n";
    let (p,after)=plan(text,json!([
        {"id":"move","op":"move_section","heading_line":1,"position":{"kind":"last"}},
        {"id":"change","op":"patch","start_line":2,"old_lines":["Text"],"new_lines":[]},
        {"id":"dependent","op":"update_section","section_ref":"move","title":"Updated"},
        {"id":"keep","op":"ensure_section","parent_heading_line":0,"title":"Keep","position":{"kind":"first"}}
    ]),"best_effort").unwrap();
    assert_eq!(after, "## Keep\n## A\nText\n## B\n");
    assert!(p.outcomes[..3].iter().all(|op| op.status == "skipped"));
}
