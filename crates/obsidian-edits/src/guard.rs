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
pub(crate) const COMPLETED_DELETE: &str =
    "Cannot set delete on completion on an already completed task";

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
    completed_delete: BTreeSet<usize>,
    restricted: BTreeSet<usize>,
}

impl Regions {
    pub fn capture(
        input: &Input,
        mut validate: impl FnMut(&crate::Media) -> Result<()>,
    ) -> Result<Self> {
        // Only loosen the existing protected-row invariant for origins
        // explicitly granted by the writer. Probing performs no fetch.
        let restricted = input
            .note
            .links
            .iter()
            .filter(|l| l.embed && l.image_index.is_some())
            .filter_map(|l| {
                let origin = obsidian_vaults::write_policy::remote_image_origin(&l.target)?;
                validate(&crate::Media::ExistingRemoteOrigin(origin))
                    .err()
                    .map(|_| input.doc.id(l.lines.start))
            })
            .collect();
        Self::capture_rows(input, restricted)
    }

    fn capture_rows(input: &Input, restricted: BTreeSet<usize>) -> Result<Self> {
        let mut ids = scan(&input.doc, &input.note, &input.doc.render(), false, false)?;
        ids.extend(&restricted);
        let rows = input
            .doc
            .rows
            .iter()
            .filter(|row| ids.contains(&row.id))
            .map(|row| (row.id, row.text.clone()))
            .collect();
        // Grandfather existing malformed tasks by row identity. This covers
        // list insertion, copied descendants and grouped edits as well.
        let completed_delete = input
            .note
            .tasks
            .iter()
            .filter(|t| t.delete_on_completion && matches!(t.marker, 'x' | 'X'))
            .map(|t| input.doc.id(t.line))
            .collect();
        Ok(Self {
            rows,
            completed_delete,
            restricted,
        })
    }

    pub fn verify(&self, input: &Input) -> Result<()> {
        let next = Self::capture_rows(input, self.restricted.clone())?;
        if !next.completed_delete.is_subset(&self.completed_delete) {
            return Err(COMPLETED_DELETE);
        }
        if self.rows != next.rows {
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
    mut validate: impl FnMut(&crate::Media) -> Result<()>,
) -> Result<()> {
    let old = Input::parse(before)?;
    let new = Input::parse(after)?;
    let a = Regions::capture(&old, &mut validate)?;
    let b = Regions::capture(&new, &mut validate)?;
    // Undo can shift line numbers. Match existing exceptions by exact row
    // text and multiplicity, since there are no stable IDs across snapshots.
    if !b.completed_delete.is_empty() {
        let mut existing = std::collections::BTreeMap::new();
        for line in a.completed_delete {
            *existing
                .entry(&old.doc.rows[line - 1].text)
                .or_insert(0usize) += 1;
        }
        for line in b.completed_delete {
            let count = existing
                .get_mut(&new.doc.rows[line - 1].text)
                .ok_or(COMPLETED_DELETE)?;
            *count = count.checked_sub(1).ok_or(COMPLETED_DELETE)?;
        }
    }
    if a.rows
        .iter()
        .map(|(_, s)| s)
        .ne(b.rows.iter().map(|(_, s)| s))
    {
        return Err(DENIED);
    }
    crate::media::Changes::capture(&old, false)
        .verify(crate::media::Changes::capture(&new, false), validate)?;
    crate::metadata::validate_restore(
        &old.note.frontmatter.properties,
        &new.note.frontmatter.properties,
        property,
    )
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
    let mut allowed_images = std::collections::BTreeMap::<usize, usize>::new();
    for (event, span) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { dest_url, .. })
                if crate::media::literal(&markdown[span.clone()], &dest_url)
                    && note
                        .links
                        .binary_search_by_key(&(body + span.start), |link| link.source.start)
                        .is_ok_and(|i| {
                            let link = &note.links[i];
                            link.embed
                                && (link.image_index.is_some()
                                    || crate::media::youtube(&dest_url).is_some())
                                && link.source.end == body + span.end
                                && link.target.as_ref() == dest_url.as_ref()
                        }) =>
            {
                *allowed_images
                    .entry(note.line_at(body + span.start))
                    .or_default() += 1;
                continue;
            }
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
    // Never let a different parser interpretation (including an unresolved
    // reference, comment or indented example) evade image validation.
    for (i, row) in doc.rows.iter().enumerate() {
        let unmatched = row.text.contains("![")
            && row.text.matches("![").count() != allowed_images.get(&(i + 1)).copied().unwrap_or(0);
        // Plain commands and inline queries can be meaningful to plugins even
        // outside CommonMark links, including in a YAML scalar. A task body
        // replacement must not erase them before we inspect the original.
        if unmatched
            || row.text.contains('`')
            || (row.text.contains(':')
                && crate::document::active_scheme(&row.text)
                && crate::media::body_text(&row.text).is_err())
        {
            ids.insert(row.id);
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
