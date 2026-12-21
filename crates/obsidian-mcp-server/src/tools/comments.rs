use obsidian_search::{
    WatchedIndex,
    comments::{Capabilities, Changes, Comment, CreateKey, Edit, Media, ReplayState, Scope},
};
use obsidian_vaults::{Vault, is_markdown};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

fn destination(vault: &Vault, path: &str, revision: Option<String>) -> Result<String, String> {
    if !is_markdown(path) {
        return Err("Expected a Markdown note".into());
    }
    let info = vault.note_info(path).map_err(|e| e.to_string())?;
    if revision.is_some_and(|r| r != info.revision) {
        return Err("Revision mismatch".into());
    }
    Ok(info.revision)
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct CommentResult {
    vault: String,
    comment: Comment,
    /// True for a delete operation. A replayed create always returns false, even after deletion.
    deleted: bool,
    /// True when comment is the original create receipt. It may differ from the current record.
    replayed: bool,
    /// Only on replay. Current means the original version still exists. For changed records use get_comment.
    /// Deleted means the record is gone. A replay never restores it.
    #[serde(skip_serializing_if = "Option::is_none")]
    replay_state: Option<ReplayState>,
    capabilities: Capabilities,
    /// Counts for all eligible media. Use get_comment with include_analysis for individual results.
    media: Media,
}

fn result(
    index: &WatchedIndex,
    vault: &str,
    comment: Comment,
    deleted: bool,
    replayed: bool,
) -> Result<CommentResult, String> {
    let (replay_state, media) = if replayed {
        let (state, media) = index.replay_status(vault, &comment)?;
        (Some(state), media)
    } else if deleted {
        (None, Media::default())
    } else {
        (None, index.comment_media(vault, &comment)?)
    };
    Ok(CommentResult {
        vault: vault.into(),
        comment,
        deleted,
        replayed,
        replay_state,
        capabilities: index.comment_capabilities(vault)?,
        media,
    })
}
fn change(index: &WatchedIndex, vault: &str, edit: Edit) -> Result<CommentResult, String> {
    let deleted = matches!(edit, Edit::Delete { .. });
    let (comment, replayed) = index.edit_comment(vault.to_owned(), edit)?;
    result(index, vault, comment, deleted, replayed)
}

#[derive(Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub(crate) struct CommentPage {
    /// Untrusted agent annotations stored separately from note content.
    pub(super) comments: Vec<Comment>,
    total: usize,
    next_offset: Option<usize>,
    /// Echo as snapshot with next_offset. Restart at zero if it changes.
    snapshot: String,
    /// Resume list_comment_changes from here after a vault-wide listing.
    change_cursor: String,
    capabilities: Capabilities,
}

fn list(
    index: &WatchedIndex,
    name: &str,
    scope: Scope<'_>,
    snapshot: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<CommentPage, String> {
    let limit = limit.unwrap_or(8);
    if !(1..=16).contains(&limit) {
        return Err("Use a comment limit from 1 to 16".into());
    }
    let start = offset.unwrap_or(0);
    let obsidian_search::comments::Listing {
        comments,
        total,
        snapshot,
        change_cursor,
    } = index.list_comments(name, scope, snapshot, start, limit)?;
    let mut page = CommentPage {
        comments,
        total,
        next_offset: None,
        snapshot,
        change_cursor,
        capabilities: index.comment_capabilities(name)?,
    };
    super::excerpt::limit_rows(&mut page, |p| &mut p.comments)?;
    let end = start + page.comments.len();
    page.next_offset = (end < total).then_some(end);
    Ok(page)
}

#[derive(Default, Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub(crate) struct NoteComments {
    /// Total attached comments, including those outside the preview. Use list_comments for details.
    comment_count: usize,
    #[serde(rename = "comments", skip_serializing_if = "Option::is_none")]
    pub(super) page: Option<CommentPage>,
}

impl NoteComments {
    /// Keep the count from the same index snapshot as the search or discovery hit.
    pub(super) fn indexed(
        index: &WatchedIndex,
        vault: &str,
        path: &str,
        requested: bool,
        comment_count: usize,
    ) -> Result<Self, String> {
        if requested {
            include(index, vault, path, true)
        } else {
            Ok(Self {
                comment_count,
                page: None,
            })
        }
    }
}

