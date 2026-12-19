//! One immutable graph per vault. Rebuild from shared structures outside
//! the publication lock, then publish alongside the corresponding text.
mod resolve;
mod view;
pub use view::{LinkItem, LinkPage, Neighbor, Neighborhood, Resolution, View};

use crate::FileId;
use obsidian_markdown::Structure;
use resolve::{Choice, Destination, Names};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Path = Arc<str>;

struct Edge {
    link: usize,
    destination: Destination,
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
        for path in graph.notes.keys().cloned().collect::<Vec<_>>() {
            let mut edges = Vec::new();
            let structure = &graph.notes[&path].structure;
            let mut omitted = structure.data_urls.clone();
            omitted.extend_from_slice(&structure.reference_definitions);
            for (link, raw) in structure.links.iter().enumerate() {
                let Some(destination) = graph.destination(Some(&path), &raw.target, raw.wiki)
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
                        .push((path.clone(), edges.len()));
                }
                edges.push(Edge { link, destination });
            }
            omitted.sort_unstable_by_key(|r| r.start);
            let note = graph.notes.get_mut(&path).unwrap();
            note.edges = edges;
            note.omitted = omitted;
        }
        graph
    }
}
