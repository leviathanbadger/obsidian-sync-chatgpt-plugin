use super::{
    files::{BATCH_FULL, MAX_BATCH_BYTES, MAX_FILES},
    page::Page,
};
use jiff::ToSpan;
use obsidian_search::WatchedIndex;
use obsidian_vaults::{Vault, VaultError, content_revision, parse_date};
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

// Advance straight to the page start. Even a multi-year range needs only
// one page of dates and one lookahead, with no walk of intervening folders.
fn dates(
    start: &str,
    end: &str,
    offset: usize,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    let parse = |date| parse_date(date).map_err(|e| e.to_string());
    let (start, end) = (parse(start)?, parse(end)?);
    if start > end {
        return Err("start_date must be on or before end_date".into());
    }
    let first = start
        .checked_add((offset as i64).days())
        .map_err(|_| "Date out of range")?;
    let mut range = first.series(1.day()).take_while(|date| *date <= end);
    let days = range.by_ref().take(limit).map(|d| d.to_string()).collect();
    Ok((days, range.next().is_some()))
}

impl Days {
    fn load(
        vault: &Vault,
        name: String,
        dates: Vec<String>,
        read: bool,
        next_cursor: Option<String>,
    ) -> Result<Self, String> {
        let mut remaining = MAX_BATCH_BYTES;
        let mut days = Vec::with_capacity(dates.len());
        for date in dates {
            let path = vault.daily_path(&date).map_err(|e| e.to_string())?;
            let result = match vault.read_file(&path) {
                Ok(text) if read && text.len() > remaining => Outcome::Error {
                    error: BATCH_FULL.into(),
                },
                Ok(text) => {
                    let revision = content_revision(&text);
                    let content = read.then(|| {
                        remaining -= text.len();
                        text
                    });
                    Outcome::Found { revision, content }
                }
                Err(VaultError::Missing) => Outcome::Missing,
                Err(e) => Outcome::Error {
                    error: e.to_string(),
                },
            };
            days.push(Day { date, path, result });
        }
        Ok(Self {
            vault: name,
            days,
            next_cursor,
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
        let (range, more) = dates(&self.start_date, &self.end_date, page.offset, limit)?;
        let mut result = Days::load(vault, self.vault.clone(), range, false, None)?;
        result.next_cursor = page.finish(result.days.len(), more)?;
        Ok(result)
    }
}

impl ReadDailyNotes {
    pub fn run(self, vault: &Vault) -> Result<Days, String> {
        let (range, more) = dates(&self.start_date, &self.end_date, 0, MAX_FILES)?;
        if more {
            return Err("Read at most 16 calendar days per request".into());
        }
        Days::load(vault, self.vault, range, true, None)
    }
}

#[cfg(test)]
mod tests {
    use super::dates;
    #[test]
    fn calendar_pages_include_endpoints_and_leap_days() {
        let (first, more) = dates("2024-02-28", "2024-03-01", 0, 2).unwrap();
        assert_eq!(first, ["2024-02-28", "2024-02-29"]);
        assert!(more);
        let (last, more) = dates("2024-02-28", "2024-03-01", 2, 2).unwrap();
        assert_eq!(last, ["2024-03-01"]);
        assert!(!more);
        assert_eq!(dates("9999-12-31", "9999-12-31", 0, 16).unwrap().0.len(), 1);
        assert!(dates("2024-03-01", "2024-02-29", 0, 1).is_err());
        assert!(dates("2023-02-29", "2023-03-01", 0, 1).is_err());
    }
}
