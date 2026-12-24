use super::Bound;
use crate::{
    Result,
    document::{Document, Row, check_text},
};
use obsidian_markdown::{Lines, Structure, catalog::Kind};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Layout {
    // Zero-based start of body content, after YAML and any leading blank lines.
    pub(super) first_content: usize,
    // Use stable IDs, not offsets. Require the exact expected grouping after
    // reparse, including every continuation row and nested checkbox.
    groups: BTreeSet<(Kind, Vec<usize>)>,
    locations: BTreeMap<(Kind, usize), Lines>,

    // Standalone native IDs must stay attached to their original source.
    labels: BTreeMap<usize, usize>,
}

impl Layout {
    pub fn read(doc: &Document, note: &Structure, text: &str) -> Self {
        let mut groups = BTreeSet::new();
        let mut locations = BTreeMap::new();

        let mut labels = BTreeMap::new();
        for s in note.catalog(text, "", "", "").entries {
            if !matches!(s.kind, Kind::Paragraph | Kind::List)
                || matches!(s.parent, Some((Kind::Task, _)))
            {
                continue;
            }
            let rows = &doc.rows[s.lines.start - 1..s.lines.end];
            groups.insert((s.kind, ids(rows)));
            locations.insert((s.kind, rows[0].id), s.lines);
        }
        for b in &note.blocks {
            if doc.rows[b.lines.end - 1].text.trim_start().starts_with('^') {
                labels.insert(doc.id(b.lines.end), doc.id(b.lines.start));
            }
        }
        // Without YAML the only prefix can be a three-byte UTF-8 BOM.
        let body = if note.body_start > 3 {
            note.line_at(note.body_start - 1)
        } else {
            0
        };
        let first_content = body
            + doc
                .rows
                .iter()
                .skip(body)
                .take_while(|row| row.text.trim().is_empty())
                .count();
        Self {
            first_content,
            groups,
            locations,
            labels,
        }
    }
    // The last row of a list can be a subtask. Choose a bullet using
    // the group's first row so adjacent lists stay distinct.
    pub fn bullet(&self, doc: &Document, at: usize, preferred: char) -> char {
        let left = doc.rows[..at]
            .iter()
            .rposition(|r| !r.text.trim().is_empty())
            .map(|i| i + 1);
        let right = doc.rows[at..]
            .iter()
            .position(|r| !r.text.trim().is_empty())
            .map(|i| i + at + 1);
        let neighbors: Vec<_> = self
            .locations
            .iter()
            .filter(|((kind, _), lines)| {
                *kind == Kind::List && (Some(lines.end) == left || Some(lines.start) == right)
            })
            .map(|(_, lines)| &doc.rows[lines.start - 1].text)
            .collect();
        [preferred, '-', '*', '+']
            .into_iter()
            .find(|&c| !neighbors.iter().any(|row| row.starts_with(c)))
            .unwrap()
    }
    pub fn by_id(&self, kind: Kind, id: usize) -> Result<Lines> {
        self.locations
            .get(&(kind, id))
            .copied()
            .ok_or("Expected a direct paragraph or task list")
    }
    pub fn result(&self, id: usize) -> Result<Lines> {
        self.by_id(Kind::Paragraph, id)
            .or_else(|_| self.by_id(Kind::List, id))
    }
    pub fn locate(&self, doc: &Document, target: Bound) -> Result<Lines> {
        let lines = self.by_id(target.kind, target.start)?;
        let rows = &doc.rows[lines.start - 1..lines.end];
        if rows.last().unwrap().id != target.end
            || rows
                .iter()
                .enumerate()
                .any(|(i, row)| row.id != target.start + i)
        {
            return Err("Block boundaries changed during batch");
        }
        Ok(lines)
    }
    pub fn forget(&mut self, kind: Kind, rows: &[Row]) -> Result<()> {
        if !self.groups.remove(&(kind, ids(rows))) {
            return Err("Overlapping block changes");
        }
        Ok(())
    }
    pub fn expect(&mut self, kind: Kind, rows: &[Row]) {
        self.groups.insert((kind, ids(rows)));
    }
    pub fn verify(self, doc: &Document, note: &Structure, text: &str) -> Result<()> {
        let parsed = Self::read(doc, note, text);
        if self.groups != parsed.groups || self.labels != parsed.labels {
            return Err(
                "Unexpected block boundaries or detached ID. Use split_list or merge_lists for list changes",
            );
        }
        Ok(())
    }

    pub(super) fn insert(&self, doc: &mut Document, at: usize, mut rows: Vec<Row>) {
        // A YAML closing delimiter never needs a paragraph separator.
        if at > self.first_content && !doc.rows[at - 1].text.trim().is_empty() {
            rows.insert(0, doc.allocate(String::new()));
        }
        if doc.rows.get(at).is_some_and(|r| !r.text.trim().is_empty()) {
            rows.push(doc.allocate(String::new()));
        }
        doc.rows.splice(at..at, rows);
    }

    pub(super) fn remove(&self, doc: &mut Document, lines: Lines) -> Vec<Row> {
        // Only discard a separator between blocks. Whitespace before the
        // first block belongs to the document, even if it is the only block.
        let at = lines.start - 1;
        let rows = doc.rows.drain(at..lines.end).collect();
        let separator_before = at > self.first_content && doc.rows[at - 1].text.is_empty();
        if (at == self.first_content || separator_before)
            && doc.rows.get(at).is_some_and(|r| r.text.is_empty())
        {
            doc.rows.remove(at);
        } else if at == doc.rows.len() && separator_before {
            doc.rows.pop();
        }
        rows
    }
}

fn ids(rows: &[Row]) -> Vec<usize> {
    rows.iter().map(|r| r.id).collect()
}

pub(super) fn paragraph(doc: &mut Document, text: &str) -> Result<Vec<Row>> {
    let mut remaining = 4096usize.saturating_sub(text.matches('\n').count());
    text.split('\n')
        .map(|s| {
            remaining = remaining
                .checked_sub(check_text(s)?)
                .ok_or("Paragraph exceeds 4096 bytes")?;
            Ok(doc.allocate(s.into()))
        })
        .collect()
}

pub(super) fn restyle(
    doc: &mut Document,
    note: &Structure,
    lines: Lines,
    bullet: char,
) -> Result<()> {
    for task in note
        .tasks_in(lines)
        .iter()
        .filter(|t| t.parent_line.is_none())
    {
        let (n, _) = doc.item(note, task.line)?;
        if n != 0 {
            return Err("Expected unindented list");
        }
        doc.rows[task.line - 1]
            .text
            .replace_range(..1, &bullet.to_string());
    }
    Ok(())
}
