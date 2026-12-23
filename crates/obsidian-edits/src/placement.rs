use crate::{
    Position, Result,
    document::{Document, heading, task},
};
use obsidian_markdown::Structure;
use std::collections::BTreeMap;

#[derive(Default, Clone)]
pub struct Targets {
    pub blocks: BTreeMap<String, obsidian_markdown::catalog::Kind>,
    pub block_tails: BTreeMap<(usize, usize), usize>,
    pub refs: BTreeMap<String, usize>,
    // Remember the last insertion at a stable gap for repeated first/after.
    pub tails: BTreeMap<(Option<usize>, Option<usize>, usize), usize>,
    // (destination parent, preceding sibling), keyed by stable row IDs.
    pub section_tails: BTreeMap<(Option<usize>, Option<usize>), usize>,
    pub original_len: usize,
}

impl Targets {
    pub fn line(
        &self,
        doc: &Document,
        line: Option<usize>,
        reference: Option<&str>,
    ) -> Result<usize> {
        match (line, reference) {
            (Some(0), None) => Ok(0),
            (Some(id), None) if id <= self.original_len => doc.original(id),
            (None, Some(name)) if self.blocks.contains_key(name) => {
                Err("Use a block result as a block anchor or list destination")
            }
            (None, Some(name)) => doc.original(
                *self
                    .refs
                    .get(name)
                    .ok_or("Missing or failed operation reference")?,
            ),
            _ => Err("Choose one original block or earlier operation reference"),
        }
    }
}

pub struct Place {
    pub empty: bool,
    pub at: usize,
    pub indent: String,
    pub bullet: char,
    pub heading: Option<usize>,
    pub parent: Option<usize>,
}

#[derive(PartialEq)]
pub struct Selector<'a> {
    pub heading_line: Option<usize>,
    pub section_ref: Option<&'a str>,
    pub parent_line: Option<usize>,
    pub parent_ref: Option<&'a str>,
    pub member: Option<usize>,
    pub list_ref: Option<&'a str>,
    pub position: Option<&'a Position>,
}

impl Selector<'_> {
    pub fn locate(
        &self,
        doc: &Document,
        note: &Structure,
        targets: &mut Targets,
        id: usize,
    ) -> Result<Place> {
        let result_member = if let Some(name) = self.list_ref {
            if targets.blocks.get(name) != Some(&obsidian_markdown::catalog::Kind::List) {
                return Err("Expected an earlier list result");
            }
            Some(doc.original(*targets.refs.get(name).ok_or("Missing list result")?)?)
        } else {
            None
        };
        let parent = if self.parent_line.is_some() || self.parent_ref.is_some() {
            if self.heading_line.is_some() || self.section_ref.is_some() {
                return Err("Choose a task parent or a section");
            }
            let line = targets.line(doc, self.parent_line, self.parent_ref)?;
            Some(task(note, line)?)
        } else {
            None
        };
        let section = if let Some(parent) = parent {
            note.heading_index(parent.line)
        } else if let Some(line) = result_member {
            note.heading_index(line)
        } else {
            let line = targets.line(doc, self.heading_line, self.section_ref)?;
            if line == 0 {
                None
            } else {
                Some(heading(note, line)?)
            }
        };
        let heading_id = section.map(|j| doc.id(note.headings[j].lines.start));
        let parent_id = parent.map(|p| doc.id(p.line));
        let position = self.position.unwrap_or(&Position::Last {});
        let relative = match position {
            Position::Before {
                task_line,
                task_ref,
            }
            | Position::After {
                task_line,
                task_ref,
            } => Some(targets.line(doc, *task_line, task_ref.as_deref())?),
            _ => None,
        };
        let member = self
            .member
            .map(|n| targets.line(doc, Some(n), None))
            .transpose()?
            .or(result_member);
        let lists = note.task_lists(&doc.render());
        let mut possible = lists.iter().filter(|l| {
            if l[0].parent_line != parent.map(|p| p.line)
                || note.heading_index(l[0].line) != section
            {
                return false;
            }
            [relative, member]
                .into_iter()
                .flatten()
                .all(|n| l.iter().any(|t| t.line == n))
        });
        let list = possible.next();
        if possible.next().is_some() {
            return Err("Several lists match. Choose a list destination or a sibling anchor");
        }
        let (mut at, indent, bullet, group) = if let Some(list) = list {
            let first = list[0];
            let (n, bullet) = doc.item(note, first.line)?;
            let anchor = relative.map(|line| task(note, line)).transpose()?;
            let at = match position {
                Position::First {} => first.line - 1,
                Position::Last {} => list.last().unwrap().end_line,
                Position::Before { .. } => anchor.unwrap().line - 1,
                Position::After { .. } => anchor.unwrap().end_line,
            };
            let indent = doc.rows[first.line - 1].text[..n].to_owned();
            if parent.is_none() && !indent.is_empty() {
                return Err("Ambiguous indented root list");
            }
            let group = list.iter().map(|t| doc.id(t.line)).min().unwrap();
            (at, indent, bullet, group)
        } else if relative.is_some() || member.is_some() {
            return Err("Anchor must be a direct sibling in the selected list");
        } else if let Some(p) = parent {
            let (n, bullet) = doc.item(note, p.line)?;
            let prefix = &doc.rows[p.line - 1].text[..n];
            (p.end_line, format!("{prefix}\t"), bullet, id)
        } else {
            let end = section
                .map(|i| note.direct_section(i).end)
                .unwrap_or_else(|| {
                    note.headings
                        .first()
                        .map_or(doc.rows.len(), |h| h.lines.start - 1)
                });
            (end, String::new(), '-', id)
        };
        let gap = match position {
            Position::First {} => Some(group),
            Position::After { .. } => relative.map(|line| doc.id(line) + usize::MAX / 2),
            _ => None,
        };
        if let Some(gap) = gap {
            let key = (heading_id, parent_id, gap);
            if let Some(last) = targets.tails.insert(key, id) {
                at = task(note, doc.original(last)?)?.end_line;
            }
        }
        Ok(Place {
            empty: list.is_none(),
            at,
            indent,
            bullet,
            heading: heading_id,
            parent: parent_id,
        })
    }
}
