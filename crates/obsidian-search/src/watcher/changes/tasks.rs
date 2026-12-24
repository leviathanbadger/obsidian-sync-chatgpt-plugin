//! A task cursor addresses an observation and an offset within its edits.
//! It shares note rename resolution and scan ordering, including mid-move baselines.
mod diff;
use super::{Change, Event, Journal, Snapshot, WatchedIndex};
use crate::tasks::{Status, status};
pub(super) use diff::{Edits, Stamp, capture, compare};
use schemars::JsonSchema;
use serde::Serialize;

pub(super) const CAPACITY: usize = 16384;
const EXPIRED: &str = "Invalid or expired task cursor (missing checkpoint, history limit, wrong vault or headings). Reconcile with list_tasks and establish a new baseline.";

pub(super) fn stamps(snapshot: &Option<Snapshot>) -> Option<&[Stamp]> {
    snapshot.as_ref().map_or(Some(&[]), |s| s.tasks.as_deref())
}

pub(super) fn paired(first: &Event, second: &Event) -> Edits {
    let (removed, created) = if first.change.kind == "removed" {
        (first, second)
    } else {
        (second, first)
    };
    if removed.change.previous_revision == created.change.revision {
        return Some(Vec::new());
    }
    // The raw observations on either side contain only additions or only removals.
    let old: Vec<_> = removed
        .tasks
        .as_ref()?
        .iter()
        .filter_map(|d| d.before.clone())
        .collect();
    let new: Vec<_> = created
        .tasks
        .as_ref()?
        .iter()
        .filter_map(|d| d.after.clone())
        .collect();
    compare(Some(&old), Some(&new))
}

impl Event {
    pub(super) fn task_count(&self) -> usize {
        self.tasks.as_ref().map_or(0, Vec::len)
            + self
                .partner
                .as_ref()
                .and_then(|p| p.tasks.as_ref())
                .map_or(0, Vec::len)
    }

