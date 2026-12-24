use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub vault: String,
    /// Unique for this exact request. Reuse only to retry it.
    pub idempotency_key: String,
    #[serde(default)]
    pub failure_policy: Policy,
    pub destination: Note,
    /// Read-only inputs keyed by short source aliases.
    #[serde(default)]
    pub sources: BTreeMap<String, Note>,
    /// 1–64 explicit operations. All lines refer to the original pinned revisions.
    /// Prefer task and section operations whenever possible.
    /// A patch has no semantic conflict resolution. Reread and replan on conflict.
    pub operations: Vec<Operation>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Note {
    /// Vault-relative Markdown path including .md.
    pub path: String,
    /// Exact revision returned by writer block discovery for this path.
    pub revision: String,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum Policy {
    #[default]
    AllOrNothing,
    BestEffort,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Metadata {
        id: String,
        action: crate::metadata::Action,
    },
    Block {
        id: String,
        action: Box<crate::blocks::Action>,
    },
    /// A failed selector in a compiled best-effort request.
    Skipped {
        id: String,
        reason: String,
        destination_ref: Option<String>,
    },
    /// Last resort for plain Markdown body text. Prefer task and section operations
    /// whenever possible. Requires allow_patches. Exact match only, with no fuzzy
    /// search, relocation or merge on conflict. Reread and replan if stale.
    Patch {
        id: String,
        /// One-based first line in the original destination revision.
        #[schemars(range(min = 1))]
        start_line: usize,
        /// Exact consecutive whole lines, including spaces, without line endings or BOM.
        #[schemars(length(min = 1, max = 128))]
        old_lines: Vec<String>,
        /// Replacement lines. Use [] to delete or repeat an anchor line to insert beside it.
        #[schemars(length(max = 128))]
        new_lines: Vec<String>,
    },
    /// Reuse a unique direct child in place. Position applies only to a new heading
    /// and defaults to last. Choose parent_heading_line (0 for root) or section_ref.
    EnsureSection {
        id: String,
        title: String,
        parent_heading_line: Option<usize>,
        section_ref: Option<String>,
        level: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<SectionPosition>,
    },
    /// Rename a heading without moving it or updating links. Choose its original
    /// heading_line or an earlier section_ref. Only the literal title changes.
    UpdateSection {
        id: String,
        heading_line: Option<usize>,
        section_ref: Option<String>,
        title: String,
    },
    /// Both removal modes pin the whole subtree and have distinct approval effects.
    RemoveSection {
        id: String,
        heading_line: usize,
        content_hash: String,
        empty_only: bool,
    },
    /// Move a heading with its entire section, including all descendants.
    /// Choose the source by heading_line or section_ref. Omit the destination
    /// parent to reorder siblings. A new parent defaults to last position.
    MoveSection {
        id: String,
        heading_line: Option<usize>,
        section_ref: Option<String>,
        /// Original destination parent heading, or 0 for the note root.
        parent_heading_line: Option<usize>,
        /// Earlier section operation identifying the destination parent.
        parent_section_ref: Option<String>,
        position: Option<SectionPosition>,
    },
    /// Use one section or task parent. Use heading_line 0 before the first heading.
    CreateTask {
        id: String,
        text: String,
        marker: Option<char>,
        heading_line: Option<usize>,
        section_ref: Option<String>,
        parent_line: Option<usize>,
        parent_ref: Option<String>,
        list_member_line: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        list_ref: Option<String>,
        position: Option<Position>,
    },
    /// Copy the full source subtree unchanged, including completed children.
    CopyTask {
        id: String,
        source: String,
        line: usize,
        heading_line: Option<usize>,
        section_ref: Option<String>,
        parent_line: Option<usize>,
        parent_ref: Option<String>,
        list_member_line: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        list_ref: Option<String>,
        position: Option<Position>,
    },
    /// Omit fields to preserve them. Text replaces the entire first-line body including tags and dates.
    /// A marker change requires expected_marker. Position alone reorders siblings.
    UpdateTask {
        id: String,
        line: usize,
        text: Option<String>,
        marker: Option<char>,
        expected_marker: Option<char>,
        position: Option<Position>,
    },
    /// Move the complete subtree to a different list or parent.
    MoveTask {
        id: String,
        line: usize,
        heading_line: Option<usize>,
        section_ref: Option<String>,
        parent_line: Option<usize>,
        parent_ref: Option<String>,
        list_member_line: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        list_ref: Option<String>,
        position: Option<Position>,
    },
    /// Remove exactly this task and all descendants. Confirm the inclusive end line.
    RemoveTask {
        id: String,
        line: usize,
        expected_end_line: usize,
    },
}

/// Position among direct sibling headings. For before/after supply exactly one
/// original heading_line or earlier section_ref. After follows the entire subtree.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SectionPosition {
    First {},
    Last {},
    Before {
        heading_line: Option<usize>,
        section_ref: Option<String>,
    },
    After {
        heading_line: Option<usize>,
        section_ref: Option<String>,
    },
}

