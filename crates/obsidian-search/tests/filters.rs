use obsidian_search::{FileId, Filters, Index};
use serde_json::json;

fn put(index: &mut Index, vault: &str, path: &str, content: &str) {
    index.insert(
        FileId {
            vault: vault.into(),
            path: path.into(),
        },
        content.into(),
    );
}

#[test]
fn excluded_documents_cannot_affect_spelling_ranking_or_limit() {
    let mut index = Index::default();
    let body = "---\ntags: [work/art]\nopen: true\nversion: 2\nowner:\n---\n#Draft\nDesign: α + β";
    put(
        &mut index,
        "One",
        "Work/Board.md",
        &body.replace("#Draft", "#Draft bicycle"),
    );
    let original = index.search("bicycel", None, 1).unwrap();
    for (vault, path, text) in [
        ("One", "Workshop/A.md", body.into()),
        ("Two", "Work/B.md", body.into()),
        ("One", "Work/C.md", body.replace("work/art", "workshop/art")),
        ("One", "Work/D.md", body.replace("true", "'true'")),
        ("One", "Work/E.md", body.replace("owner:", "other:")),
        ("One", "Work/F.md", body.replace("α + β", "α and β")),
        ("One", "Work/G.md", format!("{body} obsolete")),
        ("One", "Work/H.md", format!("{body} #Archive/Old")),
        ("One", "Work/Old/I.md", body.into()),
        ("One", "Work/J.md", body.replace("#Draft", "text")),
        (
            "One",
            "Work/K.md",
            body.replace("version: 2", "version: '2'"),
        ),
    ] {
        put(&mut index, vault, path, &format!("{text}\nbicycel bicycel"));
    }
    let filters = Filters {
        folder: Some("Work/".into()),
        tags: vec!["#WORK".into(), "draft".into()],
        properties: [("open".into(), json!(true)), ("version".into(), json!(2))].into(),
        has_properties: vec!["owner".into()],
        phrase: Some("α + β".into()),
        exclude: vec!["obsolete".into()],
        exclude_tags: vec!["archive".into()],
        exclude_folders: vec!["Work/Old".into()],
        ..Default::default()
    };
    let hits = index
        .search_filtered(Some("bicycel"), Some("One"), 1, filters)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].file, original[0].file);
    assert_eq!(hits[0].score, original[0].score);
    assert_eq!(hits[0].matched_terms, ["bicycle"]);
    assert_eq!(hits[0].line, Some(8));
}

#[test]
fn filters_alone_support_exact_tags_and_typed_structures() {
    let mut index = Index::default();
    put(
        &mut index,
        "One",
        "A.md",
        "---\nmeta: {plan: [true, 2]}\nblank:\n---\n#work",
    );
    put(&mut index, "One", "B.md", "#work/design");
    put(&mut index, "One", "C.md", "#workshop");
    let tag = |sub| {
        index
            .search_filtered(
                None,
                None,
                10,
                Filters {
                    tags: vec!["work".into()],
                    include_subtags: sub,
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let hits = tag(None);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].file.path, "A.md");
    assert_eq!(hits[0].line, None);
    assert_eq!(tag(Some(false)).len(), 1);
    let props = Filters {
        properties: [
            ("blank".into(), json!(null)),
            ("meta".into(), json!({"plan": [true, 2]})),
        ]
        .into(),
        ..Default::default()
    };
    assert_eq!(
        index.search_filtered(None, None, 10, props).unwrap().len(),
        1
    );
}

#[test]
fn phrases_are_literal_and_never_include_skipped_data() {
    let mut index = Index::default();
    put(
        &mut index,
        "A",
        "A.md",
        "![alt](data:image/png;base64,QUJDREVG)\nα.X\n\
         %% ![hidden](data:image/png;base64,QkJCQkJC) %%\n\
         ![[data:image/png;base64,Q0NDQ0ND|caption]]",
    );
    let count = |s: &str| {
        index
            .search_filtered(
                None,
                None,
                10,
                Filters {
                    phrase: Some(s.into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .len()
    };
    assert_eq!(count("QUJDREVG"), 0);
    assert_eq!(count("QkJCQkJC"), 0);
    assert_eq!(count("Q0NDQ0ND"), 0);
    assert_eq!(count("caption"), 1);
    assert_eq!(count("α.X"), 1);
    assert_eq!(count("α.*"), 0);
    assert_eq!(count("α.x"), 0);
}

#[test]
fn json_number_filters_survive_client_round_trips_without_rounding_integers() {
    let mut index = Index::default();
    put(
        &mut index,
        "One",
        "A.md",
        "---\nplan: [2.0, {cost: -3}]\nid: 9007199254740993\n---",
    );
    let matches = |name: &str, value| {
        let filter = Filters {
            properties: [(name.into(), value)].into(),
            ..Default::default()
        };
        index.search_filtered(None, None, 1, filter).unwrap().len()
    };
    assert_eq!(matches("plan", json!([2, {"cost": -3.0}])), 1);
    assert_eq!(matches("plan", json!([2, {"cost": -3.2}])), 0);
    assert_eq!(matches("plan", json!([2, {"cost": "-3"}])), 0);
    assert_eq!(matches("id", json!(9007199254740992.0)), 0);
    assert_eq!(matches("id", json!(9007199254740993_u64)), 1);
}

#[test]
fn rejects_unsafe_or_empty_filters() {
    let index = Index::default();
    assert!(
        index
            .search_filtered(None, None, 1, Filters::default())
            .is_err()
    );
    for folder in [
        "/",
        "A/../B",
        "A/.hidden",
        "A//B",
        "A\\B",
        "C:/test",
        "Folder\t1",
    ] {
        assert!(
            index
                .search_filtered(
                    Some("test"),
                    None,
                    10,
                    Filters {
                        folder: Some(folder.into()),
                        ..Default::default()
                    }
                )
                .is_err()
        );
    }
    for tags in [
        vec!["#123".into()],
        vec!["work/".into()],
        vec!["a".into(); 17],
    ] {
        assert!(
            index
                .search_filtered(
                    None,
                    None,
                    10,
                    Filters {
                        tags,
                        ..Default::default()
                    }
                )
                .is_err()
        );
    }
}

#[test]
fn long_literal_matches_get_priority_over_leading_context() {
    let mut index = Index::default();
    let phrase = format!("dle {}post", "middle ".repeat(30));
    let text = format!(
        "{}\nnee{phrase}script {}",
        "earlier ".repeat(20),
        "later ".repeat(30)
    );
    put(&mut index, "One", "Report.md", &text);
    let filters = Filters {
        phrase: Some(phrase.clone()),
        ..Default::default()
    };
    let hits = index.search_filtered(None, None, 1, filters).unwrap();
    assert!(hits[0].snippet.contains(&format!("nee{phrase}script")));
    assert_eq!(hits[0].line, Some(2));
    assert!(hits[0].snippet.chars().count() <= 240);
}
