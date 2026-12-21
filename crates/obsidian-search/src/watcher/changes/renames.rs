//! Resolve only unambiguous one-to-one moves within one vault.
use super::{Partner, Waiting};
use std::collections::{HashMap, VecDeque};

// A bulk reorganization still gets exact matching. Bound fuzzy work while
// the watcher holds the index write lock.
const MAX_COMPARISONS: usize = 4096;

impl Waiting {
    fn revision(&self) -> &str {
        let change = &self.event.change;
        change
            .revision
            .as_deref()
            .or(change.previous_revision.as_deref())
            .unwrap()
    }

    fn filename(&self) -> &str {
        self.event.change.path.rsplit('/').next().unwrap()
    }

    fn compatible(&self, other: &Self) -> bool {
        let daily = |name: &str| {
            name.rsplit_once('.').is_some_and(|(stem, _)| {
                stem.len() == 10 && stem.parse::<jiff::civil::Date>().is_ok()
            })
        };
        // Daily notes frequently share an entire template. A folder move
        // preserving the date is still a plausible rename.
        self.filename() == other.filename() || !daily(self.filename()) || !daily(other.filename())
    }
}

#[derive(Clone, Default)]
struct Best {
    index: usize,
    score: f64,
    runner_up: f64,
}

impl Best {
    fn consider(&mut self, index: usize, score: f64) {
        if score > self.score {
            self.runner_up = self.score;
            self.score = score;
            self.index = index;
        } else {
            self.runner_up = self.runner_up.max(score);
        }
    }

    fn clear_winner(&self) -> bool {
        self.score >= 0.75 && self.score - self.runner_up >= 0.05
    }
}

pub(super) fn reconcile(queue: &mut VecDeque<Waiting>, due: usize) {
    let mut blocked_creation = vec![false; queue.len()];
    let mut paths = HashMap::new();
    let mut revisions = HashMap::<_, Vec<_>>::new();
    for (i, item) in queue.iter().enumerate() {
        paths
            .entry(&item.event.change.path)
            .or_insert_with(Vec::new)
            .push(i);
    }
    // A brand new note can be moved before its creation is published.
    // Preserve that creation as its own event. Only the subsequent removal
    // participates in matching. The opposite order is an ambiguous path reuse.
    for indices in paths.values_mut() {
        if let [created, removed] = indices.as_slice()
            && queue[*created].event.change.kind == "created"
            && queue[*removed].event.change.kind == "removed"
        {
            blocked_creation[*created] = true;
            indices.remove(0);
        }
    }
    for (i, item) in queue.iter().enumerate() {
        if blocked_creation[i] {
            continue;
        }
        if item.candidate {
            revisions.entry(item.revision()).or_default().push(i);
        }
    }
    let mut pairs = Vec::new();
    let mut blocked = blocked_creation;
    blocked[..due].fill(true);
    let mut created = Vec::new();
    let mut removed = Vec::new();
    for group in revisions.values() {
        // Reused paths, repeated edits and duplicate templates cannot be
        // paired safely. Do not let them turn into unique matches as they age.
        if group
            .iter()
            .any(|&i| paths[&queue[i].event.change.path].len() > 1)
        {
            for &i in group {
                blocked[i] = true;
            }
            continue;
        }
        match *group.as_slice() {
            [i, j]
                if queue[i].event.change.kind != queue[j].event.change.kind
                    && queue[i].compatible(&queue[j]) =>
            {
                pairs.push((i, j, 1.0));
            }
            [i] => {
                if let Some(fp) = queue[i].fingerprint.as_deref() {
                    if queue[i].event.change.kind == "created" {
                        created.push((i, fp));
                    } else {
                        removed.push((i, fp));
                    }
                }
            }
            _ => {
                for &i in group {
                    blocked[i] = true;
                }
            }
        }
    }

    if created.len() * removed.len() <= MAX_COMPARISONS {
        let mut best = vec![Best::default(); queue.len()];
        for &(i, old) in &removed {
            for &(j, new) in &created {
                if !queue[i].compatible(&queue[j]) {
                    continue;
                }
                let score = old.similarity(new);
                best[i].consider(j, score);
                best[j].consider(i, score);
                if score >= 0.70 && i.min(j) < due {
                    // A close competitor must not win by default in a later window.
                    blocked[i] = true;
                    blocked[j] = true;
                }
            }
        }
        for (i, old) in removed {
            let j = best[i].index;
            let score = best[i].score;
            if best[i].clear_winner()
                && best[j].clear_winner()
                && best[j].index == i
                && (score >= 0.90
                    || queue[i].filename() == queue[j].filename()
                    || old.same_heading(queue[j].fingerprint.as_ref().unwrap()))
            {
                pairs.push((i.min(j), i.max(j), score));
            }
        }
    }

    let mut consumed = vec![false; queue.len()];
    for (i, j, similarity) in pairs {
        if i >= due {
            continue;
        }
        consumed[i] = true;
        blocked[j] = true;
        let first = &queue[i].event.change;
        queue[j].event.partner = Some(Partner {
            tasks: super::tasks::paired(&queue[i].event, &queue[j].event),
            properties: if first.kind == "created" {
                first.after.clone()
            } else {
                first.before.clone()
            },
            position: queue[i].event.position,
            path: queue[i].event.change.path.clone(),
            revision: queue[i].revision().to_owned(),
            similarity,
        });
    }
    let mut flags = consumed.into_iter().zip(blocked);
    queue.retain_mut(|item| {
        let (paired, blocked) = flags.next().unwrap();
        item.candidate &= !blocked;
        !paired
    });
}
