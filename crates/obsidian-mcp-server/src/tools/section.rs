use obsidian_markdown::{Lines, Structure};
use obsidian_search::{FileId, WatchedIndex};
use obsidian_vaults::Vault;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::note::Note;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadSection {
    pub vault: String,
    /// Vault-relative file path.
    path: String,
    /// Revision from get_outline, get_note_info or a search hit. Reject stale reads.
    revision: Option<String>,
    /// Exact, case-sensitive titles from root to leaf. A single title matches at any level.
    heading_path: Option<Vec<String>>,
    /// Obsidian block identifier, with or without the leading caret.
    block_id: Option<String>,
    /// First source line, starting at 1. Use a search hit's line here.
    #[schemars(range(min = 1))]
    start_line: Option<usize>,
    /// Inclusive last line. Defaults to start_line.
    #[schemars(range(min = 1))]
    end_line: Option<usize>,
    /// Extra lines on each side, clipped at file boundaries. Default zero.
    #[schemars(range(max = 50))]
    context_lines: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Section {
    vault: String,
    path: String,
    revision: String,
    #[serde(flatten)]
    result: Selection,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Selection {
    Found {
        /// Ancestors of the selected line before adding context, including its heading.
        heading_path: Vec<String>,
        start_line: usize,
        end_line: usize,
        content: String,
    },
    Ambiguous {
        total: usize,
        /// Up to 32 matches in source order. Retry with a range and this revision.
        alternatives: Vec<Alternative>,
    },
}

#[derive(Serialize, schemars::JsonSchema)]
struct Alternative {
    start_line: usize,
    end_line: usize,
}

impl ReadSection {
    fn matches(&self, doc: &Structure) -> Result<Vec<Lines>, String> {
        match (
            &self.heading_path,
            &self.block_id,
            self.start_line,
            self.end_line,
        ) {
            (Some(path), None, None, None) if (1..=6).contains(&path.len()) => Ok(doc
                .headings
                .iter()
                .filter(|h| {
                    if path.len() == 1 {
                        h.title == path[0]
                    } else {
                        doc.heading_path(h.lines.start) == *path
                    }
                })
                .map(|h| h.lines)
                .collect()),
            (None, Some(id), None, None) => {
                let id = id.strip_prefix('^').unwrap_or(id);
                Ok(doc
                    .blocks
                    .iter()
                    .filter(|b| b.id == id)
                    .map(|b| b.lines)
                    .collect())
            }
            (None, None, Some(start), end) => {
                let end = end.unwrap_or(start);
                if start == 0 || start > end || end > doc.line_count() {
                    return Err(
                        "Invalid line range. Use one-based inclusive lines within the note.".into(),
                    );
                }
                Ok(vec![Lines { start, end }])
            }
            _ => Err(
                "Choose one selector: heading_path (1-6 titles), block_id, or start_line \
                 with optional end_line."
                    .into(),
            ),
        }
    }

    pub fn run(mut self, vault: &Vault, search: &WatchedIndex) -> Result<Section, String> {
        let context = self.context_lines.unwrap_or(0);
        if context > 50 {
            return Err("Use at most 50 context lines on each side.".into());
        }
        let file = FileId {
            vault: self.vault.clone(),
            path: self.path.clone(),
        };
        let note = Note::read(vault, search, file, self.revision.take())?;
        let doc = &note.structure;
        let matches = self.matches(doc)?;
        let result = match matches.as_slice() {
            [] => {
                return Err("Section not found. Check get_outline for available locations.".into());
            }
            [hit] => {
                let lines = Lines {
                    start: hit.start.saturating_sub(context).max(1),
                    end: (hit.end + context).min(doc.line_count()),
                };
                let bytes = doc
                    .bytes(lines, note.text.len())
                    .ok_or("Invalid section range")?;
                Selection::Found {
                    heading_path: doc
                        .heading_path(hit.start)
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    start_line: lines.start,
                    end_line: lines.end,
                    content: note.text[bytes].to_owned(),
                }
            }
            _ => Selection::Ambiguous {
                total: matches.len(),
                alternatives: matches
                    .iter()
                    .take(32)
                    .map(|hit| Alternative {
                        start_line: hit.start,
                        end_line: hit.end,
                    })
                    .collect(),
            },
        };
        Ok(Section {
            vault: self.vault,
            path: self.path,
            revision: note.revision,
            result,
        })
    }
}
