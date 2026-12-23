use std::io::ErrorKind;

use cap_std::fs::Dir;
use jiff::{ToSpan, civil::Date};
use serde::Deserialize;

use crate::{VaultError, vault::read_text};

/// One request's layout. Keep every day on a page in the same folder and format.
#[derive(Debug, Default, Deserialize, Hash)]
#[serde(default)]
pub struct DailyNotes {
    folder: String,
    format: String,
}

pub fn parse_date(date: &str) -> Result<Date, VaultError> {
    let parsed = date.parse::<Date>().map_err(|_| VaultError::InvalidDate)?;
    if date.len() != 10 || parsed.to_string() != date {
        return Err(VaultError::InvalidDate);
    }
    Ok(parsed)
}

impl DailyNotes {
    pub(super) fn load(settings: &Dir) -> Result<Self, VaultError> {
        let name = "daily-notes.json";
        match settings.symlink_metadata(name) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err(VaultError::DailySettings),
            Ok(_) => {
                let (text, _) = read_text(settings, name)?;
                serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
                    .map_err(|_| VaultError::DailySettings)
            }
        }
    }

    fn pattern(&self) -> &str {
        if self.format.is_empty() {
            "YYYY-MM-DD"
        } else {
            &self.format
        }
    }

    /// Reverse only the configured numeric layout. Round-trip to reject
    /// lookalike paths, invalid dates, and inconsistent repeated tokens.
    pub fn date_for_path(&self, path: &str) -> Option<Date> {
        let folder = self.folder.trim_end_matches('/');
        let stem = if folder.is_empty() {
            path
        } else {
            path.strip_prefix(folder)?.strip_prefix('/')?
        }
        .strip_suffix(".md")?;
        let pattern = self.pattern();
        if stem.len() != pattern.len() {
            return None;
        }
        let field = |token: &str| {
            let start = pattern.find(token)?;
            let digits = stem.get(start..start + token.len())?;
            digits.bytes().all(|b| b.is_ascii_digit()).then_some(digits)
        };
        let date = Date::new(
            field("YYYY")?.parse().ok()?,
            field("MM")?.parse().ok()?,
            field("DD")?.parse().ok()?,
        )
        .ok()?;
        (self.path(date).ok()? == path).then_some(date)
    }

    pub fn path(&self, date: Date) -> Result<String, VaultError> {
        if date.year() < 0 {
            return Err(VaultError::InvalidDate);
        }
        let date = date.to_string();
        let pattern = self.pattern();
        // Only numeric Obsidian date tokens are supported. Never guess a filename
        // for an unsupported format or one that omits part of the date.
        if pattern.contains("MMM")
            || pattern.contains("DDD")
            || !["YYYY", "MM", "DD"]
                .iter()
                .all(|token| pattern.contains(token))
        {
            return Err(VaultError::DailySettings);
        }
        let stem = pattern
            .replace("YYYY", &date[..4])
            .replace("MM", &date[5..7])
            .replace("DD", &date[8..]);
        if !stem
            .chars()
            .all(|c| c.is_ascii_digit() || "-_./ ".contains(c))
        {
            return Err(VaultError::DailySettings);
        }
        let folder = self.folder.trim_end_matches('/');
        let path = if folder.is_empty() {
            format!("{stem}.md")
        } else {
            format!("{folder}/{stem}.md")
        };
        // Reject unsafe settings before returning even an expected missing path.
        if !crate::visible_path(&path) {
            return Err(VaultError::InvalidPath);
        }
        Ok(path)
    }
}

// Advance straight to the page start. Even a multi-year range needs only
// one page of dates and one lookahead, with no walk of intervening folders.
pub fn daily_dates(
    start: &str,
    end: &str,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Date>, bool), VaultError> {
    let (start, end) = (parse_date(start)?, parse_date(end)?);
    if start > end {
        return Err(VaultError::DateOrder);
    }
    let offset = i64::try_from(offset).map_err(|_| VaultError::InvalidDate)?;
    let advance = jiff::Span::new()
        .try_days(offset)
        .map_err(|_| VaultError::InvalidDate)?;
    let first = start
        .checked_add(advance)
        .map_err(|_| VaultError::InvalidDate)?;
    let mut range = first.series(1.day()).take_while(|date| *date <= end);
    let days = range.by_ref().take(limit).collect();
    Ok((days, range.next().is_some()))
}

#[cfg(test)]
mod tests {
    use super::{DailyNotes, daily_dates, parse_date};

    #[test]
    fn reverse_date_requires_exact_layout_and_valid_calendar_day() {
        let layout = DailyNotes {
            folder: "Journal/".into(),
            format: "YYYY/DD-MM-YYYY".into(),
        };
        let leap = Some(parse_date("2024-02-29").unwrap());
        assert_eq!(layout.date_for_path("Journal/2024/29-02-2024.md"), leap);
        assert_eq!(DailyNotes::default().date_for_path("2024-02-29.md"), leap);
        for path in [
            "Journal/2024/29-02-2023.md",
            "Journal/2023/29-02-2023.md",
            "Journal/2024/29/02/2024.md",
            "Other/2024/29-02-2024.md",
            "Journal/2024/29-02-2024.txt",
        ] {
            assert!(layout.date_for_path(path).is_none());
        }
    }
    #[test]
    fn calendar_pages_include_endpoints_and_leap_days() {
        let (first, more) = daily_dates("2024-02-28", "2024-03-01", 0, 2).unwrap();
        assert_eq!(
            first.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["2024-02-28", "2024-02-29"]
        );
        assert!(more);
        let (last, more) = daily_dates("2024-02-28", "2024-03-01", 2, 2).unwrap();
        assert_eq!(
            last.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["2024-03-01"]
        );
        assert!(!more);
        assert_eq!(
            daily_dates("9999-12-31", "9999-12-31", 0, 16)
                .unwrap()
                .0
                .len(),
            1
        );
        assert!(daily_dates("2024-03-01", "2024-02-29", 0, 1).is_err());
        assert!(daily_dates("2024-01-01", "2024-01-02", usize::MAX, 1).is_err());
        assert!(daily_dates("2023-02-29", "2023-03-01", 0, 1).is_err());
    }
}
