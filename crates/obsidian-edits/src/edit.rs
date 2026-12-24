use crate::{
    Operation, Result,
    document::{Document, MAX_NOTE, Owner, Row, check_text, task},
    placement::{Place, Selector, Targets},
    sections,
};
use obsidian_markdown::Structure;
use std::collections::BTreeMap;

type Owners = BTreeMap<usize, Owner>;

pub struct Input {
    pub doc: Document,
    pub note: Structure,
    pub owners: Owners,
}

impl Input {
    pub fn parse(text: &str) -> Result<Self> {
        let doc = Document::load(text)?;
        let note = Structure::parse(text);
        let owners = doc.owners(&note)?;
        Ok(Self { doc, note, owners })
    }
}

pub(crate) fn new_task(
    doc: &mut Document,
    owners: &mut Owners,
    place: &Place,
    text: &str,
    marker: Option<char>,
) -> Result<Row> {
    check_text(text)?;
    let c = marker.unwrap_or(' ');
    if c.is_control() {
        return Err("Invalid checkbox marker");
    }
    let row = doc.allocate(format!("{}{} [{c}] {text}", place.indent, place.bullet));
    crate::media::body_text(&row.text)?;
    owners.insert(row.id, Owner::Task(place.heading, place.parent));
    Ok(row)
}

pub(crate) fn replace_body(
    doc: &mut Document,
    note: &Structure,
    line: usize,
    text: Option<&str>,
    marker: Option<char>,
    expected: Option<char>,
) -> Result<()> {
    let t = task(note, line)?;
    if marker.is_some() != expected.is_some() || expected.is_some_and(|c| c != t.marker) {
        return Err("Marker change requires the correct expected_marker");
    }
    // A pre-upgrade pinned batch may still contain a plain marker update.
    // Only the public compiler has the selector needed to confirm deletion.
    if t.delete_on_completion && !matches!(t.marker, 'x' | 'X') && matches!(marker, Some('x' | 'X'))
    {
        return Err("Completion requires removal. Preview again with target.content_hash");
    }
    let (n, _) = doc.item(note, line)?;
    let row = &mut doc.rows[line - 1].text;
    if let Some(text) = text {
        check_text(text)?;
        let start = row
            .len()
            .checked_sub(t.body.len())
            .filter(|&i| row.is_char_boundary(i) && i >= n + 4 + t.marker.len_utf8())
            .ok_or("Invalid task span")?;
        row.truncate(start);
        if !row.ends_with([' ', '\t']) {
            row.push(' ')
        }
        row.push_str(text);
        // Native IDs are addressable metadata, independent of replacement prose.
        if let Some(block) = note
            .blocks
            .iter()
            .find(|b| b.lines.start == line && b.lines.end == line)
        {
            row.push_str(" ^");
            row.push_str(&block.id);
        }
    }
    if let Some(c) = marker {
        if c.is_control() {
            return Err("Invalid marker");
        }
        row.replace_range(n + 3..n + 3 + t.marker.len_utf8(), &c.to_string());
    }
    crate::media::body_text(row).map(|_| ())
}

// Reindent only a shared literal prefix. Never guess tab columns.
fn place_rows(mut rows: Vec<Row>, place: &Place, old_prefix: &str, copy: bool) -> Result<Vec<Row>> {
    let mut remaining = MAX_NOTE;
    for (i, row) in rows.iter_mut().enumerate() {
        let text = &row.text;
        crate::media::body_text(text)?;
        if copy
            && (text.contains('^')
                || text.contains("](")
                || text.contains("[[")
                || text.contains("]["))
        {
            return Err("Copy contains a block ID or a link. Supply explicit task text instead");
        }
        if text.trim().is_empty() {
            continue;
        }
        let rest = text
            .strip_prefix(old_prefix)
            .ok_or("Inconsistent indentation")?;
        remaining = remaining
            .checked_sub(place.indent.len() + rest.len())
            .ok_or("Reindented subtree exceeds size limit")?;
        row.text = if i == 0 {
            format!("{}{}{}", place.indent, place.bullet, &rest[1..])
        } else {
            format!("{}{rest}", place.indent)
        };
    }
    Ok(rows)
}

fn transplant(
    owners: &mut Owners,
    original: &Owners,
    rows: &[Row],
    ids: &BTreeMap<usize, usize>,
    place: &Place,
) -> Result<()> {
    let mapped = |id: usize| {
        ids.get(&id)
            .copied()
            .ok_or("Subtree extends outside selection")
    };
    for row in rows {
        let Some(owner) = original.get(&row.id) else {
            continue;
        };
        let new = match owner {
            Owner::Task(..) if row.id == rows[0].id => Owner::Task(place.heading, place.parent),
            Owner::Task(_, Some(p)) => Owner::Task(place.heading, Some(mapped(*p)?)),
            Owner::Other(_, Some(p)) => Owner::Other(place.heading, Some(mapped(*p)?)),
            _ => return Err("Unsafe subtree boundary"),
        };
        owners.insert(mapped(row.id)?, new);
    }
    Ok(())
}

