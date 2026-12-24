//! One immutable graph per vault. Rebuild from shared structures outside
//! the publication lock, then publish alongside the corresponding text.
mod resolve;
mod view;
pub use view::{
    Attachment, AttachmentReference, LinkItem, LinkPage, Neighbor, Neighborhood, Resolution, View,
};

use crate::FileId;
use obsidian_markdown::Structure;
use resolve::{Choice, Destination, Names};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

type Path = Arc<str>;

struct Edge {
    link: usize,
    destination: Arc<Destination>,
}

struct Note {
    id: Arc<FileId>,
    structure: Arc<Structure>,
    edges: Vec<Edge>,
    edits: Vec<ExcerptEdit>,
}

struct ExcerptEdit {
    source: std::ops::Range<usize>,
    /// Index of a parsed link whose display text replaces the hidden markup.
    label: Option<usize>,
}

impl ExcerptEdit {
    fn hide(source: std::ops::Range<usize>) -> Self {
        Self {
            source,
            label: None,
        }
    }
}

fn external_label(structure: &Structure, index: usize) -> Option<usize> {
    let link = &structure.links[index];
    if link.wiki || link.embed {
        return None;
    }
    let label = link.label.as_deref()?.trim();
    // The parser includes inline code in labels. Never reinsert a Dataview
    // expression, or a URL repeated verbatim as the display text.
    let next = structure
        .dataview
        .partition_point(|r| r.end <= link.source.start);
    if label.is_empty()
        || label.contains("://")
        || label.split_whitespace().any(|word| {
            word.trim_start_matches(['(', '[', '<'])
                .get(..5)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        })
        || structure
            .dataview
            .get(next)
            .is_some_and(|r| r.start < link.source.end)
    {
        return None;
    }
    Some(index)
}

#[derive(Default)]
pub(crate) struct Graph {
    pub(crate) attachments: BTreeMap<String, obsidian_vaults::FileStamp>,
    ambiguous: BTreeSet<Path>,
    crowded: BTreeSet<String>,
    names: Names,
    notes: BTreeMap<Path, Note>,
    incoming: BTreeMap<Path, Vec<(Path, usize)>>,
}

impl Graph {
    pub fn build(
        notes: impl Iterator<Item = (Arc<FileId>, Arc<Structure>)>,
        attachments: BTreeMap<String, obsidian_vaults::FileStamp>,
    ) -> Self {
        let mut graph = Self {
            attachments,
            ..Default::default()
        };
        for (id, structure) in notes {
            let path = Path::from(id.path.as_str());
            graph.notes.insert(
                path,
                Note {
                    id,
                    structure,
                    edges: Vec::new(),
                    edits: Vec::new(),
                },
            );
        }
        for (path, note) in &graph.notes {
            graph.names.add(path, Some(&note.structure));
        }
        for path in graph.attachments.keys() {
            graph.names.add(&Path::from(path.as_str()), None);
        }
        // Stable order for backlinks, including repeated mentions.
        for (path, note) in &mut graph.notes {
            let structure = &note.structure;
            // The parser interns link targets within one structure. Key by Arc
            // identity so long reference definitions are resolved once, even
            // when thousands of links have distinct labels and source spans.
            let mut resolved = HashMap::new();
            let edits = &mut note.edits;
            edits.extend(
                structure
                    .data_urls
                    .iter()
                    .chain(&structure.reference_definitions)
                    .chain(&structure.dataview)
                    .cloned()
                    .map(ExcerptEdit::hide),
            );
            for (link, raw) in structure.links.iter().enumerate() {
                let key = Arc::as_ptr(&raw.target);
                let Some(destination) = resolved
                    .entry(key)
                    .or_insert_with(|| {
                        graph
                            .names
                            .destination(Some(path), &raw.target)
                            .map(Arc::new)
                    })
                    .as_ref()
                else {
                    edits.push(ExcerptEdit::hide(raw.source.clone()));
                    continue;
                };
                if matches!(destination.choice, Choice::External) {
                    edits.push(ExcerptEdit {
                        source: raw.source.clone(),
                        label: external_label(structure, link),
                    });
                } else if matches!(destination.choice, Choice::Inline) || raw.target.contains('?') {
                    edits.push(ExcerptEdit::hide(raw.source.clone()));
                }
                if let Choice::Many(paths) = &destination.choice {
                    graph.ambiguous.extend(paths.iter().cloned());
                    // Resolution intentionally caps candidate lists. Do not label
                    // the remaining same-name attachments as unused.
                    if paths.len() > resolve::MAX_CHOICES {
                        let name = resolve::fold(paths[0].rsplit('/').next().unwrap());
                        graph
                            .crowded
                            .insert(name.trim_end_matches(".md").to_owned());
                        graph.crowded.insert(name);
                    }
                }
                if let Choice::One(to) = &destination.choice {
                    graph
                        .incoming
                        .entry(to.clone())
                        .or_default()
                        .push((path.clone(), note.edges.len()));
                }
                note.edges.push(Edge {
                    link,
                    destination: destination.clone(),
                });
            }
            edits.sort_unstable_by_key(|edit| edit.source.start);
        }
        graph
    }
}

#[test]
fn references_share_resolution_but_keep_distinct_backlinks() {
    let id = Arc::new(FileId {
        vault: "v".into(),
        path: "A.md".into(),
    });
    let note = Arc::new(Structure::parse(
        "[one][ref] and [two][ref]\n\n[ref]: A.md#Title",
    ));
    let graph = Graph::build(std::iter::once((id, note)), BTreeMap::new());
    let edges = &graph.notes["A.md"].edges;
    assert!(Arc::ptr_eq(&edges[0].destination, &edges[1].destination));
    assert_ne!(edges[0].link, edges[1].link);
    assert_eq!(graph.incoming["A.md"].len(), 2);
}
