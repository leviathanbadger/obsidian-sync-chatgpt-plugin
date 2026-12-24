//! Resolve original blocks against the same input snapshots. Preserve prior
//! result IDs for supported placements and section edits during application.
use crate::blocks::{Action, Anchor, Bound, Gap, Site};
use crate::{
    Batch, Operation, Policy, Position, Result, SectionPosition,
    request::*,
    snapshot::{InputPair, Node, Resolver},
    valid_id,
};
use obsidian_markdown::catalog::Kind;
use std::collections::{BTreeMap, BTreeSet};

struct Compiler<'a> {
    dest: Resolver<'a>,
    sources: BTreeMap<&'a str, Resolver<'a>>,
    locations: Vec<Location>,
    id: String,
}
type Address = (Option<usize>, Option<String>);

// These selectors participate in overlap, identity and permission checks
// against original rows. Only placement and section selectors are late-bound.
fn check_original_selectors(edit: &Edit) -> Result<()> {
    use Edit::*;
    match edit {
        UpdateBlock { target, .. } if target.operation_ref.is_some() => Err(
            "update_block.target requires an original paragraph. For a new paragraph put the final text in insert_block.block.text instead of using operation_ref",
        ),
        UpdateTask { target, .. } if target.operation_ref.is_some() => Err(
            "update_task.target requires an original task. For a new task set text, marker and position on create_task instead of using operation_ref",
        ),
        CopyTask { target, .. } if target.operation_ref.is_some() => Err(
            "copy_task.target cannot use operation_ref. Select a task from the pinned source note",
        ),
        SplitList { before, .. } if before.operation_ref.is_some() => {
            Err("split_list.before cannot use operation_ref. Select an original direct task")
        }
        MergeLists {
            second, separator, ..
        } if second.operation_ref.is_some()
            || separator
                .as_ref()
                .is_some_and(|s| s.operation_ref.is_some()) =>
        {
            Err(
                "merge_lists.second and separator cannot use operation_ref. Select original blocks and confirm separator deletion with content_hash",
            )
        }
        MoveBlock { target, .. }
        | RemoveBlock { target, .. }
        | RemoveSection { target, .. }
        | RemoveEmptySection { target, .. }
        | SplitList { target, .. }
        | MergeLists { target, .. }
        | MoveTask { target, .. }
        | RemoveTask { target, .. }
        | Patch {
            target: Some(target),
            ..
        } if target.operation_ref.is_some() => Err(
            "Only update_section and move_section accept target.operation_ref. Select an original block for this operation",
        ),
        _ => Ok(()),
    }
}

// Both explicit and completion-triggered deletions need an exact subtree
// confirmation. Resolver::resolve checks the hash on both sides of a rebase.
fn remove_task(id: String, target: &Selector, node: &Node) -> Result<Operation> {
    if target.content_hash.is_none() {
        return Err(
            "Task removal, including delete on completion, requires target.content_hash from list_blocks or list_tasks",
        );
    }
    Ok(Operation::RemoveTask {
        id,
        line: node.line,
        expected_end_line: node.end,
    })
}

#[derive(Default)]
struct Place {
    heading_line: Option<usize>,
    section_ref: Option<String>,
    parent_line: Option<usize>,
    parent_ref: Option<String>,
    list_member_line: Option<usize>,
    list_ref: Option<String>,
}

impl Request {
    pub fn validate(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        if self
            .client_reference
            .as_deref()
            .is_some_and(|value| !valid_id(value))
        {
            return Err(
                "Invalid client_reference. Use 1-80 ASCII letters, digits, dots, underscores or hyphens",
            );
        }
        if self
            .atomic_groups
            .iter()
            .any(|(id, group)| !valid_id(group) || !self.operations.iter().any(|op| op.id() == id))
        {
            return Err("Invalid atomic_group or member operation ID");
        }
        if !valid_id(&self.idempotency_key)
            || !(1..=64).contains(&self.operations.len())
            || self.sources.len() > 8
            || self.sources.keys().any(|k| !valid_id(k))
            || self
                .operations
                .iter()
                .any(|op| !valid_id(op.id()) || !ids.insert(op.id()))
            || serde_json::to_vec(self)
                .map_err(|_| "Invalid request")?
                .len()
                > 65536
        {
            return Err(
                "Use 1–64 uniquely named operations, short ASCII IDs and up to eight sources within 64 KiB",
            );
        }
        Ok(())
    }

