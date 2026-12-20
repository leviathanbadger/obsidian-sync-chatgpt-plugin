use std::collections::BTreeSet;

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(crate) fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfkd()
        .filter(|&c| !is_combining_mark(c))
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) const MAX_WORD_BYTES: usize = 256;

pub(crate) fn title_stem(path: &str) -> &str {
    let title = path.rsplit('/').next().unwrap_or_default();
    title.rsplit_once('.').map_or(title, |(stem, _)| stem)
}

/// Preserve the original spelling and byte offsets even when folding changes length.
pub(crate) fn tokens(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c))
        .filter(|word| !word.is_empty() && word.len() <= MAX_WORD_BYTES)
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

pub(crate) fn words(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    tokens(text).filter_map(|(start, word)| {
        let folded = fold(word);
        (!folded.is_empty()).then_some((start, folded))
    })
}

const FILLER: &str = "a an the and or of for to from in on at by with about into that this \
    these those is are was were be been being have has had do does did will would should can \
    could i me my we our you your it its they their he she where when how why what which who \
    please show find search tell give there any";

pub(crate) fn query_words(text: &str) -> Result<Vec<String>, &'static str> {
    if text.chars().count() > 512 {
        return Err("Use at most 512 characters");
    }
    let mut terms = Vec::new();
    for (_, word) in words(text) {
        if !terms.contains(&word) {
            terms.push(word);
        }
    }
    let filler = |word: &String| FILLER.split_whitespace().any(|w| w == word);
    if !terms.iter().all(filler) {
        terms.retain(|word| !filler(word));
    }
    if terms.is_empty() || terms.len() > 24 {
        return Err("Use 1 to 24 distinct search terms");
    }
    Ok(terms)
}

/// Keep ambiguous readings (e.g. "saw" can be a noun or a form of "see").
pub(crate) fn roots(word: &str) -> BTreeSet<&str> {
    let mut roots = BTreeSet::from([word]);
    if word.is_ascii() && word.len() <= 64 {
        roots.extend(moult::lemmas(word).map(|lemma| lemma.text));
    }
    roots
}

pub(crate) fn synonyms(root: &str) -> BTreeSet<&'static str> {
    let mut terms = BTreeSet::new();
    if !root.is_ascii() || root.len() < 3 || root.len() > 64 {
        return terms;
    }
    for sense in moult::senses(root) {
        for member in sense.members() {
            if member != root && member.bytes().all(|b| b.is_ascii_lowercase()) {
                terms.insert(member);
            }
        }
    }
    // Common shorthand and project vocabulary beyond literal dictionary senses.
    for group in [
        "todo task action",
        "bug defect glitch",
        "error failure fault",
        "deadline due",
        "meeting sync",
        "purchase buy",
        "fix repair resolve",
        "deploy release ship",
        "plan roadmap",
        "email mail",
        "doc document documentation",
    ] {
        if group.split_whitespace().any(|term| term == root) {
            terms.extend(group.split_whitespace());
        }
    }
    terms
}
