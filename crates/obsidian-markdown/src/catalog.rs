//! Structural addresses shared by discovery and the offline edit planner.
//! References identify occurrences within a pinned snapshot. Hashes cover subtrees.
use super::{Lines, Structure, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Section,
    List,
    Task,
    Paragraph,
    Code,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub kind: Kind,
    pub lines: Lines,
    pub parent: Option<(Kind, usize)>,
}

pub struct Catalog<'a> {
    pub entries: Vec<Span>,
    pub doc: &'a Structure,
    pub text: &'a str,
    scope: Sha256,
}

fn encode(prefix: &str, bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(prefix.len() + bytes.len() * 2);
    out.push_str(prefix);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

impl Structure {
    /// Group direct checkbox siblings. A child's lines belong to its parent,
    /// so nested lists never split the surrounding list.
    pub fn task_lists(&self, text: &str) -> Vec<Vec<&Task>> {
        let mut lists: Vec<Vec<&Task>> = Vec::new();
        let mut latest = BTreeMap::new();
        let style = |line: usize| {
            let row = &text[self.starts[line - 1]..];
            let trimmed = row.trim_start_matches([' ', '\t']);
            (
                row.len() - trimmed.len(),
                trimmed.as_bytes().first().copied(),
            )
        };
        for task in &self.tasks {
            let key = (self.heading_index(task.line), task.parent_line);
            let i = latest.entry(key).or_insert(lists.len());
            if let Some(last) = lists.get(*i).and_then(|l| l.last())
                && (last.end_line >= task.line
                    || style(last.line) != style(task.line)
                    || !text[self.starts[last.end_line]..self.starts[task.line - 1]]
                        .trim()
                        .is_empty())
            {
                *i = lists.len();
            }
            if *i == lists.len() {
                lists.push(Vec::new())
            }
            lists[*i].push(task);
        }
        lists
    }

    pub fn catalog<'a>(
        &'a self,
        text: &'a str,
        vault: &str,
        path: &str,
        revision: &str,
    ) -> Catalog<'a> {
        use Kind::*;
        let mut entries = Vec::new();
        let section = |i: usize| (Section, self.headings[i].lines.start);
        for h in &self.headings {
            entries.push(Span {
                kind: Section,
                lines: h.lines,
                parent: h.parent.map(section),
            });
        }
        for list in self.task_lists(text) {
            let first = list[0];
            let parent = first
                .parent_line
                .map(|n| (Task, n))
                .or_else(|| self.heading_index(first.line).map(section));
            entries.push(Span {
                kind: List,
                lines: Lines {
                    start: first.line,
                    end: list.last().unwrap().end_line,
                },
                parent,
            });
            for task in list {
                entries.push(Span {
                    kind: Task,
                    lines: Lines {
                        start: task.line,
                        end: task.end_line,
                    },
                    parent: Some((List, first.line)),
                });
            }
        }
        for &(kind, lines) in &self.body_blocks {
            if self.tasks_in(lines).is_empty() {
                entries.push(Span {
                    kind,
                    lines,
                    parent: self.heading_index(lines.start).map(section),
                });
            }
        }
        entries.sort_unstable_by_key(|s| (s.lines.start, s.kind));
        let mut scope = Sha256::new();
        scope.update(b"obsidian-block-v1");
        for part in [vault, path, revision] {
            scope.update((part.len() as u64).to_be_bytes());
            scope.update(part);
        }
        Catalog {
            entries,
            scope,
            doc: self,
            text,
        }
    }
}

