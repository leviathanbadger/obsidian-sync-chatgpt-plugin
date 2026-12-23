use crate::{
    Result,
    document::{Document, Owner, check_text, heading},
};
use obsidian_markdown::Structure;

pub fn ensure(
    doc: &mut Document,
    note: &Structure,
    line: usize,
    title: &str,
    level: Option<u8>,
    defaults: &[u8],
) -> Result<(usize, Owner)> {
    check_text(title)?;
    let parent = if line == 0 {
        None
    } else {
        Some(heading(note, line)?)
    };
    let parent_id = parent.map(|_| doc.id(line));
    let owner = |level| Owner::Heading(parent_id, level, title.to_string());
    let siblings = || note.headings.iter().filter(|h| h.parent == parent);
    let mut matching = siblings().filter(|h| h.title == title);
    if let Some(h) = matching.next() {
        if matching.next().is_some() || level.is_some_and(|l| l != h.level) {
            return Err("Ambiguous or mismatched heading. Use an exact heading_line");
        }
        return Ok((doc.id(h.lines.start), owner(h.level)));
    }
    let parent_level = parent.map_or(0, |i| note.headings[i].level);
    let level = if let Some(level) = level {
        level
    } else {
        let mut levels = siblings().map(|h| h.level).collect::<Vec<_>>();
        if levels.is_empty()
            && let Some(i) = parent
        {
            let grandparent = note.headings[i].parent;
            levels.extend(
                note.headings
                    .iter()
                    .filter(|h| {
                        h.parent
                            .is_some_and(|j| note.headings[j].parent == grandparent)
                    })
                    .map(|h| h.level),
            );
        }
        if let Some(&first) = levels.first() {
            if levels.iter().any(|l| *l != first) {
                return Err("Mixed heading levels. Supply level explicitly");
            }
            first
        } else {
            let depth = if parent.is_some() {
                note.heading_path(line).len()
            } else {
                0
            };
            defaults
                .get(depth)
                .copied()
                .unwrap_or(1)
                .max(parent_level + 1)
        }
    };
    if level <= parent_level || level > 6 {
        return Err("Heading must be deeper than its parent and at most H6");
    }
    let at = parent.map_or(doc.rows.len(), |i| note.headings[i].lines.end);
    let row = doc.allocate(format!("{} {title}", "#".repeat(level.into())));
    let id = row.id;
    doc.rows.insert(at, row);
    Ok((id, owner(level)))
}
