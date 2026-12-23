//! Bounded structural snapshots. Keep hashes and source positions, never note text.
use crate::{Result, request::Selector};
use obsidian_markdown::{Structure, catalog::Kind};
use obsidian_vaults::content_revision as hash;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: String,
    nodes: Vec<Node>,
    #[serde(default)]
    properties: Option<BTreeMap<String, String>>,
    duplicate_ids: std::collections::BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Node {
    pub kind: Kind,
    pub line: usize,
    pub end: usize,
    pub parent: Option<(Kind, usize)>,
    pub reference: String,
    native: Option<String>,
    pub content: String,
    // Shallow identity excludes descendants and the checkbox marker.
    key: String,
    pub marker: Option<char>,
    // Direct members only, in source order, independent of line numbers.
    members: Vec<String>,
    context: String,
}

impl Node {
    fn retains_members(&self, old: &Self) -> bool {
        let mut members = self.members.iter();
        old.members.iter().all(|m| members.any(|v| v == m))
    }
}

impl Snapshot {
    pub fn capture(vault: &str, path: &str, text: &str, doc: &Structure) -> Result<Self> {
        if doc.line_count() > 16384 {
            return Err("Too many lines for editing");
        }
        let revision = hash(text);
        let catalog = doc.catalog(text, vault, path, &revision);
        let mut nodes: Vec<Node> = Vec::new();
        let mut indices = BTreeMap::new();
        let mut budget = 16 * 1024 * 1024usize;
        for &s in &catalog.entries {
            let line = s.lines.start;
            let body = catalog.source(s);
            budget = budget
                .checked_sub(body.len())
                .ok_or("Block nesting exceeds fingerprint budget")?;
            let first = body.lines().next().unwrap_or_default();
            let mut marker = None;
            let key = if s.kind == Kind::Task {
                let t = &doc.tasks[doc
                    .tasks
                    .binary_search_by_key(&line, |t| t.line)
                    .map_err(|_| "Missing task")?];
                marker = Some(t.marker);
                // Include exact indentation, bullet, spacing, tags and dates.
                let pattern = format!("[{}]", t.marker);
                hash(&first.replacen(&pattern, "[]", 1))
            } else if s.kind == Kind::Section {
                let h = &doc.headings[doc.heading_index(line).ok_or("Missing heading")?];
                hash(&format!("{}:{}", h.level, h.title))
            } else {
                hash(first)
            };
            let context = if let Some(parent) = s.parent {
                let idx: usize = *indices.get(&parent).ok_or("Missing block parent")?;
                let p = &mut nodes[idx];
                if p.kind == Kind::List {
                    p.members.push(key.clone());
                    p.context.clone()
                } else {
                    hash(&format!("{:?}/{}/{}", p.kind, p.context, p.key))
                }
            } else {
                String::new()
            };
            indices.insert((s.kind, line), nodes.len());
            nodes.push(Node {
                kind: s.kind,
                line,
                end: s.lines.end,
                parent: s.parent,
                reference: catalog.reference(s.kind, line),
                native: catalog.native(s).map(hash),
                content: catalog.hash(s),
                key,
                marker,
                members: Vec::new(),
                context,
            });
        }
        let mut ids = std::collections::BTreeSet::new();
        let duplicate_ids = doc
            .blocks
            .iter()
            .filter(|b| !ids.insert(&b.id))
            .map(|b| hash(&b.id))
            .collect();
        Ok(Self {
            revision,
            nodes,
            duplicate_ids,
            properties: (!doc.frontmatter.invalid_yaml).then(|| {
                doc.frontmatter
                    .properties
                    .iter()
                    .map(|(k, v)| (hash(k), hash(&v.to_string())))
                    .collect()
            }),
        })
    }

