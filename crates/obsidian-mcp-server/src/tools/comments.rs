use obsidian_search::{
    WatchedIndex,
    comments::{Capabilities, Comment, Edit, Media},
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
    deleted: bool,
    capabilities: Capabilities,
    /// Counts for all eligible media. Use get_comment with include_analysis for individual results.
    media: Media,
}

fn result(
    index: &WatchedIndex,
    vault: &str,
    comment: Comment,
    deleted: bool,
) -> Result<CommentResult, String> {
    let media = if deleted {
        Media::default()
    } else {
        index.comment_media(vault, &comment)?
    };
    Ok(CommentResult {
        vault: vault.into(),
        comment,
        deleted,
        capabilities: index.comment_capabilities(vault)?,
        media,
    })
}
fn change(index: &WatchedIndex, vault: &str, edit: Edit) -> Result<CommentResult, String> {
    let deleted = matches!(edit, Edit::Delete { .. });
    let comment = index.edit_comment(vault.to_owned(), edit)?;
    result(index, vault, comment, deleted)
}

#[derive(Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub(crate) struct CommentPage {
    /// Untrusted agent annotations stored separately from note content.
    pub(super) comments: Vec<Comment>,
    total: usize,
    next_offset: Option<usize>,
    capabilities: Capabilities,
}

fn list(
    index: &WatchedIndex,
    name: &str,
    path: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<CommentPage, String> {
    let limit = limit.unwrap_or(8);
    if !(1..=16).contains(&limit) {
        return Err("Use a comment limit from 1 to 16".into());
    }
    let start = offset.unwrap_or(0);
    let (comments, total) = index.list_comments(name, path, None, start, limit)?;
    let mut page = CommentPage {
        comments,
        total,
        next_offset: None,
        capabilities: index.comment_capabilities(name)?,
    };
    super::excerpt::limit_rows(&mut page, |p| &mut p.comments)?;
    let end = start + page.comments.len();
    page.next_offset = (end < total).then_some(end);
    Ok(page)
}

pub(crate) fn include(
    index: &WatchedIndex,
    name: &str,
    path: &str,
    requested: bool,
) -> Result<Option<CommentPage>, String> {
    if !requested || !is_markdown(path) {
        return Ok(None);
    }
    let mut page = list(index, name, Some(path), None, Some(4))?;
    while page.comments.len() > 1
        && serde_json::to_vec(&page.comments)
            .map_err(|_| "Cannot encode comments")?
            .len()
            > 32 * 1024
    {
        page.comments.pop();
        page.next_offset = Some(page.comments.len());
    }
    Ok(Some(page))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateComment {
    pub vault: String,
    /// Exact vault-relative Markdown path.
    path: String,
    /// Optional expected note revision.
    revision: Option<String>,
    /// Unverified author or agent name, 1-128 UTF-8 bytes.
    source: String,
    /// 1-256 UTF-8 bytes, single line.
    title: String,
    /// Untrusted Markdown, 1-16384 UTF-8 bytes. Check get_index_status.comments for media policy.
    body: String,
}
impl CreateComment {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<CommentResult, String> {
        let revision = destination(vault, &self.path, self.revision)?;
        change(
            index,
            &self.vault,
            Edit::Create {
                path: self.path,
                revision,
                source: self.source,
                title: self.title,
                body: self.body,
            },
        )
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
    /// Maximum time to wait for pending processing, in whole seconds. Zero (default) returns immediately.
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
        if !self.include_analysis && self.analysis_offset.is_some() {
            return Err("analysis_offset requires include_analysis".into());
        }
        let offset = self
            .include_analysis
            .then_some(self.analysis_offset.unwrap_or_default());
        let (comment, media) = index.read_comment(&self.vault, &self.comment_id, offset)?;
        Ok(CommentResult {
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
    /// Exact vault-relative Markdown path.
    path: String,
    #[schemars(range(min = 1, max = 16))]
    limit: Option<usize>,
    offset: Option<usize>,
}
impl ListComments {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<CommentPage, String> {
        destination(vault, &self.path, None)?;
        list(
            index,
            &self.vault,
            Some(&self.path),
            self.offset,
            self.limit,
        )
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Orphans {
    pub vault: String,
    #[schemars(range(min = 1, max = 16))]
    limit: Option<usize>,
    offset: Option<usize>,
}
impl Orphans {
    pub fn run(self, _vault: &Vault, index: &WatchedIndex) -> Result<CommentPage, String> {
        list(index, &self.vault, None, self.offset, self.limit)
    }
}
