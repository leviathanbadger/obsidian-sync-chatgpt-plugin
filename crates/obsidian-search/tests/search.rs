use obsidian_search::{FileId, Filters, Index};

fn file(vault: &str, path: &str) -> FileId {
    FileId {
        vault: vault.into(),
        path: path.into(),
    }
}

#[test]
fn image_titles_and_alt_text_are_searchable_without_analysis_or_data_payloads() {
    let mut index = Index::default();
    let note = concat!(
        "\u{feff}# Sketches\r\n",
        "![plate](art.png \"Sequoia\")\r\n",
        "![shell](https://example.org/art.png 'Nautilus')\r\n",
        "![[art.png|Chanterelle]]\r\n",
        "![Café](<data:image/png;base64,QUJDREVG> \"Telescope\")\r\n",
        "![Orchard][fruit]\r\n\r\n",
        "[fruit]: data:image/png;base64,R0hJSktM \"Pomelo\"\r\n",
    );
    index.insert(file("One", "Gallery.md"), note.into());
    for (query, line) in [
        ("Sequoia", 2),
        ("Nautilus", 3),
        ("Chanterelle", 4),
        ("Café", 5),
        ("Telescope", 5),
        ("Orchard", 6),
        ("Pomelo", 8),
    ] {
        let hits = index.search(query, None, 1).unwrap();
        assert_eq!(hits.len(), 1, "{query}");
        assert_eq!(hits[0].line, Some(line), "{query}");
        assert!(hits[0].snippet.contains(query));
        assert!(!hits[0].snippet.contains("base64"));
        let expanded = index
            .search_with_excerpt(Some(query), None, 1, Default::default(), Some(2048))
            .unwrap();
        assert!(expanded[0].snippet.contains(query));
        assert!(!expanded[0].snippet.contains("base64"));
    }
    for payload in ["QUJDREVG", "R0hJSktM"] {
        assert!(index.search(payload, None, 1).unwrap().is_empty());
    }
}

#[test]
fn match_lines_follow_the_same_breaks_as_section_reads() {
    let mut index = Index::default();
    index.insert(
        file("One", "Plan.md"),
        "# Start\rfirst\r\nsecond\nthird\rneedle".into(),
    );
    let hits = index.search("needle", None, 1).unwrap();
    assert_eq!(hits[0].line, Some(5));
}

#[test]
fn a_title_match_does_not_hide_a_body_match_on_an_inflection() {
    let mut index = Index::default();
    index.insert(
        file("One", "Child.md"),
        format!("{}\nThe children moved.", "intro ".repeat(80)),
    );
    index.insert(file("One", "Child.txt"), "Unrelated".into());
    let hits = index.search("child", Some("One"), 5).unwrap();
    let body = hits.iter().find(|hit| hit.file.path == "Child.md").unwrap();
    assert_eq!(body.line, Some(2));
    assert!(body.snippet.contains("children"));
    let title = hits
        .iter()
        .find(|hit| hit.file.path == "Child.txt")
        .unwrap();
    assert_eq!(title.line, None);
}

#[test]
fn finds_inflections_synonyms_and_typographical_errors() {
    let mut index = Index::default();
    index.insert(
        file("One", "Trip.md"),
        "The children ran to buy a bicycle. Café receipts.".into(),
    );
    for query in [
        "child", "running", "purchase", "bicycel", "cafe", "receipt", "trip",
    ] {
        let hits = index.search(query, None, 5).unwrap();
        assert_eq!(hits.len(), 1, "{query}");
    }
    let hits = index
        .search("Where did the child purchase the bicycle?", None, 10)
        .unwrap();
    assert_eq!(hits[0].matched_terms, ["children", "buy", "bicycle"]);
}

#[test]
fn highlights_all_equivalent_spellings_in_the_visible_text_and_filename_only() {
    let mut index = Index::default();
    let path = "👓 Child/Children.md";
    let text = "📝 Children ran, a child bought bicycles. Café cafe\u{301}! Childish.";
    index.insert(file("One", path), text.into());
    let hits = index
        .search("child running purchase bicycel cafe", None, 1)
        .unwrap();
    let hit = &hits[0];
    assert_eq!(hit.path_ranges, [[8, 16]]);
    let chars: Vec<_> = hit.snippet.chars().collect();
    let words: Vec<String> = hit
        .snippet_ranges
        .iter()
        .map(|&[a, b]| chars[a..b].iter().collect())
        .collect();
    assert_eq!(
        words,
        [
            "Children",
            "ran",
            "child",
            "bought",
            "bicycles",
            "Café",
            "cafe\u{301}"
        ]
    );
}

