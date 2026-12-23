mod highlights;
mod provenance;
pub use provenance::{Origin, Provenance};
mod snippet;
use highlights::Highlights;
use snippet::snippet;
use std::collections::{BTreeMap, HashMap};

use crate::{
    FileId, Filters, Index,
    index::Passage,
    language::{query_words, roots, synonyms},
};

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub struct SearchMember {
    /// Indexed annotations on this note. Use list_comments for their contents.
    pub comment_count: usize,
    pub path: String,
    pub revision: String,
    /// Source of the best matching passage, or note_text for filter-only hits.
    pub origin: Origin,
}

pub enum SearchOrder<'a> {
    Relevance,
    ModifiedDesc,
    DailyDateDesc(&'a BTreeMap<&'a str, obsidian_vaults::DailyNotes>),
}

pub struct SearchWindow<'a> {
    pub offset: usize,
    pub limit: usize,
    pub excerpt_length: Option<usize>,
    pub order: SearchOrder<'a>,
}

#[derive(Debug)]
pub struct Hit {
    pub daily_date: Option<jiff::civil::Date>,
    pub modified: Option<std::time::SystemTime>,
    pub file: FileId,
    pub revision: String,
    pub score: f64,
    pub matched_terms: Vec<String>,
    pub snippet_ranges: Vec<[usize; 2]>,
    pub path_ranges: Vec<[usize; 2]>,
    pub snippet: String,
    pub line: Option<usize>,
    pub image_index: Option<usize>,
    pub video_index: Option<usize>,
    pub provenance: Provenance,
    pub comment_id: Option<String>,
    pub comment_count: usize,
}

#[derive(Default)]
struct Score<'a> {
    daily_date: Option<jiff::civil::Date>,
    modified: Option<std::time::SystemTime>,
    value: f64,
    best: f64,
    offset: Option<usize>,
    matched: Vec<&'a str>,
}

/// A strong filename match can rank a document even when a different
/// inflection supplies the best readable passage in its body.
#[derive(Default)]
struct TermMatch<'a> {
    value: f64,
    body_value: f64,
    offset: Option<usize>,
    form: &'a str,
}

