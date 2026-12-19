//! One immutable graph per vault. Rebuild from shared structures outside
//! the publication lock, then publish alongside the corresponding text.
mod resolve;
mod view;
pub use view::{LinkItem, LinkPage, Neighbor, Neighborhood, Resolution, View};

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
    omitted: Vec<std::ops::Range<usize>>,
}

#[derive(Default)]
pub(crate) struct Graph {
    pub(crate) attachments: BTreeSet<String>,
    names: Names,
    notes: BTreeMap<Path, Note>,
    incoming: BTreeMap<Path, Vec<(Path, usize)>>,
}

impl Graph {
    pub fn build(
        notes: impl Iterator<Item = (Arc<FileId>, Arc<Structure>)>,
        attachments: BTreeSet<String>,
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
                    omitted: Vec::new(),
                },
            );
        }
        for (path, note) in &graph.notes {
            graph.names.add(path, Some(&note.structure));
        }
        for path in &graph.attachments {
            graph.names.add(&Path::from(path.as_str()), None);
        }
        // Stable order for backlinks, including repeated mentions.
        for (path, note) in &mut graph.notes {
            let structure = &note.structure;
            // The parser interns link targets within one structure. Key by Arc
            // identity so long reference definitions are resolved once, even
            // when thousands of links have distinct labels and source spans.
            let mut resolved = HashMap::new();
            let mut omitted = structure.data_urls.clone();
            omitted.extend_from_slice(&structure.reference_definitions);
            omitted.extend_from_slice(&structure.dataview);
            for (link, raw) in structure.links.iter().enumerate() {
                let key = (Arc::as_ptr(&raw.target), raw.wiki);
                let Some(destination) = resolved
                    .entry(key)
                    .or_insert_with(|| {
                        graph
                            .names
                            .destination(Some(path), &raw.target, raw.wiki)
                            .map(Arc::new)
                    })
                    .as_ref()
                else {
                    omitted.push(raw.source.clone());
                    continue;
                };
                if matches!(destination.choice, Choice::External | Choice::Inline)
                    || raw.target.contains('?')
                {
                    omitted.push(raw.source.clone());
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
            omitted.sort_unstable_by_key(|r| r.start);
            note.omitted = omitted;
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
    let graph = Graph::build(std::iter::once((id, note)), BTreeSet::new());
    let edges = &graph.notes["A.md"].edges;
    assert!(Arc::ptr_eq(&edges[0].destination, &edges[1].destination));
    assert_ne!(edges[0].link, edges[1].link);
    assert_eq!(graph.incoming["A.md"].len(), 2);
}
