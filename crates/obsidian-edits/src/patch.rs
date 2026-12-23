//! Exact, whole-line replacements. No path lookup, text search or rebasing.
use crate::guard::protected;
use crate::{
    Result,
    document::{Document, Owner, check_text},
};
use obsidian_markdown::Structure;
use std::collections::BTreeMap;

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