    pub fn compile(
        mut self,
        dest: &InputPair,
        sources: &BTreeMap<String, InputPair>,
    ) -> Result<(Batch, Resolution)> {
        self.validate()?;
        let mut c = Compiler {
            dest: Resolver::new(dest),
            sources: sources
                .iter()
                .map(|(name, input)| (name.as_str(), Resolver::new(input)))
                .collect(),
            locations: Vec::new(),
            id: String::new(),
        };
        let mut resolution = Resolution {
            conflict_policy: self.conflict_policy,
            atomic_groups: self.atomic_groups,
            ..Default::default()
        };
        let mut pin =
            |note: &mut crate::Note, pair: &InputPair, source: Option<String>| -> Result<()> {
                if pair.original.as_ref().unwrap_or(&pair.current).revision != note.revision {
                    return Err("Missing original revision");
                }
                if pair.original.is_some() {
                    if self.conflict_policy == ConflictPolicy::Strict {
                        return Err("Strict revision mismatch");
                    }
                    resolution.rebased = true;
                }
                resolution.revisions.push(Revision {
                    source,
                    original_revision: note.revision.clone(),
                    resolved_revision: pair.current.revision.clone(),
                });
                note.revision = pair.current.revision.clone();
                Ok(())
            };
        pin(&mut self.destination, dest, None)?;
        for (alias, note) in &mut self.sources {
            pin(
                note,
                sources.get(alias).ok_or("Missing source")?,
                Some(alias.clone()),
            )?;
        }
        let mut operations = Vec::new();
        for edit in self.operations {
            c.id = edit.id().to_owned();
            let destination_ref = edit.destination_ref().map(str::to_owned);
            let op = match c.compile(edit) {
                Ok(op) => op,
                Err(reason) if self.failure_policy == Policy::BestEffort => Operation::Skipped {
                    id: c.id.clone(),
                    destination_ref,
                    reason: reason.into(),
                },
                Err(e) => return Err(e),
            };
            operations.push(op);
        }
        resolution.locations = c.locations;
        let batch = Batch {
            vault: self.vault,
            idempotency_key: self.idempotency_key,
            destination: self.destination,
            sources: self.sources,
            failure_policy: self.failure_policy,
            operations,
        };
        batch.validate()?;
        Ok((batch, resolution))
    }
}

impl<'a> Compiler<'a> {
    fn resolve(
        &mut self,
        source: Option<&str>,
        s: &Selector,
        k: Kind,
        whole: bool,
        role: &str,
    ) -> Result<(&'a Node, &'a Node)> {
        let resolver = match source {
            Some(name) => self.sources.get_mut(name).ok_or("Unknown source alias")?,
            None => &mut self.dest,
        };
        let (old, new) = resolver.resolve(s, k, whole)?;
        self.locations.push(Location {
            operation: self.id.clone(),
            role: role.into(),
            original_line: old.line,
            resolved_line: new.line,
            resolved_ref: new.reference.clone(),
        });
        Ok((old, new))
    }

    fn address(&mut self, s: Selector, k: Kind, whole: bool, role: &str) -> Result<Address> {
        if let Some(name) = s.operation_ref {
            if s.content_hash.is_some()
                || s.block_ref.is_some()
                || s.block_id.is_some()
                || !valid_id(&name)
            {
                return Err("Use operation_ref alone for a prior result");
            }
            if whole && self.dest.input.original.is_some() && k != Kind::Task {
                return Err("Refresh before using an operation result for a subtree edit");
            }
            return Ok((None, Some(name)));
        }
        Ok((Some(self.resolve(None, &s, k, whole, role)?.1.line), None))
    }

    fn section_parent(&mut self, d: Destination) -> Result<Address> {
        match d {
            Destination::Root {} => Ok((Some(0), None)),
            Destination::Section(s) => self.address(s, Kind::Section, false, "destination"),
            _ => Err("Headings require a root or section destination"),
        }
    }