#[test]
fn highlights_clipped_words_and_merges_overlapping_phrases() {
    let mut index = Index::default();
    index.insert(file("One", "Cat.md"), "catalog children ran.".into());
    let hits = index
        .search_with_excerpt(Some("cat"), None, 1, Filters::default(), Some(3))
        .unwrap();
    assert_eq!(hits[0].snippet, "cat");
    assert!(hits[0].snippet_ranges.is_empty());
    assert_eq!(hits[0].path_ranges, [[0, 3]]);
    let hits = index
        .search_with_excerpt(Some("child"), None, 1, Filters::default(), Some(3))
        .unwrap();
    assert_eq!(hits[0].snippet, "chi");
    assert_eq!(hits[0].snippet_ranges, [[0, 3]]);
    let filters = Filters {
        phrase: Some("dren ra".into()),
        ..Default::default()
    };
    let hits = index
        .search_filtered(Some("child run"), None, 1, filters)
        .unwrap();
    assert_eq!(hits[0].snippet_ranges, [[8, 20]]);
    let filters = Filters {
        phrase: Some("children".into()),
        ..Default::default()
    };
    let hits = index
        .search_with_excerpt(None, None, 1, filters, Some(2))
        .unwrap();
    assert_eq!(hits[0].snippet_ranges, [[0, 2]]);
}

#[test]
fn ranks_matches_and_scopes_excerpts_to_the_requested_vault() {
    let mut index = Index::default();
    index.insert(file("One", "partial.md"), "car".into());
    index.insert(
        file("One", "complete.md"),
        format!("{}\nAutomobile insurance", "☀".repeat(300)),
    );
    index.insert(file("Two", "private.md"), "car insurance".into());
    let hits = index.search("car insurance", Some("One"), 1).unwrap();
    assert_eq!(hits[0].file, file("One", "complete.md"));
    assert!(hits[0].snippet.contains("Automobile insurance"));
    assert_eq!(hits[0].line, Some(2));
    assert!(hits[0].snippet.chars().count() <= 240);
    assert_eq!(index.search("insurance", None, 10).unwrap().len(), 2);
}

#[test]
fn replacement_and_deletion_remove_old_postings() {
    let mut index = Index::default();
    let a = file("One", "A.md");
    let b = file("Two", "A.md");
    index.insert(a.clone(), "geese".into());
    index.insert(b.clone(), "geese".into());
    index.insert(a, "mice".into());
    assert_eq!(index.search("mouse", None, 5).unwrap().len(), 1);
    assert_eq!(index.search("goose", None, 5).unwrap().len(), 1);
    index.remove(&b);
    assert!(index.search("goose", None, 5).unwrap().is_empty());
    assert!(index.search("   ", None, 5).is_err());
    assert!(index.search("query", None, 0).is_err());
}

#[test]
fn a_different_vault_cannot_suppress_typo_correction_or_change_scores() {
    let mut index = Index::default();
    index.insert(file("One", "A.md"), "bicycle".into());
    let before = index.search("bicycel", Some("One"), 5).unwrap();
    assert_eq!(before.len(), 1);
    index.insert(file("Two", "B.md"), "bicycel was misspelled".into());
    let after = index.search("bicycel", Some("One"), 5).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(before[0].score, after[0].score);
}

#[test]
fn prefers_nearby_terms_and_shows_the_relevant_passage() {
    let mut index = Index::default();
    let intro = "flowers ".repeat(80);
    index.insert(
        file("One", "A.md"),
        format!("garden lights garden\n{intro}party"),
    );
    index.insert(
        file("One", "B.md"),
        format!("garden {intro}lights\ngarden party"),
    );
    let hits = index.search("garden party", None, 2).unwrap();
    assert_eq!(hits[0].file.path, "B.md");
    assert_eq!(hits[0].line, Some(2));
    assert!(hits[0].snippet.contains("garden party"));
    assert!(hits[0].score > hits[1].score);
}

#[test]
fn limiting_ties_preserves_full_ranking_and_vault_totals_after_removal() {
    let mut index = Index::default();
    for i in (0..100).rev() {
        index.insert(file("A", &format!("{i:03}.md")), "boats".to_owned());
    }
    index.insert(file("B", "other.md"), "boat ".repeat(300));
    for i in 0..25 {
        index.remove(&file("A", &format!("{i:03}.md")));
    }
    let first = index.search("boat", Some("A"), 5).unwrap();
    assert_eq!(
        first
            .iter()
            .map(|hit| hit.file.path.as_str())
            .collect::<Vec<_>>(),
        ["025.md", "026.md", "027.md", "028.md", "029.md"]
    );
    assert!(first.iter().all(|hit| hit.matched_terms == ["boats"]));
}
