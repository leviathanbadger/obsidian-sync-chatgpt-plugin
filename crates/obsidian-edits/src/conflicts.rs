//! Detect overlaps on original row IDs before best-effort planning.
use crate::{
    Batch, Operation, Position,
    document::{self, task},
    edit::Input,
};
use std::collections::BTreeSet;

fn span(input: &Input, op: &Operation) -> Option<std::ops::RangeInclusive<usize>> {
    use Operation::*;
    if let Block { action, .. } = op {
        return action.span();
    }
    if let RemoveSection {
        heading_line: line, ..
    }
    | MoveSection {
        heading_line: Some(line),
        ..
    }
    | UpdateSection {
        heading_line: Some(line),
        ..
    } = op
    {
        let h = &input.note.headings[document::heading(&input.note, *line).ok()?];
        let end = if matches!(op, MoveSection { .. } | RemoveSection { .. }) {
            h.lines.end
        } else {
            *line
        };
        return Some(*line..=end);
    }
    if let Patch {
        start_line,
        old_lines,
        ..
    } = op
    {
        let end = start_line.checked_add(old_lines.len().checked_sub(1)?)?;
        return (*start_line > 0 && end <= input.doc.rows.len()).then_some(*start_line..=end);
    }
    let t = task(&input.note, op.edited_line()?).ok()?;
    let stationary = matches!(op, UpdateTask { position: None, .. });
    Some(t.line..=if stationary { t.line } else { t.end_line })
}

#[derive(Clone, Copy)]
enum Anchor {
    // A block placement depends on every edit covering its original anchor.
    Block,
    Section,
    Task,
    Member,
}

fn anchors(op: &Operation, mut add: impl FnMut(usize, Anchor)) {
    use Operation::*;
    let kind = if matches!(op, Block { .. }) {
        Anchor::Block
    } else {
        Anchor::Section
    };
    for line in op.section_anchors().into_iter().flatten() {
        add(line, kind)
    }
    let position = match op {
        CreateTask {
            parent_line,
            list_member_line,
            position,
            ..
        }
        | MoveTask {
            parent_line,
            list_member_line,
            position,
            ..
        }
        | CopyTask {
            parent_line,
            list_member_line,
            position,
            ..
        } => {
            if let Some(line) = parent_line {
                add(*line, Anchor::Task)
            }
            if let Some(line) = list_member_line {
                add(*line, Anchor::Member)
            }
            position
        }
        UpdateTask { position, .. } => position,
        _ => return,
    };
    if let Some(
        Position::Before {
            task_line: Some(line),
            ..
        }
        | Position::After {
            task_line: Some(line),
            ..
        },
    ) = position
    {
        add(*line, Anchor::Task);
    }
}

impl Anchor {
    fn invalidated(self, op: &Operation, same: bool) -> bool {
        use Operation::*;
        if matches!(op, RemoveSection { .. }) {
            return !same;
        }
        match self {
            Self::Block => !same,
            Self::Section => !same && matches!(op, MoveSection { .. } | Block { .. }),
            Self::Task => matches!(
                op,
                MoveTask { .. }
                    | RemoveTask { .. }
                    | UpdateTask {
                        position: Some(_),
                        ..
                    }
                    | Block { .. }
            ),
            Self::Member => {
                !same && matches!(op, MoveTask { .. } | RemoveTask { .. } | Block { .. })
            }
        }
    }
}