    fn task_place(&mut self, d: Destination) -> Result<Place> {
        let mut place = Place::default();
        match d {
            Destination::List(s) if s.operation_ref.is_some() => {
                place.list_ref = self.address(s, Kind::List, false, "destination")?.1;
            }
            Destination::List(s) => {
                let list = self.resolve(None, &s, Kind::List, false, "destination")?.1;
                place.list_member_line = Some(list.line);
                match list.parent {
                    Some((Kind::Task, n)) => place.parent_line = Some(n),
                    Some((Kind::Section, n)) => place.heading_line = Some(n),
                    None => place.heading_line = Some(0),
                    _ => return Err("Invalid list parent"),
                }
            }
            Destination::Task(s) => {
                (place.parent_line, place.parent_ref) =
                    self.address(s, Kind::Task, true, "destination")?
            }
            Destination::Section(s) => {
                (place.heading_line, place.section_ref) =
                    self.address(s, Kind::Section, true, "destination")?
            }
            Destination::Root {} => {
                if self.dest.input.original.is_some() {
                    return Err("Use an explicit list or refresh before inserting at root");
                }
                place.heading_line = Some(0)
            }
        }
        Ok(place)
    }

    fn position(&mut self, pos: Option<Placement>) -> Result<Option<Position>> {
        Ok(Some(match pos {
            None => return Ok(None),
            Some(Placement::First {}) => Position::First {},
            Some(Placement::Last {}) => Position::Last {},
            Some(Placement::Before(s)) => {
                let (task_line, task_ref) = self.address(s, Kind::Task, false, "before")?;
                Position::Before {
                    task_line,
                    task_ref,
                }
            }
            Some(Placement::After(s)) => {
                let (task_line, task_ref) = self.address(s, Kind::Task, false, "after")?;
                Position::After {
                    task_line,
                    task_ref,
                }
            }
        }))
    }
    fn section_position(&mut self, pos: Option<Placement>) -> Result<Option<SectionPosition>> {
        Ok(Some(match pos {
            None => return Ok(None),
            Some(Placement::First {}) => SectionPosition::First {},
            Some(Placement::Last {}) => SectionPosition::Last {},
            Some(Placement::Before(s)) => {
                let (heading_line, section_ref) =
                    self.address(s, Kind::Section, false, "before")?;
                SectionPosition::Before {
                    heading_line,
                    section_ref,
                }
            }
            Some(Placement::After(s)) => {
                let (heading_line, section_ref) = self.address(s, Kind::Section, false, "after")?;
                SectionPosition::After {
                    heading_line,
                    section_ref,
                }
            }
        }))
    }

    fn bound(&mut self, s: Selector, kind: Option<Kind>, role: &str) -> Result<Bound> {
        let k = match kind {
            Some(k) => k,
            None => self.dest.input.block_kind(&s)?,
        };
        let node = self.resolve(None, &s, k, true, role)?.1;
        if k == Kind::List && matches!(node.parent, Some((Kind::Task, _))) {
            return Err("Use task operations for nested lists");
        }
        Ok(Bound {
            kind: k,
            start: node.line,
            end: node.end,
        })
    }

    fn confirmed(&mut self, s: Selector, kind: Option<Kind>) -> Result<Bound> {
        if s.content_hash.is_none() {
            return Err("Confirm block deletion with content_hash");
        }
        self.bound(s, kind, "remove")
    }

    fn site(&mut self, destination: Destination, position: Option<Placement>) -> Result<Site> {
        let (heading, section_ref) = self.section_parent(destination)?;
        let mut anchor = |s: Selector| -> Result<Anchor> {
            if s.operation_ref.is_some() {
                let name = self
                    .address(s, Kind::Paragraph, false, "anchor")?
                    .1
                    .ok_or("Invalid anchor")?;
                Ok(Anchor::Result(name))
            } else {
                Ok(Anchor::Original(self.bound(s, None, "anchor")?))
            }
        };
        let gap = match position {
            None | Some(Placement::Last {}) => Gap::Last,
            Some(Placement::First {}) => Gap::First,
            Some(Placement::Before(s)) => Gap::Before(anchor(s)?),
            Some(Placement::After(s)) => Gap::After(anchor(s)?),
        };
        Ok(Site {
            heading,
            section_ref,
            gap,
        })
    }

