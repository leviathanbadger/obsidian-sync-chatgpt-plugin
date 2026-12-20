use std::collections::HashSet;

use crate::language::{MAX_WORD_BYTES, fold, title_stem, tokens};

/// Keep all query expansions, including forms that lost to another spelling
/// during scoring. Only scan the visible parts of the final page of hits.
#[derive(Default)]
pub(super) struct Highlights<'a> {
    forms: HashSet<&'a str>,
}

impl<'a> Highlights<'a> {
    pub fn include(&mut self, form: &'a str) {
        self.forms.insert(form);
    }

    pub fn path(&self, path: &str) -> Vec<[usize; 2]> {
        let stem = title_stem(path);
        let prefix = stem.as_ptr() as usize - path.as_ptr() as usize;
        let ranges = self
            .words(stem, 0, stem.len())
            .map(|[start, end]| [prefix + start, prefix + end]);
        characters(path, ranges)
    }

    /// The excerpt borrows a slice of one passage. Look past hard cuts so a
    /// clipped token cannot masquerade as a different indexed word.
    pub fn snippet(&self, text: &str, excerpt: &str, phrase: Option<&str>) -> Vec<[usize; 2]> {
        let start = excerpt.as_ptr() as usize - text.as_ptr() as usize;
        let words = self.words(text, start, start + excerpt.len());
        let Some(phrase) = phrase else {
            return characters(excerpt, words);
        };
        let mut ranges: Vec<_> = words.collect();
        ranges.extend(excerpt.match_indices(phrase).map(|(i, s)| [i, i + s.len()]));
        // An oversized literal anchors the hard cut at its first character.
        if phrase.starts_with(excerpt) && !excerpt.is_empty() {
            ranges.push([0, excerpt.len()]);
        }
        ranges.sort_unstable();
        characters(excerpt, ranges)
    }

    fn words<'s>(
        &'s self,
        text: &'s str,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = [usize; 2]> + 's {
        let left = text.floor_char_boundary(start.saturating_sub(MAX_WORD_BYTES));
        let right = text.ceil_char_boundary((end + MAX_WORD_BYTES).min(text.len()));
        // Filter-only searches have no words to highlight.
        let window = if self.forms.is_empty() {
            ""
        } else {
            &text[left..right]
        };
        tokens(window).filter_map(move |(i, word)| {
            let from = (left + i).max(start);
            let to = (left + i + word.len()).min(end);
            (from < to && self.forms.contains(fold(word).as_str()))
                .then(|| [from - start, to - start])
        })
    }
}

/// Merge overlaps and convert sorted byte offsets in one pass over the
/// original Unicode text. Clients never have to normalize it for slicing.
fn characters(text: &str, ranges: impl IntoIterator<Item = [usize; 2]>) -> Vec<[usize; 2]> {
    let mut result: Vec<[usize; 2]> = Vec::new();
    let (mut byte, mut character) = (0, 0);
    for [start, end] in ranges {
        if end <= byte {
            continue;
        }
        if start < byte {
            character += text[byte..end].chars().count();
            result.last_mut().unwrap()[1] = character;
        } else {
            let first = character + text[byte..start].chars().count();
            character = first + text[start..end].chars().count();
            result.push([first, character]);
        }
        byte = end;
    }
    result
}
