//! Public edit protocol. Only the compiler emits revision-pinned row operations.
use crate::{Note, Policy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub vault: String,
    /// Reuse only for retries of exactly the same request. Keys, operation IDs and source aliases
    /// use 1-80 ASCII letters, digits, dots, underscores or hyphens.
    pub idempotency_key: String,
    /// Optional self-reported correlation label for edit.status_changed and list_edit_changes.
    /// 1-80 ASCII letters, digits, dots, underscores or hyphens. Public to vault clients.
    /// Never put secrets here. This grants no permissions and need not be unique.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_reference: Option<String>,
    #[serde(default)]
    pub failure_policy: Policy,
    /// rebase_safe (default) checks a saved writer block snapshot at preview.
    /// strict rejects stale inputs. preview_only prevents queuing a rebased preview.
    #[serde(default)]
    pub conflict_policy: ConflictPolicy,
    /// Existing note to edit. Use its path and revision from writer block discovery.
    pub destination: Note,
    /// Up to eight read-only notes in this vault keyed by your own short aliases.
    /// For example {"prev":{"path":"Yesterday.md","revision":"SOURCE_REV"}}.
    /// Each copy_task.source is an alias such as "prev", never the path itself.
    #[serde(default)]
    pub sources: BTreeMap<String, Note>,
    /// Prefer task and section operations. Each object needs an op and a unique id.
    /// For copy_task use source, target {block_ref} from that source task, and destination
    /// {kind, block_ref} from the receiving note (list, section or task), or {kind:"root"}.
    /// Optional position uses {kind:"first"} or {kind:"last"} (default), or
    /// {kind:"before"|"after", block_ref} with a sibling in the receiving note.
    /// Check get_edit_policy for writable keys. Protected content, including templates,
    /// code and HTML, cannot be edited. Use literal ![[path.png]] or ![alt](path.png)
    /// for existing vault rasters, or Markdown base64 image data URIs up to 16 KiB.
    /// Only with allow_remote_images may you embed literal Markdown raster URLs from remoteImages.
    /// No queries, fragments or credentials. Apply fetches and analyzes bytes. Private hosts require human review.
    /// Only with review_videos may you embed ![](https://youtu.be/VIDEO_ID) with no other parameters.
    #[schemars(length(min = 1, max = 64))]
    pub operations: Vec<Edit>,
    // The proposal router extracts per-operation labels before splitting by note.
    // Preserve them in the private journal and idempotency digest.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(skip)]
    pub atomic_groups: BTreeMap<String, String>,
}

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum ConflictPolicy {
    Strict,
    #[default]
    RebaseSafe,
    PreviewOnly,
}

/// Select one original block by block_ref, native block_id or unique content_hash.
/// A content_hash alongside an ID or reference also requires an unchanged subtree.
/// Use operation_ref alone for earlier results in destinations, sibling
/// positions or the target of update_section and move_section.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    pub block_ref: Option<String>,
    pub block_id: Option<String>,
    pub content_hash: Option<String>,
    /// Earlier result ID only. As a target, valid exclusively for update_section and move_section.
    pub operation_ref: Option<String>,
}

// Keep one wire decoder so best_effort can report an invalid reference on
// its operation instead of failing deserialization of the entire request.
struct OriginalSelector;

fn confirmed_section(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut schema = OriginalSelector::json_schema(generator);
    schema.insert("required".into(), serde_json::json!(["content_hash"]));
    schema.get_mut("properties").unwrap()["content_hash"] = serde_json::json!({"type":"string"});
    schema
}

impl JsonSchema for OriginalSelector {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "OriginalSelector".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = Selector::json_schema(generator);
        schema
            .get_mut("properties")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("operation_ref");
        schema.insert(
            "description".into(),
            "Select a block in the pinned input by block_ref, block_id or unique content_hash. Add content_hash to confirm a subtree.".into(),
        );
        schema
    }
}

/// Root or section for a heading. Tasks can also select an existing list
/// or a parent task. Prefer list when prose separates groups of checkboxes.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Destination {
    Root {},
    Section(Selector),
    List(Selector),
    Task(Selector),
}

/// Position among direct siblings. After follows the anchor's whole subtree.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Placement {
    First {},
    Last {},
    Before(Selector),
    After(Selector),
}

/// One plain paragraph or an unordered checkbox list. Use create_task for individual tasks.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockContent {
    Paragraph {
        text: String,
    },
    List {
        #[schemars(length(min = 1, max = 64))]
        tasks: Vec<NewTask>,
    },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewTask {
    pub text: String,
    pub marker: Option<char>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(inline)]
