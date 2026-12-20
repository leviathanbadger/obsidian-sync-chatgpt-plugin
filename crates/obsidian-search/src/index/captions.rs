use super::{FileId, Index, Passage, Posting, words};
// A video slot can hold metadata, a separator and the generated description.
const MAX_PASSAGE_BYTES: usize = 16 * 1024 + 1 + obsidian_videos::MAX_ANALYSIS_BYTES;
const _: () = assert!(obsidian_images::MAX_CAPTION_BYTES <= MAX_PASSAGE_BYTES);
use std::{collections::HashMap, sync::Arc};

// Reserve a stable virtual range for each embed. The gap exceeds ranking's
// proximity window, and a replacement never shifts any later passage.
const GAP: usize = 128;
pub(super) fn start(body_len: usize, slot: usize) -> usize {
    body_len + GAP + slot * (MAX_PASSAGE_BYTES + GAP)
}

pub(super) fn slot_at(body_len: usize, offset: usize) -> Option<usize> {
    Some(offset.checked_sub(body_len + GAP)? / (MAX_PASSAGE_BYTES + GAP))
}

impl Index {
    pub(crate) fn set_caption(
        &mut self,
        file: &Arc<FileId>,
        image: usize,
        value: Option<String>,
    ) -> bool {
        self.set_passage(file, Passage::Image(image), value)
    }

    pub(crate) fn set_video(
        &mut self,
        file: &Arc<FileId>,
        i: usize,
        value: Option<(String, Option<usize>)>,
    ) -> bool {
        let (text, split) = value.map_or((None, None), |(text, split)| (Some(text), split));
        let starts = &mut self
            .docs
            .get_mut(file)
            .unwrap()
            .metadata
            .video_analysis_start;
        let old = match split {
            Some(at) => starts.insert(i, at),
            None => starts.remove(&i),
        };
        self.set_passage(file, Passage::Video(i), text) || old != split
    }

    /// Replace one indexed passage without disturbing matching words in
    /// the source, other captions or video metadata.
    pub(crate) fn set_passage(
        &mut self,
        file: &Arc<FileId>,
        source: Passage,
        value: Option<String>,
    ) -> bool {
        let doc = &self.docs[file];
        let (slot, old) = match source {
            Passage::Comment(_) => unreachable!("Comments are replaced as a group"),
            Passage::Image(i) => (i, doc.metadata.captions.get(&i)),
            Passage::Video(i) => (
                doc.metadata.video_base() + i,
                doc.metadata.video_text.get(&i),
            ),
        };
        if old == value.as_ref() {
            return false;
        }
        let base = start(doc.text.len(), slot);
        let mut updates = HashMap::<String, Vec<usize>>::new();
        let mut removed = 0;
        let mut added = 0;
        if let Some(old) = old {
            for (_, word) in words(old) {
                updates.entry(word).or_default();
                removed += 1;
            }
        }
        if let Some(text) = &value {
            debug_assert!(text.len() <= MAX_PASSAGE_BYTES);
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
                    .partition_point(|&i| i < base + MAX_PASSAGE_BYTES);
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
        corpus.captions -= doc.metadata.captions.len();
        let (map, i) = match source {
            Passage::Comment(_) => unreachable!(),
            Passage::Image(i) => (&mut doc.metadata.captions, i),
            Passage::Video(i) => (&mut doc.metadata.video_text, i),
        };
        match value {
            Some(text) => map.insert(i, text),
            None => map.remove(&i),
        };
        corpus.captions += doc.metadata.captions.len();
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
        let start = hit.snippet.find("harbor").unwrap();
        assert_eq!(hit.snippet_ranges, [[start, start + "harbor".len()]]);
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