impl<'a> Catalog<'a> {
    pub fn get(&self, kind: Kind, line: usize) -> Option<Span> {
        self.entries
            .binary_search_by_key(&(line, kind), |s| (s.lines.start, s.kind))
            .ok()
            .map(|i| self.entries[i])
    }
    pub fn reference(&self, kind: Kind, line: usize) -> String {
        let digest = self
            .scope
            .clone()
            .chain_update(format!("{kind:?}/{line}"))
            .finalize();
        encode("b1_", &digest)
    }
    pub fn find(&self, reference: &str) -> Option<Span> {
        self.entries
            .iter()
            .copied()
            .find(|s| self.reference(s.kind, s.lines.start) == reference)
    }
    pub fn source(&self, span: Span) -> &'a str {
        let range = self
            .doc
            .bytes(span.lines, self.text.len())
            .expect("parsed span");
        self.text[range]
            .trim_start_matches('\u{feff}')
            .trim_end_matches(['\r', '\n'])
    }
    pub fn hash(&self, span: Span) -> String {
        encode("sha256:", &Sha256::digest(self.source(span)))
    }
    pub fn native(&self, span: Span) -> Option<&'a str> {
        // Inline checkbox labels belong to the task. A standalone label
        // following a list refers to the list, including its descendants.
        let start = span.lines.start;
        let i = self.doc.blocks.partition_point(|b| b.lines.start < start);
        let b = self.doc.blocks.get(i)?;
        if b.lines.start != start {
            return None;
        }
        let standalone = b.lines.end > span.lines.end
            && self.text[self.doc.bytes(
                Lines {
                    start: b.lines.end,
                    end: b.lines.end,
                },
                self.text.len(),
            )?]
            .trim()
            .starts_with('^');
        let matches = match span.kind {
            Kind::Task | Kind::Section => b.lines.end == start,
            Kind::List => standalone,
            _ => true,
        };
        matches.then_some(&b.id)
    }
    pub fn describe(&self, s: Span) -> Description {
        let line = s.lines.start;
        let first = self
            .doc
            .bytes(
                Lines {
                    start: line,
                    end: line,
                },
                self.text.len(),
            )
            .unwrap();
        let mut end = first.end;
        if let Some(url) = self
            .doc
            .data_urls
            .iter()
            .find(|r| r.start < end && r.end > first.start)
        {
            end = url.start.max(first.start);
        }
        let preview = self.text[first.start..end]
            .trim()
            .chars()
            .take(120)
            .collect();
        Description {
            kind: s.kind,
            block_ref: self.reference(s.kind, line),
            block_id: self.native(s).map(str::to_owned),
            content_hash: self.hash(s),
            parent_ref: s.parent.map(|(k, n)| self.reference(k, n)),
            start_line: line,
            end_line: s.lines.end,
            preview,
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Description {
    pub kind: Kind,
    /// Opaque occurrence in this vault, note and revision. Never infer it from a line.
    pub block_ref: String,
    /// Native Obsidian ID, when present.
    pub block_id: Option<String>,
    /// SHA-256 of the block including descendants, excluding trailing line breaks.
    pub content_hash: String,
    pub parent_ref: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    /// Untrusted, abbreviated first line.
    pub preview: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListBlocks {
    pub vault: String,
    pub path: String,
    pub revision: Option<String>,
    pub kind: Option<Kind>,
    /// Direct children only, e.g. a section's lists or a list's tasks.
    pub parent_ref: Option<String>,
    pub offset: Option<usize>,
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<usize>,
}
#[derive(Serialize, JsonSchema)]
pub struct BlockPage {
    pub vault: String,
    pub path: String,
    pub revision: String,
    pub blocks: Vec<Description>,
    pub next_offset: Option<usize>,
}
impl ListBlocks {
    pub fn page(
        self,
        doc: &Structure,
        text: &str,
        revision: String,
    ) -> Result<BlockPage, &'static str> {
        if self.revision.is_some_and(|r| r != revision) {
            return Err("Revision mismatch. Refresh list_blocks");
        }
        let limit = self.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) {
            return Err("Use a limit of 1 to 100");
        }
        let catalog = doc.catalog(text, &self.vault, &self.path, &revision);
        let parent = self
            .parent_ref
            .map(|r| {
                catalog
                    .find(&r)
                    .map(|s| (s.kind, s.lines.start))
                    .ok_or("Unknown or stale parent_ref")
            })
            .transpose()?;
        let offset = self.offset.unwrap_or_default();
        let mut rows = catalog.entries.iter().copied().filter(|s| {
            self.kind.is_none_or(|k| s.kind == k) && parent.is_none_or(|p| s.parent == Some(p))
        });
        if offset > catalog.entries.len() || (offset > 0 && rows.nth(offset - 1).is_none()) {
            return Err("Offset exceeds block count");
        }
        let blocks = rows
            .by_ref()
            .take(limit)
            .map(|s| catalog.describe(s))
            .collect();
        let next_offset = rows.next().map(|_| offset + limit);
        Ok(BlockPage {
            vault: self.vault,
            path: self.path,
            revision,
            blocks,
            next_offset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists_have_distinct_occurrences_and_preserve_nested_ranges() {
        let text = "## Tasks\nUrgent\n\n- [ ] One ^item\n\t- [ ] Child\n- [ ] Two\n\nLater\n\n- [ ] Three\n\nLast\n\n- [ ] Three\n";
        let doc = Structure::parse(text);
        let c = doc.catalog(text, "v", "file.md", "r");
        let lists: Vec<_> = c
            .entries
            .iter()
            .filter(|s| s.kind == Kind::List)
            .map(|s| (s.lines.start, s.lines.end))
            .collect();
        assert_eq!(lists, [(4, 6), (5, 5), (10, 10), (14, 14)]);
        assert_eq!(c.native(c.get(Kind::Task, 4).unwrap()), Some("item"));
        assert_eq!(c.get(Kind::Task, 6).unwrap().parent, Some((Kind::List, 4)));
        let a = c.describe(c.get(Kind::List, 10).unwrap());
        let b = c.describe(c.get(Kind::List, 14).unwrap());
        assert_eq!(a.content_hash, b.content_hash);
        assert_ne!(a.block_ref, b.block_ref);
        assert!(
            doc.catalog(text, "v", "other.md", "r")
                .find(&a.block_ref)
                .is_none()
        );
        assert_eq!(
            c.entries
                .iter()
                .filter(|s| s.kind == Kind::Paragraph)
                .count(),
            3
        );
    }
}
