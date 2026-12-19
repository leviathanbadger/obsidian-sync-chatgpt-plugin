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
