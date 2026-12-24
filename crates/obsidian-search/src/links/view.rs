use obsidian_markdown::Structure;
mod context;
use super::{Choice, Destination, Edge, Graph, Note, Path, resolve::MAX_CHOICES};
use crate::{Index, index::Document};
use obsidian_markdown::Lines;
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
    /// Attached comments when the destination identifies one indexed note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<usize>,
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
    pub source_comment_count: usize,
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
    pub comment_count: Option<usize>,
    pub revision: Option<String>,
    pub links: Vec<LinkItem>,
    pub more: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct Neighbor {
    /// Attached comments for note neighbors. Omitted for attachments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<usize>,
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

pub struct Attachment<'a> {
    pub path: &'a str,
    pub stamp: obsidian_vaults::FileStamp,
    pub reference_count: usize,
    pub ambiguous: bool,
    pub first_source: Option<&'a str>,
}

#[derive(Serialize, JsonSchema)]
pub struct AttachmentReference {
    #[serde(flatten)]
    pub link: LinkItem,
    /// Zero-based UTF-8 byte offsets in the pinned source, end exclusive.
    pub start_byte: usize,
    pub end_byte: usize,
    /// Most specific containing structural selector for list_blocks/read_section.
    pub block_ref: Option<String>,
}

pub struct View<'a> {
    index: &'a Index,
    graph: &'a Graph,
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
            self.graph.names.destination(source, &link.target)
        } else {
            self.graph.names.destination(source, input)
        }
        .ok_or(INVALID)?;
        Ok(self.resolution(&dest))
    }

    fn resolution(&self, dest: &Destination) -> Resolution {
        let mut result = Resolution {
            comment_count: None,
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
                    let metadata = &self.document(note).metadata;
                    result.revision = Some(metadata.revision.clone());
                    result.comment_count = Some(metadata.comments.len());
                    if let Some(fragment) = &dest.fragment {
                        let mut matches = note.structure.fragment(fragment, MAX_CHOICES + 1);
                        match matches.len() {
                            0 => result.status = "missing_fragment",
                            1 => result.range = matches.pop().map(Into::into),
                            _ => {
                                result.status = "ambiguous_fragment";
                                result.more_candidates = matches.len() > MAX_CHOICES;
                                matches.truncate(MAX_CHOICES);
                                result.candidate_ranges =
                                    matches.into_iter().map(Into::into).collect();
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
        let metadata = &self.document(source).metadata;
        LinkItem {
            source_path: source.id.path.clone(),
            source_revision: metadata.revision.clone(),
            source_comment_count: metadata.comments.len(),
            line: link.lines.start,
            end_line: link.lines.end,
            syntax: if link.wiki { "wiki" } else { "markdown" },
            embed: link.embed,
            label: link.label.clone(),
            image_index: link.image_index,
            resolution: self.resolution(&edge.destination),
        }
    }

    pub fn attachments(&self) -> impl Iterator<Item = Attachment<'a>> + '_ {
        self.graph
            .attachments
            .iter()
            .map(|(path, stamp)| self.attachment_entry(path, *stamp))
    }

    pub fn attachment(&self, path: &str) -> Result<Attachment<'a>, &'static str> {
        let (path, stamp) = self
            .graph
            .attachments
            .get_key_value(path)
            .ok_or("Expected an exact visible non-Markdown attachment path")?;
        Ok(self.attachment_entry(path, *stamp))
    }

    fn attachment_entry(&self, path: &'a str, stamp: obsidian_vaults::FileStamp) -> Attachment<'a> {
        let incoming = self.graph.incoming.get(path);
        let ambiguous = self.graph.ambiguous.contains(path)
            || (!self.graph.crowded.is_empty()
                && self
                    .graph
                    .crowded
                    .contains(&super::resolve::fold(path.rsplit('/').next().unwrap())));
        Attachment {
            path,
            stamp,
            reference_count: incoming.map_or(0, Vec::len),
            ambiguous,
            first_source: incoming
                .and_then(|v| v.first())
                .map(|(path, _)| path.as_ref()),
        }
    }

    pub fn attachment_references(
        &self,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<AttachmentReference>, &'static str> {
        self.attachment(path)?;
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        let incoming = self.graph.incoming.get(path).map_or(&[][..], Vec::as_slice);
        let mut result = Vec::new();
        let mut bytes = 0;
        let mut catalog = None;
        let mut last = None;
        for (from, i) in incoming.iter().skip(offset).take(limit) {
            let note = &self.graph.notes[from];
            let edge = &note.edges[*i];
            let raw = &note.structure.links[edge.link];
            if last != Some(from) {
                let doc = self.document(note);
                catalog = Some(note.structure.catalog(
                    &doc.text,
                    &note.id.vault,
                    from,
                    &doc.metadata.revision,
                ));
                last = Some(from);
            }
            let catalog = catalog.as_ref().unwrap();
            let block_ref = catalog
                .entries
                .iter()
                .filter(|b| b.lines.start <= raw.lines.start && b.lines.end >= raw.lines.end)
                .min_by_key(|b| (b.lines.end - b.lines.start, std::cmp::Reverse(b.kind)))
                .map(|b| catalog.reference(b.kind, b.lines.start));
            let row = AttachmentReference {
                link: self.item(note, edge),
                start_byte: raw.source.start,
                end_byte: raw.source.end,
                block_ref,
            };
            bytes += serde_json::to_vec(&row)
                .map_err(|_| "Cannot encode reference")?
                .len()
                + 1;
            if bytes > PAGE_BYTES {
                break;
            }
            result.push(row);
        }
        if offset < incoming.len() && result.is_empty() {
            return Err("Reference exceeds page size limit");
        }
        Ok(result)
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
        let note = if incoming && self.graph.attachments.contains_key(path) {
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
        let metadata = note.map(|n| &self.document(n).metadata);
        Ok(LinkPage {
            revision: metadata.map(|m| m.revision.clone()),
            comment_count: metadata.map(|m| m.comments.len()),
            more: offset + links.len() < total,
            links,
        })
    }
}
