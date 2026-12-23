use super::page::Page;
use obsidian_search::{
    WatchedIndex,
    tasks::{DateField, Item, Query, Status},
};
use obsidian_vaults::parse_date;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTasks {
    pub vault: String,
    /// Omit for all. Open is [ ], completed is [x] or [X], all other markers are custom.
    status: Option<Status>,
    /// Exact character inside the brackets, e.g. / for [/].
    marker: Option<char>,
    /// Exact Markdown note, useful for daily reviews.
    path: Option<String>,
    /// Pin the indexed revision of path. Required with heading_line or parent_line.
    revision: Option<String>,
    /// Exact case-sensitive titles like read_section. One title matches at any level.
    /// Longer paths start at the root. All matching sections are included.
    #[schemars(length(min = 1, max = 6))]
    heading_path: Option<Vec<String>>,
    /// Select one heading by get_outline start_line instead of heading_path. Requires path and revision.
    #[schemars(range(min = 1))]
    heading_line: Option<usize>,
    /// Direct members of one task list. Use the list block_ref with path and revision.
    list_ref: Option<String>,
    /// Include subsections of a selected heading (default true). Independent of checkbox nesting.
    include_subheadings: Option<bool>,
    /// Direct children of this checkbox line in path and revision. The parent itself is excluded.
    #[schemars(range(min = 1))]
    parent_line: Option<usize>,
    /// With parent_line, return all levels below it instead of direct children only.
    include_descendants: Option<bool>,
    /// Exact number of ancestor checkboxes. Zero selects top-level tasks.
    depth: Option<usize>,
    /// Vault-relative folder including descendants.
    folder: Option<String>,
    /// Require every tag on the task line or in frontmatter. Leading # is optional.
    #[schemars(length(max = 16))]
    tags: Option<Vec<String>>,
    /// Match slash-delimited subtags too. Default true.
    include_subtags: Option<bool>,
    /// Require this explicit task date. Date bounds default to due when omitted.
    date_field: Option<DateField>,
    /// Inclusive YYYY-MM-DD. Undated tasks only appear without date filters.
    start_date: Option<String>,
    /// Inclusive YYYY-MM-DD.
    end_date: Option<String>,
    /// Page size, default 20.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Pass next_cursor with the same vault and filters.
    cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Tasks {
    vault: String,
    tasks: Vec<Item>,
    next_cursor: Option<String>,
}

impl ListTasks {
    pub fn run(self, index: &WatchedIndex) -> Result<Tasks, String> {
        let date = |raw: Option<String>| {
            raw.as_deref()
                .map(parse_date)
                .transpose()
                .map_err(|e| e.to_string())
        };
        let query = Query {
            status: self.status,
            marker: self.marker,
            path: self.path,
            revision: self.revision,
            heading_path: self.heading_path,
            heading_line: self.heading_line,
            list_ref: self.list_ref,
            include_subheadings: self.include_subheadings,
            parent_line: self.parent_line,
            include_descendants: self.include_descendants.unwrap_or(false),
            depth: self.depth,
            folder: self.folder,
            tags: self.tags.unwrap_or_default(),
            include_subtags: self.include_subtags.unwrap_or(true),
            date_field: self.date_field,
            start_date: date(self.start_date)?,
            end_date: date(self.end_date)?,
        };
        let page = Page::start(
            index,
            &self.vault,
            ("tasks", &query),
            self.cursor.as_deref(),
        )?;
        let (tasks, more) =
            index.tasks(&self.vault, query, page.offset, self.limit.unwrap_or(20))?;
        let next_cursor = page.finish(tasks.len(), more)?;
        Ok(Tasks {
            vault: self.vault,
            tasks,
            next_cursor,
        })
    }
}
