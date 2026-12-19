use std::io::ErrorKind;

use cap_std::fs::Dir;
use jiff::civil::Date;
use serde::Deserialize;

use crate::{VaultError, vault::read_text};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct DailyNotes {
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

    pub(super) fn path(&self, date: &str) -> Result<String, VaultError> {
        parse_date(date)?;
        let pattern = if self.format.is_empty() {
            "YYYY-MM-DD"
        } else {
            &self.format
        };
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
        if folder.is_empty() {
            Ok(format!("{stem}.md"))
        } else {
            Ok(format!("{folder}/{stem}.md"))
        }
    }
}
