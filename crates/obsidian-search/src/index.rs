use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use crate::language::{roots, words};
use obsidian_markdown::Structure;
use obsidian_vaults::content_revision;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId {
    pub vault: String,
    pub path: String,
}

#[derive(Default)]
pub(crate) struct Posting {
    pub offsets: Vec<usize>,
    pub title: bool,
}

pub(crate) struct Document {
    pub text: String,
    pub metadata: Metadata,
    pub len: usize,
    words: HashSet<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Metadata {
    pub modified: Option<std::time::SystemTime>,
    pub revision: String,
    pub structure: Option<Arc<Structure>>,
    pub captions: BTreeMap<usize, String>,
}

impl Metadata {
    /// Retain original byte offsets for snippets and line numbers.
    pub fn body_parts<'a>(&'a self, text: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
        Self::parts(text, self.structure.iter().flat_map(|note| &note.data_urls))
    }

    pub(crate) fn parts<'a>(
        text: &'a str,
        omitted: impl Iterator<Item = &'a std::ops::Range<usize>>,
    ) -> impl Iterator<Item = (usize, &'a str)> {
        let mut start = 0;
        omitted
            .cloned()
            .chain(std::iter::once(text.len()..text.len()))
            .map(move |range| {
                let part = (start, &text[start..range.start.max(start)]);
                start = start.max(range.end);
                part
            })
    }

    pub fn passages(&self, len: usize) -> impl Iterator<Item = (usize, usize, &str)> {
        let mut base = len + 128;
        self.captions.iter().map(move |(&i, caption)| {
            let entry = (base, i, caption.as_str());
            base += caption.len() + 128;
            entry
        })
    }

    pub fn prepare(path: &str, text: &str) -> Self {
        let markdown = path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"));
        Self {
            modified: None,
            revision: content_revision(text),
            structure: markdown.then(|| Arc::new(Structure::parse(text))),
            captions: BTreeMap::new(),
        }
    }
}

/// Each spelling has one posting per file. The reverse word list makes edits
/// proportional to the changed document, including removal of stale variants.
#[derive(Default)]
pub struct Index {
    pub(crate) graphs: HashMap<String, crate::links::Graph>,
    pub(crate) docs: HashMap<Arc<FileId>, Document>,
    pub(crate) postings: HashMap<String, HashMap<Arc<FileId>, Posting>>,
    pub(crate) forms: HashMap<String, HashSet<String>>,
    pub(crate) total_len: usize,
}

impl Index {
    pub fn insert(&mut self, file: FileId, text: String) {
        if self.docs.get(&file).is_some_and(|doc| doc.text == text) {
            return;
        }
        let metadata = Metadata::prepare(&file.path, &text);
        self.insert_prepared(file, text, metadata);
    }

    pub(crate) fn insert_prepared(&mut self, file: FileId, text: String, metadata: Metadata) {
        self.remove(&file);
        let file = Arc::new(file);
        let title = file.path.rsplit('/').next().unwrap_or_default();
        let stem = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
        let mut terms = HashMap::<String, Posting>::new();
        for (_, word) in words(stem) {
            terms.entry(word).or_default().title = true;
        }
        let mut len = 0;
        // Offset ranges after the note identify generated passages. Leave a
        // gap larger than the proximity boost so unrelated images never pair.
        let mut index_text = |start: usize, part: &str| {
            for (offset, word) in words(part) {
                terms.entry(word).or_default().offsets.push(start + offset);
                len += 1;
            }
        };
        for (base, part) in metadata.body_parts(&text) {
            index_text(base, part);
        }
        for (base, _, caption) in metadata.passages(text.len()) {
            index_text(base, caption);
        }
        let mut doc = Document {
            text,
            metadata,
            len,
            words: HashSet::new(),
        };
        for (word, posting) in terms {
            if !self.postings.contains_key(&word) {
                for root in roots(&word) {
                    self.forms
                        .entry(root.to_owned())
                        .or_default()
                        .insert(word.clone());
                }
            }
            doc.words.insert(word.clone());
            self.postings
                .entry(word)
                .or_default()
                .insert(Arc::clone(&file), posting);
        }
        self.total_len += len;
        self.docs.insert(file, doc);
    }

    pub fn remove(&mut self, file: &FileId) {
        let Some(doc) = self.docs.remove(file) else {
            return;
        };
        self.total_len -= doc.len;
        for word in doc.words {
            let postings = self.postings.get_mut(&word).unwrap();
            postings.remove(file);
            if postings.is_empty() {
                self.postings.remove(&word);
                for root in roots(&word) {
                    let forms = self.forms.get_mut(root).unwrap();
                    forms.remove(&word);
                    if forms.is_empty() {
                        self.forms.remove(root);
                    }
                }
            }
        }
    }
}
