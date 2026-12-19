use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::language::{roots, words};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId {
    pub vault: String,
    pub path: String,
}

#[derive(Default)]
pub(crate) struct Posting {
    pub count: usize,
    pub first: Option<usize>,
    pub title: bool,
}

pub(crate) struct Document {
    pub text: String,
    pub len: usize,
    words: HashSet<String>,
}

/// Each spelling has one posting per file. The reverse word list makes edits
/// proportional to the changed document, including removal of stale variants.
#[derive(Default)]
pub struct Index {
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
        self.remove(&file);
        let file = Arc::new(file);
        let title = file.path.rsplit('/').next().unwrap_or_default();
        let stem = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
        let mut terms = HashMap::<String, Posting>::new();
        for (_, word) in words(stem) {
            terms.entry(word).or_default().title = true;
        }
        let mut len = 0;
        for (offset, word) in words(&text) {
            let posting = terms.entry(word).or_default();
            posting.count += 1;
            posting.first.get_or_insert(offset);
            len += 1;
        }
        let mut doc = Document {
            text,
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
