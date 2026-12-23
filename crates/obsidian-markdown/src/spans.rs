use std::ops::Range;

/// Byte offsets of actual lines, with CRLF counted as a single break.
pub fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = text.as_bytes();
    (0..bytes.len()).filter(|&i| {
        i == 0 || bytes[i - 1] == b'\n' || (bytes[i - 1] == b'\r' && bytes[i] != b'\n')
    })
}

/// Inclusive, one-based source lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lines {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug)]
pub struct Heading {
    pub title: String,
    pub level: u8,
    /// Last source line of the heading itself, including a Setext underline.
    pub title_end: usize,
    pub lines: Lines,
    /// Index in the same note. Avoid duplicating ancestor titles in every child.
    pub parent: Option<usize>,
}

#[derive(Debug)]
pub struct Block {
    pub id: String,
    pub lines: Lines,
}

#[derive(Debug)]
pub struct Link {
    pub target: std::sync::Arc<str>,
    pub label: Option<String>,
    pub wiki: bool,
    pub embed: bool,
    pub lines: Lines,
    pub source: Range<usize>,
    /// Index into the same structure's image table, if applicable.
    pub image_index: Option<usize>,
}

#[derive(Debug)]
pub struct Image {
    /// Untrusted reference, without a Wiki alias or display dimensions.
    pub target: std::sync::Arc<str>,
    pub wiki: bool,
    pub lines: Lines,
    /// Half-open byte range of the markup, even for two images on one line.
    pub source: Range<usize>,
}

/// No copy of the note body. Only use with the exact source it was parsed from.
#[derive(Debug, Default)]
pub struct Structure {
    /// First byte after the UTF-8 signature and any closed YAML frontmatter.
    pub body_start: usize,
    pub frontmatter: crate::Frontmatter,
    /// Sorted, distinct names without the leading hash.
    pub tags: std::collections::BTreeSet<String>,
    pub tasks: Vec<crate::Task>,
    /// Tags inherited by every task, kept separate from sibling inline tags.
    pub property_tags: Vec<String>,
    pub headings: Vec<Heading>,
    pub blocks: Vec<Block>,
    pub images: Vec<Image>,
    pub videos: Vec<crate::Video>,
    pub links: Vec<Link>,
    /// Source ranges to omit from search, including reference definitions.
    pub data_urls: Vec<Range<usize>>,
    /// Markdown reference definitions are destinations, not prose.
    pub reference_definitions: Vec<Range<usize>>,
    /// Inert Dataview queries to omit from context excerpts only.
    pub dataview: Vec<Range<usize>>,
    pub(crate) body_blocks: Vec<(crate::catalog::Kind, Lines)>,
    pub(crate) starts: Vec<usize>,
}

impl Structure {
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    pub fn line_at(&self, byte: usize) -> usize {
        self.starts.partition_point(|&offset| offset <= byte)
    }

    pub fn bytes(&self, lines: Lines, len: usize) -> Option<Range<usize>> {
        if lines.start == 0 || lines.end < lines.start || lines.end > self.line_count() {
            return None;
        }
        Some(self.starts[lines.start - 1]..self.starts.get(lines.end).copied().unwrap_or(len))
    }

    pub fn heading_index(&self, line: usize) -> Option<usize> {
        self.headings
            .partition_point(|h| h.lines.start <= line)
            .checked_sub(1)
    }

    /// End before the first subsection, or at the end of the section.
    pub fn direct_section(&self, heading: usize) -> Lines {
        let start = self.headings[heading].lines.start;
        let end = self
            .headings
            .get(heading + 1)
            .map_or(self.line_count(), |next| next.lines.start - 1);
        Lines { start, end }
    }

    pub fn heading_path(&self, line: usize) -> Vec<&str> {
        let mut next = self.heading_index(line);
        let mut path = Vec::new();
        while let Some(index) = next {
            let heading = &self.headings[index];
            path.push(heading.title.as_str());
            next = heading.parent;
        }
        path.reverse();
        path
    }
}