impl Index {
    fn variants<'a>(
        &'a self,
        word: &str,
        eligible: &impl Fn(&FileId) -> bool,
        source: Option<Origin>,
    ) -> BTreeMap<&'a str, f64> {
        let in_scope = |form: &str| {
            self.postings[form].iter().any(|(file, p)| {
                eligible(file)
                    && (source.is_none()
                        || (p.title && source == Some(Origin::NoteText))
                        || p.offsets.iter().any(|&i| self.docs[file].allows(i, source)))
            })
        };
        let mut weights = BTreeMap::<&str, f64>::new();
        let mut expand = |root: &str, weight: f64| {
            if let Some(forms) = self.forms.get(root) {
                for form in forms {
                    let w = weights.entry(form.as_str()).or_default();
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
        if let Some((key, _)) = self.postings.get_key_value(word) {
            weights.insert(key, 1.0);
        }

        // Only correct unknown words. Score adjacent transpositions as one edit.
        if let Some(spelling) = crate::spelling::Spelling::new(word)
            && !weights
                .iter()
                .any(|(form, &weight)| weight >= 0.88 && in_scope(form))
        {
            let mut nearby = Vec::new();
            for (candidate, forms) in &self.forms {
                if let Some(edits) = spelling.edits(candidate)
                    && forms.iter().any(|form| in_scope(form))
                {
                    nearby.push((edits, candidate));
                }
            }
            nearby.sort_unstable();
            for (edits, candidate) in nearby.into_iter().take(8) {
                for form in &self.forms[candidate] {
                    let w = weights.entry(form.as_str()).or_default();
                    *w = w.max(if edits == 1 { 0.68 } else { 0.50 });
                }
            }
        }
        weights
    }

    /// Use all occurrences, not just the first mention of a common word.
    /// A close pair in query order also gives a useful anchor for the excerpt.
    fn boost_passage(&self, file: &FileId, score: &mut Score, source: Option<Origin>) {
        let mut strongest = 0.0;
        let mut total = 0.0;
        for pair in score.matched.windows(2) {
            if pair[0] == pair[1] {
                continue;
            }
            let left = &self.postings[pair[0]][file].offsets;
            let right = &self.postings[pair[1]][file].offsets;
            let allowed = |offset: &&usize| self.docs[file].allows(**offset, source);
            let mut before = left.iter().filter(allowed).copied().peekable();
            let mut start = None;
            let mut best = 0.0_f64;
            for &end in right.iter().filter(allowed) {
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

    /// A subscription compares the entire matching set, independent of rank,
    /// result pagination, highlights and excerpt size.
    pub(crate) fn membership(
        &self,
        query: Option<&str>,
        vault: &str,
        mut filters: Filters,
    ) -> Result<Option<Vec<SearchMember>>, &'static str> {
        let matches =
            self.candidates(query, Some(vault), &mut filters, &mut Highlights::default())?;
        if matches.len() > 1024 {
            return Ok(None);
        }
        let mut members: Vec<_> = matches
            .into_iter()
            .map(|(file, score)| {
                let doc = &self.docs[file];
                SearchMember {
                    comment_count: doc.metadata.comments.len(),
                    path: file.path.clone(),
                    revision: doc.metadata.revision.clone(),
                    origin: doc.provenance(score.offset.unwrap_or_default()).origin,
                }
            })
            .collect();
        members.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(members))
    }

    fn candidates<'a>(
        &'a self,
        query: Option<&str>,
        vault: Option<&str>,
        filters: &mut Filters,
        highlights: &mut Highlights<'a>,
    ) -> Result<Vec<(&'a FileId, Score<'a>)>, &'static str> {
        filters.validate()?;
        if filters.source.is_some() && query.is_none() && filters.phrase.is_none() {
            return Err("A source filter requires query or phrase");
        }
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
            self.corpora
                .get(name)
                .map_or((0, 0), |c| (c.files, c.words))
        } else {
            (self.docs.len(), self.total_len)
        };
        if count == 0 {
            return Ok(Vec::new());
        }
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
            for (form, weight) in self.variants(word, &eligible, filters.source) {
                highlights.include(form);
                for (file, posting) in &self.postings[form] {
                    if !eligible(file) {
                        continue;
                    }
                    let doc = &self.docs[file];
                    let (first, frequency) = if filters.source.is_none() {
                        (posting.offsets.first().copied(), posting.offsets.len())
                    } else {
                        let mut positions = posting
                            .offsets
                            .iter()
                            .copied()
                            .filter(|&i| doc.allows(i, filters.source));
                        let first = positions.next();
                        (first, positions.count() + usize::from(first.is_some()))
                    };
                    let in_title =
                        posting.title && filters.source.is_none_or(|s| s == Origin::NoteText);
                    if first.is_none() && !in_title {
                        continue;
                    }
                    let tf = frequency as f64;
                    let norm = 0.4 + 0.6 * self.docs[file].len as f64 / average;
                    let title = if in_title { 2.0 } else { 0.0 };
                    let value = weight * (title + tf * 2.2 / (tf + 1.2 * norm));
                    let current = best.entry(file.as_ref()).or_insert_with(TermMatch::default);
                    if let Some(offset) = first {
                        if value > current.body_value {
                            current.body_value = value;
                            current.offset = Some(offset);
                            current.form = form;
                        }
                    } else if current.offset.is_none() && value > current.value {
                        current.form = form;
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
                self.boost_passage(file, score, filters.source);
                score.value *= score.matched.len() as f64 / terms.len() as f64;
            }
            if let Some(offset) = scope.as_ref().and_then(|s| s[*file]) {
                score.offset = Some(offset);
            }
        }
        Ok(ranked)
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
        filters: Filters,
    ) -> Result<Vec<Hit>, &'static str> {
        self.search_with_excerpt(query, vault, limit, filters, None)
    }

    pub fn search_with_excerpt(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        limit: usize,
        filters: Filters,
        excerpt_length: Option<usize>,
    ) -> Result<Vec<Hit>, &'static str> {
        self.search_page(
            query,
            vault,
            filters,
            SearchWindow {
                offset: 0,
                limit,
                excerpt_length,
                order: SearchOrder::Relevance,
            },
        )
        .map(|(hits, _)| hits)
    }

    pub(crate) fn search_page(
        &self,
        query: Option<&str>,
        vault: Option<&str>,
        mut filters: Filters,
        window: SearchWindow<'_>,
    ) -> Result<(Vec<Hit>, usize), &'static str> {
        let SearchWindow {
            offset,
            limit,
            excerpt_length,
            order: sort,
        } = window;
        if !(1..=50).contains(&limit) {
            return Err("Use a result limit between 1 and 50");
        }
        let excerpt_length = excerpt_length.unwrap_or(snippet::DEFAULT_LENGTH);
        if !(1..=2048).contains(&excerpt_length) {
            return Err("Use an excerpt_length between 1 and 2048 characters");
        }
        let mut highlights = Highlights::default();
        let mut ranked = self.candidates(query, vault, &mut filters, &mut highlights)?;
        let total = ranked.len();
        if offset >= total {
            return Ok((Vec::new(), total));
        }
        // Resolve each date once, before partitioning, so the newest hit
        // can come from anywhere in the complete filtered set.
        match sort {
            SearchOrder::Relevance => {}
            SearchOrder::ModifiedDesc => {
                for (file, score) in &mut ranked {
                    score.modified = self.docs[*file].metadata.modified;
                }
            }
            SearchOrder::DailyDateDesc(layouts) => {
                for (file, score) in &mut ranked {
                    score.daily_date = layouts
                        .get(file.vault.as_str())
                        .and_then(|layout| layout.date_for_path(&file.path));
                }
            }
        }
        // Partition first: only the returned page needs a complete sort.
        let order = |(a, x): &(&FileId, Score), (b, y): &(&FileId, Score)| {
            y.daily_date
                .cmp(&x.daily_date)
                .then_with(|| y.modified.cmp(&x.modified))
                .then_with(|| y.value.total_cmp(&x.value))
                .then_with(|| a.cmp(b))
        };
        if offset > 0 {
            ranked.select_nth_unstable_by(offset, order);
        }
        let tail = &mut ranked[offset..];
        if tail.len() > limit {
            tail.select_nth_unstable_by(limit, order);
        }
        let count = limit.min(tail.len());
        tail[..count].sort_unstable_by(order);
        let hits = ranked
            .into_iter()
            .skip(offset)
            .take(count)
            .map(|(file, score)| {
                let document = &self.docs[file];
                let matched = score.offset.unwrap_or(0);
                let passage = document.metadata.passage_at(document.text.len(), matched);
                let provenance = document.provenance(matched);
                let comment = provenance.comment_id.clone();
                let (text, offset, image_index, video_index) = match passage {
                    Some((base, _, text)) if comment.is_some() => {
                        (text, matched - base, None, None)
                    }
                    Some((_, Passage::Comment(_), _)) => unreachable!(),
                    Some((base, Passage::Image(i), text)) => (text, matched - base, Some(i), None),
                    Some((base, Passage::Video(i), text)) => (text, matched - base, None, Some(i)),
                    None => {
                        let (base, part) = document
                            .metadata
                            .body_parts(&document.text)
                            .find(|(base, part)| (*base..=*base + part.len()).contains(&matched))
                            .unwrap_or((matched, ""));
                        (part, matched - base, None, None)
                    }
                };
                let phrase = filters.phrase.as_deref();
                let excerpt = snippet(text, offset, phrase, excerpt_length);
                Hit {
                    daily_date: score.daily_date,
                    modified: score.modified,
                    file: file.clone(),
                    revision: document.metadata.revision.clone(),
                    score: score.value,
                    matched_terms: score.matched.into_iter().map(str::to_owned).collect(),
                    comment_id: comment.clone(),
                    provenance,
                    comment_count: document.metadata.comments.len(),
                    image_index,
                    video_index,
                    snippet: excerpt.to_owned(),
                    snippet_ranges: highlights.snippet(text, excerpt, phrase),
                    path_ranges: if filters.source.is_none_or(|s| s == Origin::NoteText) {
                        highlights.path(&file.path)
                    } else {
                        vec![]
                    },
                    line: score.offset.filter(|_| comment.is_none()).map(|i| {
                        match &document.metadata.structure {
                            Some(note) => match passage {
                                Some((_, Passage::Image(idx), _)) => note.images[idx].lines.start,
                                Some((_, Passage::Video(idx), _)) => note.videos[idx].lines.start,
                                Some((_, Passage::Comment(_), _)) => unreachable!(),
                                None => note.line_at(i),
                            },
                            None => obsidian_markdown::line_starts(text)
                                .take_while(|&start| start <= i)
                                .count(),
                        }
                    }),
                }
            })
            .collect();
        Ok((hits, total))
    }
}
