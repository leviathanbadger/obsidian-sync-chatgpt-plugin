//! Shared safety boundary for semantic edits, fast paths and recovery.
use crate::{
    Result,
    document::{Document, inert},
    edit::Input,
};
use obsidian_markdown::Structure;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::collections::BTreeSet;

const DENIED: &str = "Edit touches protected Markdown, a template or executable content";

pub(crate) fn protected(
    doc: &Document,
    note: &Structure,
    text: &str,
    include_tasks: bool,
) -> Result<BTreeSet<usize>> {
    scan(doc, note, text, true, include_tasks)
}

// Structural operations may edit headings and typed properties. They never
// get an exception for executable content nested inside those structures.
pub(crate) struct Regions {
    rows: Vec<(usize, String)>,
}

impl Regions {
    pub fn capture(input: &Input) -> Result<Self> {
        let ids = scan(&input.doc, &input.note, &input.doc.render(), false, false)?;
        let rows = input
            .doc
            .rows
            .iter()
            .filter(|row| ids.contains(&row.id))
            .map(|row| (row.id, row.text.clone()))
            .collect();
        Ok(Self { rows })
    }

    pub fn verify(&self, input: &Input) -> Result<()> {
        if self.rows != Self::capture(input)?.rows {
            return Err(DENIED);
        }
        Ok(())
    }

    pub fn check_source(input: &Input, start: usize, end: usize) -> Result<()> {
        let ids = scan(&input.doc, &input.note, &input.doc.render(), false, false)?;
        if input
            .doc
            .rows
            .get(start - 1..end)
            .ok_or(DENIED)?
            .iter()
            .any(|row| ids.contains(&row.id))
        {
            return Err(DENIED);
        }
        Ok(())
    }
}

/// Validate an inverse journal diff, which has no surviving planner row IDs.
/// Compare the ordered protected text and authorize every changed YAML key.
pub fn validate_restore(
    before: &str,
    after: &str,
    property: impl Fn(&str) -> Result<()>,
) -> Result<()> {
    let old = Input::parse(before)?;
    let new = Input::parse(after)?;
    let a = Regions::capture(&old)?;
    let b = Regions::capture(&new)?;
    if a.rows
        .iter()
        .map(|(_, s)| s)
        .ne(b.rows.iter().map(|(_, s)| s))
    {
        return Err(DENIED);
    }
    let a = &old.note.frontmatter.properties;
    let b = &new.note.frontmatter.properties;
    for key in a.keys().chain(b.keys()) {
        if a.get(key) != b.get(key) {
            property(key)?;
        }
    }
    Ok(())
}

// Compare stable row IDs on both sides. This also catches context changes
// such as turning adjacent prose into code or activating a reference link.
fn scan(
    doc: &Document,
    note: &Structure,
    text: &str,
    structural: bool,
    include_tasks: bool,
) -> Result<BTreeSet<usize>> {
    let body = note.body_start;
    if note.frontmatter.invalid_yaml && body <= 3 {
        return Err("Ambiguous frontmatter. Resolve it before editing");
    }
    let mut ids = BTreeSet::new();
    let mut mark = |start: usize, end: usize| {
        if end > start {
            let first = note.line_at(start);
            let last = note.line_at(end - 1);
            ids.extend((first..=last).map(|line| doc.id(line)));
        }
    };
    // The optional UTF-8 signature belongs to the file, not the first row.
    if structural {
        mark(text.len() - text.trim_start_matches('\u{feff}').len(), body);
    }
    for def in &note.reference_definitions {
        mark(def.start, def.end);
    }
    let markdown = &text[body..];
    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_MATH;
    for (event, span) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Image { .. })
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_) => {}
            Event::Start(Tag::Heading { .. }) if structural => {}
            Event::Start(Tag::Link { dest_url, .. })
                if inert(&dest_url).is_err()
                    || dest_url.split_once(':').is_some_and(|(scheme, _)| {
                        matches!(scheme.to_ascii_lowercase().as_str(), "file" | "app")
                    }) => {}
            _ => continue,
        }
        mark(body + span.start, body + span.end);
    }
    // Obsidian comments and Templater expressions can span multiple lines.
    for (open, close) in [("%%", "%%"), ("<%", "%>"), ("{{", "}}")] {
        let mut cursor = 0;
        while let Some(offset) = text[cursor..].find(open) {
            let start = cursor + offset;
            cursor = start + open.len();
            cursor = text[cursor..]
                .find(close)
                .map_or(text.len(), |n| cursor + n + close.len());
            mark(start, cursor);
        }
    }
    // Blank lines have no Owner entry. Protect them too inside task trees.
    for task in note
        .tasks
        .iter()
        .filter(|task| include_tasks && task.parent_line.is_none())
    {
        ids.extend((task.line..=task.end_line).map(|line| doc.id(line)));
    }
    Ok(ids)
}