    fn compile(&mut self, edit: Edit) -> Result<Operation> {
        check_original_selectors(&edit)?;
        use Edit::*;
        let block = |id, action| Operation::Block {
            id,
            action: Box::new(action),
        };
        use crate::metadata::{Action as Field, Change};
        let metadata = |id, action: Field| -> Result<Operation> {
            self.dest.input.check_properties(&action)?;
            Ok(Operation::Metadata { id, action })
        };
        let empty_only = matches!(edit, RemoveEmptySection { .. });
        Ok(match edit {
            SetProperty { id, key, value } => metadata(id, Field::Set { key, value })?,
            RemoveProperty { id, key } => metadata(id, Field::Remove { key })?,
            RenameProperty { id, key, new_key } => metadata(id, Field::Rename { key, new_key })?,
            AddPropertyValue { id, key, value } => metadata(
                id,
                Field::List {
                    key,
                    value,
                    add: true,
                },
            )?,
            RemovePropertyValue { id, key, value } => metadata(
                id,
                Field::List {
                    key,
                    value,
                    add: false,
                },
            )?,
            AddTag { id, tag } => metadata(
                id,
                Field::Names {
                    tags: true,
                    edit: Change::Add(tag),
                },
            )?,
            RemoveTag { id, tag } => metadata(
                id,
                Field::Names {
                    tags: true,
                    edit: Change::Remove(tag),
                },
            )?,
            RenameTag { id, tag, new_tag } => metadata(
                id,
                Field::Names {
                    tags: true,
                    edit: Change::Rename(tag, new_tag),
                },
            )?,
            AddAlias { id, alias } => metadata(
                id,
                Field::Names {
                    tags: false,
                    edit: Change::Add(alias),
                },
            )?,
            RemoveAlias { id, alias } => metadata(
                id,
                Field::Names {
                    tags: false,
                    edit: Change::Remove(alias),
                },
            )?,
            RenameAlias {
                id,
                alias,
                new_alias,
            } => metadata(
                id,
                Field::Names {
                    tags: false,
                    edit: Change::Rename(alias, new_alias),
                },
            )?,
            InsertBlock {
                id,
                block: content,
                destination,
                position,
            } => block(
                id,
                Action::Insert {
                    content,
                    site: self.site(destination, position)?,
                },
            ),
            UpdateBlock { id, target, text } => block(
                id,
                Action::Update {
                    target: self.bound(target, Some(Kind::Paragraph), "target")?,
                    text,
                },
            ),
            RemoveBlock { id, target } => block(
                id,
                Action::Remove {
                    target: self.confirmed(target, None)?,
                },
            ),
            MoveBlock {
                id,
                target,
                destination,
                position,
            } => block(
                id,
                Action::Move {
                    target: self.bound(target, None, "target")?,
                    site: self.site(destination, position)?,
                },
            ),
            SplitList {
                id,
                target,
                before,
                text,
            } => block(
                id,
                Action::Split {
                    target: self.bound(target, Some(Kind::List), "target")?,
                    before: self.bound(before, Some(Kind::Task), "before")?.start,
                    text,
                },
            ),
            MergeLists {
                id,
                target,
                second,
                separator,
            } => block(
                id,
                Action::Merge {
                    target: self.bound(target, Some(Kind::List), "target")?,
                    second: self.bound(second, Some(Kind::List), "second")?,
                    separator: separator
                        .map(|s| self.confirmed(s, Some(Kind::Paragraph)))
                        .transpose()?,
                },
            ),
            CreateTask {
                id,
                text,
                marker,
                destination,
                position,
            } => {
                let Place {
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                } = self.task_place(destination)?;
                Operation::CreateTask {
                    id,
                    text,
                    marker,
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                    position: self.position(position)?,
                }
            }
            CopyTask {
                id,
                source,
                target,
                destination,
                position,
            } => {
                let line = self
                    .resolve(Some(&source), &target, Kind::Task, true, "source")?
                    .1
                    .line;
                let Place {
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                } = self.task_place(destination)?;
                Operation::CopyTask {
                    id,
                    source,
                    line,
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                    position: self.position(position)?,
                }
            }
            MoveTask {
                id,
                target,
                destination,
                position,
            } => {
                let line = self
                    .resolve(None, &target, Kind::Task, true, "target")?
                    .1
                    .line;
                let Place {
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                } = self.task_place(destination)?;
                Operation::MoveTask {
                    id,
                    line,
                    heading_line,
                    section_ref,
                    parent_line,
                    parent_ref,
                    list_member_line,
                    list_ref,
                    position: self.position(position)?,
                }
            }
            RemoveTask { id, target } => {
                let node = self.resolve(None, &target, Kind::Task, true, "target")?.1;
                remove_task(id, &target, node)?
            }
            UpdateTask {
                id,
                target,
                text,
                marker,
                mut expected_marker,
                position,
            } => {
                let (old, new) =
                    self.resolve(None, &target, Kind::Task, position.is_some(), "target")?;
                if marker.is_some() && old.marker != expected_marker {
                    return Err("Incorrect expected_marker for original task");
                }
                let sets_delete = text
                    .as_deref()
                    .is_some_and(obsidian_markdown::deletes_on_completion);
                if sets_delete && matches!(old.marker, Some('x' | 'X')) && !old.delete_on_completion
                {
                    return Err(crate::guard::COMPLETED_DELETE);
                }
                if matches!(marker, Some('x' | 'X'))
                    && !matches!(old.marker, Some('x' | 'X'))
                    && (new.delete_on_completion || sets_delete)
                {
                    if new.has_subtasks {
                        return Err(
                            "Cannot complete a delete-on-completion task with subtasks. Move or remove the subtasks first",
                        );
                    }
                    // Never treat a destructive update as a converged marker
                    // edit. Emit the removal before conflict detection and grouping.
                    return remove_task(id, &target, new);
                }
                // The resolver already checked the unchanged shallow text
                // and any explicit subtree hash. A text-only edit preserves
                // a concurrent marker change, even when it signals completion.
                if old.marker != new.marker && marker.is_some() {
                    if marker != new.marker {
                        return Err("Checkbox marker changed. Refresh list_blocks");
                    }
                    expected_marker = new.marker;
                }
                Operation::UpdateTask {
                    id,
                    line: new.line,
                    text,
                    marker,
                    expected_marker,
                    position: self.position(position)?,
                }
            }
            EnsureSection {
                id,
                title,
                destination,
                level,
                position,
            } => {
                let (parent_heading_line, section_ref) = self.section_parent(destination)?;
                Operation::EnsureSection {
                    id,
                    title,
                    parent_heading_line,
                    section_ref,
                    level,
                    position: self.section_position(position)?,
                }
            }
            RemoveSection { id, target } | RemoveEmptySection { id, target } => {
                let content_hash = target.content_hash.as_ref().ok_or(
                    "Section removal requires target.content_hash from writer block discovery",
                )?;
                let node = self
                    .resolve(None, &target, Kind::Section, true, "target")?
                    .1;
                Operation::RemoveSection {
                    id,
                    heading_line: node.line,
                    content_hash: content_hash.clone(),
                    empty_only,
                }
            }
            UpdateSection { id, target, title } => {
                let (heading_line, section_ref) =
                    self.address(target, Kind::Section, false, "target")?;
                Operation::UpdateSection {
                    id,
                    title,
                    heading_line,
                    section_ref,
                }
            }
            MoveSection {
                id,
                target,
                destination,
                position,
            } => {
                let (heading_line, section_ref) =
                    self.address(target, Kind::Section, true, "target")?;
                let (parent_heading_line, parent_section_ref) = destination
                    .map(|d| self.section_parent(d))
                    .transpose()?
                    .unwrap_or_default();
                Operation::MoveSection {
                    id,
                    heading_line,
                    section_ref,
                    parent_heading_line,
                    parent_section_ref,
                    position: self.section_position(position)?,
                }
            }
            Patch {
                id,
                target,
                start_line,
                line_offset,
                old_lines,
                new_lines,
            } => {
                if self.dest.input.original.is_some() {
                    return Err("Stale patch. Reread and replan exact changes");
                }
                let start_line = match (target, start_line, line_offset) {
                    (Some(s), None, offset) => {
                        let n = self.resolve(None, &s, Kind::Paragraph, true, "target")?.1;
                        let start = n
                            .line
                            .checked_add(offset.unwrap_or(0))
                            .ok_or("Invalid patch offset")?;
                        if start > n.end || old_lines.len() > n.end - start + 1 {
                            return Err("Patch extends beyond selected paragraph");
                        }
                        start
                    }
                    (None, Some(line), None) => line,
                    _ => {
                        return Err(
                            "Use a paragraph target with optional line_offset or an exact start_line",
                        );
                    }
                };
                Operation::Patch {
                    id,
                    start_line,
                    old_lines,
                    new_lines,
                }
            }
        })
    }
}
