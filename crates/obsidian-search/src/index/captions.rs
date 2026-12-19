use super::{FileId, Index, Posting, words};
use obsidian_images::MAX_CAPTION_BYTES;
use std::{collections::HashMap, sync::Arc};

// Reserve a stable virtual range for each embed. The gap exceeds ranking's
// proximity window, and a replacement never shifts any later passage.
const GAP: usize = 128;
pub(super) fn start(body_len: usize, image: usize) -> usize {
    body_len + GAP + image * (MAX_CAPTION_BYTES + GAP)
}

pub(super) fn image_at(body_len: usize, offset: usize) -> Option<usize> {
    Some(offset.checked_sub(body_len + GAP)? / (MAX_CAPTION_BYTES + GAP))
}

impl Index {
    /// Change only terms in the old and new captions. A spelling can also
    /// occur in the filename, the body, or several other captions.
    pub(crate) fn set_caption(
        &mut self,
        file: &Arc<FileId>,
        image: usize,
        value: Option<String>,
    ) -> bool {
        let doc = &self.docs[file];
        if doc.metadata.captions.get(&image) == value.as_ref() {
            return false;
        }
        let base = start(doc.text.len(), image);
        let mut updates = HashMap::<String, Vec<usize>>::new();
        let mut removed = 0;
        let mut added = 0;
        if let Some(old) = doc.metadata.captions.get(&image) {
            for (_, word) in words(old) {
                updates.entry(word).or_default();
                removed += 1;
            }
        }
        if let Some(text) = &value {
            debug_assert!(text.len() <= MAX_CAPTION_BYTES);
            for (offset, word) in words(text) {
                updates.entry(word).or_default().push(base + offset);
                added += 1;
            }
        }
        for (word, offsets) in updates {
            if let Some(posting) = self.postings.get_mut(&word).and_then(|p| p.get_mut(file)) {
                let first = posting.offsets.partition_point(|&i| i < base);
                let end = posting
                    .offsets
                    .partition_point(|&i| i < base + MAX_CAPTION_BYTES);
                posting.offsets.splice(first..end, offsets);
                if !posting.title && posting.offsets.is_empty() {
                    self.remove_posting(file, &word);
                    self.docs.get_mut(file).unwrap().words.remove(&word);
                }
            } else {
                self.docs.get_mut(file).unwrap().words.insert(word.clone());
                self.postings_for(word).insert(
                    file.clone(),
                    Posting {
                        title: false,
                        offsets,
                    },
                );
            }
        }
        let doc = self.docs.get_mut(file).unwrap();
        let corpus = self.corpora.get_mut(&file.vault).unwrap();
        let captions = &mut doc.metadata.captions;
        corpus.captions -= captions.len();
        match value {
            Some(text) => captions.insert(image, text),
            None => captions.remove(&image),
        };
        corpus.captions += captions.len();
        doc.len = doc.len - removed + added;
        corpus.words = corpus.words - removed + added;
        self.total_len = self.total_len - removed + added;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Metadata;

    #[test]
    fn caption_snippets_keep_whole_words_and_the_source_location() {
        let file = Arc::new(FileId {
            vault: "A".into(),
            path: "Note.md".into(),
        });
        let mut index = Index::default();
        index.insert((*file).clone(), "Heading\n![](picture.png)".into());
        let caption = format!(
            "{}harbor {}",
            "morning ".repeat(25),
            "sailboats ".repeat(30)
        );
        index.set_caption(&file, 0, Some(caption.clone()));
        let hits = index.search("harbor", None, 1).unwrap();
        let hit = &hits[0];
        assert_eq!((hit.image_index, hit.line), (Some(0), Some(2)));
        assert!(hit.snippet.starts_with("morning "));
        assert!(hit.snippet.contains("harbor"));
        assert!(hit.snippet.ends_with("sailboats"));
        assert!(hit.snippet.chars().count() <= 240);
        let longer = index
            .search_with_excerpt(
                Some("harbor"),
                None,
                1,
                crate::Filters::default(),
                Some(2048),
            )
            .unwrap();
        assert_eq!(longer[0].snippet, caption);
        assert_eq!(longer[0].image_index, hit.image_index);
        assert_eq!(longer[0].score, hit.score);
    }

    #[test]
    fn incremental_captions_match_a_rebuild_after_out_of_order_changes() {
        let file = Arc::new(FileId {
            vault: "A".into(),
            path: "Boat.md".into(),
        });
        let text = "Harbor sail ![](a.png) ![](b.png) ![](c.png)";
        let mut index = Index::default();
        index.insert((*file).clone(), text.into());
        for (i, value) in [
            (2, Some("harbor sunset boat")),
            (0, Some("blue boat blue")),
            (1, Some("boat blue sail")),
            (0, Some("boats sail")),
            (1, None),
            (2, None),
            (0, None),
        ] {
            let value = value.map(str::to_owned);
            assert!(index.set_caption(&file, i, value.clone()));
            assert!(!index.set_caption(&file, i, value));
            let mut expected = Index::default();
            let mut metadata = Metadata::prepare(&file.path, text);
            metadata
                .captions
                .clone_from(&index.docs[&file].metadata.captions);
            expected.insert_prepared((*file).clone(), text.into(), metadata);
            assert_eq!(index.total_len, expected.total_len);
            assert_eq!(index.corpora["A"].words, expected.total_len);
            assert_eq!(
                index.corpora["A"].captions,
                index.docs[&file].metadata.captions.len()
            );
            assert_eq!(index.forms, expected.forms);
            assert_eq!(index.docs[&file].words, expected.docs[&file].words);
            for (word, entries) in &expected.postings {
                let actual = &index.postings[word][&file];
                assert_eq!(actual.title, entries[&file].title);
                assert_eq!(actual.offsets, entries[&file].offsets);
            }
        }
        index.remove(&file);
        assert!(index.postings.is_empty() && index.corpora.is_empty());
    }
}
