//! Exact, whole-line replacements. No path lookup, text search or rebasing.
use crate::{
    Result,
    document::{Document, Owner, check_text, inert},
};
use obsidian_markdown::Structure;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::collections::{BTreeMap, BTreeSet};

pub fn replace(
    doc: &mut Document,
    note: &Structure,
    owners: &mut BTreeMap<usize, Owner>,
    original_len: usize,
    start: usize,
    old: &[String],
    new: &[String],
) -> Result<Option<usize>> {
    if !(1..=128).contains(&old.len()) || new.len() > 128 {
        return Err("Patch requires 1–128 old lines and at most 128 new lines");
    }
    if start == 0 || start > original_len || old.len() > original_len - start + 1 {
        return Err("Patch range outside the original destination");
    }
    let line = doc.original(start)?;
    let range = line - 1..line - 1 + old.len();
    // A previous insertion can split a span even when its first line survives.
    let exact = doc.rows.get(range.clone()).is_some_and(|rows| {
        rows.iter()
            .zip(old)
            .enumerate()
            .all(|(i, (row, expected))| row.id == start + i && row.text == *expected)
    });
    if !exact {
        return Err("Patch text or range mismatch. Reread the note and prepare a new preview");
    }
    for text in old.iter().chain(new) {
        if text.len() <= 4096 && text.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            continue;
        }
        check_text(text)?;
    }
    let heading = note
        .heading_index(line)
        .map(|i| doc.id(note.headings[i].lines.start));
    for row in &doc.rows[range.clone()] {
        if let Some(owner) = owners.remove(&row.id)
            && owner != Owner::Other(heading, None)
        {
            return Err("Use task or section operations for structured content");
        }
    }
    // Fresh IDs ensure a replacement cannot masquerade as an original anchor.
    let first = (!new.is_empty()).then(|| doc.next_id());
    let replacement = new
        .iter()
        .map(|text| {
            let row = doc.allocate(text.clone());
            if !text.trim().is_empty() {
                owners.insert(row.id, Owner::Other(heading, None));
            }
            row
        })
        .collect::<Vec<_>>();
    doc.rows.splice(range, replacement);
    Ok(first)
}

// Compare stable row IDs on both sides. This also catches context changes
// such as turning adjacent prose into code or activating a reference link.
pub(crate) fn protected(
    doc: &Document,
    note: &Structure,
    text: &str,
    include_tasks: bool,
) -> Result<BTreeSet<usize>> {
    let body = note.body_start;
    if note.frontmatter.invalid_yaml && body <= 3 {
        return Err("Ambiguous frontmatter. Resolve it before patching");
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
    mark(text.len() - text.trim_start_matches('\u{feff}').len(), body);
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
            Event::Start(
                Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Heading { .. } | Tag::Image { .. },
            )
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_) => {}
            Event::Start(Tag::Link { dest_url, .. }) if inert(&dest_url).is_err() => {}
            _ => continue,
        }
        mark(body + span.start, body + span.end);
    }
    // Obsidian comments and Templater expressions can span multiple lines.
    for (open, close) in [("%%", "%%"), ("<%", "%>"), ("{{", "}}")] {
        let mut cursor = 0;
        while let Some(offset) = markdown[cursor..].find(open) {
            let start = cursor + offset;
            cursor = start + open.len();
            cursor = markdown[cursor..]
                .find(close)
                .map_or(markdown.len(), |n| cursor + n + close.len());
            mark(body + start, body + cursor);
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

pub fn verify(
    before: &Document,
    old: &Structure,
    after: &Document,
    new: &Structure,
    text: &str,
) -> Result<()> {
    if old.body_start != new.body_start
        || protected(before, old, &before.render(), true)? != protected(after, new, text, true)?
    {
        return Err("Patch would touch protected Markdown, frontmatter or executable content");
    }
    Ok(())
}
