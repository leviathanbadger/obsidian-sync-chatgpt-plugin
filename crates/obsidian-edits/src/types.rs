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

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub path: String,
    /// Exact revision from list_tasks or get_outline.
    pub revision: String,
}

#[derive(Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    #[default]
    AllOrNothing,
    BestEffort,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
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
    /// Select a unique direct child or append a new heading. Use parent_heading_line 0 for root.
    EnsureSection {
        id: String,
        title: String,
        parent_heading_line: Option<usize>,
        section_ref: Option<String>,
        level: Option<u8>,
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
        position: Option<Position>,
    },
    /// Remove exactly this task and all descendants. Confirm the inclusive end line.
    RemoveTask {
        id: String,
        line: usize,
        expected_end_line: usize,
    },
}

#[derive(Deserialize, Serialize, JsonSchema)]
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
    pub fn id(&self) -> &str {
        match self {
            Self::Patch { id, .. }
            | Self::CreateTask { id, .. }
            | Self::CopyTask { id, .. }
            | Self::UpdateTask { id, .. }
            | Self::EnsureSection { id, .. }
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
