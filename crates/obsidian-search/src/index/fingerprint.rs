use super::{Metadata, Structure, words};
use std::hash::{DefaultHasher, Hash, Hasher};

const SAMPLE: usize = 128;
const MIN_DISTINCT: usize = 16;

/// Bottom-k sample of distinct, normalized three-word sequences in the note body.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Fingerprint {
    hashes: Box<[u64]>,
    words: usize,
    heading: Option<u64>,
}

fn hash(value: impl Hash) -> u64 {
    let mut state = DefaultHasher::new();
    value.hash(&mut state);
    state.finish()
}

impl Fingerprint {
    pub(super) fn new(text: &str, note: &Structure) -> Option<Self> {
        let mut hashes = Vec::new();
        let mut window = [0_u64; 3];
        let mut count = 0;
        for (start, part) in Metadata::parts(text, note.data_urls.iter()) {
            let Some(body) = part.get(note.body_start.saturating_sub(start)..) else {
                continue;
            };
            for (_, word) in words(body) {
                window.rotate_left(1);
                window[2] = hash(word);
                count += 1;
                if count >= 3 {
                    hashes.push(hash(window));
                }
                // Keep temporary memory bounded even for very large notes.
                if hashes.len() == SAMPLE * 4 {
                    compact(&mut hashes);
                }
            }
        }
        compact(&mut hashes);
        (hashes.len() >= MIN_DISTINCT).then(|| Self {
            hashes: hashes.into_boxed_slice(),
            words: count,
            heading: note
                .headings
                .first()
                .map(|h| h.title.trim())
                .filter(|title| !title.is_empty())
                .map(hash),
        })
    }

    pub(crate) fn same_heading(&self, other: &Self) -> bool {
        self.heading.is_some() && self.heading == other.heading
    }

    /// Estimate Jaccard similarity over the smallest hashes in the union.
    pub(crate) fn similarity(&self, other: &Self) -> f64 {
        if self.words.min(other.words) * 4 < self.words.max(other.words) * 3 {
            return 0.0;
        }
        let (mut a, mut b) = (&self.hashes[..], &other.hashes[..]);
        let mut shared = 0;
        let mut union = 0;
        while union < SAMPLE && !(a.is_empty() && b.is_empty()) {
            let next = a.first().into_iter().chain(b.first()).min();
            let left = a.first() == next;
            let right = b.first() == next;
            shared += usize::from(left && right);
            union += 1;
            a = &a[usize::from(left)..];
            b = &b[usize::from(right)..];
        }
        shared as f64 / union as f64
    }
}

fn compact(hashes: &mut Vec<u64>) {
    hashes.sort_unstable();
    hashes.dedup();
    hashes.truncate(SAMPLE);
}
