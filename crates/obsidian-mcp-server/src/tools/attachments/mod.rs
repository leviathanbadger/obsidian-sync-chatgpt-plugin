//! Non-Markdown inventory and content probes. Never fetch external resources.
mod duplicates;
mod info;
#[cfg(test)]
mod tests;
use super::{discovery::bound, excerpt::limit_rows, page::Page, status::timestamp};
pub(crate) use duplicates::Duplicates;
pub(crate) use info::{AttachmentInfo, GetAttachment, GetReferences, References};
use obsidian_search::{WatchedIndex, links::Attachment};
use obsidian_vaults::{image_type, visible_path};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ReferenceStatus {
    Referenced,
    Ambiguous,
    Unreferenced,
}

fn status(a: &Attachment<'_>) -> ReferenceStatus {
    if a.reference_count > 0 {
        ReferenceStatus::Referenced
    } else if a.ambiguous {
        ReferenceStatus::Ambiguous
    } else {
        ReferenceStatus::Unreferenced
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListAttachments {
    pub vault: String,
    /// Exact vault-relative folder, including subfolders. Omit for the entire vault.
    folder: Option<String>,
    /// Case-insensitive filename extension, e.g. png, jpeg (also matches jpg), pdf.
    format: Option<String>,
    /// Inclusive size bounds in bytes.
    min_bytes: Option<u64>,
    max_bytes: Option<u64>,
    /// Inclusive RFC 3339 modification time.
    since: Option<String>,
    /// Exclusive RFC 3339 modification time.
    before: Option<String>,
    /// Based on indexed Markdown only. Ambiguous means possible links but no definite occurrence.
    reference_status: Option<ReferenceStatus>,
    /// Maximum files per page, default 20. Duplicate groups can span pages.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Reuse next_cursor with the same tool, vault and filters.
    cursor: Option<String>,
}

#[derive(Hash)]
struct Filter<'a> {
    folder: Option<&'a str>,
    format: Option<String>,
    min: u64,
    max: u64,
    since: Option<SystemTime>,
    before: Option<SystemTime>,
    references: Option<ReferenceStatus>,
}

fn normalize(ext: &str) -> String {
    if ext.eq_ignore_ascii_case("jpg") {
        "jpeg".into()
    } else {
        ext.to_ascii_lowercase()
    }
}
fn extension(path: &str) -> Option<&str> {
    path.rsplit('/')
        .next()?
        .rsplit_once('.')
        .map(|(_, ext)| ext)
}
impl Filter<'_> {
    fn matches(&self, a: &Attachment<'_>) -> bool {
        self.folder.is_none_or(|f| {
            a.path
                .strip_prefix(f)
                .is_some_and(|rest| rest.starts_with('/'))
        }) && (self.min..=self.max).contains(&a.stamp.size_bytes())
            && self.since.is_none_or(|t| a.stamp.modified >= t)
            && self.before.is_none_or(|t| a.stamp.modified < t)
            && self.references.is_none_or(|s| status(a) == s)
            && self
                .format
                .as_ref()
                .is_none_or(|f| extension(a.path).is_some_and(|ext| normalize(ext) == *f))
    }
}

#[derive(Serialize, schemars::JsonSchema)]
struct Entry {
    path: String,
    /// Extension-derived, independent of whether the contents can be decoded.
    format: Option<String>,
    /// Inferred from filename, not a safety or content validation result.
    mime_type: &'static str,
    size_bytes: u64,
    modified_at: String,
    reference_status: ReferenceStatus,
    /// Resolved indexed Markdown occurrences, including repeated embeds.
    reference_count: usize,
    /// Further links could refer to this file but did not resolve uniquely.
    possible_ambiguous_references: bool,
    first_referring_note: Option<String>,
}
impl Entry {
    fn from(a: Attachment<'_>) -> Result<Self, String> {
        let format = extension(a.path).map(normalize);
        let mime_type = image_type(a.path).unwrap_or(match format.as_deref() {
            Some("pdf") => "application/pdf",
            Some("txt") => "text/plain",
            Some("csv") => "text/csv",
            Some("json") => "application/json",
            Some("svg") => "image/svg+xml",
            Some("mp3") => "audio/mpeg",
            Some("wav") => "audio/wav",
            Some("mp4") => "video/mp4",
            Some("webm") => "video/webm",
            Some("zip") => "application/zip",
            _ => "application/octet-stream",
        });
        Ok(Self {
            path: a.path.to_owned(),
            format,
            mime_type,
            size_bytes: a.stamp.size_bytes(),
            modified_at: timestamp(a.stamp.modified)?,
            reference_status: status(&a),
            reference_count: a.reference_count,
            possible_ambiguous_references: a.ambiguous,
            first_referring_note: a.first_source.map(str::to_owned),
        })
    }
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Inventory {
    vault: String,
    attachments: Vec<Entry>,
    next_cursor: Option<String>,
}

impl ListAttachments {
    fn start<'a>(
        &'a self,
        index: &'a WatchedIndex,
        tool: &str,
    ) -> Result<(Filter<'a>, Page<'a>, usize), String> {
        let limit = self.limit.unwrap_or(20);
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50".into());
        }
        if self
            .folder
            .as_deref()
            .is_some_and(|f| !f.is_empty() && !visible_path(f))
        {
            return Err("Use a visible vault-relative folder".into());
        }
        let format = self
            .format
            .as_deref()
            .map(|f| normalize(f.strip_prefix('.').unwrap_or(f)));
        if format.as_ref().is_some_and(|f| {
            f.is_empty()
                || f.len() > 64
                || f.contains(['.', '/', '\\', ':'])
                || f.chars().any(char::is_control)
        }) {
            return Err("Use one filename extension".into());
        }
        let filter = Filter {
            folder: self.folder.as_deref().filter(|v| !v.is_empty()),
            format,
            min: self.min_bytes.unwrap_or(0),
            max: self.max_bytes.unwrap_or(u64::MAX),
            since: bound(self.since.as_deref())?,
            before: bound(self.before.as_deref())?,
            references: self.reference_status,
        };
        if filter.min > filter.max
            || matches!((filter.since,filter.before),(Some(a),Some(b)) if a>=b)
        {
            return Err("Use ordered size and modification bounds".into());
        }
        let page = Page::start(index, &self.vault, (tool, &filter), self.cursor.as_deref())?;
        Ok((filter, page, limit))
    }

    pub fn run(mut self, index: &WatchedIndex, unreferenced: bool) -> Result<Inventory, String> {
        let tool = if unreferenced {
            if self
                .reference_status
                .is_some_and(|s| s != ReferenceStatus::Unreferenced)
            {
                return Err("Only unreferenced files can be requested here".into());
            }
            self.reference_status = Some(ReferenceStatus::Unreferenced);
            "unreferenced"
        } else {
            "attachments"
        };
        let (filter, page, limit) = self.start(index, tool)?;
        let mut entries = index.with_links(&self.vault, |view| {
            Ok(view
                .attachments()
                .filter(|a| filter.matches(a))
                .skip(page.offset)
                .take(limit + 1)
                .map(Entry::from)
                .collect::<Result<Vec<_>, _>>())
        })??;
        let more = entries.len() > limit;
        entries.truncate(limit);
        let mut output = Inventory {
            vault: self.vault.clone(),
            attachments: entries,
            next_cursor: None,
        };
        let truncated = limit_rows(&mut output, |o| &mut o.attachments)?;
        output.next_cursor = page.finish(output.attachments.len(), more || truncated)?;
        Ok(output)
    }
}
