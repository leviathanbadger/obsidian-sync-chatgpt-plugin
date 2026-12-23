//! Bounded structural snapshots. Keep hashes and source positions, never note text.
use crate::{Result, request::Selector};
use obsidian_markdown::{Structure, catalog::Kind};
use obsidian_vaults::content_revision as hash;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: String,
    nodes: Vec<Node>,
    #[serde(default)]
    properties: Option<BTreeMap<String, String>>,
    #[serde(default)]
    lists: BTreeMap<String, Vec<String>>,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete_on_completion: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_subtasks: bool,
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
            let mut delete_on_completion = false;
            let mut has_subtasks = false;
            let key = if s.kind == Kind::Task {
                let t = &doc.tasks[doc
                    .tasks
                    .binary_search_by_key(&line, |t| t.line)
                    .map_err(|_| "Missing task")?];
                marker = Some(t.marker);
                delete_on_completion = t.delete_on_completion;
                has_subtasks = t.child_count != 0;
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
                delete_on_completion,
                has_subtasks,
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
            lists: doc
                .frontmatter
                .properties
                .iter()
                .filter_map(|(key, value)| {
                    Some((
                        hash(key),
                        value
                            .as_array()?
                            .iter()
                            .map(|item| hash(&item.to_string()))
                            .collect(),
                    ))
                })
                .collect(),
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
    fn select<'a>(
        &'a self,
        selector: &Selector,
        kind: Kind,
        refs: Option<&Index<'a>>,
    ) -> Result<&'a Node> {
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
        let nodes = candidates(self, refs, selector.block_ref.as_deref());
        let mut matches = nodes.iter().filter(|n| {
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
    fn relocate<'a>(&'a self, old: &Node, keys: Option<&Index<'a>>) -> Result<&'a Node> {
        // List membership is a subsequence test, not an exact shallow key.
        let key = (old.kind != Kind::List).then_some(old.key.as_str());
        let nodes = candidates(self, keys, key);
        let mut candidates = nodes.iter().filter(|n| {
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

// Narrow only unique hits. Duplicate shallow keys can still be distinct
// under different parents. The normal resolver handles all such cases.
type Index<'a> = HashMap<&'a str, Option<&'a Node>>;

fn index(snapshot: &Snapshot, key: fn(&Node) -> &str) -> Index<'_> {
    let mut map = Index::with_capacity(snapshot.nodes.len());
    for node in &snapshot.nodes {
        map.entry(key(node))
            .and_modify(|v| *v = None)
            .or_insert(Some(node));
    }
    map
}

fn candidates<'a>(
    snapshot: &'a Snapshot,
    index: Option<&Index<'a>>,
    key: Option<&str>,
) -> &'a [Node] {
    if let (Some(index), Some(key)) = (index, key) {
        match index.get(key) {
            None => return &[],
            Some(Some(node)) => return std::slice::from_ref(*node),
            Some(None) => {}
        }
    }
    &snapshot.nodes
}

pub struct InputPair {
    /// Present only when the requested revision is stale.
    pub original: Option<Snapshot>,
    pub current: Snapshot,
}
impl InputPair {
    pub(crate) fn check_properties(&self, action: &crate::metadata::Action) -> Result<()> {
        use crate::metadata::{Action, Change};
        if let Some(old) = &self.original {
            let (Some(before), Some(now)) = (&old.properties, &self.current.properties) else {
                return Err("Missing property snapshot. Refresh get_note_properties");
            };
            for key in action.keys() {
                let fingerprint = hash(key);
                let current = now.get(&fingerprint);
                if before.get(&fingerprint) == current {
                    continue;
                }
                // Accept converged scalar edits and append-only extensions.
                // Never merge a removal, reorder, rename or type change.
                let safe = match action {
                    Action::Set { key: field, value } if field == key => {
                        current == Some(&hash(&value.to_string()))
                    }
                    Action::Remove { key: field } if field == key => current.is_none(),
                    Action::List { add: true, .. }
                    | Action::Names {
                        edit: Change::Add(_),
                        ..
                    } => self.current.lists.get(&fingerprint).is_some_and(|items| {
                        !before.contains_key(&fingerprint)
                            || old
                                .lists
                                .get(&fingerprint)
                                .is_some_and(|original| items.starts_with(original))
                    }),
                    _ => false,
                };
                if !safe {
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
            .filter(|&k| base.select(selector, k, None).is_ok());
        let kind = kinds
            .next()
            .ok_or("Choose a unique paragraph or task list from list_blocks")?;
        if kinds.next().is_some() {
            return Err("Ambiguous block. Use block_ref");
        }
        Ok(kind)
    }
}

// All memoized decisions live for exactly one immutable snapshot pair
// during one compilation. Neither persisted snapshots nor wire formats change.
pub(crate) struct Resolver<'a> {
    pub input: &'a InputPair,
    selections: usize,
    references: Option<Index<'a>>,
    original_keys: Option<Index<'a>>,
    current_keys: Option<Index<'a>>,
    last_list: Option<(&'a Node, &'a Node)>,
}

impl<'a> Resolver<'a> {
    pub fn new(input: &'a InputPair) -> Self {
        Self {
            input,
            selections: 0,
            references: None,
            original_keys: None,
            current_keys: None,
            last_list: None,
        }
    }

    pub fn resolve(
        &mut self,
        selector: &Selector,
        kind: Kind,
        whole: bool,
    ) -> Result<(&'a Node, &'a Node)> {
        let current = &self.input.current;
        let base = self.input.original.as_ref().unwrap_or(current);
        // Amortize index construction only on repeated lookups. Smaller
        // requests can finish with a few scans and no index allocation.
        self.selections += 1;
        // A stale selection scans both revisions for relocation as well as
        // looking up the selector. Its indexes amortize sooner.
        let direct_scans = if self.input.original.is_some() { 2 } else { 8 };
        if self.selections == direct_scans + 1 {
            self.references = Some(index(base, |n| &n.reference));
            if self.input.original.is_some() {
                self.original_keys = Some(index(base, |n| &n.key));
                self.current_keys = Some(index(current, |n| &n.key));
            }
        }
        let old = base.select(selector, kind, self.references.as_ref())?;
        if self.input.original.is_none() {
            return Ok((old, old));
        }
        // An occurrence that was ambiguous before a deletion is still unsafe
        // even if only a single matching candidate remains.
        base.relocate(old, self.original_keys.as_ref())?;
        let new = current.relocate(old, self.current_keys.as_ref())?;
        if (whole || selector.content_hash.is_some()) && old.content != new.content {
            return Err("Block subtree changed. Refresh list_blocks");
        }
        if matches!(kind, Kind::Task | Kind::List) {
            let (list, current_list) = if kind == Kind::Task {
                (
                    base.node(old.parent.ok_or("Missing task list")?)?,
                    current.node(new.parent.ok_or("Missing task list")?)?,
                )
            } else {
                (old, new)
            };
            // The individual target's identity and optional content guard
            // have already been checked, even on a shared-list hit.
            if self
                .last_list
                .is_some_and(|(a, b)| std::ptr::eq(a, list) && std::ptr::eq(b, current_list))
            {
                return Ok((old, new));
            }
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
            self.last_list = Some((list, current_list));
        }
        Ok((old, new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(text: &str) -> Snapshot {
        Snapshot::capture("Example", "Inbox.md", text, &Structure::parse(text)).unwrap()
    }

    fn target(pair: &InputPair, line: usize) -> Selector {
        let node = pair
            .original
            .as_ref()
            .unwrap()
            .node((Kind::Task, line))
            .unwrap();
        Selector {
            block_ref: Some(node.reference.clone()),
            content_hash: None,
            operation_ref: None,
            block_id: None,
        }
    }

    #[test]
    fn repeated_resolution_preserves_ambiguity_context_and_content_checks() {
        let text = "## A\n- [ ] First\n- [ ] Second\n- [ ] Same\n- [ ] Same\n## B\n- [ ] First\n";
        let pair = InputPair {
            original: Some(capture(text)),
            current: capture(&format!(
                "Intro\n\n{}",
                text.replace("[ ] Second", "[x] Second")
            )),
        };
        let mut resolver = Resolver::new(&pair);
        let first = target(&pair, 2);
        for _ in 0..12 {
            assert_eq!(
                resolver.resolve(&first, Kind::Task, true).unwrap().1.line,
                4
            );
        }
        assert!(resolver.references.is_some());
        let mut second = target(&pair, 3);
        assert!(resolver.resolve(&second, Kind::Task, true).is_err());
        let (old, new) = resolver.resolve(&second, Kind::Task, false).unwrap();
        assert_eq!(new.marker, Some('x'));
        second.content_hash = Some(old.content.clone());
        assert!(resolver.resolve(&second, Kind::Task, false).is_err());
        assert!(
            resolver
                .resolve(&target(&pair, 4), Kind::Task, false)
                .is_err()
        );
        assert_eq!(
            resolver
                .resolve(&target(&pair, 7), Kind::Task, true)
                .unwrap()
                .1
                .line,
            9
        );
    }

    #[test]
    fn successful_membership_does_not_authorize_another_list() {
        let before = "## A\n- [ ] One\n## B\n- [ ] Two\n- [ ] Three\n";
        let pair = InputPair {
            original: Some(capture(before)),
            current: capture(&before.replace("- [ ] Three\n", "")),
        };
        let mut resolver = Resolver::new(&pair);
        for _ in 0..12 {
            assert!(
                resolver
                    .resolve(&target(&pair, 2), Kind::Task, false)
                    .is_ok()
            );
            assert_eq!(
                resolver.resolve(&target(&pair, 4), Kind::Task, false).err(),
                Some("Task list changed. Refresh list_blocks")
            );
        }
    }
}
