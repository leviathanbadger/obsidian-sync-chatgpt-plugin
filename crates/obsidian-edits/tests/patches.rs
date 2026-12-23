use obsidian_edits::{Batch, Preview, Result};
use obsidian_vaults::content_revision;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn plan(text: &str, ops: Value, policy: &str) -> Result<(Preview, String)> {
    let batch: Batch = serde_json::from_value(json!({
        "vault":"fixture", "idempotency_key":"test", "failure_policy":policy,
        "destination":{"path":"Plan.md","revision":content_revision(text)},
        "operations":ops
    }))
    .unwrap();
    batch.plan(text, &BTreeMap::new(), &[2, 3, 4])
}

fn patch(line: usize, old: &[&str], new: &[&str]) -> Value {
    json!({"op":"patch","id":"change","start_line":line,"old_lines":old,"new_lines":new})
}

#[test]
fn applies_only_at_pinned_lines_after_other_operations_shift_rows() {
    let text = "\u{feff}## Plan\r\nCafé\r\n\r\n- [ ] Pack\r\n\r\nCafé\r\nDetails";
    let ops = json!([
        {"op":"create_task","id":"first","heading_line":1,"text":"Tickets","position":{"kind":"first"}},
        patch(6,&["Café","Details"],&["Café","**New** details","See [[Trips]]."]),
        {"op":"patch","id":"intro","start_line":2,"old_lines":["Café"],"new_lines":["Café","Notes"]},
        {"op":"update_task","id":"complete","line":4,"marker":"x","expected_marker":" "}
    ]);
    let (p, result) = plan(text, ops, "all_or_nothing").unwrap();
    assert_eq!(
        result,
        "\u{feff}## Plan\r\nCafé\r\nNotes\r\n\r\n- [ ] Tickets\r\n- [x] Pack\r\n\r\nCafé\r\n**New** details\r\nSee [[Trips]]."
    );
    assert_eq!(p.outcomes[1].line, Some(8));
    assert_eq!(p.outcomes[3].line, Some(6));
    let mut replay = text.to_string();
    replay.replace_range(p.offset..p.offset + p.removed.len(), &p.inserted);
    assert_eq!(replay, result);
}

#[test]
fn supports_explicit_deletion_and_no_op() {
    let text = "\u{feff}One\nTwo\nThree\n";
    let (p, result) = plan(text, json!([patch(1, &["One"], &[])]), "all_or_nothing").unwrap();
    assert_eq!(result, "\u{feff}Two\nThree\n");
    assert_eq!(p.outcomes[0].line, None);
    let (p, unchanged) = plan(
        text,
        json!([patch(2, &["Two"], &["Two"])]),
        "all_or_nothing",
    )
    .unwrap();
    assert_eq!(text, unchanged);
    assert_eq!(p.outcomes[0].status, "unchanged");
}

#[test]
fn never_searches_for_an_alternate_match_or_accepts_empty_context() {
    let text = "One  \nTwo\nOne\n";
    for op in [
        patch(1, &["One"], &["Moved"]),
        patch(2, &["One"], &["Moved"]),
        patch(1, &["One  ", "two"], &[]),
        patch(0, &["One  "], &[]),
        patch(1, &[], &["Extra"]),
        patch(3, &["One", ""], &[]),
        patch(1, &["One  "], &["Extra\nline"]),
        patch(1, &["One  "], &["Extra\rline"]),
        patch(1, &["One  "], &["x"; 129]),
        patch(usize::MAX, &["One", "Two"], &[]),
    ] {
        assert!(plan(text, json!([op]), "all_or_nothing").is_err(), "{op}");
    }
    let (_, result) = plan(
        text,
        json!([patch(3, &["One"], &["Last"])]),
        "all_or_nothing",
    )
    .unwrap();
    assert_eq!(result, "One  \nTwo\nLast\n");
}

#[test]
fn overlaps_skip_both_sides_and_mismatch_only_skips_the_failed_patch() {
    let text = "A\nB\nC\nD\nE\n";
    let ops = json!([
        patch(2,&["B","C"],&[]),
        {"op":"patch","id":"second","start_line":1,"old_lines":["A","B"],"new_lines":["X"]},
        {"op":"patch","id":"bad","start_line":4,"old_lines":["Other"],"new_lines":[]},
        {"op":"patch","id":"last","start_line":5,"old_lines":["E"],"new_lines":["Z"]}
    ]);
    assert!(plan(text, ops.clone(), "all_or_nothing").is_err());
    let (p, after) = plan(text, ops, "best_effort").unwrap();
    assert_eq!(after, "A\nB\nC\nD\nZ\n");
    assert!(p.outcomes[..3].iter().all(|o| o.status == "skipped"));
    assert!(
        p.outcomes[2]
            .reason
            .as_deref()
            .unwrap()
            .contains("mismatch")
    );
}

#[test]
fn cannot_bypass_semantic_operations_or_patch_protected_markup() {
    for (text, line, old) in [
        ("---\nkey: value\n---\nBody", 2, "key: value"),
        ("---\nkey: value", 2, "key: value"),
        ("## Tasks\n", 1, "## Tasks"),
        ("Title\n=====\n", 2, "====="),
        ("- [ ] Task\n", 1, "- [ ] Task"),
        ("- [ ] Task\n  continued\n", 2, "  continued"),
        ("- [ ] Task\n\n  continued\n", 2, ""),
        ("~~~dataviewjs\ncode\n~~~", 2, "code"),
        ("    example\n", 1, "    example"),
        ("<!--\nprivate\n-->", 2, "private"),
        ("%%\nprivate\n%%", 2, "private"),
        ("<%*\ncode\n%>", 2, "code"),
        (
            "[link]: https://example.org",
            1,
            "[link]: https://example.org",
        ),
    ] {
        assert!(
            plan(
                text,
                json!([patch(line, &[old], &["new"])]),
                "all_or_nothing"
            )
            .is_err(),
            "{text}"
        );
    }
    for replacement in [
        "# Heading",
        "- [x] Completed",
        "<% command %>",
        "~~~",
        "    code",
        "![[image.png]]",
        "[run](obsidian://example)",
        "x ^block",
        "%%",
        "x\u{202e}z",
    ] {
        assert!(
            plan(
                "Original",
                json!([patch(1, &["Original"], &[replacement])]),
                "all_or_nothing"
            )
            .is_err(),
            "{replacement}"
        );
    }
}

#[test]
fn unrelated_protected_content_can_shift_but_cannot_change_ownership() {
    let text = "---\nkey: value\n---\nA\n\n~~~\ncode\n~~~\n";
    let (_, after) = plan(
        text,
        json!([patch(4, &["A"], &["A", "B"])]),
        "all_or_nothing",
    )
    .unwrap();
    assert_eq!(after, text.replace("A\n", "A\nB\n"));
    assert!(
        plan(
            "- [ ] A\n\nOutside\n",
            json!([patch(2, &[""], &[])]),
            "all_or_nothing"
        )
        .is_err()
    );
}
