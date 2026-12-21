use super::analysis::{Source, Sources};
use super::page::Page;
use obsidian_search::{
    WatchedIndex,
    links::{LinkItem, Neighborhood, Resolution},
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveLink {
    pub vault: String,
    /// One Wiki link, Markdown link, embed or bare destination such as Plan#Next.
    link: String,
    /// Exact indexed Markdown path for relative links and same-note fragments.
    source_path: Option<String>,
    /// Optional indexed revision of source_path.
    revision: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Resolved {
    vault: String,
    #[serde(flatten)]
    resolution: Resolution,
}

impl ResolveLink {
    pub fn run(self, index: &WatchedIndex) -> Result<Resolved, String> {
        let resolution = index.with_links(&self.vault, |v| {
            v.resolve(
                self.source_path.as_deref(),
                &self.link,
                self.revision.as_deref(),
            )
        })?;
        Ok(Resolved {
            vault: self.vault,
            resolution,
        })
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListLinks {
    pub vault: String,
    /// Exact indexed note path. Backlinks also accept a visible attachment path.
    path: String,
    /// Check the indexed revision of the specified note.
    revision: Option<String>,
    /// Number of occurrences per page, default 20.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Pass next_cursor from the same direction, vault, path and revision.
    cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Links {
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_count: Option<usize>,
    vault: String,
    path: String,
    revision: Option<String>,
    links: Vec<LinkItem>,
    next_cursor: Option<String>,
}

impl ListLinks {
    pub fn run(self, index: &WatchedIndex, incoming: bool) -> Result<Links, String> {
        let page = Page::start(
            index,
            &self.vault,
            ("links", incoming, &self.path, &self.revision),
            self.cursor.as_deref(),
        )?;
        let batch = index.with_links(&self.vault, |v| {
            v.links(
                &self.path,
                self.revision.as_deref(),
                incoming,
                page.offset,
                self.limit.unwrap_or(20),
            )
        })?;
        let next_cursor = page.finish(batch.links.len(), batch.more)?;
        Ok(Links {
            comment_count: batch.comment_count,
            vault: self.vault,
            path: self.path,
            revision: batch.revision,
            links: batch.links,
            next_cursor,
        })
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetNoteContext {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Exact indexed Markdown path.
    path: String,
    /// Optional indexed revision of path.
    revision: Option<String>,
    /// Maximum characters each for the note and each neighbor, default 320. Total cap 256 KiB.
    #[schemars(range(min = 1, max = 4096))]
    excerpt_length: Option<usize>,
    /// Maximum distinct direct neighbors, default 8.
    #[schemars(range(min = 1, max = 20))]
    limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct NoteContext {
    #[serde(flatten)]
    pub comments: super::comments::NoteComments,
    vault: String,
    path: String,
    #[serde(flatten)]
    context: Neighborhood,
}

impl GetNoteContext {
    pub fn run(self, index: &WatchedIndex) -> Result<NoteContext, String> {
        let context = index.with_links(&self.vault, |v| {
            v.context_with_excerpt(
                &self.path,
                self.revision.as_deref(),
                self.limit.unwrap_or(8),
                self.excerpt_length,
            )
        })?;
        let mut response = NoteContext {
            comments: super::comments::include(
                index,
                &self.vault,
                &self.path,
                self.include_comments,
            )?,
            vault: self.vault,
            path: self.path,
            context,
        };
        if super::excerpt::limit_rows(&mut response, |r| &mut r.context.neighbors)? {
            response.context.more_neighbors = true;
        }
        Ok(response)
    }
}

impl Sources for NoteContext {
    const LIMIT_EXCERPTS: bool = true;
    fn sources(&self, vault: &str) -> Vec<Source> {
        vec![Source::new(
            vault,
            &self.path,
            &self.context.revision,
            &self.comments,
        )]
    }
}
