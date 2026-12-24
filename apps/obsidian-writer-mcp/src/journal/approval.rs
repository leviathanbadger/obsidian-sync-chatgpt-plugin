//! Evaluate the compiled effects. No approval rule can expand a write grant.
use super::*;
use obsidian_edits::Operation;
use obsidian_markdown::Structure;
use obsidian_vaults::write_policy::{Action, ApprovalMode, matches_any};
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq, Eq)]
pub struct Screening {
    pub categories: BTreeSet<String>,
    pub unavailable: bool,
    pub checked: usize,
    pub settings: String,
    pub text_revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub preview_version: u64,
    pub mode: String,
    pub simulation: bool,
    pub would_auto_approve: bool,
    pub reasons: Vec<String>,
}
impl Assessment {
    pub fn automatic(&self) -> bool {
        self.would_auto_approve && !self.simulation
    }
}

impl Receipt {
    pub fn review_warning(&self) -> bool {
        media::warned(&self.media_review)
            || self.screening.unavailable
            || !self.screening.categories.is_empty()
    }
    pub fn last_assessment(&self) -> Option<&Assessment> {
        self.approval_history.last()
    }
    pub fn accepts_version(&self, version: u64, strict: bool) -> bool {
        version == self.preview_version
            || (!strict
                && version < self.preview_version
                && self.approval_since.is_some_and(|floor| version >= floor))
    }
}

// Removing an ancestor also removes each descendant's tasks and body
// blocks. Evaluate those effects at their own original heading paths.
fn check_subtree(
    note: &Structure,
    text: &str,
    line: usize,
    mut check: impl FnMut(&str, &[&str]),
) -> bool {
    let Some(index) = note.heading_index(line) else {
        return false;
    };
    let root = &note.headings[index];
    if root.lines.start != line {
        return false;
    }
    for (i, h) in note
        .headings
        .iter()
        .enumerate()
        .skip(index)
        .take_while(|(_, h)| h.lines.start <= root.lines.end)
    {
        let path = note.heading_path(h.lines.start);
        check("remove_section", &path);
        let mut body = note.direct_section(i);
        body.start = h.title_end + 1;
        if body.start > body.end {
            continue;
        }
        let Some(bytes) = note.bytes(body, text.len()) else {
            return false;
        };
        if !text[bytes].trim().is_empty() {
            check("remove_block", &path);
        }
        if !note.tasks_in(body).is_empty() {
            check("remove_task", &path);
        }
    }
    true
}