pub enum Edit {
    /// Set a top-level YAML property to a typed JSON value. Null is distinct from removal.
    SetProperty {
        id: String,
        key: String,
        value: serde_json::Value,
    },
    /// Remove a top-level YAML property. Missing keys are unchanged. Removing the last field also clears bare delimiters when the writer can verify it created the header.
    RemoveProperty { id: String, key: String },
    /// Rename a top-level YAML key without overwriting another property.
    RenameProperty {
        id: String,
        key: String,
        new_key: String,
    },
    /// Append a unique typed item to a list. A missing field becomes a list. Use add_tag or add_alias for those fields.
    AddPropertyValue {
        id: String,
        key: String,
        value: serde_json::Value,
    },
    /// Remove matching items by exact JSON equality. Use remove_tag or remove_alias for those fields.
    RemovePropertyValue {
        id: String,
        key: String,
        value: serde_json::Value,
    },
    /// Add one frontmatter tag with optional leading #. Inline hashtags stay unchanged.
    AddTag { id: String, tag: String },
    /// Remove one exact frontmatter tag ignoring case. Subtags and inline hashtags stay untouched.
    RemoveTag { id: String, tag: String },
    /// Rename one frontmatter tag. Excludes inline hashtags and descendant tags.
    RenameTag {
        id: String,
        tag: String,
        new_tag: String,
    },
    /// Add a unique note alias to frontmatter.
    AddAlias { id: String, alias: String },
    /// Remove a case-sensitive note alias from frontmatter.
    RemoveAlias { id: String, alias: String },
    /// Rename a note alias without rewriting links.
    RenameAlias {
        id: String,
        alias: String,
        new_alias: String,
    },
    /// Insert a paragraph or task list in the root or a section. Position is relative to a direct paragraph or list. Defaults to last.
    InsertBlock {
        id: String,
        block: BlockContent,
        destination: Destination,
        position: Option<Placement>,
    },
    /// Replace an original paragraph, preserving its inline native ID.
    /// For a new paragraph set the final text on insert_block.
    UpdateBlock {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        text: String,
    },
    /// Move an entire paragraph or top-level task list and all descendants to the root or a section.
    MoveBlock {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        destination: Destination,
        position: Option<Placement>,
    },
    /// Delete one paragraph or full task list. Requires target.content_hash.
    RemoveBlock {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
    },
    /// Split a top-level task list before a direct member. Optional text becomes a separating paragraph. Otherwise the second list uses another bullet. Returns the second list.
    SplitList {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        #[schemars(with = "OriginalSelector")]
        before: Selector,
        text: Option<String>,
    },
    /// Merge adjacent top-level task lists into the first list's bullet style. Only whitespace may separate them unless separator explicitly identifies and confirms the intervening paragraph with its content_hash.
    MergeLists {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        #[schemars(with = "OriginalSelector")]
        second: Selector,
        #[schemars(with = "Option<OriginalSelector>")]
        separator: Option<Selector>,
    },
    /// Insert in the specified list, section, root or parent task. Defaults to last.
    /// A task with 🏁 delete or [onCompletion:: delete] cannot start completed.
    CreateTask {
        id: String,
        text: String,
        marker: Option<char>,
        destination: Destination,
        position: Option<Placement>,
    },
    /// Copy the source task and its entire subtree using the source note's selector.
    CopyTask {
        id: String,
        /// Key in sources, not a file path.
        source: String,
        /// Select a task in the source note. Copying its parent also copies all subtasks.
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        /// Placement in the receiving note. Use a list for a specific group or a task for a new child.
        #[schemars(schema_with = "Destination::json_schema")]
        destination: Destination,
        position: Option<Placement>,
    },
    /// Update an original task's first-line body, change marker with expected_marker, or reorder within the list.
    /// For new tasks set final text, marker and position on create_task.
    /// Completing (x or X) a task with 🏁 delete or [onCompletion:: delete] removes it.
    /// Include target.content_hash as for remove_task. Move or remove subtasks first.
    /// Do not add delete on completion to an already completed task.
    UpdateTask {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        text: Option<String>,
        marker: Option<char>,
        expected_marker: Option<char>,
        position: Option<Placement>,
    },
    /// Move the complete unchanged subtree.
    MoveTask {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
        destination: Destination,
        position: Option<Placement>,
    },
    /// Confirm deletion of the entire subtree by including target.content_hash.
    RemoveTask {
        id: String,
        #[schemars(with = "OriginalSelector")]
        target: Selector,
    },
    /// Reuse a unique direct child or create one. Position affects creation only.
    EnsureSection {
        id: String,
        title: String,
        destination: Destination,
        level: Option<u8>,
        position: Option<Placement>,
    },
    /// Rename only the heading. Does not rewrite links.
    UpdateSection {
        id: String,
        target: Selector,
        title: String,
    },
    /// Move the whole section. Omit destination to reorder siblings.
    MoveSection {
        id: String,
        target: Selector,
        destination: Option<Destination>,
        position: Option<Placement>,
    },
    /// Delete an original heading and every descendant, including tasks and prose. Requires target.content_hash for the entire section. Protected content blocks removal.
    RemoveSection {
        id: String,
        #[schemars(schema_with = "confirmed_section")]
        target: Selector,
    },
    /// Delete an original heading only if its body is blank and has no subheadings. Requires target.content_hash. Never falls back to remove_section.
    RemoveEmptySection {
        id: String,
        #[schemars(schema_with = "confirmed_section")]
        target: Selector,
    },
    /// Last resort for exact body text. Requires allow_patches in get_edit_policy for this vault. Prefer semantic operations.
    /// A patch has no semantic conflict resolution. No relocation on stale input. Use target plus zero-based line_offset
    /// within one paragraph, or start_line for a raw cross-block patch.
    Patch {
        id: String,
        #[schemars(with = "Option<OriginalSelector>")]
        target: Option<Selector>,
        line_offset: Option<usize>,
        start_line: Option<usize>,
        #[schemars(length(min = 1, max = 128))]
        old_lines: Vec<String>,
        #[schemars(length(max = 128))]
        new_lines: Vec<String>,
    },
}

