//! Bounded optimal string alignment. A spelling suggestion permits only one
//! or two edits. Keep three rows for adjacent transpositions, evaluating only
//! the diagonal band that can still produce an eligible result.
pub(super) struct Spelling {
    query: Vec<char>,
    limit: usize,
}

impl Spelling {
    pub fn new(word: &str) -> Option<Self> {
        let length = word.chars().count();
        ((4..=32).contains(&length) && word.chars().all(char::is_alphabetic)).then(|| Self {
            query: word.chars().collect(),
            limit: if length >= 8 { 2 } else { 1 },
        })
    }

    pub fn edits(&self, candidate: &str) -> Option<u8> {
        let n = self.query.len();
        if n.abs_diff(candidate.chars().count()) > self.limit {
            return None;
        }
        const OUT: u8 = 64;
        let mut previous = std::array::from_fn::<_, 33, _>(|i| i as u8);
        let mut older = [OUT; 33];
        let mut last = None;
        for (row, c) in candidate.chars().enumerate() {
            let i = row + 1;
            let mut current = [OUT; 33];
            current[0] = i as u8;
            let mut best = OUT;
            for j in i.saturating_sub(self.limit).max(1)..=n.min(i + self.limit) {
                let mut cost = (previous[j].min(current[j - 1]) + 1)
                    .min(previous[j - 1] + u8::from(c != self.query[j - 1]));
                if j > 1 && c == self.query[j - 2] && last == Some(self.query[j - 1]) {
                    cost = cost.min(older[j - 2] + 1);
                }
                current[j] = cost;
                best = best.min(cost);
            }
            if best > self.limit as u8 {
                return None;
            }
            older = previous;
            previous = current;
            last = Some(c);
        }
        (previous[n] <= self.limit as u8).then_some(previous[n])
    }
}

#[test]
fn banded_distance_agrees_with_full_osa_including_unicode_and_swaps() {
    for word in [
        "abcd",
        "alphabet",
        "aβcδ舛λzy",
        "abcdefghijklmnopqrstuvwxyzabcdef",
    ] {
        let scorer = Spelling::new(word).unwrap();
        let chars: Vec<_> = word.chars().collect();
        for i in 0..chars.len() {
            let mut swap = chars.clone();
            swap.swap(i, (i + 1) % chars.len());
            let mut insert = chars.clone();
            insert.insert(i, 'β');
            let mut remove = chars.clone();
            remove.remove(i);
            for mut variant in [swap, insert, remove, chars.clone()] {
                for j in 0..variant.len() {
                    let candidate = variant.iter().collect::<String>();
                    let expected = strsim::osa_distance(word, &candidate);
                    assert_eq!(
                        scorer.edits(&candidate),
                        (expected <= scorer.limit).then_some(expected as u8)
                    );
                    variant[j] = 'x';
                }
            }
        }
    }
}
