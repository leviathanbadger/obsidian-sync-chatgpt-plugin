use super::analysis::{Source, Sources};
use obsidian_markdown::{Lines, Structure};
use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileId, Vault};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::note::Note;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadSection {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Vault-relative file path.
    path: String,
    /// Revision from get_outline, get_note_info or a search hit. Reject stale reads.
    revision: Option<String>,
    /// Exact, case-sensitive titles from root to leaf. A single title matches at any level.
    heading_path: Option<Vec<String>>,
    /// Obsidian block identifier, with or without the leading caret.
    block_id: Option<String>,
    /// Opaque block reference from list_blocks, list_tasks or get_outline.
    block_ref: Option<String>,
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
    #[serde(flatten)]
    pub comments: super::comments::NoteComments,
    vault: String,
    path: String,
    revision: String,
    #[serde(flatten)]
    result: Selection,
    #[serde(skip)]
    selected: Option<Lines>,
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
    fn matches(&self, doc: &Structure) -> Result<(usize, Vec<Lines>), String> {
        // Count every match, but materialize only the alternatives we return.
        fn collect(matches: impl Iterator<Item = Lines>) -> (usize, Vec<Lines>) {
            let mut matches = matches;
            let first: Vec<_> = matches.by_ref().take(32).collect();
            (first.len() + matches.count(), first)
        }
        match (
            &self.heading_path,
            &self.block_id,
            self.start_line,
            self.end_line,
        ) {
            (Some(path), None, None, None) if (1..=6).contains(&path.len()) => {
                Ok(collect(doc.sections(path)))
            }
            (None, Some(id), None, None) => {
                let id = id.strip_prefix('^').unwrap_or(id);
                Ok(collect(doc.blocks_named(id)))
            }
            (None, None, Some(start), end) => {
                let end = end.unwrap_or(start);
                if start == 0 || start > end || end > doc.line_count() {
                    return Err(
                        "Invalid line range. Use one-based inclusive lines within the note.".into(),
                    );
                }
                Ok((1, vec![Lines { start, end }]))
            }
            _ => Err(
                "Choose one selector: heading_path (1-6 titles), block_ref, block_id, or start_line \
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
        let (total, matches) = if let Some(reference) = &self.block_ref {
            if self.heading_path.is_some()
                || self.block_id.is_some()
                || self.start_line.is_some()
                || self.end_line.is_some()
            {
                return Err("Use block_ref alone as the section selector".into());
            }
            let c = doc.catalog(&note.text, &self.vault, &self.path, &note.revision);
            let hit = c
                .find(reference)
                .ok_or("Unknown or stale block_ref. Refresh list_blocks.")?;
            (1, vec![hit.lines])
        } else {
            self.matches(doc)?
        };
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
                total,
                alternatives: matches
                    .iter()
                    .map(|hit| Alternative {
                        start_line: hit.start,
                        end_line: hit.end,
                    })
                    .collect(),
            },
        };
        Ok(Section {
            selected: match matches.as_slice() {
                [hit] => Some(*hit),
                _ => None,
            },
            comments: super::comments::include(
                search,
                &self.vault,
                &self.path,
                self.include_comments,
            )?,
            vault: self.vault,
            path: self.path,
            revision: note.revision,
            result,
        })
    }
}

impl Sources for Section {
    fn sources(&self, vault: &str) -> Vec<Source> {
        let Some(lines) = self.selected else {
            return Vec::new();
        };
        let mut source = Source::new(vault, &self.path, &self.revision, &self.comments);
        source.lines = Some(lines);
        vec![source]
    }
}
