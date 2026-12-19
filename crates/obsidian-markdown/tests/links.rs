use obsidian_markdown::Structure;

#[test]
fn preserves_destinations_labels_lines_and_independent_image_indices() {
    let source = concat!(
        "\u{feff}---\r\ntitle: '[[Ignored]]'\r\n---\r\n",
        "[[Place#Arrival|The station]] ![[Plan#^abc]] [[#Next]]\r\n",
        "[A **map**](../Town%20Map.md#Square) ![[Art.PNG|200]]\n",
        "[Details][ref] ![Photo](photo.jpg)\n\n[ref]: Notes.md\n",
    );
    let doc = Structure::parse(source);
    let found: Vec<_> = doc
        .links
        .iter()
        .map(|l| {
            (
                l.target.as_ref(),
                l.label.as_deref(),
                l.embed,
                l.lines.start,
                l.image_index,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("Place#Arrival", Some("The station"), false, 4, None),
            ("Plan#^abc", None, true, 4, None),
            ("#Next", None, false, 4, None),
            ("../Town%20Map.md#Square", Some("A map"), false, 5, None),
            ("Art.PNG", Some("200"), true, 5, Some(0)),
            ("Notes.md", Some("Details"), false, 6, None),
            ("photo.jpg", Some("Photo"), true, 6, Some(1)),
        ]
    );
    assert_eq!(
        &source[doc.links[0].source.clone()],
        "[[Place#Arrival|The station]]"
    );
    assert!(doc.links[0].wiki);
    assert!(!doc.links[3].wiki);
}

#[test]
fn ignores_examples_and_tracks_nested_image_separately() {
    let doc = Structure::parse(concat!(
        "\x60[[Code]]\x60 %% [[Comment]] %% <!-- [Skip](link.md) -->\n",
        "~~~\n[[Fenced]]\n~~~\n",
        "[![map](a.png)](Plan.md)\n\n",
        "| Here |\n| --- |\n| [[Café\\|Home]] |\n",
    ));
    let names: Vec<_> = doc.links.iter().map(|l| l.target.as_ref()).collect();
    assert_eq!(names, ["Plan.md", "a.png", "Café"]);
    assert_eq!(doc.links[2].label.as_deref(), Some("Home"));
}
