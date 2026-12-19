use std::collections::{BTreeMap, HashMap};

use crate::{
    FileId, Index,
    language::{query_words, roots, synonyms},
};

#[derive(Debug)]
pub struct Hit {
    pub file: FileId,
    pub score: f64,
    pub matched_terms: Vec<String>,
    pub snippet: String,
    pub line: Option<usize>,
}

#[derive(Default)]
struct Score {
    value: f64,
    best: f64,
    offset: Option<usize>,
    matched: Vec<String>,
}

impl Index {
    fn variants(&self, word: &str) -> BTreeMap<String, f64> {
        let mut weights = BTreeMap::<String, f64>::new();
        let mut expand = |root: &str, weight: f64| {
            if let Some(forms) = self.forms.get(root) {
                for form in forms {
                    let w = weights.entry(form.clone()).or_default();
                    *w = w.max(weight);
                }
            }
        };
        for root in roots(word) {
            expand(root, 0.88);
            for synonym in synonyms(root) {
                expand(synonym, 0.46);
            }
        }
        if self.postings.contains_key(word) {
            weights.insert(word.to_owned(), 1.0);
        }

        // Only correct unknown words. Score adjacent transpositions as one edit.
        let len = word.chars().count();
        if (4..=32).contains(&len)
            && word.chars().all(char::is_alphabetic)
            && !weights.values().any(|&weight| weight >= 0.88)
        {
            let max_edits = if len >= 8 { 2 } else { 1 };
            let mut nearby = Vec::new();
            for candidate in self.forms.keys() {
                if len.abs_diff(candidate.chars().count()) <= max_edits {
                    let edits = strsim::osa_distance(word, candidate);
                    if edits <= max_edits {
                        nearby.push((edits, candidate));
                    }
                }
            }
            nearby.sort_unstable();
            for (edits, candidate) in nearby.into_iter().take(8) {
                for form in &self.forms[candidate] {
                    let w = weights.entry(form.clone()).or_default();
                    *w = w.max(if edits == 1 { 0.68 } else { 0.50 });
                }
            }
        }
        weights
    }

    /// Score each query concept once per file. BM25 frequency saturation and
    /// length normalization prevent large, repetitive files dominating results.
    pub fn search(
        &self,
        query: &str,
        vault: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a result limit between 1 and 50");
        }
        let terms = query_words(query)?;
        let n = self.docs.len() as f64;
        let average = (self.total_len as f64 / n.max(1.0)).max(1.0);
        let mut scores = HashMap::<&FileId, Score>::new();
        for word in &terms {
            let mut best = HashMap::new();
            for (form, weight) in self.variants(word) {
                for (file, posting) in &self.postings[&form] {
                    if vault.is_some_and(|name| file.vault != name) {
                        continue;
                    }
                    let tf = posting.count as f64;
                    let norm = 0.4 + 0.6 * self.docs[file].len as f64 / average;
                    let title = if posting.title { 2.0 } else { 0.0 };
                    let value = weight * (title + tf * 2.2 / (tf + 1.2 * norm));
                    let current = best
                        .entry(file.as_ref())
                        .or_insert((0.0, None, String::new()));
                    if value > current.0 {
                        *current = (value, posting.first, form.clone());
                    }
                }
            }
            let idf = ((n + 1.0) / (best.len() as f64 + 0.5)).ln();
            for (file, (value, offset, form)) in best {
                let score = scores.entry(file).or_default();
                let contribution = value * idf;
                score.value += contribution;
                score.matched.push(form);
                if offset.is_some() && contribution > score.best {
                    score.best = contribution;
                    score.offset = offset;
                }
            }
        }
        let mut ranked: Vec<_> = scores.into_iter().collect();
        for (_, score) in &mut ranked {
            score.value *= score.matched.len() as f64 / terms.len() as f64;
        }
        ranked.sort_unstable_by(|(a, x), (b, y)| y.value.total_cmp(&x.value).then(a.cmp(b)));
        Ok(ranked
            .into_iter()
            .take(limit)
            .map(|(file, score)| {
                let text = &self.docs[file].text;
                let offset = score.offset.unwrap_or(0);
                let start = text[..offset]
                    .char_indices()
                    .rev()
                    .nth(71)
                    .map_or(0, |(i, _)| i);
                Hit {
                    file: file.clone(),
                    score: score.value,
                    matched_terms: score.matched,
                    snippet: text[start..].chars().take(240).collect(),
                    line: score.offset.map(|i| text[..i].matches('\n').count() + 1),
                }
            })
            .collect())
    }
}
