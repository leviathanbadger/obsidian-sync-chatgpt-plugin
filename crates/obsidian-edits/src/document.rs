//! Stable line identities let all operations address the original revision.
use obsidian_markdown::{Structure, Task};
use std::collections::BTreeMap;

use crate::Result;
pub const MAX_NOTE: usize = 256 * 1024;

#[derive(Clone)]
pub struct Row {
    pub id: usize,
    pub text: String,
}

#[derive(Clone)]
pub struct Document {
    pub rows: Vec<Row>,
    next: usize,
    newline: &'static str,
    trailing: bool,
    bom: bool,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Owner {
    Heading(Option<usize>, u8, String),
    Task(Option<usize>, Option<usize>),
    Other(Option<usize>, Option<usize>),
}

impl Document {
    pub fn next_id(&self) -> usize {
        self.next
    }
    pub fn load(text: &str) -> Result<Self> {
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let bom = text.starts_with('\u{feff}');
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        if text.len() > MAX_NOTE
            || body.contains('\0')
            || body.replace(newline, "").contains(['\r', '\n'])
        {
            return Err("Unsupported size, NUL or mixed line endings");
        }
        let rows: Vec<_> = body
            .lines()
            .enumerate()
            .map(|(i, line)| Row {
                id: i + 1,
                text: line.into(),
            })
            .collect();
        if rows.len() > 16384 {
            return Err("Too many lines");
        }
        Ok(Self {
            next: rows.len() + 1,
            rows,
            newline,
            trailing: body.ends_with('\n'),
            bom,
        })
    }
    pub fn render(&self) -> String {
        let mut text = String::new();
        if self.bom {
            text.push('\u{feff}')
        }
        for (i, row) in self.rows.iter().enumerate() {
            text.push_str(&row.text);
            if self.trailing || i + 1 < self.rows.len() {
                text.push_str(self.newline)
            }
        }
        text
    }
    // Row IDs track identity, not bytes. A planner never changes the BOM,
    // newline convention or trailing newline of a document.
    pub fn same_text(&self, other: &Self) -> bool {
        if self.rows.is_empty() || other.rows.is_empty() {
            return self.render() == other.render();
        }
        self.rows
            .iter()
            .map(|r| &r.text)
            .eq(other.rows.iter().map(|r| &r.text))
    }

    pub fn header(&self, count: usize) -> Self {
        Self {
            rows: self.rows[..count].to_vec(),
            next: self.next,
            newline: self.newline,
            trailing: count < self.rows.len() || self.trailing,
            bom: self.bom,
        }
    }

    pub fn restore_body(&mut self, original: &Self, count: usize) {
        self.rows.extend_from_slice(&original.rows[count..]);
        self.trailing = original.trailing;
    }

    pub fn allocate(&mut self, text: String) -> Row {
        let id = self.next;
        self.next += 1;
        Row { id, text }
    }
    pub fn original(&self, id: usize) -> Result<usize> {
        if id > 0 && self.rows.get(id - 1).is_some_and(|r| r.id == id) {
            return Ok(id);
        }
        self.rows
            .iter()
            .position(|row| row.id == id)
            .map(|i| i + 1)
            .ok_or("Unknown or removed line")
    }
    pub fn id(&self, line: usize) -> usize {
        self.rows[line - 1].id
    }

    // Verify ownership of every surviving nonblank line, including continuation
    // prose that might otherwise become part of a nearby Markdown list item.
    pub fn owners(&self, note: &Structure) -> Result<BTreeMap<usize, Owner>> {
        if note.line_count() != self.rows.len() {
            return Err("Unstable line endings");
        }
        let mut result = BTreeMap::new();
        let mut tasks = note.tasks.iter().peekable();
        let mut stack: Vec<&Task> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let line = i + 1;
            while stack.last().is_some_and(|t| t.end_line < line) {
                stack.pop();
            }
            let heading = note.heading_index(line).map(|j| &note.headings[j]);
            let section = heading.map(|h| self.id(h.lines.start));
            let owner = if let Some(task) = tasks.next_if(|t| t.line == line) {
                stack.push(task);
                Owner::Task(section, task.parent_line.map(|p| self.id(p)))
            } else if let Some(h) = heading.filter(|h| h.lines.start == line) {
                Owner::Heading(
                    h.parent.map(|j| self.id(note.headings[j].lines.start)),
                    h.level,
                    h.title.clone(),
                )
            } else {
                Owner::Other(section, stack.last().map(|t| self.id(t.line)))
            };
            if !row.text.trim().is_empty() {
                result.insert(row.id, owner);
            }
        }
        Ok(result)
    }

    pub fn item(&self, note: &Structure, line: usize) -> Result<(usize, char)> {
        let task = task(note, line)?;
        let raw = &self.rows[line - 1].text;
        let trimmed = raw.trim_start_matches([' ', '\t']);
        let Some(bullet @ ('-' | '*' | '+')) = trimmed.chars().next() else {
            return Err("Only plain unordered checkbox lists are supported");
        };
        if !trimmed.starts_with(&format!("{bullet} [{}]", task.marker)) {
            return Err("Unsupported checkbox spacing");
        }
        Ok((raw.len() - trimmed.len(), bullet))
    }
}

pub fn task(note: &Structure, line: usize) -> Result<&Task> {
    note.tasks
        .binary_search_by_key(&line, |t| t.line)
        .map(|i| &note.tasks[i])
        .map_err(|_| "Line must identify a task")
}

pub fn heading(note: &Structure, line: usize) -> Result<usize> {
    note.headings
        .binary_search_by_key(&line, |h| h.lines.start)
        .map_err(|_| "Line must identify a heading")
}

pub fn check_text(text: &str) -> Result<usize> {
    if text.trim().is_empty()
        || text.contains('^')
        || text.len() > 65536
        || text.chars().any(|c| {
            c.is_control() && c != '\t'
                || matches!(c,'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
    {
        return Err("Expected one nonblank line of at most 4096 bytes without block IDs");
    }
    let size = crate::images::body_text(text)?;
    if size > 4096 {
        return Err("Text exceeds 4096 bytes excluding image data");
    }
    Ok(size)
}

pub(crate) fn active_scheme(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["obsidian:", "javascript:", "data:", "command:", "vbscript:"]
        .iter()
        .any(|s| lower.contains(s))
}

pub fn inert(text: &str) -> Result<()> {
    if ["<", ">", "{{", "}}", "%%", "`", "~~~", "!["]
        .iter()
        .any(|s| text.contains(s))
        || (text.contains(':') && active_scheme(text))
    {
        return Err("Template, embed, command or executable markup is unsupported");
    }
    Ok(())
}
