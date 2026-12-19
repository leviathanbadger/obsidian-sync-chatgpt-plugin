use super::*;

#[derive(Default)]
struct Connection<'a> {
    outgoing: Option<&'a Destination>,
    incoming: Option<usize>,
}

impl View<'_> {
    fn excerpt(&self, note: &Note, anchor: Option<usize>) -> (usize, String) {
        let doc = self.document(note);
        let start = anchor
            .and_then(|line| {
                note.structure.bytes(
                    Lines {
                        start: line,
                        end: line,
                    },
                    doc.text.len(),
                )
            })
            .map_or(note.structure.body_start, |range| range.start);
        let mut excerpt = String::new();
        let mut line = note.structure.line_at(start).max(1);
        let mut remaining = 320;
        for (base, part) in crate::index::Metadata::parts(&doc.text, note.omitted.iter()) {
            if base + part.len() <= start {
                continue;
            }
            let part = &part[start.saturating_sub(base)..];
            let part = if excerpt.is_empty() {
                let trimmed = part.trim_start();
                if trimmed.is_empty() {
                    continue;
                }
                line = note
                    .structure
                    .line_at(base.max(start) + part.len() - trimmed.len());
                trimmed
            } else {
                excerpt.push(' ');
                remaining -= 1;
                part
            };
            for c in part.chars().take(remaining) {
                excerpt.push(c);
                remaining -= 1;
            }
            if remaining == 0 {
                break;
            }
        }
        (line, excerpt)
    }

    pub fn context(
        &self,
        path: &str,
        revision: Option<&str>,
        limit: usize,
    ) -> Result<Neighborhood, &'static str> {
        if !(1..=20).contains(&limit) {
            return Err("Use a neighbor limit between 1 and 20");
        }
        let note = self.note(path, revision)?;
        let mut connections = BTreeMap::<&Path, Connection>::new();
        let mut unresolved_count = 0;
        for edge in &note.edges {
            match &edge.destination.choice {
                Choice::One(to) if to.as_ref() != path => {
                    connections
                        .entry(to)
                        .or_default()
                        .outgoing
                        .get_or_insert(&edge.destination);
                }
                Choice::Missing | Choice::Many(_) => unresolved_count += 1,
                _ => (),
            }
        }
        let reverse = self.graph.incoming.get(path).map_or(&[][..], Vec::as_slice);
        for (from, pos) in reverse {
            if from.as_ref() == path {
                continue;
            }
            let source = &self.graph.notes[from];
            let link = &source.structure.links[source.edges[*pos].link];
            connections
                .entry(from)
                .or_default()
                .incoming
                .get_or_insert(link.lines.start);
        }
        let count = connections.len();
        let mut neighbors = Vec::new();
        for (name, connection) in connections.into_iter().take(limit) {
            let mut neighbor = Neighbor {
                path: name.to_string(),
                kind: "attachment",
                direction: match (connection.outgoing, connection.incoming) {
                    (Some(_), Some(_)) => "both",
                    (Some(_), None) => "outgoing",
                    _ => "incoming",
                },
                revision: None,
                line: None,
                excerpt: None,
            };
            if let Some(other) = self.graph.notes.get(name) {
                let anchor = connection.incoming.or_else(|| {
                    let fragment = connection.outgoing?.fragment.as_deref()?;
                    let ranges = anchors(&other.structure, fragment);
                    if ranges.len() == 1 {
                        Some(ranges[0].start_line)
                    } else {
                        None
                    }
                });
                let (line, excerpt) = self.excerpt(other, anchor);
                neighbor.kind = "note";
                neighbor.revision = Some(self.document(other).metadata.revision.clone());
                neighbor.line = Some(line);
                neighbor.excerpt = Some(excerpt);
            }
            neighbors.push(neighbor);
        }
        let (line, excerpt) = self.excerpt(note, None);
        Ok(Neighborhood {
            revision: self.document(note).metadata.revision.clone(),
            excerpt,
            line,
            outgoing_count: note.edges.len(),
            backlink_count: reverse.len(),
            unresolved_count,
            neighbors,
            more_neighbors: count > limit,
        })
    }
}