impl Config {
    fn conditional_approval(
        &self,
        record: &Record,
        documents: Option<(&str, &str)>,
        reasons: &mut BTreeSet<String>,
    ) -> bool {
        let policy = self
            .approval
            .conditional
            .as_ref()
            .expect("validated conditional mode");
        // These predicates apply to the entire batch. Evaluate each glob
        // once, even for a many-operation request.
        let rules: Vec<_> = policy
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| {
                rule.destinations
                    .as_ref()
                    .is_none_or(|d| matches_any(d, &record.batch.destination.path, false))
            })
            .collect();
        // An undo receipt has no caller-provided operations. Use the
        // verified save and reconstruct its original coordinate system.
        let saved;
        let (source, inverse, documents) =
            if let Some(Origin::Undo { proposal_id }) = &record.receipt.origin {
                let Ok(original) = self.lookup(proposal_id) else {
                    reasons.insert("Original operation history unavailable".into());
                    return false;
                };
                saved = original;
                (
                    &saved,
                    true,
                    documents.map(|(current, restored)| (restored, current)),
                )
            } else {
                (record, false, documents)
            };
        if source.batch.operations.is_empty() {
            reasons.insert("No semantic operations to reverse. Review manually".into());
            return false;
        }
        let use_paths = rules.iter().any(|(_, rule)| rule.heading_path.is_some());
        let removes_tree = source.batch.operations.iter().any(|op| {
            matches!(
                op,
                Operation::RemoveSection {
                    empty_only: false,
                    ..
                }
            )
        });
        let before = documents
            .filter(|_| use_paths || inverse || removes_tree)
            .map(|(s, _)| Structure::parse(s));
        let after = documents
            .filter(|_| use_paths)
            .map(|(_, s)| Structure::parse(s));
        let mut auto = true;
        let mut evaluate = |id: &str, effect: &str, key: Option<&str>, path: Option<&[&str]>| {
            let mut matched = false;
            let mut manual = false;
            for &(index, rule) in &rules {
                if rule
                    .operations
                    .as_ref()
                    .is_some_and(|ops| !ops.contains(effect))
                    || rule
                        .properties
                        .as_ref()
                        .is_some_and(|keys| key.is_none_or(|k| !keys.contains(k)))
                    || rule.heading_path.as_ref().is_some_and(|h| {
                        path.is_none_or(|p| {
                            p.get(..h.len()).is_none_or(|prefix| prefix != h.as_slice())
                        })
                    })
                {
                    continue;
                }
                matched = true;
                manual |= rule.action == Action::Manual;
                reasons.insert(format!(
                    "Rule {} {} ({:?})",
                    index + 1,
                    rule.name.as_deref().unwrap_or(effect),
                    rule.action
                ));
            }
            if !matched && effect != "undo" {
                manual = policy.default == Action::Manual;
                reasons.insert(format!("{id} {effect} default {:?}", policy.default));
            }
            auto &= !manual;
        };
        // An explicit manual undo rule can tighten the result. No
        // standalone undo grant can waive an inverse effect's decision.
        if inverse {
            evaluate("undo", "undo", None, None);
        }
        let mut invalid = false;
        for op in &source.batch.operations {
            let Some(result) = source
                .receipt
                .preview
                .outcomes
                .iter()
                .find(|o| o.id == op.id())
            else {
                invalid = true;
                continue;
            };
            if matches!(result.status.as_str(), "skipped" | "unchanged") {
                continue;
            }
            if result.status != "planned" || matches!(op, Operation::Skipped { .. }) {
                invalid = true;
                continue;
            }
            if let Operation::RemoveSection {
                heading_line,
                empty_only: false,
                ..
            } = op
                && !inverse
            {
                let (Some(before), Some((text, _))) = (&before, documents) else {
                    invalid = true;
                    continue;
                };
                invalid |= !check_subtree(before, text, *heading_line, |effect, path| {
                    evaluate(op.id(), effect, None, Some(path))
                });
                continue;
            }
            let mut paths = Vec::new();
            if let (Some(before), Some(after)) = (&before, &after) {
                if let Some(line) = op.original_line()
                    && !matches!(op, Operation::Patch { .. })
                {
                    paths.push(before.heading_path(line));
                }
                if let Some(line) = result.line {
                    paths.push(after.heading_path(line));
                }
            }
            let effects = if inverse {
                before
                    .as_ref()
                    .map(|doc| op.inverse_effects(doc))
                    .unwrap_or_default()
            } else {
                op.effects()
            };
            if effects.is_empty() {
                invalid = true;
            }
            for effect in effects {
                if let Operation::Metadata { action, .. } = op {
                    for key in action.keys() {
                        let key = match key {
                            "alias" => "aliases",
                            "tag" => "tags",
                            "cssclass" => "cssclasses",
                            k => k,
                        };
                        evaluate(op.id(), effect, Some(key), None);
                    }
                } else if paths.is_empty() {
                    evaluate(op.id(), effect, None, None);
                } else {
                    for path in &paths {
                        evaluate(op.id(), effect, None, Some(path));
                    }
                }
            }
        }
        if invalid {
            auto = false;
            reasons
                .insert("Unknown operation result or unsupported inverse. Review manually".into());
        }
        auto
    }

    pub(super) fn assess(&self, record: &Record, documents: Option<(&str, &str)>) -> Assessment {
        let r = &record.receipt;
        let mut reasons = BTreeSet::new();
        let mut auto = self.approval.mode != ApprovalMode::Manual;
        if self.approval.mode == ApprovalMode::Conditional {
            auto = self.conditional_approval(record, documents, &mut reasons);
        } else {
            reasons.insert(format!("Vault mode {}", self.approval.mode.name()));
        }
        if media::warned(&r.media_review) {
            reasons.insert("Media warning requires human review".into());
            auto = false;
        }
        if r.screening.unavailable {
            reasons.insert("Moderation unavailable. Inspect the content".into());
            auto = false;
        }
        if !r.screening.categories.is_empty() {
            reasons.insert("Moderation flagged content".into());
            auto = false;
        }
        Assessment {
            preview_version: r.preview_version,
            mode: self.approval.mode.name().into(),
            simulation: self.approval.simulate,
            would_auto_approve: auto,
            reasons: reasons.into_iter().collect(),
        }
    }

    pub(super) fn evaluate(
        &self,
        record: &mut Record,
        plans: &[crate::workspace::Plan],
        rebased: bool,
    ) -> bool {
        let docs = plans
            .iter()
            .map(|p| (p.before.as_str(), p.after.as_str()))
            .collect::<Vec<_>>();
        let mut next = self.assess_files(record, &docs);
        record.receipt.approval_preview = None;
        if rebased && self.approval.reapprove_after_rebase {
            next.would_auto_approve = false;
            next.reasons
                .push("Rebased preview requires fresh approval".into());
        }
        let r = &mut record.receipt;
        let changed = r.last_assessment().is_none_or(|last| {
            last.mode != next.mode
                || last.simulation != next.simulation
                || last.reasons != next.reasons
                || last.would_auto_approve != next.would_auto_approve
        });
        if changed || self.approval.reapprove_after_rebase && rebased || r.approval_since.is_none()
        {
            r.approval_since = Some(r.preview_version);
        }
        if r.status == Status::Approved && !next.automatic() {
            r.status = Status::AwaitingApproval;
        }
        if r.last_assessment() != Some(&next) {
            if r.approval_history.len() >= 32 {
                r.approval_history.remove(0);
            }
            r.approval_history.push(next);
            return true;
        }
        false
    }
}

