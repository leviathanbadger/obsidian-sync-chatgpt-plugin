//! Match parsed source locations without allocating a path for every heading.
use crate::{Lines, Structure};
use unicode_normalization::UnicodeNormalization;

impl Structure {
    pub fn title(&self) -> Option<&str> {
        self.frontmatter.title.as_deref().or_else(|| {
            self.headings
                .iter()
                .find(|h| h.level == 1)
                .map(|h| h.title.as_str())
                .filter(|title| !title.is_empty() && title.len() <= 512)
        })
    }

    pub fn blocks_named(&self, id: &str) -> impl Iterator<Item = Lines> {
        self.blocks
            .iter()
            .filter(move |b| b.id == id)
            .map(|b| b.lines)
    }

    /// A single exact title can occur anywhere. Longer selectors start at the root.
    pub fn sections(&self, path: &[String]) -> impl Iterator<Item = Lines> {
        self.headings_matching(path, path.len() > 1, |actual, expected| actual == expected)
    }

    fn headings_matching(
        &self,
        path: &[String],
        rooted: bool,
        equal: impl Fn(&str, &str) -> bool,
    ) -> impl Iterator<Item = Lines> {
        self.headings
            .iter()
            .enumerate()
            .filter_map(move |(i, heading)| {
                let mut current = Some(i);
                for expected in path.iter().rev() {
                    let item = &self.headings[current?];
                    if !equal(&item.title, expected) {
                        return None;
                    }
                    current = item.parent;
                }
                (!path.is_empty() && (!rooted || current.is_none())).then_some(heading.lines)
            })
    }

    /// Link fragments permit case-insensitive suffixes of a heading path.
    /// Block IDs always use exact spelling.
    pub fn fragment(&self, fragment: &str, limit: usize) -> Vec<Lines> {
        if let Some(id) = fragment.strip_prefix('^') {
            return self.blocks_named(id).take(limit).collect();
        }
        let fold = |s: &str| {
            s.chars()
                .flat_map(char::to_lowercase)
                .nfc()
                .collect::<String>()
        };
        let parts: Vec<_> = fragment
            .split('#')
            .take(7)
            .map(|s| fold(s.trim()))
            .collect();
        if parts.len() > 6 || parts.iter().any(String::is_empty) {
            return Vec::new();
        }
        self.headings_matching(&parts, false, |title, expected| {
            if title.is_ascii() && expected.is_ascii() {
                title.eq_ignore_ascii_case(expected)
            } else {
                fold(title) == expected
            }
        })
        .take(limit)
        .collect()
    }
}

#[test]
fn link_suffixes_and_exact_sections_have_different_matching_rules() {
    let doc = Structure::parse("# Root\n## Parent\n### Leaf\n# Parent\n## Leaf\nText ^Ref");
    let path = ["Parent".into(), "Leaf".into()];
    assert_eq!(
        doc.sections(&path).map(|s| s.start).collect::<Vec<_>>(),
        [5]
    );
    assert_eq!(doc.sections(&path[1..]).count(), 2);
    assert_eq!(doc.sections(&["leaf".into()]).count(), 0);
    assert_eq!(doc.fragment("parent#LEAF", 1)[0].start, 3);
    assert_eq!(doc.fragment("parent#LEAF", 3).len(), 2);
    assert!(doc.fragment("^ref", 1).is_empty());
    assert_eq!(doc.fragment("^Ref", 1)[0].start, 6);
}
