pub(super) const DEFAULT_LENGTH: usize = 240;

/// Offsets are bytes in one passage. Count characters only in the bounded
/// window, and keep punctuation, contractions and hyphenated words together.
pub(super) fn snippet<'a>(
    text: &'a str,
    offset: usize,
    phrase: Option<&str>,
    limit: usize,
) -> &'a str {
    if text.len() <= limit || (text.len() <= limit * 4 && text.chars().count() <= limit) {
        return text;
    }
    let (before, after) = text.split_at(offset);
    // Reserve the match through the end of its last word. A literal phrase
    // can start or end inside a word and can itself contain whitespace.
    let phrase_bytes = phrase.map_or(0, str::len);
    let required = after
        .char_indices()
        .take(limit)
        .take_while(|&(i, ch)| i < phrase_bytes || !ch.is_whitespace())
        .count();

    // Each whitespace offers a start immediately after it. Include the
    // beginning of the passage if it fits in the remaining budget.
    let start = before
        .char_indices()
        .rev()
        .map(|(i, ch)| ch.is_whitespace().then_some(i + ch.len_utf8()))
        .chain([Some(0)])
        .take(limit - required + 1)
        .enumerate()
        .filter_map(|(distance, start)| Some((distance, start?)))
        .min_by_key(|(distance, _)| distance.abs_diff(limit * 3 / 10))
        .map_or(offset, |(_, start)| start);

    let passage = &text[start..];
    let Some((end, next)) = passage.char_indices().nth(limit) else {
        return passage;
    };
    let window = &passage[..end];
    let whole = if next.is_whitespace() {
        window
    } else {
        window
            .rsplit_once(char::is_whitespace)
            .map_or(window, |(whole, _)| whole)
    }
    .trim_end();
    // Fall back to a hard cut only for unbroken runs or an oversized match.
    let match_end = offset - start + phrase_bytes;
    if whole.is_empty() || (match_end <= window.len() && whole.len() < match_end) {
        window
    } else {
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_windows_preserve_the_match_when_it_fits() {
        let text = "before café terrace after";
        let start = text.find("café").unwrap();
        for limit in 1..=text.chars().count() {
            let part = snippet(text, start, Some("café terrace"), limit);
            assert!(part.chars().count() <= limit);
            assert!(part.contains('c'));
            if limit >= 12 {
                assert!(part.contains("café terrace"));
            }
        }
        assert_eq!(snippet(text, start, None, 1), "c");
        assert_eq!(snippet(text, start, None, 4), "café");
    }

    #[test]
    fn both_edges_keep_whole_words_and_punctuation() {
        let text = format!(
            "{}needle {}",
            "résumé’s,\t".repeat(30),
            "well-known,\u{2003}".repeat(40)
        );
        let result = snippet(&text, text.find("needle").unwrap(), None, DEFAULT_LENGTH);
        assert!(result.starts_with("résumé’s,"));
        assert!(result.ends_with("well-known,"));
        assert!(result.contains("needle"));
        assert!(result.chars().count() <= DEFAULT_LENGTH);
    }

    #[test]
    fn exact_boundaries_and_short_passages_are_preserved() {
        let short = format!("{}needle", "é ".repeat(117));
        assert_eq!(
            snippet(&short, short.find("needle").unwrap(), None, DEFAULT_LENGTH),
            short
        );
        let text = format!("{short} more");
        assert_eq!(snippet(&text, 0, None, DEFAULT_LENGTH), short);
        assert_eq!(
            snippet("first\r\nsecond", 7, None, DEFAULT_LENGTH),
            "first\r\nsecond"
        );
    }

    #[test]
    fn an_unbroken_run_cannot_drop_the_match_or_exceed_the_cap() {
        let long = "é".repeat(400);
        let text = format!("{long} needle {long}");
        assert_eq!(
            snippet(&text, text.find("needle").unwrap(), None, DEFAULT_LENGTH),
            "needle"
        );
        let part = snippet(&long, 200, None, DEFAULT_LENGTH);
        assert_eq!(part.chars().count(), DEFAULT_LENGTH);
        let word = "a".repeat(220);
        let text = format!("{}{word} ending", "intro ".repeat(30));
        assert!(snippet(&text, text.find(&word).unwrap(), None, DEFAULT_LENGTH).contains(&word));
    }
}
