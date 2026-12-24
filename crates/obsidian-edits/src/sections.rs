use crate::{
    Result, SectionPosition,
    document::{Document, Owner, check_text, heading, inert},
    placement::Targets,
};
use obsidian_markdown::Structure;
use std::collections::BTreeMap;

/// Heading indices are local to this parse. Only row IDs survive an operation.
pub struct Sections<'a> {
    pub doc: &'a mut Document,
    pub note: &'a Structure,
    pub owners: &'a mut BTreeMap<usize, Owner>,
    pub targets: &'a mut Targets,
    pub defaults: &'a [u8],
}

impl Sections<'_> {
    fn parent_id(&self, parent: Option<usize>) -> Option<usize> {
        parent.map(|i| self.doc.id(self.note.headings[i].lines.start))
    }

    fn parent(&self, line: usize) -> Result<Option<usize>> {
        if line == 0 {
            Ok(None)
        } else {
            heading(self.note, line).map(Some)
        }
    }

    fn insertion(
        &mut self,
        parent: Option<usize>,
        position: Option<&SectionPosition>,
        id: usize,
    ) -> Result<usize> {
        use SectionPosition::*;
        let headings = &self.note.headings;
        let end = parent.map_or(self.doc.rows.len(), |p| headings[p].lines.end);
        let (at, preceding) = match position {
            None | Some(Last {}) => return Ok(end),
            Some(First {}) => {
                let first = headings.iter().find(|h| h.parent == parent);
                (first.map_or(end, |h| h.lines.start - 1), None)
            }
            Some(
                Before {
                    heading_line,
                    section_ref,
                }
                | After {
                    heading_line,
                    section_ref,
                },
            ) => {
                let line = self
                    .targets
                    .line(self.doc, *heading_line, section_ref.as_deref())?;
                let anchor = &headings[heading(self.note, line)?];
                if anchor.parent != parent || self.doc.id(line) == id {
                    return Err("Choose a different direct sibling heading as the anchor");
                }
                if matches!(position, Some(Before { .. })) {
                    return Ok(line - 1);
                }
                (anchor.lines.end, Some(self.doc.id(line)))
            }
        };
        // Repeated first/after placements at a single gap retain batch order.
        let key = (self.parent_id(parent), preceding);
        if let Some(last) = self.targets.section_tails.insert(key, id) {
            let line = self.doc.original(last)?;
            let tail = &headings[heading(self.note, line)?];
            if tail.parent != parent || line <= at && preceding.is_some() {
                return Err("The earlier section placement has moved");
            }
            return Ok(tail.lines.end);
        }
        Ok(at)
    }

    pub fn ensure(
        &mut self,
        line: usize,
        title: &str,
        level: Option<u8>,
        position: Option<&SectionPosition>,
    ) -> Result<usize> {
        check_text(title)?;
        inert(title)?;
        let parent = self.parent(line)?;
        let mut matching = self
            .note
            .headings
            .iter()
            .filter(|h| h.parent == parent && h.title == title);
        if let Some(h) = matching.next() {
            if matching.next().is_some() || level.is_some_and(|l| l != h.level) {
                return Err("Ambiguous or mismatched heading. Use an exact section block_ref");
            }
            return Ok(self.doc.id(h.lines.start));
        }
        let level = self.level(parent, level)?;
        let row = self
            .doc
            .allocate(format!("{} {title}", "#".repeat(level.into())));
        let id = row.id;
        let at = self.insertion(parent, position, id)?;
        self.owners.insert(
            id,
            Owner::Heading(self.parent_id(parent), level, title.into()),
        );
        self.doc.rows.insert(at, row);
        Ok(id)
    }

    pub fn update(&mut self, line: usize, title: &str) -> Result<usize> {
        check_text(title)?;
        inert(title)?;
        let h = &self.note.headings[heading(self.note, line)?];
        let id = self.doc.id(line);
        if h.title == title {
            return Ok(id);
        }
        if self
            .note
            .headings
            .iter()
            .any(|other| other.parent == h.parent && other.title == title)
        {
            return Err("A sibling already has this title");
        }
        // Only replace the literal title. Keep indentation, separators, optional
        // closing hashes and Setext underlines. Never strip inline markup.
        let raw = &self.doc.rows[line - 1].text;
        let content = raw.trim_start_matches(' ');
        let start = if let Some(hashes) = atx_prefix(raw, h.level) {
            raw.len() - raw[hashes.end..].trim_start_matches([' ', '\t']).len()
        } else if content.trim_end() == h.title
            && self.doc.rows.get(line).is_some_and(|row| {
                let underline = row.text.trim();
                !underline.is_empty()
                    && underline
                        .bytes()
                        .all(|c| c == if h.level == 1 { b'=' } else { b'-' })
            })
        {
            raw.len() - content.len()
        } else {
            return Err("Rename requires a plain single-line heading");
        };
        let suffix = raw[start..]
            .strip_prefix(&h.title)
            .ok_or("Cannot rename a formatted heading")?;
        if h.title.is_empty() || !suffix.trim().bytes().all(|c| c == b'#') {
            return Err("Cannot rename a formatted or empty heading");
        }
        self.doc.rows[line - 1]
            .text
            .replace_range(start..start + h.title.len(), title);
        self.owners.insert(
            id,
            Owner::Heading(self.parent_id(h.parent), h.level, title.into()),
        );
        Ok(id)
    }

    pub fn remove(&mut self, line: usize, expected: &str, empty_only: bool) -> Result<()> {
        let h = &self.note.headings[heading(self.note, line)?];
        let end = h.lines.end;
        // Reject headings inside list items or quotes. Their physical first
        // line can also contain a marker belonging to an enclosing block.
        let first = &self.doc.rows[line - 1].text;
        if atx_prefix(first, h.level).is_none()
            && !(h.title_end == line + 1
                && first.trim() == h.title
                && self.doc.rows[line]
                    .text
                    .trim()
                    .bytes()
                    .all(|c| c == if h.level == 1 { b'=' } else { b'-' }))
        {
            return Err("Section removal requires a standalone ATX or plain Setext heading");
        }
        if empty_only
            && self.doc.rows[h.title_end..end]
                .iter()
                .any(|r| !r.text.trim().is_empty())
        {
            return Err(
                "Section has content or child headings. Review the subtree before using remove_section",
            );
        }
        // Earlier batch operations can change a section via a result reference.
        // Check the actual bytes and surviving row identities just before removal.
        let text = self.doc.render();
        let catalog = self.note.catalog(&text, "", "", "");
        let span = catalog
            .get(obsidian_markdown::catalog::Kind::Section, line)
            .ok_or("Missing section")?;
        let start_id = self.doc.id(line);
        if catalog.hash(span) != expected
            || self.doc.rows[line - 1..end]
                .iter()
                .enumerate()
                .any(|(i, row)| row.id != start_id + i)
            || self
                .targets
                .refs
                .values()
                .any(|id| (start_id..=self.doc.id(end)).contains(id))
        {
            return Err("Section changed or referenced in this batch. Refresh list_blocks");
        }
        for row in self.doc.rows.drain(line - 1..end) {
            self.owners.remove(&row.id);
        }
        Ok(())
    }

    pub fn move_tree(
        &mut self,
        line: usize,
        parent_line: Option<usize>,
        position: Option<&SectionPosition>,
    ) -> Result<usize> {
        let index = heading(self.note, line)?;
        let source = &self.note.headings[index];
        if position.is_none() && parent_line.is_none() {
            return Err("Supply a section position or destination parent");
        }
        let parent = match parent_line {
            None => source.parent,
            Some(n) if (line..=source.lines.end).contains(&n) => {
                return Err("Cannot move a section inside itself");
            }
            Some(n) => self.parent(n)?,
        };
        let id = self.doc.id(line);
        // A heading explicitly moved again by reference no longer marks
        // the end of a previous first/after group.
        self.targets.section_tails.retain(|_, tail| *tail != id);
        let at = self.insertion(parent, position, id)?;
        let end = source.lines.end;
        if (line..end).contains(&at) {
            return Err("Destination splits the moving section");
        }
        let level = if parent == source.parent {
            source.level
        } else {
            if self
                .note
                .headings
                .iter()
                .any(|h| h.parent == parent && h.title == source.title)
            {
                return Err("Destination already has a section with this title");
            }
            self.level(parent, None)
                .map_err(|_| "Cannot infer a valid level for this destination parent")?
        };
        let delta = level as i8 - source.level as i8;
        let parent_id = self.parent_id(parent);
        for row in &self.doc.rows[line - 1..end] {
            crate::media::body_text(&row.text)?;
        }
        for h in self.note.headings[index..]
            .iter()
            .take_while(|h| h.lines.start <= end)
        {
            let row = &mut self.doc.rows[h.lines.start - 1];
            let Some(Owner::Heading(owner, depth, _)) = self.owners.get_mut(&row.id) else {
                return Err("Unsupported heading in section");
            };
            if row.id == id {
                *owner = parent_id
            }
            if delta != 0 {
                let new_level = depth
                    .checked_add_signed(delta)
                    .filter(|n| (1..=6).contains(n))
                    .ok_or("Moving a descendant would exceed H6")?;
                let hashes = atx_prefix(&row.text, *depth)
                    .ok_or("Changing heading levels requires ATX headings")?;
                row.text
                    .replace_range(hashes, &"#".repeat(new_level.into()));
                *depth = new_level;
            }
        }
        if at < line - 1 {
            swap_sections(&mut self.doc.rows[at..end], line - 1 - at);
        } else if at > end {
            swap_sections(&mut self.doc.rows[line - 1..at], end - line + 1);
        }
        Ok(id)
    }

    fn level(&self, parent: Option<usize>, level: Option<u8>) -> Result<u8> {
        let note = self.note;
        let siblings = || note.headings.iter().filter(|h| h.parent == parent);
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
                let depth =
                    parent.map_or(0, |i| note.heading_path(note.headings[i].lines.start).len());
                self.defaults
                    .get(depth)
                    .copied()
                    .unwrap_or(1)
                    .max(parent_level + 1)
            }
        };
        if level <= parent_level || level > 6 {
            return Err("Heading must be deeper than its parent and at most H6");
        }
        Ok(level)
    }
}

// Swap the moving subtree and the text it passes over. Keep the blank
// separators between them and the file's trailing whitespace in place.
fn swap_sections(rows: &mut [crate::document::Row], split: usize) {
    let content_end = |rows: &[crate::document::Row]| {
        rows.iter()
            .rposition(|r| !r.text.trim().is_empty())
            .map_or(0, |i| i + 1)
    };
    let left_end = content_end(&rows[..split]);
    let right_end = split + content_end(&rows[split..]);
    rows[..left_end].reverse();
    rows[left_end..split].reverse();
    rows[split..right_end].reverse();
    rows[..right_end].reverse();
}

fn atx_prefix(raw: &str, level: u8) -> Option<std::ops::Range<usize>> {
    let content = raw.trim_start_matches(' ');
    let start = raw.len() - content.len();
    let hashes = content.bytes().take_while(|&c| c == b'#').count();
    (start <= 3
        && hashes == level as usize
        && (content.len() == hashes || content[hashes..].starts_with([' ', '\t'])))
    .then_some(start..start + hashes)
}
