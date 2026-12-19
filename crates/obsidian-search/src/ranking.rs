use std::collections::{BTreeMap, HashMap};

use crate::{
    FileId, Filters, Index,
    language::{query_words, roots, synonyms},
};

#[derive(Debug)]
pub struct Hit {
    pub file: FileId,
    pub revision: String,
    pub score: f64,
    pub matched_terms: Vec<String>,
    pub snippet: String,
    pub line: Option<usize>,
    pub image_index: Option<usize>,
}

#[derive(Default)]
struct Score {
    value: f64,
    best: f64,
    offset: Option<usize>,
    matched: Vec<String>,
}

/// A strong filename match can rank a document even when a different
/// inflection supplies the best readable passage in its body.
#[derive(Default)]
struct TermMatch {
    value: f64,
    body_value: f64,
    offset: Option<usize>,
    form: String,
}

impl Index {
    fn variants(&self, word: &str, eligible: &impl Fn(&FileId) -> bool) -> BTreeMap<String, f64> {
        let in_scope = |form: &str| self.postings[form].keys().any(|file| eligible(file));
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
            && !weights
                .iter()
                .any(|(form, &weight)| weight >= 0.88 && in_scope(form))
        {
            let max_edits = if len >= 8 { 2 } else { 1 };
            let mut nearby = Vec::new();
            for (candidate, forms) in &self.forms {
                if len.abs_diff(candidate.chars().count()) <= max_edits {
                    let edits = strsim::osa_distance(word, candidate);
                    if edits <= max_edits && forms.iter().any(|form| in_scope(form)) {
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

    /// Use all occurrences, not just the first mention of a common word.
    /// A close pair in query order also gives a useful anchor for the excerpt.
    fn boost_passage(&self, file: &FileId, score: &mut Score) {
        let mut strongest = 0.0;
        let mut total = 0.0;
        for pair in score.matched.windows(2) {
            if pair[0] == pair[1] {
                continue;
            }
            let left = &self.postings[&pair[0]][file].offsets;
            let right = &self.postings[&pair[1]][file].offsets;
            let mut before = left.iter().copied().peekable();
            let mut start = None;
            let mut best = 0.0_f64;
            for &end in right {
                while before.peek().is_some_and(|&pos| pos < end) {
                    start = before.next();
                }
                let Some(pos) = start else { continue };
                let gap = (end - pos).saturating_sub(pair[0].len());
                if gap > 96 {
                    continue;
                }
                let weight = 1.0 / (1.0 + gap as f64 / 12.0);
                best = best.max(weight);
                if weight > strongest {
                    strongest = weight;
                    score.offset = Some(pos);
                }
            }
            total += best;
        }
        score.value *= 1.0 + total / score.matched.len() as f64;
    }

    /// Score each query concept once per file. BM25 frequency saturation and
    /// length normalization prevent large, repetitive files dominating results.
    pub fn search(
        &self,
        query: &str,
        vault: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, &'static str> {
        self.search_filtered(Some(query), vault, limit, Filters::default())
    }

    pub fn search_filtered(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        limit: usize,
        mut filters: Filters,
    ) -> Result<Vec<Hit>, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a result limit between 1 and 50");
        }
        filters.validate()?;
        let terms = match query {
            Some(text) => query_words(text)?,
            None if filters.active() => Vec::new(),
            None => return Err("Supply a query or at least one filter"),
        };
        // Derive the eligible corpus once, before spelling suggestions, IDF,
        // length normalization or limiting. Keep the unfiltered fast path.
        let scope = filters.active().then(|| {
            self.docs
                .iter()
                .filter_map(|(file, doc)| {
                    if vault.is_some_and(|v| v != file.vault) || !filters.matches(&file.path, doc) {
                        return None;
                    }
                    let offset = filters.phrase_offset(doc);
                    if filters.phrase.is_some() && offset.is_none() {
                        return None;
                    }
                    Some((file.as_ref(), offset))
                })
                .collect::<HashMap<_, _>>()
        });
        let eligible = |file: &FileId| match &scope {
            Some(scope) => scope.contains_key(file),
            None => vault.is_none_or(|v| v == file.vault),
        };
        let (count, length) = if let Some(scope) = &scope {
            (scope.len(), scope.keys().map(|id| self.docs[*id].len).sum())
        } else if let Some(name) = vault {
            self.docs
                .iter()
                .filter(|(file, _)| file.vault == name)
                .fold((0, 0), |(count, len), (_, doc)| (count + 1, len + doc.len))
        } else {
            (self.docs.len(), self.total_len)
        };
        let n = count as f64;
        let average = (length as f64 / n.max(1.0)).max(1.0);
        let mut scores = HashMap::<&FileId, Score>::new();
        if terms.is_empty()
            && let Some(scope) = &scope
        {
            for &file in scope.keys() {
                scores.insert(file, Score::default());
            }
        }
        for word in &terms {
            let mut best = HashMap::new();
            for (form, weight) in self.variants(word, &eligible) {
                for (file, posting) in &self.postings[&form] {
                    if !eligible(file) {
                        continue;
                    }
                    let tf = posting.offsets.len() as f64;
                    let norm = 0.4 + 0.6 * self.docs[file].len as f64 / average;
                    let title = if posting.title { 2.0 } else { 0.0 };
                    let value = weight * (title + tf * 2.2 / (tf + 1.2 * norm));
                    let current = best.entry(file.as_ref()).or_insert_with(TermMatch::default);
                    if let Some(&offset) = posting.offsets.first() {
                        if value > current.body_value {
                            current.body_value = value;
                            current.offset = Some(offset);
                            current.form.clone_from(&form);
                        }
                    } else if current.offset.is_none() && value > current.value {
                        current.form.clone_from(&form);
                    }
                    current.value = current.value.max(value);
                }
            }
            let idf = ((n + 1.0) / (best.len() as f64 + 0.5)).ln();
            for (file, term) in best {
                let score = scores.entry(file).or_default();
                score.value += term.value * idf;
                score.matched.push(term.form);
                let contribution = term.body_value * idf;
                if contribution > score.best {
                    score.best = contribution;
                    score.offset = term.offset;
                }
            }
        }
        let mut ranked: Vec<_> = scores.into_iter().collect();
        for (file, score) in &mut ranked {
            if !terms.is_empty() {
                self.boost_passage(file, score);
                score.value *= score.matched.len() as f64 / terms.len() as f64;
            }
            if let Some(offset) = scope.as_ref().and_then(|s| s[*file]) {
                score.offset = Some(offset);
            }
        }
        ranked.sort_unstable_by(|(a, x), (b, y)| y.value.total_cmp(&x.value).then(a.cmp(b)));
        Ok(ranked
            .into_iter()
            .take(limit)
            .map(|(file, score)| {
                let document = &self.docs[file];
                let matched = score.offset.unwrap_or(0);
                let passage = document
                    .metadata
                    .passages(document.text.len())
                    .find(|(base, _, caption)| (*base..*base + caption.len()).contains(&matched));
                let (text, offset, image_index) = match passage {
                    Some((base, index, caption)) => (caption, matched - base, Some(index)),
                    None => {
                        let (base, part) = document
                            .metadata
                            .body_parts(&document.text)
                            .find(|(base, part)| (*base..=*base + part.len()).contains(&matched))
                            .unwrap_or((matched, ""));
                        (part, matched - base, None)
                    }
                };
                let start = text[..offset]
                    .char_indices()
                    .rev()
                    .nth(71)
                    .map_or(0, |(i, _)| i);
                Hit {
                    file: file.clone(),
                    revision: document.metadata.revision.clone(),
                    score: score.value,
                    matched_terms: score.matched,
                    image_index,
                    snippet: text[start..].chars().take(240).collect(),
                    line: score.offset.map(|i| match &document.metadata.structure {
                        Some(note) => image_index
                            .map_or_else(|| note.line_at(i), |idx| note.images[idx].lines.start),
                        None => obsidian_markdown::line_starts(text)
                            .take_while(|&start| start <= i)
                            .count(),
                    }),
                }
            })
            .collect())
    }
}