#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Position {
    First {},
    Last {},
    Before {
        task_line: Option<usize>,
        task_ref: Option<String>,
    },
    After {
        task_line: Option<usize>,
        task_ref: Option<String>,
    },
}

impl Operation {
    pub(crate) fn section_anchors(&self) -> [Option<usize>; 2] {
        let (parent, position) = match self {
            Self::Block { action, .. } => {
                return action.site().map_or([None, None], |s| s.anchors());
            }
            Self::EnsureSection {
                parent_heading_line,
                position,
                ..
            }
            | Self::MoveSection {
                parent_heading_line,
                position,
                ..
            } => (*parent_heading_line, position),
            Self::CreateTask {
                heading_line,
                parent_line,
                ..
            }
            | Self::CopyTask {
                heading_line,
                parent_line,
                ..
            }
            | Self::MoveTask {
                heading_line,
                parent_line,
                ..
            } => return [*heading_line, *parent_line],
            _ => return [None, None],
        };
        let anchor = match position {
            Some(
                SectionPosition::Before { heading_line, .. }
                | SectionPosition::After { heading_line, .. },
            ) => *heading_line,
            _ => None,
        };
        [parent, anchor]
    }

    pub(crate) fn destination_ref(&self) -> Option<&str> {
        match self {
            Self::Block { action, .. } => action.site().and_then(|s| s.section_ref.as_deref()),
            Self::Skipped {
                destination_ref, ..
            } => destination_ref.as_deref(),
            Self::CreateTask { section_ref, .. }
            | Self::CopyTask { section_ref, .. }
            | Self::MoveTask { section_ref, .. }
            | Self::EnsureSection { section_ref, .. } => section_ref.as_deref(),
            Self::MoveSection {
                parent_section_ref, ..
            } => parent_section_ref.as_deref(),
            _ => None,
        }
    }

