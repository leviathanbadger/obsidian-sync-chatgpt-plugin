//! Compare checkbox lines, without retaining task text or heading titles.
use super::super::fingerprint as digest;
use crate::tasks::{Status, status};
use obsidian_markdown::Structure;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

pub(super) fn fingerprint(title: &str) -> u64 {
    digest(title)
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Stamp {
    pub line: usize,
    pub end_line: usize,
    pub marker: char,
    pub depth: usize,
    pub parent_line: Option<usize>,
    pub heading_line: Option<usize>,
    pub headings: Arc<[u64]>,
    body: u64,
    ancestry: Option<u64>,
}

pub fn capture(note: &Structure, text: &str, budget: usize) -> Option<Vec<Stamp>> {
    if note.tasks.len() > budget.min(1024) {
        return None;
    }
    let mut titles = HashMap::new();
    let mut paths = HashMap::new();
    let mut parents = HashMap::new();
    let mut stamps = Vec::with_capacity(note.tasks.len());
    for task in &note.tasks {
        let heading = note.heading_index(task.line);
        let headings = paths.entry(heading).or_insert_with(|| {
            let mut path = Vec::new();
            let mut current = heading;
            while let Some(i) = current {
                let h = &note.headings[i];
                path.push(*titles.entry(i).or_insert_with(|| fingerprint(&h.title)));
                current = h.parent;
            }
            path.reverse();
            Arc::from(path)
        });
        let body = fingerprint(text[task.body.clone()].trim());
        let ancestry = task.parent_line.map(|line| parents[&line]);
        parents.insert(task.line, digest((ancestry, body)));
        stamps.push(Stamp {
            line: task.line,
            end_line: task.end_line,
            marker: task.marker,
            depth: task.depth,
            parent_line: task.parent_line,
            heading_line: heading.map(|i| note.headings[i].lines.start),
            headings: Arc::clone(headings),
            body,
            ancestry,
        });
    }
    Some(stamps)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Delta {
    pub before: Option<Stamp>,
    pub after: Option<Stamp>,
    #[serde(deserialize_with = "super::super::label")]
    pub kind: super::super::Label,
}

// None is a gap, distinct from a note with no checkbox changes.
pub type Edits = Option<Vec<Delta>>;

pub fn compare(before: Option<&[Stamp]>, after: Option<&[Stamp]>) -> Edits {
    let (old, new) = (before?, after?);
    if old.is_empty() && new.is_empty() {
        return Some(Vec::new());
    }
    let mut pairs = vec![None; new.len()];
    let mut used = vec![false; old.len()];

    // Prefer unchanged siblings before pairing marker transitions. Reordering
    // or inserting prose above a list must not complete a duplicate by mistake.
    for exact in [true, false] {
        let key = |t: &Stamp| {
            (
                t.body,
                t.ancestry,
                digest(&t.headings),
                exact.then_some(t.marker),
            )
        };
        // Preserve the actual changed line among otherwise identical tasks.
        for (i, (p, t)) in old.iter().zip(new).enumerate() {
            if !used[i] && pairs[i].is_none() && key(p) == key(t) {
                pairs[i] = Some(i);
                used[i] = true;
            }
        }
        let mut available = HashMap::<_, VecDeque<usize>>::new();
        for (i, t) in old.iter().enumerate() {
            if !used[i] {
                available.entry(key(t)).or_default().push_back(i);
            }
        }
        for (j, t) in new.iter().enumerate() {
            if pairs[j].is_none()
                && let Some(i) = available.get_mut(&key(t)).and_then(VecDeque::pop_front)
            {
                pairs[j] = Some(i);
                used[i] = true;
            }
        }
    }

    // Cross-section or parent changes need a unique remaining match on both sides.
    let mut remaining = HashMap::<_, (Vec<usize>, Vec<usize>)>::new();
    for (i, t) in old.iter().enumerate() {
        if !used[i] {
            remaining.entry(t.body).or_default().0.push(i);
        }
    }
    for (j, t) in new.iter().enumerate() {
        if pairs[j].is_none() {
            remaining.entry(t.body).or_default().1.push(j);
        }
    }
    for (left, right) in remaining.values() {
        if let ([i], [j]) = (&left[..], &right[..]) {
            pairs[*j] = Some(*i);
            used[*i] = true;
        }
    }

    // A replacement in the same list slot is an edit (including a completion
    // date appended on check-off). Don't guess across lines or parents.
    for (j, t) in new.iter().enumerate() {
        if pairs[j].is_none()
            && let Some(p) = old.get(j)
            && !used[j]
            && p.line == t.line
            && p.headings == t.headings
            && p.ancestry == t.ancestry
        {
            pairs[j] = Some(j);
            used[j] = true;
        }
    }

    let mapping: HashMap<_, _> = pairs
        .iter()
        .zip(new)
        .filter_map(|(i, t)| i.map(|i| (old[i].line, t.line)))
        .collect();
    let mut changes = Vec::new();
    for (i, t) in pairs.into_iter().zip(new) {
        let before = i.map(|i| &old[i]);
        let kind = match before {
            None => "added",
            Some(p) if p.marker != t.marker || p.body != t.body => {
                match (status(p.marker), status(t.marker)) {
                    (Status::Open | Status::Custom, Status::Completed) => "completed",
                    (Status::Completed, Status::Open) => "reopened",
                    _ => "updated",
                }
            }
            Some(p)
                if p.headings != t.headings
                    || p.depth != t.depth
                    || p.parent_line.map(|l| mapping.get(&l).copied())
                        != t.parent_line.map(Some) =>
            {
                "moved"
            }
            _ => continue,
        };
        changes.push(Delta {
            before: before.cloned(),
            after: Some(t.clone()),
            kind,
        });
    }
    for (t, used) in old.iter().zip(used) {
        if !used {
            changes.push(Delta {
                before: Some(t.clone()),
                after: None,
                kind: "removed",
            });
        }
    }
    Some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_and_reordering_can_leave_two_unmatched_checkboxes() {
        let stamps = |text: &str| capture(&Structure::parse(text), text, 10).unwrap();
        let before = stamps("- [ ] Pack\n- [ ] Check tickets\n");
        let changes = |text: &str| compare(Some(&before), Some(&stamps(text))).unwrap();
        assert!(changes("- [ ] Check tickets\n- [ ] Pack\n").is_empty());
        let renamed = changes("- [ ] Pack\n- [ ] Confirm seats\n");
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].kind, "updated");

        let both = changes("- [ ] Confirm seats\n- [ ] Pack\n");
        assert_eq!(both.len(), 2);
        assert!(
            both.iter()
                .any(|d| d.kind == "removed" && d.before.as_ref().unwrap().line == 2)
        );
        assert!(
            both.iter()
                .any(|d| d.kind == "added" && d.after.as_ref().unwrap().line == 1)
        );
    }
}