pub fn apply(
    input: &Input,
    targets: &mut Targets,
    op: &Operation,
    sources: &BTreeMap<String, Input>,
    levels: &[u8],
) -> Result<(Input, Option<usize>)> {
    use Operation::*;
    match op {
        Metadata { action, .. } => return crate::metadata::apply(input, action),
        Block { id, action } => return crate::blocks::apply(input, targets, id, action),
        _ => {}
    }
    let note = &input.note;
    let mut doc = input.doc.clone();
    let mut owners = input.owners.clone();
    let mut sections = sections::Sections {
        doc: &mut doc,
        note,
        owners: &mut owners,
        targets,
        defaults: levels,
    };
    let mut removed = false;
    let id = match op {
        Metadata { .. } | Block { .. } => unreachable!(),
        Skipped { .. } => return Err("Unresolved operation"),
        Patch {
            start_line,
            old_lines,
            new_lines,
            ..
        } => {
            let first = crate::patch::replace(
                &mut doc,
                note,
                &mut owners,
                targets.original_len,
                *start_line,
                old_lines,
                new_lines,
            )?;
            removed = first.is_none();
            first.unwrap_or(*start_line)
        }
        EnsureSection {
            parent_heading_line,
            section_ref,
            title,
            level,
            position,
            ..
        } => {
            let line = sections.targets.line(
                sections.doc,
                *parent_heading_line,
                section_ref.as_deref(),
            )?;
            if line != 0 {
                crate::guard::Regions::check_source(input, line, line)?;
            }
            sections.ensure(line, title, *level, position.as_ref())?
        }
        UpdateSection {
            heading_line,
            section_ref,
            title,
            ..
        } => {
            let line =
                sections
                    .targets
                    .line(sections.doc, *heading_line, section_ref.as_deref())?;
            sections.update(line, title)?
        }
        MoveSection {
            heading_line,
            section_ref,
            parent_heading_line,
            parent_section_ref,
            position,
            ..
        } => {
            let line =
                sections
                    .targets
                    .line(sections.doc, *heading_line, section_ref.as_deref())?;
            let parent = if parent_heading_line.is_some() || parent_section_ref.is_some() {
                Some(sections.targets.line(
                    sections.doc,
                    *parent_heading_line,
                    parent_section_ref.as_deref(),
                )?)
            } else {
                None
            };
            if let Some(n) = parent.filter(|n| *n != 0) {
                crate::guard::Regions::check_source(input, n, n)?;
            }
            let heading = &note.headings[crate::document::heading(note, line)?];
            crate::guard::Regions::check_source(input, line, heading.lines.end)?;
            sections.move_tree(line, parent, position.as_ref())?
        }
        RemoveSection {
            heading_line,
            content_hash,
            empty_only,
            ..
        } => {
            let start = sections
                .targets
                .line(sections.doc, Some(*heading_line), None)?;
            let h = &note.headings[crate::document::heading(note, start)?];
            crate::guard::Regions::check_source(input, start, h.lines.end)?;
            sections.remove(start, content_hash, *empty_only)?;
            removed = true;
            *heading_line
        }
        RemoveTask {
            line,
            expected_end_line,
            ..
        } => {
            let start = targets.line(&doc, Some(*line), None)?;
            let t = task(note, start)?;
            doc.item(note, start)?;
            if doc.id(t.end_line) != *expected_end_line {
                return Err("Task subtree changed. Refresh list_blocks");
            }
            for row in doc.rows.drain(start - 1..t.end_line) {
                crate::media::body_text(&row.text)?;
                owners.remove(&row.id);
            }
            removed = true;
            *line
        }
        CreateTask {
            heading_line,
            section_ref,
            parent_line,
            parent_ref,
            list_member_line,
            list_ref,
            position,
            ..
        }
        | CopyTask {
            heading_line,
            section_ref,
            parent_line,
            parent_ref,
            list_member_line,
            list_ref,
            position,
            ..
        }
        | MoveTask {
            heading_line,
            section_ref,
            parent_line,
            parent_ref,
            list_member_line,
            list_ref,
            position,
            ..
        } => {
            let selector = Selector {
                heading_line: *heading_line,
                section_ref: section_ref.as_deref(),
                parent_line: *parent_line,
                parent_ref: parent_ref.as_deref(),
                member: *list_member_line,
                list_ref: list_ref.as_deref(),
                position: position.as_ref(),
            };
            let id = op.edited_line().unwrap_or_else(|| doc.next_id());
            let mut place = selector.locate(&doc, note, targets, id)?;
            let rows = match op {
                CreateTask { text, marker, .. } => {
                    vec![new_task(&mut doc, &mut owners, &place, text, *marker)?]
                }
                CopyTask { source, line, .. } => {
                    let other = sources.get(source).ok_or("Unknown source alias")?;
                    let t = task(&other.note, *line)?;
                    crate::guard::Regions::check_source(other, *line, t.end_line)?;
                    if other
                        .note
                        .links
                        .iter()
                        .any(|link| link.lines.start <= t.end_line && link.lines.end >= t.line)
                    {
                        return Err("Links require explicit task text");
                    }
                    let (n, bullet) = other.doc.item(&other.note, *line)?;
                    let rows = &other.doc.rows[line - 1..t.end_line];
                    // Keep the original bullet when starting a new list.
                    if place.empty {
                        place.bullet = bullet;
                    }
                    let mut copied = place_rows(rows.to_vec(), &place, &rows[0].text[..n], true)?;
                    let mut ids = BTreeMap::new();
                    for row in &mut copied {
                        let old = row.id;
                        *row = doc.allocate(std::mem::take(&mut row.text));
                        ids.insert(old, row.id);
                    }
                    transplant(&mut owners, &other.owners, rows, &ids, &place)?;
                    copied
                }
                MoveTask { line, .. } => {
                    let from = targets.line(&doc, Some(*line), None)?;
                    let t = task(note, from)?;
                    let (n, bullet) = doc.item(note, from)?;
                    if place.empty {
                        place.bullet = bullet;
                    }
                    crate::guard::Regions::check_source(input, from, t.end_line)?;
                    let rows = doc.rows[from - 1..t.end_line].to_vec();
                    let ids = rows.iter().map(|r| (r.id, r.id)).collect();
                    transplant(&mut owners, &input.owners, &rows, &ids, &place)?;
                    let moved = place_rows(rows.clone(), &place, &rows[0].text[..n], false)?;
                    detach(&mut doc, from, t.end_line, &mut place.at)?;
                    moved
                }
                _ => unreachable!(),
            };
            doc.rows.splice(place.at..place.at, rows);
            id
        }
        UpdateTask {
            line,
            text,
            marker,
            expected_marker,
            position,
            ..
        } => {
            if text.is_none() && marker.is_none() && position.is_none() {
                return Err("Empty update");
            }
            let from = targets.line(&doc, Some(*line), None)?;

            let placement = if let Some(position) = position {
                let t = task(note, from)?;
                let parent_line = t.parent_line.map(|p| doc.id(p));
                let heading_line = parent_line.is_none().then(|| {
                    note.heading_index(from)
                        .map_or(0, |i| doc.id(note.headings[i].lines.start))
                });
                let selector = Selector {
                    heading_line,
                    section_ref: None,
                    parent_line,
                    parent_ref: None,
                    member: Some(*line),
                    list_ref: None,
                    position: Some(position),
                };
                Some((selector.locate(&doc, note, targets, *line)?, t.end_line))
            } else {
                None
            };
            replace_body(
                &mut doc,
                note,
                from,
                text.as_deref(),
                *marker,
                *expected_marker,
            )?;
            if let Some((mut place, end)) = placement {
                crate::guard::Regions::check_source(input, from, end)?;
                let rows = detach(&mut doc, from, end, &mut place.at)?;
                for row in &rows {
                    crate::media::body_text(&row.text)?;
                }
                doc.rows.splice(place.at..place.at, rows);
            }
            *line
        }
    };
    let next = finish(input, doc, owners, matches!(op, Patch { .. }))?;
    if !removed {
        targets.refs.insert(op.id().into(), id);
    }
    Ok((next, (!removed).then_some(id)))
}

pub(crate) fn finish(input: &Input, doc: Document, owners: Owners, patch: bool) -> Result<Input> {
    let note = &input.note;
    let text = doc.render();
    if text.len() > MAX_NOTE || doc.rows.len() > 16384 {
        return Err("Edited note exceeds size limit");
    }
    let parsed = Structure::parse(&text);
    if patch {
        crate::patch::verify(&input.doc, note, &doc, &parsed, &text)?;
    }
    if parsed.body_start != note.body_start || doc.owners(&parsed)? != owners {
        return Err("Edit would change Markdown structure or unrelated ownership");
    }
    Ok(Input {
        doc,
        note: parsed,
        owners,
    })
}

fn detach(doc: &mut Document, start: usize, end: usize, at: &mut usize) -> Result<Vec<Row>> {
    if (*at >= start && *at < end) || end > doc.rows.len() {
        return Err("Cannot move into own subtree");
    }
    if *at >= end {
        *at -= end - start + 1
    }
    Ok(doc.rows.drain(start - 1..end).collect())
}