    pub(super) fn discard_tasks(&mut self) {
        self.tasks = None;
        if let Some(partner) = &mut self.partner {
            partner.tasks = None;
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
pub struct TaskChange {
    pub kind: &'static str,
    pub path: String,
    pub previous_path: Option<String>,
    pub revision: Option<String>,
    pub previous_revision: Option<String>,
    pub observed_at: String,
    /// One-based checkbox location. For removals use previous_revision.
    pub line: usize,
    pub end_line: usize,
    pub parent_line: Option<usize>,
    pub depth: usize,
    pub heading_line: Option<usize>,
    pub marker: char,
    pub status: Status,
    pub previous_line: Option<usize>,
    pub previous_parent_line: Option<usize>,
    pub previous_depth: Option<usize>,
    pub previous_heading_line: Option<usize>,
    pub previous_marker: Option<char>,
    pub previous_status: Option<Status>,
}

#[derive(Serialize, JsonSchema)]
pub struct TaskChanges {
    pub vault: String,
    pub baseline: bool,
    pub changes: Vec<TaskChange>,
    pub next_cursor: String,
    pub has_more: bool,
}

impl diff::Delta {
    fn row(&self, note: &Change) -> Result<TaskChange, &'static str> {
        let old = self.before.as_ref();
        let task = self.after.as_ref().or(old).unwrap();
        Ok(TaskChange {
            kind: self.kind,
            path: note.path.clone(),
            previous_path: note.previous_path.clone(),
            revision: note.revision.clone(),
            previous_revision: note.previous_revision.clone(),
            observed_at: jiff::Timestamp::try_from(note.observed_at)
                .map_err(|_| "Invalid scan time")?
                .to_string(),
            line: task.line,
            end_line: task.end_line,
            parent_line: task.parent_line,
            depth: task.depth,
            heading_line: task.heading_line,
            marker: task.marker,
            status: status(task.marker),
            previous_line: old.map(|t| t.line),
            previous_parent_line: old.and_then(|t| t.parent_line),
            previous_depth: old.map(|t| t.depth),
            previous_heading_line: old.and_then(|t| t.heading_line),
            previous_marker: old.map(|t| t.marker),
            previous_status: old.map(|t| status(t.marker)),
        })
    }
}

#[derive(Default, Serialize)]
pub(super) struct Selection {
    path: Vec<u64>,
    descendants: bool,
}

impl Selection {
    pub(super) fn new(
        path: Option<&[String]>,
        descendants: Option<bool>,
    ) -> Result<Self, &'static str> {
        if path.is_none() && descendants.is_some() {
            return Err("include_subheadings requires heading_path");
        }
        if let Some(titles) = path
            && (!(1..=6).contains(&titles.len())
                || titles
                    .iter()
                    .any(|s| s.trim().is_empty() || s.chars().count() > 512))
        {
            return Err("Use one to six nonblank heading titles of at most 512 characters");
        }
        Ok(Self {
            path: path
                .unwrap_or_default()
                .iter()
                .map(|s| diff::fingerprint(s))
                .collect(),
            descendants: descendants.unwrap_or(true),
        })
    }

    fn matches(&self, task: &Stamp) -> bool {
        let path = &task.headings;
        match self.path.as_slice() {
            [] => true,
            [title] if self.descendants => path.contains(title),
            [title] => path.last() == Some(title),
            titles => path.starts_with(titles) && (self.descendants || path.len() == titles.len()),
        }
    }
}

impl Journal {
    pub(super) fn task_page(
        &self,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
        selection: &Selection,
    ) -> Result<TaskChanges, &'static str> {
        let token = |base: u64, pos: u64, offset: usize| {
            let tag = super::fingerprint((&self.epoch.0, "tasks", base, pos, offset, selection));
            format!("{base}.{pos}.{offset}.{tag:016x}")
        };
        let (base, mut pos, mut offset) = match cursor {
            None => (self.sequence, self.sequence, 0),
            Some(raw) => {
                let mut parts = raw.split('.');
                let mut next = || parts.next().ok_or(EXPIRED);
                let b = next()?.parse().map_err(|_| EXPIRED)?;
                let p = next()?.parse().map_err(|_| EXPIRED)?;
                let o = next()?.parse().map_err(|_| EXPIRED)?;
                if p < self.evicted_through || token(b, p, o) != raw {
                    return Err(EXPIRED);
                }
                (b, p, o)
            }
        };
        let mut changes = Vec::new();
        let start = self.history.partition_point(|e| e.position <= pos);
        let mut has_more = false;
        // Bound filtered scans too. Only advance past a note once every row
        // has been visited, even when a single edit fills multiple pages.
        for (index, event) in self.history.range(start..).enumerate() {
            if index >= 50 || changes.len() == limit {
                has_more = true;
                break;
            }
            let edits = event
                .partner
                .as_ref()
                .filter(|p| p.position > base)
                .map_or(&event.tasks, |p| &p.tasks)
                .as_ref()
                .ok_or(EXPIRED)?;
            let mut note = None;
            while offset < edits.len() && changes.len() < limit {
                let delta = &edits[offset];
                if delta
                    .before
                    .iter()
                    .chain(&delta.after)
                    .any(|t| selection.matches(t))
                {
                    changes.push(delta.row(note.get_or_insert_with(|| event.since(base)))?);
                }
                offset += 1;
            }
            if offset < edits.len() {
                has_more = true;
                break;
            }
            offset = 0;
            pos = event.position;
        }
        Ok(TaskChanges {
            vault: vault.to_owned(),
            baseline: cursor.is_none(),
            changes,
            has_more,
            next_cursor: token(base, pos, offset),
        })
    }
}

impl WatchedIndex {
    pub fn task_changes(
        &self,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
        heading_path: Option<&[String]>,
        include_subheadings: Option<bool>,
    ) -> Result<TaskChanges, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        let selection = Selection::new(heading_path, include_subheadings)?;
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        if state.status.get(vault).ok_or("Unknown vault")?.stale() {
            return Err("Task history unavailable during an incomplete scan");
        }
        state
            .published(vault)?
            .task_page(vault, cursor, limit, &selection)
    }
}
