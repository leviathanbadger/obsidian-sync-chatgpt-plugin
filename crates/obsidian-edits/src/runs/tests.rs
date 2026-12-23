use super::*;
use crate::{Batch, Policy, benchmark::batch, metadata::Action};
use std::collections::BTreeMap;

// Compare the entire decision, including rejection, per-op errors, stable
// references, preview range, rendered bytes and content revisions.
fn compare(text: &str, mut batch: Batch) {
    batch.validate().unwrap();
    for policy in [Policy::AllOrNothing, Policy::BestEffort] {
        batch.failure_policy = policy;
        let sources = BTreeMap::new();
        assert_eq!(
            batch.plan_validated::<true>(text, &sources, &[2, 3]),
            batch.plan_validated::<false>(text, &sources, &[2, 3])
        );
    }
}

fn check_group(text: &str, batch: &Batch, success: bool) {
    let input = Input::parse(text).unwrap();
    let mut targets = Targets {
        original_len: input.doc.rows.len(),
        ..Default::default()
    };
    let mut outcomes = Vec::new();
    let group = Run::prefix(&batch.operations, &batch.conflicts(&input)).unwrap();
    let result = group.apply(
        &input,
        &mut targets,
        &mut outcomes,
        &crate::guard::Regions::capture(&input, |_| Err("Remote images disabled")).unwrap(),
    );
    assert_eq!(result.is_ok(), success, "{:?}", result.err());
    if !success {
        assert!(targets.refs.is_empty() && outcomes.is_empty());
    }
}

#[test]
fn task_groups_keep_order_markers_and_result_references() {
    for eol in ["\n", "\r\n"] {
        let text = "\u{feff}## Inbox\n- [ ] First\n\t- [ ] Child\n- [ ] Second\n\n## Later\nText"
            .replace('\n', eol);
        let mut edits = batch(&text, 3, "markers");
        if let Operation::UpdateTask { marker, .. } = &mut edits.operations[1] {
            *marker = Some(' ');
        }
        check_group(&text, &edits, true);
        compare(&text, edits);

        let mut edits = batch(&text, 4, "append");
        if let Operation::CreateTask { position, .. } = &mut edits.operations[1] {
            *position = Some(Position::Last {});
        }
        if let Operation::CreateTask {
            heading_line,
            parent_ref,
            list_member_line,
            ..
        } = &mut edits.operations[3]
        {
            *heading_line = None;
            *list_member_line = None;
            *parent_ref = Some("op1".into());
        }
        check_group(&text, &edits, true);
        compare(&text, edits);
    }
}

#[test]
fn groups_never_publish_partial_results_or_bypass_conflicts() {
    let text = "## Inbox\n- [ ] One\n- [X] Two\n- [ ] Three\n- [ ] Four\n";
    let edits = batch(text, 4, "markers");
    check_group(text, &edits, false);
    compare(text, edits);
    let mut edits = batch(text, 4, "append");
    if let Operation::CreateTask { text, .. } = &mut edits.operations[2] {
        text.clear();
    }
    check_group(text, &edits, false);
    compare(text, edits);
    let mut edits = batch(text, 4, "markers");
    if let Operation::UpdateTask { line, .. } = &mut edits.operations[1] {
        *line = 2;
    }
    compare(text, edits);
}

#[test]
fn properties_preserve_body_and_original_row_ids() {
    for prefix in [
        "",
        "\u{feff}",
        "---\ntitle: Book\n---\n",
        "\u{feff}---\nx: 1\n...\n",
    ] {
        let text = format!("{prefix}## Inbox\n- [ ] First\n- [ ] Second").replace('\n', "\r\n");
        let mut edits = batch(&text, 3, "fields");
        check_group(&text, &edits, true);
        for mut op in batch(&text, 2, "markers").operations {
            if let Operation::UpdateTask { id, line, .. } = &mut op {
                id.push('t');
                *line += prefix.matches('\n').count();
            }
            edits.operations.push(op);
        }
        compare(&text, edits);
    }
}

#[test]
fn intermediate_limits_and_tag_budgets_are_enforced() {
    let text = "a".repeat(MAX_NOTE - 12);
    let mut edits = batch(&text, 2, "fields");
    edits.operations[1] = Operation::Metadata {
        id: "undo".into(),
        action: Action::Remove {
            key: "field0".into(),
        },
    };
    check_group(&text, &edits, false);
    compare(&text, edits);
    let text = (0..256).map(|i| format!("#tag{i} ")).collect::<String>();
    let mut edits = batch(&text, 3, "fields");
    edits.operations[1] = Operation::Metadata {
        id: "extra".into(),
        action: Action::Names {
            tags: true,
            edit: metadata::Change::Add("extra".into()),
        },
    };
    assert!(Run::prefix(&edits.operations, &BTreeSet::new()).is_none());
    compare(&text, edits);
}
