use super::*;

const DEFAULT_LENGTH: usize = 320;

/// Keep original byte positions even after removing markup. A gap between
/// visible passages costs one separator, regardless of the query size.
fn visible_chars<'a>(
    note: &'a Note,
    text: &'a str,
    start: usize,
) -> impl Iterator<Item = (usize, char)> + 'a {
    let mut cursor = start;
    let mut previous = None;
    note.edits
        .iter()
        .map(Some)
        .chain([None])
        .flat_map(move |edit| {
            // Emit the untouched text before each edit, then its optional label.
            // Overlapping edits (e.g. an image inside a link) stay hidden.
            let end = edit.map_or(text.len(), |e| e.source.start).max(cursor);
            let label = edit
                .filter(|e| e.source.start >= cursor)
                .and_then(|e| e.label)
                .and_then(|i| note.structure.links[i].label.as_deref())
                .map(str::trim);
            let part = &text[cursor..end];
            let part = if previous == Some(cursor) {
                part
            } else {
                part.trim_start()
            };
            let base = end - part.len();
            let part = if edit.is_some() && label.is_none() {
                part.trim_end()
            } else {
                part
            };
            cursor = edit.map_or(end, |e| e.source.end.max(end));
            let separator = if part.is_empty() && label.is_none() {
                None
            } else {
                let next = if label.is_some() {
                    cursor
                } else {
                    base + part.len()
                };
                previous
                    .replace(next)
                    .filter(|&last| last < base)
                    .map(|last| {
                        let ch = if text[last..base].contains(['\r', '\n']) {
                            '\n'
                        } else {
                            ' '
                        };
                        (last, ch)
                    })
            };
            separator
                .into_iter()
                .chain(part.char_indices().map(move |(pos, ch)| (base + pos, ch)))
                // All label characters belong to the same link for line lookup
                // and whole-link truncation, even after Markdown unescaping.
                .chain(
                    label
                        .into_iter()
                        .flat_map(str::chars)
                        .map(move |ch| (end, ch)),
                )
        })
}

#[derive(Default)]
struct Connection<'a> {
    outgoing: Option<&'a Destination>,
    incoming: Option<usize>,
}

impl View<'_> {
    fn excerpt(&self, note: &Note, anchor: Option<usize>, length: usize) -> (usize, String) {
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
        let mut links = note.structure.links.iter().peekable();
        let mut link_end = 0;
        let mut boundary = None;
        for (count, (pos, ch)) in visible_chars(note, &doc.text, start).enumerate() {
            if count == 0 {
                line = note.structure.line_at(pos);
            }
            // Whitespace inside a link target or label is not a safe break.
            // Link spans arrive in source order and can be nested.
            while let Some(link) = links.next_if(|link| link.source.start <= pos) {
                if link.source.start == pos && pos >= link_end {
                    boundary = Some(excerpt.len());
                }
                link_end = link_end.max(link.source.end);
            }
            if (pos >= link_end && ch.is_whitespace()) || (link_end != 0 && pos == link_end) {
                boundary = Some(excerpt.len());
            }
            // Look one character ahead to keep a word that fits exactly.
            if count == length {
                match boundary {
                    // Never emit the opening markup of an oversized first link.
                    Some(0) => return (line, "…".into()),
                    Some(end) => excerpt.truncate(excerpt[..end].trim_end().len()),
                    None => {} // One unbroken run of plain text.
                }
                break;
            }
            excerpt.push(ch);
        }
        (line, excerpt)
    }

    pub fn context(
        &self,
        path: &str,
        revision: Option<&str>,
        limit: usize,
    ) -> Result<Neighborhood, &'static str> {
        self.context_with_excerpt(path, revision, limit, None)
    }

    pub fn context_with_excerpt(
        &self,
        path: &str,
        revision: Option<&str>,
        limit: usize,
        excerpt_length: Option<usize>,
    ) -> Result<Neighborhood, &'static str> {
        let excerpt_length = excerpt_length.unwrap_or(DEFAULT_LENGTH);
        if !(1..=4096).contains(&excerpt_length) {
            return Err("Use an excerpt_length between 1 and 4096 characters");
        }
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
                comment_count: None,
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
                    let ranges = other.structure.fragment(fragment, 2);
                    if ranges.len() == 1 {
                        Some(ranges[0].start)
                    } else {
                        None
                    }
                });
                let (line, excerpt) = self.excerpt(other, anchor, excerpt_length);
                neighbor.kind = "note";
                let metadata = &self.document(other).metadata;
                neighbor.revision = Some(metadata.revision.clone());
                neighbor.comment_count = Some(metadata.comments.len());
                neighbor.line = Some(line);
                neighbor.excerpt = Some(excerpt);
            }
            neighbors.push(neighbor);
        }
        let (line, excerpt) = self.excerpt(note, None, excerpt_length);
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
