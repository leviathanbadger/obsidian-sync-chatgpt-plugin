mod captions;
mod comments;
mod fingerprint;
pub(crate) use comments::Page;
pub(crate) use fingerprint::Fingerprint;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use crate::language::{roots, title_stem, words};
use obsidian_markdown::Structure;
use obsidian_vaults::content_revision;

pub use obsidian_vaults::FileId;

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

#[derive(Clone, Copy)]
pub(crate) enum Passage {
    Image(usize),
    Video(usize),
    Comment(usize),
}

#[derive(Default)]
pub(crate) struct Metadata {
    pub modified: Option<std::time::SystemTime>,
    pub revision: String,
    pub fingerprint: Option<Arc<Fingerprint>>,
    pub names: OnceLock<Vec<String>>,
    pub structure: Option<Arc<Structure>>,
    pub captions: BTreeMap<usize, String>,
    pub video_text: BTreeMap<usize, String>,
    // Byte offset of the AI summary after the publisher's metadata.
    pub video_analysis_start: BTreeMap<usize, usize>,
    pub comments: Vec<Page>,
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

    // Reserve all image slots first, including images without captions.
    // Note or comment edits rebuild the virtual slot layout.
    fn video_base(&self) -> usize {
        self.structure.as_ref().map_or(0, |s| s.images.len())
            + self.comments.iter().map(|p| p.images.len()).sum::<usize>()
    }

    fn comment_base(&self) -> usize {
        self.video_base()
            + self.structure.as_ref().map_or(0, |s| s.videos.len())
            + self.comments.iter().map(|p| p.videos.len()).sum::<usize>()
    }

    pub(crate) fn video_slot_start(&self, len: usize, i: usize) -> usize {
        captions::start(len, self.video_base() + i)
    }

    pub fn passage_at(&self, len: usize, offset: usize) -> Option<(usize, Passage, &str)> {
        let slot = captions::slot_at(len, offset)?;
        let base = captions::start(len, slot);
        let (source, text) = if let Some(i) = slot.checked_sub(self.comment_base()) {
            (Passage::Comment(i), &self.comments.get(i)?.text)
        } else if let Some(i) = slot.checked_sub(self.video_base()) {
            let video = self.video_text.get(&i)?;
            if let Some(&split) = self.video_analysis_start.get(&i) {
                return if offset >= base + split {
                    (offset < base + video.len()).then_some((
                        base + split,
                        Passage::Video(i),
                        &video[split..],
                    ))
                } else {
                    Some((base, Passage::Video(i), &video[..split - 1]))
                };
            }
            (Passage::Video(i), video)
        } else {
            (Passage::Image(slot), self.captions.get(&slot)?)
        };
        (offset < base + text.len()).then_some((base, source, text))
    }

    pub fn passages(&self, len: usize) -> impl Iterator<Item = (usize, &str)> {
        let first = self.video_base();
        let comments = self.comment_base();
        self.captions
            .iter()
            .map(move |(&i, text)| (captions::start(len, i), text.as_str()))
            .chain(self.video_text.iter().flat_map(move |(&i, text)| {
                let start = captions::start(len, first + i);
                let split = self.video_analysis_start.get(&i).copied();
                let metadata = split.map_or(text.as_str(), |at| &text[..at - 1]);
                std::iter::once((start, metadata)).chain(split.map(|at| (start + at, &text[at..])))
            }))
            .chain(
                self.comments
                    .iter()
                    .enumerate()
                    .map(move |(i, p)| (captions::start(len, comments + i), p.text.as_str())),
            )
    }

    pub fn prepare(path: &str, text: &str) -> Self {
        let structure =
            obsidian_vaults::is_markdown(path).then(|| Arc::new(Structure::parse(text)));
        // Prepare once, outside the watcher's write lock. The change journal can
        // keep a signature after removal without retaining any deleted text.
        let fingerprint = structure
            .as_ref()
            .and_then(|s| Fingerprint::new(text, s))
            .map(Arc::new);
        Self {
            names: OnceLock::new(),
            modified: None,
            revision: content_revision(text),
            structure,
            fingerprint,
            captions: BTreeMap::new(),
            video_text: BTreeMap::new(),
            video_analysis_start: BTreeMap::new(),
            comments: Vec::new(),
        }
    }
}

/// Updated with the postings, including partial scans and image-only changes.
#[derive(Default)]
pub(crate) struct Corpus {
    pub inventory: crate::inventory::Inventories,
    pub task_files: std::collections::BTreeSet<Arc<FileId>>,
    pub files: usize,
    pub words: usize,
    pub notes: usize,
    pub images: usize,
    pub captions: usize,
}

/// Each spelling has one posting per file. The reverse word list makes edits
/// proportional to the changed document, including removal of stale variants.
#[derive(Default)]
pub struct Index {
    pub(crate) graphs: HashMap<String, crate::links::Graph>,
    pub(crate) docs: HashMap<Arc<FileId>, Document>,
    pub(crate) postings: HashMap<String, HashMap<Arc<FileId>, Posting>>,
    pub(crate) forms: HashMap<String, HashSet<String>>,
    pub(crate) corpora: HashMap<String, Corpus>,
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
        let mut terms = HashMap::<String, Posting>::new();
        for (_, word) in words(title_stem(&file.path)) {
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
        for (base, caption) in metadata.passages(text.len()) {
            index_text(base, caption);
        }
        let mut doc = Document {
            text,
            metadata,
            len,
            words: HashSet::new(),
        };
        for (word, posting) in terms {
            doc.words.insert(word.clone());
            self.postings_for(word).insert(file.clone(), posting);
        }
        let corpus = self.corpora.entry(file.vault.clone()).or_default();
        corpus.files += 1;
        corpus.words += len;
        if let Some(note) = &doc.metadata.structure {
            corpus.inventory = Default::default();
            if !note.tasks.is_empty() {
                corpus.task_files.insert(file.clone());
            }
            corpus.notes += 1;
            corpus.images += doc.metadata.video_base();
            corpus.captions += doc.metadata.captions.len();
        }
        self.total_len += len;
        self.docs.insert(file, doc);
    }

    fn postings_for(&mut self, word: String) -> &mut HashMap<Arc<FileId>, Posting> {
        self.postings.entry(word).or_insert_with_key(|word| {
            for root in roots(word) {
                self.forms
                    .entry(root.to_owned())
                    .or_default()
                    .insert(word.clone());
            }
            HashMap::new()
        })
    }

    fn remove_posting(&mut self, file: &FileId, word: &str) {
        let postings = self.postings.get_mut(word).unwrap();
        postings.remove(file);
        if postings.is_empty() {
            self.postings.remove(word);
            for root in roots(word) {
                let forms = self.forms.get_mut(root).unwrap();
                forms.remove(word);
                if forms.is_empty() {
                    self.forms.remove(root);
                }
            }
        }
    }

    pub fn remove(&mut self, file: &FileId) {
        let Some(doc) = self.docs.remove(file) else {
            return;
        };
        self.total_len -= doc.len;
        let corpus = self.corpora.get_mut(&file.vault).unwrap();
        corpus.files -= 1;
        corpus.words -= doc.len;
        if let Some(note) = &doc.metadata.structure {
            corpus.inventory = Default::default();
            if !note.tasks.is_empty() {
                corpus.task_files.remove(file);
            }
            corpus.notes -= 1;
            corpus.images -= doc.metadata.video_base();
            corpus.captions -= doc.metadata.captions.len();
        }
        if corpus.files == 0 {
            self.corpora.remove(&file.vault);
        }
        for word in doc.words {
            self.remove_posting(file, &word);
        }
    }
}