impl Edit {
    pub fn id(&self) -> &str {
        match self {
            Self::SetProperty { id, .. }
            | Self::RemoveProperty { id, .. }
            | Self::RenameProperty { id, .. }
            | Self::AddPropertyValue { id, .. }
            | Self::RemovePropertyValue { id, .. }
            | Self::AddTag { id, .. }
            | Self::RemoveTag { id, .. }
            | Self::RenameTag { id, .. }
            | Self::AddAlias { id, .. }
            | Self::RemoveAlias { id, .. }
            | Self::RenameAlias { id, .. }
            | Self::InsertBlock { id, .. }
            | Self::UpdateBlock { id, .. }
            | Self::MoveBlock { id, .. }
            | Self::RemoveBlock { id, .. }
            | Self::SplitList { id, .. }
            | Self::MergeLists { id, .. }
            | Self::CreateTask { id, .. }
            | Self::CopyTask { id, .. }
            | Self::UpdateTask { id, .. }
            | Self::MoveTask { id, .. }
            | Self::RemoveTask { id, .. }
            | Self::EnsureSection { id, .. }
            | Self::UpdateSection { id, .. }
            | Self::RemoveSection { id, .. }
            | Self::RemoveEmptySection { id, .. }
            | Self::MoveSection { id, .. }
            | Self::Patch { id, .. } => id,
        }
    }
    pub(crate) fn destination_ref(&self) -> Option<&str> {
        match self {
            Self::InsertBlock {
                destination: Destination::Section(s),
                ..
            }
            | Self::MoveBlock {
                destination: Destination::Section(s),
                ..
            }
            | Self::CreateTask {
                destination: Destination::Section(s),
                ..
            }
            | Self::CopyTask {
                destination: Destination::Section(s),
                ..
            }
            | Self::MoveTask {
                destination: Destination::Section(s),
                ..
            }
            | Self::EnsureSection {
                destination: Destination::Section(s),
                ..
            }
            | Self::MoveSection {
                destination: Some(Destination::Section(s)),
                ..
            } => s.operation_ref.as_deref(),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
pub struct Resolution {
    pub rebased: bool,
    pub conflict_policy: ConflictPolicy,
    pub revisions: Vec<Revision>,
    pub locations: Vec<Location>,
    /// Operation ID to proposal-wide atomic_group, for this destination.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub atomic_groups: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct Revision {
    /// Null for the destination, otherwise the source alias.
    pub source: Option<String>,
    pub original_revision: String,
    pub resolved_revision: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct Location {
    pub operation: String,
    pub role: String,
    pub original_line: usize,
    pub resolved_line: usize,
    pub resolved_ref: String,
}