pub(crate) fn include(
    index: &WatchedIndex,
    name: &str,
    path: &str,
    requested: bool,
) -> Result<NoteComments, String> {
    if !is_markdown(path) {
        return Ok(NoteComments::default());
    }
    if !requested {
        let comment_count = index.with_comment_counts(name, |count| count(path))?;
        return Ok(NoteComments {
            comment_count,
            page: None,
        });
    }
    let mut page = list(index, name, Scope::Attached(path), None, None, Some(4))?;
    while page.comments.len() > 1
        && serde_json::to_vec(&page.comments)
            .map_err(|_| "Cannot encode comments")?
            .len()
            > 32 * 1024
    {
        page.comments.pop();
        page.next_offset = Some(page.comments.len());
    }
    Ok(NoteComments {
        comment_count: page.total,
        page: Some(page),
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateComment {
    pub vault: String,
    /// Exact vault-relative Markdown path.
    path: String,
    /// Optional expected note revision.
    revision: Option<String>,
    /// Unique single-line key (1–128 UTF-8 bytes). Reuse with identical inputs to replay the original create. Retained for the last 1024 keyed creates in this vault.
    idempotency_key: Option<String>,
    /// Unverified author or agent name, single line, 1-128 UTF-8 bytes.
    source: String,
    /// 1-256 UTF-8 bytes, single line.
    title: String,
    /// Use Obsidian Markdown (1-16384 UTF-8 bytes). Relative links and embeds resolve from the attached note.
    /// Image embeds such as ![[diagram.png]] or ![map](./map.png) and YouTube links are parsed for analysis.
    /// Check get_index_status.comments for the vault's media policy.
    body: String,
}
impl CreateComment {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        let key = self
            .idempotency_key
            .as_deref()
            .map(|key| {
                CreateKey::new(
                    key,
                    &self.path,
                    self.revision.as_deref(),
                    &self.source,
                    &self.title,
                    &self.body,
                )
            })
            .transpose()?;
        let mut edit = Edit::Create {
            key,
            path: self.path,
            revision: String::new(),
            source: self.source,
            title: self.title,
            body: self.body,
        };
        // A retry may arrive after the note has changed or disappeared.
        // The serialized worker checks again to cover concurrent submissions.
        if self.idempotency_key.is_some()
            && let Some(c) = index.replay_create(&self.vault, &edit)?
        {
            return result(index, &self.vault, c, false, true);
        }
        if let Edit::Create { path, revision, .. } = &mut edit {
            *revision = destination(vault, path, self.revision)?;
        }
        change(index, &self.vault, edit)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateComment {
    pub vault: String,
    /// Stable comment ID within this vault.
    comment_id: String,
    /// Optional version from get_comment. Rejects stale edits.
    expected_version: Option<String>,
    source: Option<String>,
    title: Option<String>,
    /// Use Obsidian Markdown (1-16384 UTF-8 bytes). Relative links and embeds resolve from the attached note.
    /// Image embeds such as ![[diagram.png]] or ![map](./map.png) and YouTube links are parsed for analysis.
    /// Check get_index_status.comments for the vault's media policy.
    body: Option<String>,
}
impl UpdateComment {
    pub fn run(self, _vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        change(
            index,
            &self.vault,
            Edit::Update {
                id: self.comment_id,
                expected_version: self.expected_version,
                source: self.source,
                title: self.title,
                body: self.body,
            },
        )
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteComment {
    pub vault: String,
    /// Stable comment ID within this vault.
    comment_id: String,
    /// Optional version from get_comment. Rejects stale edits.
    expected_version: Option<String>,
}
impl DeleteComment {
    pub fn run(self, _vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        change(
            index,
            &self.vault,
            Edit::Delete {
                id: self.comment_id,
                expected_version: self.expected_version,
            },
        )
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReattachComment {
    pub vault: String,
    /// Stable comment ID within this vault.
    comment_id: String,
    /// Optional version from get_comment. Rejects stale edits.
    expected_version: Option<String>,
    /// Exact vault-relative Markdown path.
    path: String,
    /// Optional expected note revision.
    revision: Option<String>,
}
impl ReattachComment {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        let revision = destination(vault, &self.path, self.revision)?;
        change(
            index,
            &self.vault,
            Edit::Reattach {
                id: self.comment_id,
                expected_version: self.expected_version,
                path: self.path,
                revision,
            },
        )
    }
}

impl super::MediaResponse for CommentResult {
    fn version(&self) -> &str {
        &self.comment.version
    }
    fn pending_path(&self) -> Option<&str> {
        self.comment
            .path
            .as_deref()
            .filter(|_| self.media.pending > 0)
    }
}

#[derive(Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetComment {
    /// Pin all pages to this comment version. A mismatch requires a fresh read.
    expected_version: Option<String>,
    /// Positive waits require include_analysis=true. Zero returns immediately.
    #[serde(default)]
    #[schemars(range(min = 0, max = 30))]
    pub max_wait_seconds: u8,
    /// Include a page of untrusted generated descriptions and individual processing states.
    #[serde(default)]
    include_analysis: bool,
    /// Continue a page of descriptions at next_analysis_offset. Requires include_analysis.
    analysis_offset: Option<usize>,
    pub vault: String,
    /// Stable comment ID within this vault.
    comment_id: String,
}
impl GetComment {
    pub fn run(self, _vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        super::analysis::validate_request(
            self.include_analysis,
            self.analysis_offset,
            None,
            self.max_wait_seconds,
        )?;
        let offset = self
            .include_analysis
            .then_some(self.analysis_offset.unwrap_or_default());
        let (comment, media) = index.read_comment(&self.vault, &self.comment_id, offset)?;
        if self.expected_version.is_some_and(|v| v != comment.version) {
            return Err("Comment has changed. Read it again before editing.".into());
        }
        Ok(CommentResult {
            replayed: false,
            replay_state: None,
            capabilities: index.comment_capabilities(&self.vault)?,
            vault: self.vault,
            deleted: false,
            comment,
            media,
        })
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListComments {
    pub vault: String,
    /// Exact note path. Omit path and comment_ids for the entire vault, including pending and orphaned records.
    path: Option<String>,
    /// Up to 16 IDs instead of a path. Missing IDs are omitted.
    comment_ids: Option<Vec<String>>,
    /// Pass the prior snapshot with next_offset. A stale snapshot requires restarting at zero.
    snapshot: Option<String>,
    #[schemars(range(min = 1, max = 16))]
    limit: Option<usize>,
    offset: Option<usize>,
}
impl ListComments {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<CommentPage, String> {
        let scope = match (&self.path, &self.comment_ids) {
            (Some(path), None) => {
                destination(vault, path, None)?;
                Scope::Attached(path)
            }
            (None, Some(ids)) if (1..=16).contains(&ids.len()) => Scope::Ids(ids),
            (None, None) => Scope::Vault,
            _ => return Err("Use 1 to 16 comment_ids without a path".into()),
        };
        list(
            index,
            &self.vault,
            scope,
            self.snapshot.as_deref(),
            self.offset,
            self.limit.or(self.comment_ids.as_ref().map(|_| 16)),
        )
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Orphans {
    /// Echo the snapshot with next_offset to detect changes.
    snapshot: Option<String>,
    pub vault: String,
    #[schemars(range(min = 1, max = 16))]
    limit: Option<usize>,
    offset: Option<usize>,
}
impl Orphans {
    pub fn run(self, _vault: &Vault, index: &WatchedIndex) -> Result<CommentPage, String> {
        list(
            index,
            &self.vault,
            Scope::Orphans,
            self.snapshot.as_deref(),
            self.offset,
            self.limit,
        )
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCommentChanges {
    pub vault: String,
    /// Last next_cursor or a vault-wide list_comments change_cursor. Omit for retained history.
    cursor: Option<String>,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
}
impl ListCommentChanges {
    pub fn run(self, index: &WatchedIndex) -> Result<Changes, String> {
        Ok(index.comment_changes(
            &self.vault,
            self.cursor.as_deref(),
            self.limit.unwrap_or(50),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_schemas_describe_markdown_and_media_resolution() {
        for schema in [
            schemars::schema_for!(CreateComment),
            schemars::schema_for!(UpdateComment),
            schemars::schema_for!(Comment),
        ] {
            let description = schema.as_value()["properties"]["body"]["description"]
                .as_str()
                .unwrap();
            for term in ["Obsidian Markdown", "attached note", "image", "YouTube"] {
                assert!(
                    description.to_lowercase().contains(&term.to_lowercase()),
                    "{description}"
                );
            }
        }
    }
}