    fn node(&self, (kind, line): (Kind, usize)) -> Result<&Node> {
        self.nodes
            .binary_search_by_key(&(line, kind), |n| (n.line, n.kind))
            .map(|i| &self.nodes[i])
            .map_err(|_| "Block parent unavailable")
    }
    fn select(&self, selector: &Selector, kind: Kind) -> Result<&Node> {
        if selector.operation_ref.is_some()
            || (selector.block_ref.is_some() && selector.block_id.is_some())
            || (selector.block_ref.is_none()
                && selector.block_id.is_none()
                && selector.content_hash.is_none())
        {
            return Err("Use one block_ref, native block_id or unique content_hash");
        }
        let native = selector
            .block_id
            .as_deref()
            .map(|s| hash(s.strip_prefix('^').unwrap_or(s)));
        let mut matches = self.nodes.iter().filter(|n| {
            if let Some(id) = &native {
                n.native.as_ref() == Some(id)
            } else if let Some(r) = &selector.block_ref {
                n.reference == *r
            } else {
                n.kind == kind && selector.content_hash.as_ref() == Some(&n.content)
            }
        });
        let n = matches
            .next()
            .ok_or("Unknown block in pinned note. Refresh list_blocks")?;
        if matches.next().is_some() {
            return Err("Ambiguous block. Choose a block_ref from list_blocks");
        }
        if n.native
            .as_ref()
            .is_some_and(|id| self.duplicate_ids.contains(id))
        {
            return Err("Duplicate native block ID");
        }
        if n.kind != kind {
            return Err("Wrong block kind for operation");
        }
        if selector
            .content_hash
            .as_ref()
            .is_some_and(|h| *h != n.content)
        {
            return Err("Block content_hash mismatch");
        }
        Ok(n)
    }
    fn relocate(&self, old: &Node) -> Result<&Node> {
        let mut candidates = self.nodes.iter().filter(|n| {
            if n.kind != old.kind || n.context != old.context || n.native != old.native {
                return false;
            }
            if old.kind != Kind::List {
                return n.key == old.key;
            }
            // Allow additional siblings only if all original members still
            // occur in order under the same heading and parent task.
            n.retains_members(old)
        });
        let found = candidates
            .next()
            .ok_or("Block changed, moved or disappeared. Refresh list_blocks")?;
        if old
            .native
            .as_ref()
            .is_some_and(|id| self.duplicate_ids.contains(id))
            || candidates.next().is_some()
            || old.native.is_some()
                && self.nodes.iter().filter(|n| n.native == old.native).count() != 1
        {
            return Err("Ambiguous block after revision change. Refresh list_blocks");
        }
        Ok(found)
    }
}

pub struct InputPair {
    /// Present only when the requested revision is stale.
    pub original: Option<Snapshot>,
    pub current: Snapshot,
}
impl InputPair {
    pub(crate) fn check_properties(&self, keys: Vec<&str>) -> Result<()> {
        if let Some(old) = &self.original {
            let (Some(before), Some(now)) = (&old.properties, &self.current.properties) else {
                return Err("Missing property snapshot. Refresh get_note_properties");
            };
            for key in keys {
                let fingerprint = hash(key);
                if before.get(&fingerprint) != now.get(&fingerprint) {
                    return Err("Property changed since discovery. Refresh get_note_properties");
                }
            }
        }
        Ok(())
    }
    pub(crate) fn block_kind(&self, selector: &Selector) -> Result<Kind> {
        let base = self.original.as_ref().unwrap_or(&self.current);
        let mut kinds = [Kind::Paragraph, Kind::List]
            .into_iter()
            .filter(|&k| base.select(selector, k).is_ok());
        let kind = kinds
            .next()
            .ok_or("Choose a unique paragraph or task list from list_blocks")?;
        if kinds.next().is_some() {
            return Err("Ambiguous block. Use block_ref");
        }
        Ok(kind)
    }

    pub(crate) fn resolve(
        &self,
        selector: &Selector,
        kind: Kind,
        whole: bool,
    ) -> Result<(&Node, &Node)> {
        let Some(base) = &self.original else {
            let n = self.current.select(selector, kind)?;
            return Ok((n, n));
        };
        let old = base.select(selector, kind)?;
        // An occurrence that was ambiguous before a deletion is still unsafe
        // even if only a single matching candidate remains.
        base.relocate(old)?;
        let new = self.current.relocate(old)?;
        if (whole || selector.content_hash.is_some()) && old.content != new.content {
            return Err("Block subtree changed. Refresh list_blocks");
        }
        if matches!(kind, Kind::Task | Kind::List) {
            let (list, current_list) = if kind == Kind::Task {
                (
                    base.node(old.parent.ok_or("Missing task list")?)?,
                    self.current.node(new.parent.ok_or("Missing task list")?)?,
                )
            } else {
                (old, new)
            };
            if list.native != current_list.native
                || list.context != current_list.context
                || !current_list.retains_members(list)
            {
                return Err("Task list changed. Refresh list_blocks");
            }
            // A deleted paragraph can merge two lists while retaining every
            // original member in order. First/last would then target a new gap.
            if current_list.members.len() > list.members.len() {
                let other_members: std::collections::BTreeSet<_> = base
                    .nodes
                    .iter()
                    .filter(|n| {
                        n.kind == Kind::List && n.line != list.line && n.context == list.context
                    })
                    .flat_map(|n| &n.members)
                    .collect();
                if current_list
                    .members
                    .iter()
                    .any(|m| other_members.contains(m))
                {
                    return Err("Possible list merge. Refresh list_blocks");
                }
            }
        }
        Ok((old, new))
    }
}