impl Screening {
    fn add(&mut self, outcome: &obsidian_review::Outcome) {
        match outcome {
            obsidian_review::Outcome::Ready {
                moderation: Some(categories),
                ..
            } => {
                self.checked += 1;
                self.categories.extend(categories.iter().cloned());
            }
            _ => self.unavailable = true,
        }
    }
}

impl Config {
    // Only send new or changed lines. Do not send the unchanged middle of a
    // multi-operation diff or deleted lines. Count duplicates independently.
    pub(super) fn inserted(&self, plan: &crate::workspace::Plan) -> Option<String> {
        if !(self.moderation.enabled && self.moderation.inserted_text) {
            return None;
        }
        let mut old = BTreeMap::new();
        for line in plan.before.lines() {
            *old.entry(line).or_insert(0usize) += 1;
        }
        let mut text = String::new();
        for line in plan.after.lines() {
            if let Some(n) = old.get_mut(line)
                && *n > 0
            {
                *n -= 1;
                continue;
            }
            text.push_str(line);
            text.push('\n');
        }
        (!text.trim().is_empty()).then_some(text)
    }

    pub(super) fn check_screening(&self, r: &Receipt, plan: &crate::workspace::Plan) -> Result<()> {
        if r.screening.settings != self.moderation.fingerprint()
            || r.screening.text_revision != self.inserted(plan).as_deref().map(content_revision)
        {
            return Err("Moderation settings or input changed. Replan the edit");
        }
        Ok(())
    }

    pub(super) fn screen(
        &self,
        items: &[media::Review],
        text: Option<String>,
        mut send: impl FnMut(obsidian_review::Request) -> std::io::Result<Vec<obsidian_review::Outcome>>,
    ) -> Screening {
        let mut result = Screening::default();
        if !self.moderation.enabled {
            return result;
        }
        result.settings = self.moderation.fingerprint();
        for item in items {
            if match item.subject {
                media::Subject::Youtube { .. } => self.moderation.video_descriptions,
                _ => self.moderation.images,
            } {
                result.add(&item.analysis);
            }
        }
        if let Some(text) = text {
            result.text_revision = Some(content_revision(&text));
            if text.len() <= obsidian_review::MAX_TEXT
                && let Ok(entries) = send(obsidian_review::Request::Text { text })
                && let [entry] = entries.as_slice()
                && entry.valid()
            {
                result.add(entry);
            } else {
                result.unavailable = true;
            }
        }
        result
    }
}
