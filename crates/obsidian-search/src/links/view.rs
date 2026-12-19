mod context;
use super::{
    Choice, Destination, Edge, Graph, Note, Path,
    resolve::{MAX_CHOICES, fold},
};
use crate::{Index, index::Document};
use obsidian_markdown::{Lines, Structure};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

const MISSING: &str = "Expected an indexed Markdown note in this vault";
const INVALID: &str = "Use a visible vault link with an optional heading or block";
const PAGE_BYTES: usize = 256 * 1024;

#[derive(Serialize, JsonSchema)]
pub struct Range {
    pub start_line: usize,
    pub end_line: usize,
}
impl From<Lines> for Range {
    fn from(lines: Lines) -> Self {
        Self {
            start_line: lines.start,
            end_line: lines.end,
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Resolution {
    /// Destination without URL query parameters or inline image data.
    pub target: String,
    /// resolved, unresolved, ambiguous, missing_fragment, ambiguous_fragment, external or inline.
    pub status: &'static str,
    /// note, attachment, external or inline when known.
    pub kind: Option<&'static str>,
    pub path: Option<String>,
    pub revision: Option<String>,
    pub fragment: Option<String>,
    /// One-based inclusive heading or block range for read_section.
    pub range: Option<Range>,
    pub candidate_paths: Vec<String>,
    pub candidate_ranges: Vec<Range>,
    pub more_candidates: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct LinkItem {
    pub source_path: String,
    pub source_revision: String,
    pub line: usize,
    pub end_line: usize,
    pub syntax: &'static str,
    pub embed: bool,
    pub label: Option<String>,
    pub image_index: Option<usize>,
    pub resolution: Resolution,
}

pub struct LinkPage {
    pub revision: Option<String>,
    pub links: Vec<LinkItem>,
    pub more: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct Neighbor {
    pub path: String,
    pub kind: &'static str,
    /// outgoing, incoming or both.
    pub direction: &'static str,
    pub revision: Option<String>,
    /// First source line of the excerpt. Attachments have no text.
    pub line: Option<usize>,
    pub excerpt: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Neighborhood {
    pub revision: String,
    pub excerpt: String,
    pub line: usize,
    pub outgoing_count: usize,
    pub backlink_count: usize,
    pub unresolved_count: usize,
    pub neighbors: Vec<Neighbor>,
    pub more_neighbors: bool,
}

pub struct View<'a> {
    index: &'a Index,
    graph: &'a Graph,
}

fn anchors(note: &Structure, fragment: &str) -> Vec<Range> {
    if let Some(id) = fragment.strip_prefix('^') {
        return note
            .blocks
            .iter()
            .filter(|b| b.id == id)
            .take(MAX_CHOICES + 1)
            .map(|b| b.lines.into())
            .collect();
    }
    let parts: Vec<_> = fragment.split('#').map(|s| fold(s.trim())).collect();
    if parts.len() > 6 || parts.iter().any(String::is_empty) {
        return vec![];
    }
    note.headings
        .iter()
        .filter(|h| {
            if fold(&h.title) != *parts.last().unwrap() {
                return false;
            }
            let mut parent = h.parent;
            for expected in parts.iter().rev().skip(1) {
                let Some(i) = parent else { return false };
                if fold(&note.headings[i].title) != *expected {
                    return false;
                }
                parent = note.headings[i].parent;
            }
            true
        })
        .take(MAX_CHOICES + 1)
        .map(|h| h.lines.into())
        .collect()
}

impl<'a> View<'a> {
    pub(crate) fn new(index: &'a Index, graph: &'a Graph) -> Self {
        Self { index, graph }
    }
    fn document(&self, note: &Note) -> &'a Document {
        &self.index.docs[&note.id]
    }

    fn note(&self, path: &str, revision: Option<&str>) -> Result<&'a Note, &'static str> {
        let note = self.graph.notes.get(path).ok_or(MISSING)?;
        if revision.is_some_and(|r| r != self.document(note).metadata.revision) {
            return Err("Revision mismatch. Refresh the note and retry.");
        }
        Ok(note)
    }

    pub fn resolve(
        &self,
        source: Option<&str>,
        input: &str,
        revision: Option<&str>,
    ) -> Result<Resolution, &'static str> {
        let input = input.trim();
        if input.len() > 8192 || input.is_empty() {
            return Err(INVALID);
        }
        if let Some(source) = source {
            self.note(source, revision)?;
        } else if revision.is_some() {
            return Err("A revision requires source_path");
        }
        let dest = if input.starts_with(['[', '!', '<']) {
            let parsed = Structure::parse(input);
            let link = parsed
                .links
                .first()
                .filter(|l| l.source == (0..input.len()))
                .ok_or(INVALID)?;
            self.graph.destination(source, &link.target, link.wiki)
        } else {
            self.graph.destination(source, input, true)
        }
        .ok_or(INVALID)?;
        Ok(self.resolution(&dest))
    }

    fn resolution(&self, dest: &Destination) -> Resolution {
        let mut result = Resolution {
            target: dest.target.clone(),
            status: "unresolved",
            kind: None,
            path: None,
            revision: None,
            fragment: dest.fragment.clone(),
            range: None,
            candidate_paths: vec![],
            candidate_ranges: vec![],
            more_candidates: false,
        };
        match &dest.choice {
            Choice::Missing => (),
            Choice::External => {
                result.status = "external";
                result.kind = Some("external");
            }
            Choice::Inline => {
                result.status = "inline";
                result.kind = Some("inline");
            }
            Choice::Many(paths) => {
                result.status = "ambiguous";
                result.more_candidates = paths.len() > MAX_CHOICES;
                result.candidate_paths = paths
                    .iter()
                    .take(MAX_CHOICES)
                    .map(ToString::to_string)
                    .collect();
            }
            Choice::One(path) => {
                result.path = Some(path.to_string());
                result.status = "resolved";
                if let Some(note) = self.graph.notes.get(path) {
                    result.kind = Some("note");
                    result.revision = Some(self.document(note).metadata.revision.clone());
                    if let Some(fragment) = &dest.fragment {
                        let mut matches = anchors(&note.structure, fragment);
                        match matches.len() {
                            0 => result.status = "missing_fragment",
                            1 => result.range = matches.pop(),
                            _ => {
                                result.status = "ambiguous_fragment";
                                result.more_candidates = matches.len() > MAX_CHOICES;
                                matches.truncate(MAX_CHOICES);
                                result.candidate_ranges = matches;
                            }
                        }
                    }
                } else {
                    result.kind = Some("attachment");
                }
            }
        }
        result
    }

    fn item(&self, source: &Note, edge: &Edge) -> LinkItem {
        let link = &source.structure.links[edge.link];
        LinkItem {
            source_path: source.id.path.clone(),
            source_revision: self.document(source).metadata.revision.clone(),
            line: link.lines.start,
            end_line: link.lines.end,
            syntax: if link.wiki { "wiki" } else { "markdown" },
            embed: link.embed,
            label: link.label.clone(),
            image_index: link.image_index,
            resolution: self.resolution(&edge.destination),
        }
    }

    pub fn links(
        &self,
        path: &str,
        revision: Option<&str>,
        incoming: bool,
        offset: usize,
        limit: usize,
    ) -> Result<LinkPage, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a link limit between 1 and 50");
        }
        let note = if incoming && self.graph.attachments.contains(path) {
            if revision.is_some() {
                return Err("Attachments have no note revision");
            }
            None
        } else {
            Some(self.note(path, revision)?)
        };
        let reverse = self.graph.incoming.get(path).map_or(&[][..], Vec::as_slice);
        let total = if incoming {
            reverse.len()
        } else {
            note.unwrap().edges.len()
        };
        let mut links = Vec::new();
        let mut bytes = 0;
        for pos in (offset..total).take(limit) {
            let (source, i) = if incoming {
                let (from, i) = &reverse[pos];
                (&self.graph.notes[from], *i)
            } else {
                (note.unwrap(), pos)
            };
            let row = self.item(source, &source.edges[i]);
            bytes += serde_json::to_vec(&row)
                .map_err(|_| "Cannot encode link")?
                .len()
                + 1;
            if bytes > PAGE_BYTES {
                break;
            }
            links.push(row);
        }
        if offset < total && links.is_empty() {
            return Err("Link exceeds the page size limit");
        }
        Ok(LinkPage {
            revision: note.map(|n| self.document(n).metadata.revision.clone()),
            more: offset + links.len() < total,
            links,
        })
    }
}
