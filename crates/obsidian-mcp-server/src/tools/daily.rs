use super::analysis::{Source, Sources};
use super::{
    files::{BATCH_FULL, BatchBudget, MAX_FILES},
    page::Page,
};
use jiff::civil::Date;
use obsidian_search::WatchedIndex;
use obsidian_vaults::{DailyNotes, Vault, VaultError, content_revision, daily_dates};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDailyNotes {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Inclusive YYYY-MM-DD calendar date.
    start_date: String,
    /// Inclusive YYYY-MM-DD calendar date.
    end_date: String,
    /// Calendar days per page, default 31.
    #[schemars(range(min = 1, max = 31))]
    limit: Option<usize>,
    /// Pass next_cursor with the same vault and original dates.
    cursor: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadDailyNotes {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Inclusive YYYY-MM-DD calendar date.
    start_date: String,
    /// Inclusive YYYY-MM-DD calendar date, up to 16 days including gaps.
    end_date: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Days {
    vault: String,
    days: Vec<Day>,
    next_cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct DayLocation {
    /// Calendar date in YYYY-MM-DD format.
    date: String,
    /// Expected vault-relative path, including for a missing day.
    path: String,
}

// Some MCP clients display only the oneOf variants, ignoring sibling properties.
// Keep each status self-contained in the advertised array item schema.
#[derive(Serialize, schemars::JsonSchema)]
#[schemars(inline)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Day {
    Found {
        #[serde(flatten)]
        comments: super::comments::NoteComments,
        #[serde(flatten)]
        location: DayLocation,
        revision: String,
        /// Only returned by read_daily_notes.
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    Missing {
        #[serde(flatten)]
        location: DayLocation,
    },
    Error {
        #[serde(flatten)]
        location: DayLocation,
        error: String,
    },
}

impl Days {
    fn load(
        vault: &Vault,
        layout: &DailyNotes,
        name: String,
        dates: Vec<Date>,
        read: bool,
        index: &WatchedIndex,
        include_comments: bool,
    ) -> Result<Self, String> {
        let mut budget = BatchBudget::new();
        let mut days = Vec::with_capacity(dates.len());
        for date in dates {
            let location = DayLocation {
                date: date.to_string(),
                path: layout.path(date).map_err(|e| e.to_string())?,
            };
            let day = match vault.read_file(&location.path) {
                Ok(text) if read && !budget.reserve(text.len()) => Day::Error {
                    location,
                    error: BATCH_FULL.into(),
                },
                Ok(text) => {
                    let revision = content_revision(&text);
                    let content = read.then_some(text);
                    Day::Found {
                        comments: super::comments::include(
                            index,
                            &name,
                            &location.path,
                            include_comments,
                        )?,
                        location,
                        revision,
                        content,
                    }
                }
                Err(VaultError::Missing) => Day::Missing { location },
                Err(e) => Day::Error {
                    location,
                    error: e.to_string(),
                },
            };
            days.push(day);
        }
        Ok(Self {
            vault: name,
            days,
            next_cursor: None,
        })
    }
}

impl ListDailyNotes {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<Days, String> {
        let limit = self.limit.unwrap_or(31);
        if !(1..=31).contains(&limit) {
            return Err("Use a limit between 1 and 31".into());
        }
        let layout = vault.daily_notes().map_err(|e| e.to_string())?;
        let page = Page::start(
            index,
            &self.vault,
            ("daily", &self.start_date, &self.end_date, &layout),
            self.cursor.as_deref(),
        )?;
        let (range, more) = daily_dates(&self.start_date, &self.end_date, page.offset, limit)
            .map_err(|e| e.to_string())?;
        let mut result = Days::load(
            vault,
            &layout,
            self.vault.clone(),
            range,
            false,
            index,
            self.include_comments,
        )?;
        result.next_cursor = page.finish(result.days.len(), more)?;
        Ok(result)
    }
}

impl ReadDailyNotes {
    pub fn run(self, vault: &Vault, index: &WatchedIndex) -> Result<Days, String> {
        let (range, more) = daily_dates(&self.start_date, &self.end_date, 0, MAX_FILES)
            .map_err(|e| e.to_string())?;
        if more {
            return Err("Read at most 16 calendar days per request".into());
        }
        let layout = vault.daily_notes().map_err(|e| e.to_string())?;
        Days::load(
            vault,
            &layout,
            self.vault,
            range,
            true,
            index,
            self.include_comments,
        )
    }
}

impl Sources for Days {
    fn sources(&self, vault: &str) -> Vec<Source> {
        self.days
            .iter()
            .filter_map(|day| match day {
                Day::Found {
                    location,
                    revision,
                    comments,
                    ..
                } => Some(Source::new(vault, &location.path, revision, comments)),
                _ => None,
            })
            .collect()
    }
}
