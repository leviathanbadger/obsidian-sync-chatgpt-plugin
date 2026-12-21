use super::analysis::{Source, Sources};
use super::{page::Page, status::timestamp};
use obsidian_search::{Discovery, WatchedIndex};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindNotes {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Literal name, alias or vault-relative path fragment. Case and accents are ignored.
    #[schemars(length(min = 1, max = 512))]
    query: String,
    /// Page size, default 20.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Use next_cursor with the same vault and query.
    cursor: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRecentNotes {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Inclusive RFC 3339 modification timestamp with UTC offset or Z.
    since: Option<String>,
    /// Exclusive RFC 3339 modification timestamp with UTC offset or Z.
    before: Option<String>,
    /// Page size, default 20.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Use next_cursor with the same vault and time bounds.
    cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Notes {
    vault: String,
    notes: Vec<Note>,
    next_cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Note {
    #[serde(flatten)]
    pub comments: super::comments::NoteComments,
    path: String,
    /// YAML title, first H1 or filename stem.
    title: String,
    aliases: Vec<String>,
    /// UTC modification time of the local file or Headless replica.
    modified_at: String,
    revision: String,
    /// Invalid or excessive metadata was ignored.
    warning: Option<&'static str>,
}

impl FindNotes {
    pub fn run(self, index: &WatchedIndex) -> Result<Notes, String> {
        let page = Page::start(
            index,
            &self.vault,
            ("find", &self.query),
            self.cursor.as_deref(),
        )?;
        Notes::read(
            index,
            &self.vault,
            Discovery::Find(&self.query),
            page,
            self.limit,
            self.include_comments,
        )
    }
}

pub(super) fn bound(input: Option<&str>) -> Result<Option<SystemTime>, String> {
    input
        .map(|s| {
            s.parse::<jiff::Timestamp>()
                .ok()
                .and_then(|t| SystemTime::try_from(t).ok())
                .ok_or_else(|| {
                    "Use a timestamp with a UTC offset or Z, e.g. 2026-01-01T00:00:00Z".to_owned()
                })
        })
        .transpose()
}

impl ListRecentNotes {
    pub fn run(self, index: &WatchedIndex) -> Result<Notes, String> {
        let since = bound(self.since.as_deref())?;
        let before = bound(self.before.as_deref())?;
        let page = Page::start(
            index,
            &self.vault,
            ("recent", since, before),
            self.cursor.as_deref(),
        )?;
        Notes::read(
            index,
            &self.vault,
            Discovery::Recent { since, before },
            page,
            self.limit,
            self.include_comments,
        )
    }
}

impl Notes {
    fn read(
        index: &WatchedIndex,
        vault: &str,
        query: Discovery<'_>,
        page: Page<'_>,
        limit: Option<usize>,
        include_comments: bool,
    ) -> Result<Self, String> {
        let (items, more) = index.discover(vault, query, page.offset, limit.unwrap_or(20))?;
        let next_cursor = page.finish(items.len(), more)?;
        let notes = items
            .into_iter()
            .map(|n| {
                Ok(Note {
                    comments: super::comments::NoteComments::indexed(
                        index,
                        vault,
                        &n.path,
                        include_comments,
                        n.comment_count,
                    )?,
                    path: n.path,
                    title: n.title,
                    aliases: n.aliases,
                    modified_at: timestamp(n.modified)?,
                    revision: n.revision,
                    warning: n.warning,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            vault: vault.to_owned(),
            notes,
            next_cursor,
        })
    }
}

impl Sources for Notes {
    fn sources(&self, vault: &str) -> Vec<Source> {
        self.notes
            .iter()
            .map(|n| Source::new(vault, &n.path, &n.revision, &n.comments))
            .collect()
    }
}