    /// Preserve section cleanup dependencies even when the entire group is skipped.
    pub fn skip(&mut self, reason: String) {
        *self = Self::Skipped {
            id: self.id().to_owned(),
            destination_ref: self.destination_ref().map(str::to_owned),
            reason,
        };
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Metadata { id, .. }
            | Self::Block { id, .. }
            | Self::Skipped { id, .. }
            | Self::Patch { id, .. }
            | Self::CreateTask { id, .. }
            | Self::CopyTask { id, .. }
            | Self::UpdateTask { id, .. }
            | Self::EnsureSection { id, .. }
            | Self::UpdateSection { id, .. }
            | Self::RemoveSection { id, .. }
            | Self::MoveSection { id, .. }
            | Self::MoveTask { id, .. }
            | Self::RemoveTask { id, .. } => id,
        }
    }

    pub(crate) fn edited_line(&self) -> Option<usize> {
        match self {
            Self::UpdateTask { line, .. }
            | Self::MoveTask { line, .. }
            | Self::RemoveTask { line, .. } => Some(*line),
            _ => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub status: String,
    pub reason: Option<String>,
    /// Resulting line in the proposed revision, if any.
    pub line: Option<usize>,
    pub heading_level: Option<u8>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Preview {
    pub before_revision: String,
    pub after_revision: String,
    pub outcomes: Vec<Outcome>,
    /// Replace these exact bytes starting at the given zero-based byte offset.
    pub offset: usize,
    pub removed: String,
    pub inserted: String,
}

impl Operation {
    /// Original location for approval rules. The outcome gives the new location.
    pub fn original_line(&self) -> Option<usize> {
        match self {
            Self::Block { action, .. } => action.span().map(|s| *s.start()),
            Self::Patch { start_line, .. } => Some(*start_line),
            Self::UpdateSection { heading_line, .. } | Self::MoveSection { heading_line, .. } => {
                *heading_line
            }
            Self::RemoveSection { heading_line, .. } => Some(*heading_line),
            _ => self.edited_line(),
        }
    }

    /// Permissions for restoring the original content of a verified save.
    /// An empty result means the inverse has no public semantic equivalent.
    pub fn inverse_effects(&self, original: &obsidian_markdown::Structure) -> Vec<&'static str> {
        use crate::{
            blocks::Action as Block,
            metadata::{Action as Field, Change},
        };
        vec![match self {
            Self::RemoveSection {
                empty_only: true, ..
            } => "ensure_section",
            // A full tree restoration can reintroduce arbitrary nested content.
            Self::Skipped { .. } | Self::EnsureSection { .. } | Self::RemoveSection { .. } => {
                return vec![];
            }
            Self::CreateTask { .. } | Self::CopyTask { .. } => "remove_task",
            Self::RemoveTask { .. } => "create_task",
            Self::UpdateTask {
                marker: Some(marker),
                expected_marker: Some('x' | 'X'),
                text,
                position,
                ..
            } if !matches!(marker, 'x' | 'X') => {
                if text.is_some() || position.is_some() {
                    return vec!["complete_task", "update_task"];
                }
                "complete_task"
            }
            Self::UpdateTask { .. } => "update_task",
            Self::MoveTask { .. }
            | Self::UpdateSection { .. }
            | Self::MoveSection { .. }
            | Self::Patch { .. } => return self.effects(),
            Self::Block { action, .. } => match action.as_ref() {
                Block::Insert { .. } => "remove_block",
                Block::Remove { .. } => "insert_block",
                Block::Split { .. } => "merge_lists",
                Block::Merge { .. } => "split_list",
                Block::Update { .. } | Block::Move { .. } => return self.effects(),
            },
            Self::Metadata { action, .. } => match action {
                Field::Set { key, .. } if !original.frontmatter.properties.contains_key(key) => {
                    "remove_property"
                }
                Field::Set { .. } | Field::Remove { .. } => "set_property",
                Field::Rename { .. } => "rename_property",
                Field::List { add: true, .. } => "remove_property_value",
                Field::List { add: false, .. } => "add_property_value",
                Field::Names { tags, edit } => match (tags, edit) {
                    (true, Change::Add(_)) => "remove_tag",
                    (true, Change::Remove(_)) => "add_tag",
                    (false, Change::Add(_)) => "remove_alias",
                    (false, Change::Remove(_)) => "add_alias",
                    (_, Change::Rename(..)) => return self.effects(),
                },
            },
        }]
    }

    /// Effective permissions after compilation, including implicit deletion.
    pub fn effects(&self) -> Vec<&'static str> {
        use crate::{
            blocks::Action as Block,
            metadata::{Action as Field, Change},
        };
        vec![match self {
            Self::Skipped { .. } => return vec![],
            Self::CreateTask { .. } => "create_task",
            Self::CopyTask { .. } => "copy_task",
            Self::RemoveTask { .. } => "remove_task",
            Self::MoveTask { .. } => "move_task",
            Self::UpdateTask {
                marker: Some('x' | 'X'),
                expected_marker,
                text,
                position,
                ..
            } if !matches!(expected_marker, Some('x' | 'X')) => {
                if text.is_some() || position.is_some() {
                    return vec!["complete_task", "update_task"];
                }
                "complete_task"
            }
            Self::UpdateTask { .. } => "update_task",
            Self::EnsureSection { .. } => "ensure_section",
            Self::UpdateSection { .. } => "update_section",
            Self::MoveSection { .. } => "move_section",
            Self::RemoveSection {
                empty_only: true, ..
            } => "remove_empty_section",
            Self::RemoveSection { .. } => "remove_section",
            Self::Patch { .. } => "patch",
            Self::Block { action, .. } => match action.as_ref() {
                Block::Insert { .. } => "insert_block",
                Block::Update { .. } => "update_block",
                Block::Remove { .. } => "remove_block",
                Block::Move { .. } => "move_block",
                Block::Split { .. } => "split_list",
                Block::Merge { .. } => "merge_lists",
            },
            Self::Metadata { action, .. } => match action {
                Field::Set { .. } => "set_property",
                Field::Remove { .. } => "remove_property",
                Field::Rename { .. } => "rename_property",
                Field::List { add: true, .. } => "add_property_value",
                Field::List { add: false, .. } => "remove_property_value",
                Field::Names { tags, edit } => match (tags, edit) {
                    (true, Change::Add(_)) => "add_tag",
                    (true, Change::Remove(_)) => "remove_tag",
                    (true, Change::Rename(..)) => "rename_tag",
                    (false, Change::Add(_)) => "add_alias",
                    (false, Change::Remove(_)) => "remove_alias",
                    (false, Change::Rename(..)) => "rename_alias",
                },
            },
        }]
    }
}