impl Batch {
    pub(crate) fn conflicts(&self, input: &Input) -> BTreeSet<&str> {
        let mut spans = Vec::with_capacity(self.operations.len());
        let mut points = Vec::new();
        for (i, op) in self.operations.iter().enumerate() {
            if let Some(range) = span(input, op)
                && !range.is_empty()
            {
                spans.push((*range.start(), *range.end(), i))
            }
            anchors(op, |line, kind| points.push((line, i, kind)));
        }
        spans.sort_unstable();
        points.sort_unstable_by_key(|p| p.0);
        let mut hit = vec![false; self.operations.len()];
        let mut furthest = None;
        for (start, end, i) in spans {
            // Earlier spans that also cover start already overlap the
            // furthest-reaching span. Each participant needs marking once.
            if let Some((last, j)) = furthest
                && start <= last
            {
                hit[i] = true;
                hit[j] = true;
            }
            if furthest.is_none_or(|(last, _)| end > last) {
                furthest = Some((end, i))
            }
            let first = points.partition_point(|p| p.0 < start);
            for &(line, j, kind) in &points[first..] {
                if line > end {
                    break;
                }
                if kind.invalidated(&self.operations[i], i == j) {
                    hit[i] = true;
                    hit[j] = true;
                }
            }
        }
        self.operations
            .iter()
            .zip(hit)
            .filter(|(_, skip)| *skip)
            .map(|(op, _)| op.id())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Pairwise oracle kept independent of the sorted range and anchor sweep.
    impl Batch {
        fn reference_conflicts(&self, input: &Input) -> BTreeSet<&str> {
            use Operation::*;
            let mut conflicts = BTreeSet::new();
            // Compute all ranges on the original revision so both participants
            // in a conflict are skipped under best_effort, regardless of order.
            let spans = self
                .operations
                .iter()
                .map(|op| span(input, op))
                .collect::<Vec<_>>();
            for (op, span) in self.operations.iter().zip(&spans) {
                let Some(span) = span else { continue };
                let moving = matches!(
                    op,
                    MoveTask { .. }
                        | RemoveTask { .. }
                        | UpdateTask {
                            position: Some(_),
                            ..
                        }
                );
                for (other, other_span) in self.operations.iter().zip(&spans) {
                    // Use a result reference to target a heading after its move.
                    if (matches!(op, MoveSection { .. } | RemoveSection { .. } | Block { .. })
                        || matches!(other, Block { .. }))
                        && op.id() != other.id()
                        && other
                            .section_anchors()
                            .into_iter()
                            .flatten()
                            .any(|n| span.contains(&n))
                    {
                        conflicts.insert(op.id());
                        conflicts.insert(other.id());
                    }
                    let (parent, member, position) = match other {
                        CreateTask {
                            parent_line,
                            list_member_line,
                            position,
                            ..
                        }
                        | MoveTask {
                            parent_line,
                            list_member_line,
                            position,
                            ..
                        }
                        | CopyTask {
                            parent_line,
                            list_member_line,
                            position,
                            ..
                        } => (*parent_line, *list_member_line, position.as_ref()),
                        UpdateTask { position, .. } => (None, None, position.as_ref()),
                        _ => (None, None, None),
                    };
                    let anchor = match position {
                        Some(
                            Position::After { task_line, .. } | Position::Before { task_line, .. },
                        ) => *task_line,
                        _ => None,
                    };
                    if (op.id() != other.id()
                        && other_span
                            .as_ref()
                            .is_some_and(|range| span.contains(range.start())))
                        || (matches!(op, Block { .. } | RemoveSection { .. })
                            && [anchor, parent, member]
                                .into_iter()
                                .flatten()
                                .any(|line| span.contains(&line)))
                        || (moving
                            && [
                                anchor,
                                parent,
                                member.filter(|_| {
                                    op.id() != other.id()
                                        && matches!(op, MoveTask { .. } | RemoveTask { .. })
                                }),
                            ]
                            .into_iter()
                            .flatten()
                            .any(|line| span.contains(&line)))
                    {
                        conflicts.insert(op.id());
                        conflicts.insert(other.id());
                    }
                }
            }
            conflicts
        }
    }

    #[test]
    fn sweep_matches_pairwise_for_mixed_order_marks_and_references() {
        use crate::{Note, Policy};
        use serde_json::json;
        let input =
            Input::parse("## A\n- [ ] One\n\t- [ ] Child\n- [ ] Two\n## B\nText\n").unwrap();
        let mut batch = Batch {
            operations: vec![],
            vault: String::new(),
            failure_policy: Policy::BestEffort,
            idempotency_key: String::new(),
            sources: Default::default(),
            destination: Note {
                path: String::new(),
                revision: String::new(),
            },
        };
        let mut seed = 42u32;
        let mut draw = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 16
        };
        for size in 1..=64 {
            for _ in 0..8 {
                batch.operations.clear();
                for id in 0..size {
                    let line = draw() % 6 + 1;
                    let anchor = draw() % 6 + 1;
                    let mut op = match draw() % 9 {
                        0 => json!({"op":"move_task","line":line,"parent_line":anchor}),
                        1 => json!({"op":"remove_task","line":line,"expected_end_line":line}),
                        2 => json!({"op":"create_task","text":"X","list_member_line":anchor}),
                        3 => {
                            json!({"op":"update_task","line":line,"position":{"kind":"before","task_line":anchor}})
                        }
                        4 => {
                            json!({"op":"move_section","heading_line":line,"parent_heading_line":anchor})
                        }
                        5 => {
                            json!({"op":"patch","start_line":line,"old_lines":["a","b"],"new_lines":[]})
                        }
                        6 => {
                            json!({"op":"block","action":{"Move":{"target":{"kind":"paragraph","start":line,"end":line+1},"site":{"heading":1,"gap":{"After":{"Original":{"kind":"list","start":anchor,"end":anchor}}}}}}})
                        }
                        7 => {
                            json!({"op":"ensure_section","title":"T","position":{"kind":"after","heading_line":anchor}})
                        }
                        _ => json!({"op":"update_task","line":line,"text":"X"}),
                    };
                    op["id"] = json!(id.to_string());
                    batch.operations.push(serde_json::from_value(op).unwrap());
                }
                assert_eq!(batch.conflicts(&input), batch.reference_conflicts(&input));
            }
        }
    }
}
