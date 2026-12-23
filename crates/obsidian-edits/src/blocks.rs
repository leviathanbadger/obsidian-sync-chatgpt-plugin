//! Whole-block edits. The planner tracks row identities across reparses so
//! changes cannot silently absorb prose, split siblings or merge checklists.
mod layout;
use crate::{
    Result,
    document::{Document, MAX_NOTE, Owner, Row, check_text},
    edit::Input,
    placement::Targets,
    request::BlockContent,
};
use layout::{Layout, insert, paragraph, remove, restyle};
use obsidian_markdown::{Lines, Structure, catalog::Kind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct Bound {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Anchor {
    Original(Bound),
    Result(String),
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Gap {
    First,
    Last,
    Before(Anchor),
    After(Anchor),
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Site {
    pub heading: Option<usize>,
    pub section_ref: Option<String>,
    pub gap: Gap,
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Action {
    Insert {
        content: BlockContent,
        site: Site,
    },
    Update {
        target: Bound,
        text: String,
    },
    Remove {
        target: Bound,
    },
    Move {
        target: Bound,
        site: Site,
    },
    Split {
        target: Bound,
        before: usize,
        text: Option<String>,
    },
    Merge {
        target: Bound,
        second: Bound,
        separator: Option<Bound>,
    },
}

impl Action {
    pub(crate) fn site(&self) -> Option<&Site> {
        match self {
            Self::Insert { site, .. } | Self::Move { site, .. } => Some(site),
            _ => None,
        }
    }

    pub(crate) fn span(&self) -> Option<RangeInclusive<usize>> {
        match self {
            Self::Insert { .. } => None,
            Self::Merge { target, second, .. } => Some(target.start..=second.end),
            Self::Update { target, .. }
            | Self::Remove { target }
            | Self::Move { target, .. }
            | Self::Split { target, .. } => Some(target.start..=target.end),
        }
    }
}

impl Site {
    pub(crate) fn anchors(&self) -> [Option<usize>; 2] {
        let anchor = match self.gap {
            Gap::Before(Anchor::Original(b)) | Gap::After(Anchor::Original(b)) => Some(b.start),
            _ => None,
        };
        [self.heading, anchor]
    }

    // Return the insertion offset before any rows are detached.
    fn locate(
        &self,
        input: &Input,
        layout: &Layout,
        targets: &mut Targets,
        id: usize,
    ) -> Result<(usize, Option<usize>)> {
        let doc = &input.doc;
        let note = &input.note;
        let heading = targets.line(doc, self.heading, self.section_ref.as_deref())?;
        let (start, end, parent) = if heading == 0 {
            let first = note
                .headings
                .first()
                .map_or(doc.rows.len(), |h| h.lines.start - 1);
            let start = if note.body_start <= 3 && !note.frontmatter.invalid_yaml {
                0
            } else if note.body_start == doc.render().len() {
                doc.rows.len()
            } else {
                note.line_at(note.body_start).saturating_sub(1)
            };
            (start, first, None)
        } else {
            let idx = crate::document::heading(note, heading)?;
            let direct = note.direct_section(idx);
            let start = note.headings[idx].title_end;
            (start, direct.end, Some(doc.id(heading)))
        };
        let (mut at, key) = match &self.gap {
            Gap::First => (start, Some(0)),
            Gap::Last => (end, None),
            Gap::Before(anchor) | Gap::After(anchor) => {
                let lines = match anchor {
                    Anchor::Original(b) => layout.locate(doc, *b)?,
                    Anchor::Result(name) => {
                        let kind = targets
                            .blocks
                            .get(name)
                            .ok_or("Expected a prior block result")?;
                        layout.by_id(*kind, targets.refs[name])?
                    }
                };
                if lines.start <= start || lines.end > end {
                    return Err("Block anchor must be in the destination's direct content");
                }
                if matches!(self.gap, Gap::Before(_)) {
                    (lines.start - 1, None)
                } else {
                    (lines.end, Some(doc.id(lines.start)))
                }
            }
        };
        if let Some(key) = key
            && let Some(last) = targets.block_tails.insert((parent.unwrap_or(0), key), id)
        {
            let tail = layout.result(last)?;
            if tail.start <= start || tail.end > end {
                return Err("Insertion point changed");
            }
            at = tail.end;
        }
        if at < start || at > end {
            return Err("Unsafe section boundary");
        }
        Ok((at, parent))
    }
}

fn build(doc: &mut Document, content: &BlockContent) -> Result<(Kind, Vec<Row>)> {
    match content {
        BlockContent::Paragraph { text } => Ok((Kind::Paragraph, paragraph(doc, text)?)),
        BlockContent::List { tasks } => {
            if !(1..=64).contains(&tasks.len()) {
                return Err("A new list needs 1 to 64 tasks");
            }
            let rows = tasks
                .iter()
                .map(|task| {
                    check_text(&task.text)?;
                    let marker = task.marker.unwrap_or(' ');
                    if marker.is_control() || matches!(marker, '[' | ']') {
                        return Err("Invalid marker");
                    }
                    Ok(doc.allocate(format!("- [{marker}] {}", task.text)))
                })
                .collect::<Result<_>>()?;
            Ok((Kind::List, rows))
        }
    }
}

pub(crate) fn apply(
    input: &Input,
    targets: &mut Targets,
    id: &str,
    action: &Action,
) -> Result<(Input, Option<usize>)> {
    let mut doc = input.doc.clone();
    let mut owners = input.owners.clone();
    let text = doc.render();
    let mut layout = Layout::read(&doc, &input.note, &text);
    let protected = crate::guard::protected(&doc, &input.note, &text, false)?;
    let take = |target: Bound, layout: &mut Layout| -> Result<Lines> {
        let lines = layout.locate(&input.doc, target)?;
        let rows = &input.doc.rows[lines.start - 1..lines.end];
        for row in rows {
            if protected.contains(&row.id) {
                return Err("Block contains protected content");
            }
            crate::images::body_text(&row.text)?;
        }
        layout.forget(target.kind, rows)?;
        Ok(lines)
    };
    let result = match action {
        Action::Insert { site, content } => {
            let (kind, mut rows) = build(&mut doc, content)?;
            let first = rows[0].id;
            let (at, parent) = site.locate(input, &layout, targets, first)?;
            if kind == Kind::List {
                // Different bullets keep adjacent sibling lists distinct in
                // both Markdown and the task index, even across blank lines.
                let bullet = layout.bullet(&doc, at, '-');
                for row in &mut rows {
                    row.text.replace_range(..1, &bullet.to_string());
                }
            }
            for row in &rows {
                owners.insert(
                    row.id,
                    if kind == Kind::List {
                        Owner::Task(parent, None)
                    } else {
                        Owner::Other(parent, None)
                    },
                );
            }
            layout.expect(kind, &rows);
            insert(&mut doc, at, rows);
            Some((kind, first))
        }
        Action::Update { target, text } => {
            let lines = take(*target, &mut layout)?;
            let mut rows = paragraph(&mut doc, text)?;
            let first = doc.id(lines.start);
            let owner = owners.get(&first).ok_or("Missing paragraph owner")?.clone();
            // Preserve the inline ID exactly, including whitespace before it.
            if input
                .note
                .blocks
                .iter()
                .any(|b| (lines.start..lines.end).contains(&b.lines.end))
            {
                return Err("Paragraph contains multiple native blocks");
            }
            if let Some(b) = input.note.blocks.iter().find(|b| b.lines.end == lines.end) {
                let last = &doc.rows[lines.end - 1].text;
                let (prefix, _) = last.rsplit_once('^').ok_or("Unsupported paragraph ID")?;
                if prefix.trim().is_empty() || b.lines.start != lines.start {
                    return Err("Use an inline paragraph ID");
                }
                rows.last_mut()
                    .unwrap()
                    .text
                    .push_str(&last[prefix.trim_end().len()..]);
            }
            for row in &doc.rows[lines.start - 1..lines.end] {
                owners.remove(&row.id);
            }
            rows[0].id = first;
            for row in &rows {
                owners.insert(row.id, owner.clone());
            }
            layout.expect(Kind::Paragraph, &rows);
            doc.rows.splice(lines.start - 1..lines.end, rows);
            Some((Kind::Paragraph, first))
        }
        Action::Remove { target } => {
            let lines = take(*target, &mut layout)?;
            for row in remove(&mut doc, lines) {
                owners.remove(&row.id);
            }
            None
        }
        Action::Move { target, site } => {
            let lines = layout.locate(&doc, *target)?;
            let first = doc.id(lines.start);
            let (mut at, parent) = site.locate(input, &layout, targets, first)?;
            if (lines.start..lines.end).contains(&at) || site.anchors()[1] == Some(target.start) {
                return Err("Cannot move a block into itself");
            }
            take(*target, &mut layout)?;
            let rows = &doc.rows[lines.start - 1..lines.end];
            layout.expect(target.kind, rows);
            for row in rows {
                if let Some(owner) = owners.get_mut(&row.id) {
                    match owner {
                        Owner::Other(h, _) | Owner::Task(h, _) => *h = parent,
                        Owner::Heading(..) => return Err("Use move_section for headings"),
                    }
                }
            }
            let across = if at < lines.start {
                at..lines.start - 1
            } else {
                lines.end..at
            };
            if doc.rows[across].iter().any(|r| !r.text.trim().is_empty()) {
                if target.kind == Kind::List {
                    let (_, original) = doc.item(&input.note, lines.start)?;
                    let bullet = layout.bullet(&doc, at, original);
                    if bullet != original {
                        restyle(&mut doc, &input.note, lines, bullet)?;
                    }
                }
                let len = doc.rows.len();
                let rows = remove(&mut doc, lines);
                if at > lines.end {
                    at -= len - doc.rows.len();
                }
                insert(&mut doc, at, rows);
            }
            Some((target.kind, first))
        }
        Action::Split {
            target,
            before,
            text,
        } => {
            let lines = take(*target, &mut layout)?;
            let cut = doc.original(*before)?;
            if cut <= lines.start
                || cut > lines.end
                || crate::document::task(&input.note, cut)?
                    .parent_line
                    .is_some()
            {
                return Err("Split before a direct member other than the first");
            }
            let middle = cut - 1;
            let left_end = doc.rows[..middle]
                .iter()
                .rposition(|r| !r.text.trim().is_empty())
                .ok_or("Missing left list")?
                + 1;
            let right_id = doc.id(cut);
            let separator = if let Some(text) = text {
                let rows = paragraph(&mut doc, text)?;
                let Some(Owner::Task(parent, None)) = owners.get(&right_id).cloned() else {
                    return Err("Missing task parent");
                };
                for row in &rows {
                    owners.insert(row.id, Owner::Other(parent, None));
                }
                layout.expect(Kind::Paragraph, &rows);
                Some(rows)
            } else {
                let (_, bullet) = doc.item(&input.note, cut)?;
                restyle(
                    &mut doc,
                    &input.note,
                    Lines {
                        start: cut,
                        end: lines.end,
                    },
                    if bullet == '-' { '*' } else { '-' },
                )?;
                None
            };
            layout.expect(Kind::List, &doc.rows[lines.start - 1..left_end]);
            layout.expect(Kind::List, &doc.rows[middle..lines.end]);
            if let Some(rows) = separator {
                insert(&mut doc, middle, rows);
            }
            Some((Kind::List, right_id))
        }
        Action::Merge {
            target,
            second,
            separator,
        } => {
            let left = take(*target, &mut layout)?;
            let right = take(*second, &mut layout)?;
            if left.end >= right.start
                || input.note.heading_index(left.start) != input.note.heading_index(right.start)
            {
                return Err("Choose two lists in source order in one section");
            }
            let gap = separator.map(|b| take(b, &mut layout)).transpose()?;
            if let Some(s) = gap
                && (s.start <= left.end || s.end >= right.start)
            {
                return Err("Expected the intervening paragraph");
            }
            for line in left.end + 1..right.start {
                let row = &doc.rows[line - 1];
                if !row.text.trim().is_empty()
                    && !gap.is_some_and(|s| (s.start..=s.end).contains(&line))
                {
                    return Err(
                        "Lists must be adjacent or separated by one explicitly confirmed paragraph",
                    );
                }
                owners.remove(&row.id);
            }
            let (_, bullet) = doc.item(&input.note, left.start)?;
            restyle(&mut doc, &input.note, right, bullet)?;
            doc.rows.drain(left.end..right.start - 1);
            layout.expect(
                Kind::List,
                &doc.rows[left.start - 1..left.end + right.end - right.start + 1],
            );
            Some((Kind::List, doc.id(left.start)))
        }
    };
    let text = doc.render();
    if text.len() > MAX_NOTE || doc.rows.len() > 16384 {
        return Err("Edited note exceeds size limit");
    }
    let note = Structure::parse(&text);
    if input.note.body_start != note.body_start
        || note.frontmatter.invalid_yaml
        || doc.owners(&note)? != owners
        || protected != crate::guard::protected(&doc, &note, &text, false)?
    {
        return Err("Edit would change protected Markdown or unrelated ownership");
    }
    layout.verify(&doc, &note, &text)?;
    if let Some((kind, row)) = result {
        targets.refs.insert(id.into(), row);
        targets.blocks.insert(id.into(), kind);
    }
    Ok((Input { doc, note, owners }, result.map(|(_, row)| row)))
}
