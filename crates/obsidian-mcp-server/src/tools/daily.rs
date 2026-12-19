use super::{
    files::{BATCH_FULL, BatchBudget, MAX_FILES},
    page::Page,
};
use jiff::civil::Date;
use obsidian_search::WatchedIndex;
use obsidian_vaults::{Vault, VaultError, content_revision, daily_dates};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDailyNotes {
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
struct Day {
    date: String,
    /// Expected vault-relative path, including for a missing day.
    path: String,
    #[serde(flatten)]
    result: Outcome,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Found {
        revision: String,
        /// Only returned by read_daily_notes.
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    Missing,
    Error {
        error: String,
    },
}

impl Days {
    fn load(vault: &Vault, name: String, dates: Vec<Date>, read: bool) -> Result<Self, String> {
        let mut budget = BatchBudget::new();
        let mut days = Vec::with_capacity(dates.len());
        for date in dates {
            let path = vault.daily_path_for(date).map_err(|e| e.to_string())?;
            let result = match vault.read_file(&path) {
                Ok(text) if read && !budget.reserve(text.len()) => Outcome::Error {
                    error: BATCH_FULL.into(),
                },
                Ok(text) => {
                    let revision = content_revision(&text);
                    let content = read.then_some(text);
                    Outcome::Found { revision, content }
                }
                Err(VaultError::Missing) => Outcome::Missing,
                Err(e) => Outcome::Error {
                    error: e.to_string(),
                },
            };
            days.push(Day {
                date: date.to_string(),
                path,
                result,
            });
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
        let page = Page::start(
            index,
            &self.vault,
            ("daily", &self.start_date, &self.end_date),
            self.cursor.as_deref(),
        )?;
        let (range, more) = daily_dates(&self.start_date, &self.end_date, page.offset, limit)
            .map_err(|e| e.to_string())?;
        let mut result = Days::load(vault, self.vault.clone(), range, false)?;
        result.next_cursor = page.finish(result.days.len(), more)?;
        Ok(result)
    }
}

impl ReadDailyNotes {
    pub fn run(self, vault: &Vault) -> Result<Days, String> {
        let (range, more) = daily_dates(&self.start_date, &self.end_date, 0, MAX_FILES)
            .map_err(|e| e.to_string())?;
        if more {
            return Err("Read at most 16 calendar days per request".into());
        }
        Days::load(vault, self.vault, range, true)
    }
}
