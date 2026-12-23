//! Adjacent edits that don't need to observe each other's Markdown tree.
//! Speculate on private state and publish nothing until all checks succeed.
use crate::{
    Operation, Outcome, Position, Result,
    document::MAX_NOTE,
    edit::{self, Input},
    metadata,
    placement::{Selector, Targets},
};
use obsidian_markdown::Structure;
use std::collections::BTreeSet;

#[derive(PartialEq)]
enum Kind<'a> {
    Markers,
    Append(Selector<'a>),
    Properties,
}

fn kind(op: &Operation) -> Option<Kind<'_>> {
    match op {
        Operation::UpdateTask {
            text: None,
            position: None,
            marker: Some(' ' | 'x' | 'X'),
            expected_marker: Some(' ' | 'x' | 'X'),
            ..
        } => Some(Kind::Markers),
        Operation::CreateTask {
            text,
            heading_line,
            section_ref,
            parent_line,
            parent_ref,
            list_member_line,
            list_ref,
            marker: None | Some(' ' | 'x' | 'X'),
            position: None | Some(Position::Last {}),
            ..
        } if text
            .chars()
            .all(|c| c.is_alphanumeric() || " -/#.,!?".contains(c)) =>
        {
            Some(Kind::Append(Selector {
                heading_line: *heading_line,
                section_ref: section_ref.as_deref(),
                parent_line: *parent_line,
                parent_ref: parent_ref.as_deref(),
                member: *list_member_line,
                list_ref: list_ref.as_deref(),
                position: None,
            }))
        }
        // Changing tags can overflow the combined inline/frontmatter tag
        // budget at an intermediate step. Always check those on the full note.
        Operation::Metadata { action, .. } if !action.keys().contains(&"tags") => {
            Some(Kind::Properties)
        }
        _ => None,
    }
}

pub(super) struct Run<'a> {
    kind: Kind<'a>,
    ops: &'a [Operation],
}

impl<'a> Run<'a> {
    pub fn prefix(ops: &'a [Operation], conflicts: &BTreeSet<&str>) -> Option<Self> {
        if ops.len() < 2 || conflicts.contains(ops[0].id()) {
            return None;
        }
        let first = kind(&ops[0])?;
        let n = 1 + ops[1..]
            .iter()
            .take_while(|op| !conflicts.contains(op.id()) && kind(op).as_ref() == Some(&first))
            .count();
        (n > 1).then_some(Self {
            kind: first,
            ops: &ops[..n],
        })
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn apply(
        &self,
        input: &Input,
        targets: &mut Targets,
        outcomes: &mut Vec<Outcome>,
        regions: &crate::guard::Regions,
    ) -> Result<Input> {
        let mut unchanged = vec![false; self.len()];
        let next = if self.kind == Kind::Properties {
            let next = properties(input, self.ops, &mut unchanged)?;
            regions.verify(&next)?;
            next
        } else {
            let mut staged = targets.clone();
            let next = self.tasks(input, &mut staged, &mut unchanged)?;
            regions.verify(&next)?;
            *targets = staged;
            next
        };
        outcomes.extend(self.ops.iter().zip(unchanged).map(|(op, same)| Outcome {
            id: op.id().into(),
            status: if same { "unchanged" } else { "planned" }.into(),
            reason: None,
            line: None,
            heading_level: None,
        }));
        Ok(next)
    }

    fn tasks(&self, input: &Input, targets: &mut Targets, unchanged: &mut [bool]) -> Result<Input> {
        if !input.note.reference_definitions.is_empty() {
            return Err("Resolve reference links sequentially");
        }
        let mut doc = input.doc.clone();
        let mut owners = input.owners.clone();
        match &self.kind {
            Kind::Markers => {
                // The conflict sweep excluded duplicate/overlapping targets.
                // Equal-width markers leave every other task at its old offset.
                for (op, same) in self.ops.iter().zip(unchanged) {
                    let Operation::UpdateTask {
                        line,
                        marker,
                        expected_marker,
                        ..
                    } = op
                    else {
                        unreachable!()
                    };
                    let from = targets.line(&doc, Some(*line), None)?;
                    edit::replace_body(
                        &mut doc,
                        &input.note,
                        from,
                        None,
                        *marker,
                        *expected_marker,
                    )?;
                    *same = marker == expected_marker;
                    targets.refs.insert(op.id().into(), *line);
                }
            }
            Kind::Append(selector) => {
                let place = selector.locate(&doc, &input.note, targets, doc.next_id())?;
                if place.empty {
                    return Err("Resolve new list style sequentially");
                }
                let mut rows = Vec::with_capacity(self.len());
                for op in self.ops {
                    let Operation::CreateTask { text, marker, .. } = op else {
                        unreachable!()
                    };
                    let row = edit::new_task(&mut doc, &mut owners, &place, text, *marker)?;
                    targets.refs.insert(op.id().into(), row.id);
                    rows.push(row);
                }
                doc.rows.splice(place.at..place.at, rows);
            }
            Kind::Properties => unreachable!(),
        }
        // Size is constant for markers and monotonic for appends.
        edit::finish(input, doc, owners, false)
    }
}

#[cfg(test)]
mod tests;

// Parse and round-trip each intermediate YAML document, with the body
// detached. Keep the complete note's allocation sequence and size limits.
fn properties(input: &Input, ops: &[Operation], unchanged: &mut [bool]) -> Result<Input> {
    let start = input.note.body_start;
    let count = if start > 3 {
        input.note.line_at(start - 1)
    } else {
        0
    };
    if input.note.frontmatter.warning.is_some()
        || count == input.doc.rows.len()
        || count == 0 && input.doc.rows[0].text.trim_end() == "---"
    {
        return Err("Check metadata sequentially");
    }
    let before = input.doc.render();
    let body = &before[start..];
    let body_lines = input.doc.rows.len() - count;
    let doc = input.doc.header(count);
    let header = doc.render();
    if header != before[..start] {
        return Err("Unstable metadata boundary");
    }
    let mut current = Input {
        note: Structure::parse(&header),
        doc,
        owners: Default::default(),
    };
    for (op, same) in ops.iter().zip(unchanged) {
        let Operation::Metadata { action, .. } = op else {
            unreachable!()
        };
        let (next, _) = metadata::apply(&current, action)?;
        if next.note.body_start + body.len() > MAX_NOTE || next.doc.rows.len() + body_lines > 16384
        {
            return Err("Edited note exceeds size limit");
        }
        *same = current.doc.same_text(&next.doc);
        current = next;
    }
    let mut doc = current.doc;
    doc.restore_body(&input.doc, count);
    let text = doc.render();
    let note = Structure::parse(&text);
    if note.frontmatter.invalid_yaml
        || note.frontmatter.warning.is_some()
        || note.frontmatter.properties != current.note.frontmatter.properties
        || &text[note.body_start..] != body
    {
        return Err("Metadata verification failed");
    }
    let owners = doc.owners(&note)?;
    Ok(Input { doc, note, owners })
}
