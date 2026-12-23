//! Pure, revision-pinned edit batches. No filesystem access or scheduling.
#[cfg(test)]
mod benchmark;
mod blocks;
mod compile;
mod document;
mod edit;
mod metadata;
mod patch;
mod placement;
pub mod request;
mod sections;
pub mod snapshot;
mod types;

use document::{Owner, task};
use edit::Input;
use obsidian_vaults::{content_revision, is_markdown, visible_path};
use placement::Targets;
use std::collections::{BTreeMap, BTreeSet};
pub use types::*;

pub type Result<T> = std::result::Result<T, &'static str>;

fn valid_id(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl Batch {
    pub fn validate(&self) -> Result<()> {
        if !valid_id(&self.idempotency_key)
            || !(1..=64).contains(&self.operations.len())
            || self.sources.len() > 8
            || self.sources.keys().any(|k| !valid_id(k))
            || serde_json::to_vec(self)
                .map_err(|_| "Invalid request")?
                .len()
                > 65536
        {
            return Err(
                "Use 1–64 operations, up to eight sources and short ASCII IDs within 64 KiB",
            );
        }
        let mut ids = BTreeSet::new();
        if self
            .operations
            .iter()
            .any(|op| !valid_id(op.id()) || !ids.insert(op.id()))
        {
            return Err("Unique operation IDs required");
        }
        for note in self.sources.values().chain([&self.destination]) {
            if !visible_path(&note.path) || !is_markdown(&note.path) {
                return Err("Invalid Markdown path");
            }
        }
        Ok(())
    }

    /// The caller must load only policy-approved paths. No partial input snapshots.
    pub fn plan(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
    ) -> Result<(Preview, String)> {
        self.validate()?;
        self.plan_validated(before, sources, levels)
    }

    // Keep the public request bounds separate from the measured planner.
    fn plan_validated(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
    ) -> Result<(Preview, String)> {
        if self.destination.revision != content_revision(before) {
            return Err("Stale destination revision");
        }
        let mut inputs = BTreeMap::new();
        for (name, note) in &self.sources {
            let text = sources.get(name).ok_or("Missing source")?;
            if content_revision(text) != note.revision {
                return Err("Stale source revision");
            }
            inputs.insert(name.clone(), Input::parse(text)?);
        }
        let mut current = Input::parse(before)?;
        let mut targets = Targets {
            original_len: current.doc.rows.len(),
            ..Default::default()
        };
        let conflicts = self.conflicts(&current);
        let mut outcomes = vec![];
        let mut new_sections = vec![];
        for op in &self.operations {
            if let Operation::Skipped { id, reason, .. } = op {
                if self.failure_policy != Policy::BestEffort {
                    return Err("Unresolved operation");
                }
                outcomes.push(Outcome {
                    id: id.clone(),
                    status: "skipped".into(),
                    reason: Some(reason.clone()),
                    line: None,
                    heading_level: None,
                });
                continue;
            }
            let mut next_targets = targets.clone();
            let attempt = if conflicts.contains(op.id()) {
                Err("Overlapping edits or relocated anchor")
            } else {
                edit::apply(&current, &mut next_targets, op, &inputs, levels)
            };
            let (status, reason) = match attempt {
                Ok((next, id)) => {
                    let unchanged = next.doc.render() == current.doc.render();
                    if !unchanged && matches!(op, Operation::EnsureSection { .. }) {
                        new_sections.push((outcomes.len(), id.unwrap()));
                    }
                    current = next;
                    targets = next_targets;
                    (if unchanged { "unchanged" } else { "planned" }, None)
                }
                Err(e) if self.failure_policy == Policy::BestEffort => ("skipped", Some(e.into())),
                Err(e) => return Err(e),
            };
            outcomes.push(Outcome {
                id: op.id().to_owned(),
                status: status.into(),
                reason,
                line: None,
                heading_level: None,
            });
        }
        if self.failure_policy == Policy::BestEffort
            && outcomes.iter().any(|o| o.status == "skipped")
        {
            for (index, id) in new_sections.into_iter().rev() {
                let failed_child = self.operations.iter().zip(&outcomes).any(|(op, outcome)| {
                    outcome.status == "skipped"
                        && op.destination_ref().and_then(|name| targets.refs.get(name)) == Some(&id)
                });
                if !failed_child {
                    continue;
                }
                let line = current.doc.original(id)?;
                let h = &current.note.headings[document::heading(&current.note, line)?];
                if current.doc.rows[line..h.lines.end]
                    .iter()
                    .all(|row| row.text.trim().is_empty())
                {
                    current.doc.rows.remove(line - 1);
                    current.owners.remove(&id);
                    current.note = obsidian_markdown::Structure::parse(&current.doc.render());
                    for outcome in &mut outcomes[index..] {
                        if targets.refs.get(&outcome.id) == Some(&id) {
                            outcome.status = "skipped".into();
                            outcome.reason = Some("No surviving content in new section".into());
                        }
                    }
                    targets.refs.retain(|_, target| *target != id);
                }
            }
        }
        if current.doc.owners(&current.note)? != current.owners {
            return Err("Inconsistent final structure");
        }
        for outcome in &mut outcomes {
            if let Some(&id) = targets.refs.get(&outcome.id) {
                outcome.line = Some(current.doc.original(id)?);
                if let Some(Owner::Heading(_, level, _)) = current.owners.get(&id) {
                    outcome.heading_level = Some(*level)
                }
            }
        }
        let after = current.doc.render();
        let offset = before
            .bytes()
            .zip(after.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        // Reviewers need the whole task line, even for a single marker change.
        let offset = if before == after {
            before.len()
        } else {
            before.as_bytes()[..offset]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |i| i + 1)
        };
        let suffix = before[offset..]
            .bytes()
            .rev()
            .zip(after[offset..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        // A pure insertion or deletion at byte zero also ends on a line
        // boundary. Do not include the first untouched body line in a
        // frontmatter-only review, even when that line is very large.
        let boundary = |text: &str| {
            let start = text.len() - suffix;
            start == 0 || text.as_bytes()[start - 1] == b'\n'
        };
        let suffix = if boundary(before) && boundary(&after) {
            suffix
        } else {
            before.as_bytes()[before.len() - suffix..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(0, |i| suffix - i - 1)
        };
        let removed = &before[offset..before.len() - suffix];
        let inserted = &after[offset..after.len() - suffix];
        if removed.len() + inserted.len() > 128 * 1024 {
            return Err("Preview exceeds 128 KiB");
        }
        Ok((
            Preview {
                before_revision: self.destination.revision.clone(),
                after_revision: content_revision(&after),
                outcomes,
                offset,
                removed: removed.into(),
                inserted: inserted.into(),
            },
            after,
        ))
    }

    fn conflicts(&self, input: &Input) -> BTreeSet<&str> {
        use Operation::*;
        let mut conflicts = BTreeSet::new();
        // Compute all ranges on the original revision so both participants
        // in a conflict are skipped under best_effort, regardless of order.
        let span_for = |op: &Operation| {
            if let Block { action, .. } = op {
                return action.span();
            }
            if let MoveSection {
                heading_line: Some(line),
                ..
            }
            | UpdateSection {
                heading_line: Some(line),
                ..
            } = op
            {
                let h = &input.note.headings[document::heading(&input.note, *line).ok()?];
                let end = if matches!(op, MoveSection { .. }) {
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
                return (*start_line > 0 && end <= input.doc.rows.len())
                    .then_some(*start_line..=end);
            }
            let t = task(&input.note, op.edited_line()?).ok()?;
            let stationary = matches!(op, UpdateTask { position: None, .. });
            Some(t.line..=if stationary { t.line } else { t.end_line })
        };
        let spans = self.operations.iter().map(span_for).collect::<Vec<_>>();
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
                if (matches!(op, MoveSection { .. } | Block { .. })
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
                    || (matches!(op, Block { .. })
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
