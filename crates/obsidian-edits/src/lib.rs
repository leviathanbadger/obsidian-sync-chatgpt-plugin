//! Pure, revision-pinned edit batches. No filesystem access or scheduling.
#[cfg(test)]
mod benchmark;
mod blocks;
mod compile;
mod conflicts;
mod document;
mod edit;
mod guard;
mod media;
pub use guard::validate_restore;
pub use media::Media;
mod metadata;
mod patch;
mod placement;
pub mod request;
mod runs;
mod sections;
pub mod snapshot;
mod types;

use document::Owner;
use edit::Input;
use obsidian_vaults::{content_revision, is_markdown, visible_path};
use placement::Targets;
use std::collections::{BTreeMap, BTreeSet};
pub use types::*;

pub type Result<T> = std::result::Result<T, &'static str>;

pub fn valid_id(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Only the caller's private journal can establish ownership across saves.
/// This flag is never a field of the client-supplied request or batch.
pub struct PlannedEdit {
    pub preview: Preview,
    pub after: String,
    pub writer_frontmatter: bool,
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
        self.plan_validated::<true>(before, sources, levels)
    }

    // Keep the public request bounds separate from the measured planner.
    fn plan_validated<const GROUP: bool>(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
    ) -> Result<(Preview, String)> {
        self.plan_inner::<GROUP>(before, sources, levels, false, |item| match item {
            Media::Youtube {
                embedded: false, ..
            } => Ok(()),
            _ => Err("An embed validator is required"),
        })
        .map(|plan| (plan.preview, plan.after))
    }

    /// As with plan(), the caller supplies policy-checked notes. Additionally
    /// validate inserted media under the destination vault policy.
    pub fn plan_with_media(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
        validate: impl FnMut(&Media) -> Result<()>,
    ) -> Result<(Preview, String)> {
        self.plan_for_writer(before, sources, levels, false, validate)
            .map(|plan| (plan.preview, plan.after))
    }

    /// Set writer_frontmatter only for an exact identity and revision match.
    pub fn plan_for_writer(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
        writer_frontmatter: bool,
        validate: impl FnMut(&Media) -> Result<()>,
    ) -> Result<PlannedEdit> {
        self.validate()?;
        self.plan_inner::<true>(before, sources, levels, writer_frontmatter, validate)
    }

    fn plan_inner<const GROUP: bool>(
        &self,
        before: &str,
        sources: &BTreeMap<String, String>,
        levels: &[u8],
        writer_frontmatter: bool,
        mut validate: impl FnMut(&Media) -> Result<()>,
    ) -> Result<PlannedEdit> {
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
        // body_start may include a UTF-8 BOM even without a YAML header.
        let owns_header = current.note.body_start <= 3 || writer_frontmatter;
        let images = media::Changes::capture(&current, true);
        let regions = guard::Regions::capture(&current, &mut validate)?;
        let mut targets = Targets {
            original_len: current.doc.rows.len(),
            ..Default::default()
        };
        let conflicts = self.conflicts(&current);
        let mut outcomes = vec![];
        let mut new_sections = vec![];
        let mut serial_until = 0;
        for (i, op) in self.operations.iter().enumerate() {
            if i < outcomes.len() {
                continue;
            }
            if GROUP
                && i >= serial_until
                && let Some(run) = runs::Run::prefix(&self.operations[i..], &conflicts)
            {
                // Never retry a failed group one suffix at a time. Replay its
                // operations normally for exact errors and best-effort skips.
                serial_until = i + run.len();
                if let Ok(next) = run.apply(&current, &mut targets, &mut outcomes, &regions) {
                    current = next;
                    continue;
                }
            }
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
                edit::apply(&current, &mut next_targets, op, &inputs, levels).and_then(
                    |(next, id)| {
                        regions.verify(&next)?;
                        Ok((next, id))
                    },
                )
            };
            let (status, reason) = match attempt {
                Ok((next, id)) => {
                    let unchanged = next.doc.same_text(&current.doc);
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
        // Finish metadata cleanup once, after both grouped and serial edits.
        if owns_header {
            metadata::remove_empty_header(&mut current)?;
        }
        regions.verify(&current)?;
        images.verify(media::Changes::capture(&current, true), validate)?;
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
        Ok(PlannedEdit {
            writer_frontmatter: owns_header && current.note.body_start > 3,
            preview: Preview {
                before_revision: self.destination.revision.clone(),
                after_revision: content_revision(&after),
                outcomes,
                offset,
                removed: removed.into(),
                inserted: inserted.into(),
            },
            after,
        })
    }
}
