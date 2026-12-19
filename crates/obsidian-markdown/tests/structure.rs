use obsidian_markdown::{Lines, Structure};

#[test]
fn repeated_image_references_share_their_payload() {
    let text = format!(
        "{}\n\n[id]: data:image/png;base64,{}",
        "![photo][id]\n".repeat(50),
        "A".repeat(1024)
    );
    let note = Structure::parse(&text);
    assert_eq!(note.images.len(), 50);
    assert!(
        note.images
            .iter()
            .all(|image| image.target.as_ptr() == note.images[0].target.as_ptr())
    );
}

#[test]
fn wiki_data_payloads_never_become_heading_titles() {
    let note = Structure::parse("# Test ![[data:image/png;base64,QUJDREVG]]\n");
    assert_eq!(note.headings[0].title, "Test");
}

#[test]
fn special_fields_do_not_discard_unrelated_properties() {
    for bad in ["aliases: [42, Desk]", "aliases: ~\ntitle: [invalid]"] {
        let note = Structure::parse(&format!(
            "---\n{bad}\npriority: 3\ntags: [a, 123, b]\n---\n#body"
        ));
        assert_eq!(note.frontmatter.properties.get("priority"), Some(&3.into()));
        assert!(note.frontmatter.warning.is_some());
        assert_eq!(
            note.tags.into_iter().collect::<Vec<_>>(),
            ["a", "b", "body"]
        );
    }
}

#[test]
fn metadata_handles_legacy_and_mixed_newlines() {
    let note = Structure::parse("---\rtags: [first]\r\npriority: 7\r---\r# Body #second");
    assert_eq!(note.frontmatter.properties.get("priority"), Some(&7.into()));
    assert!(note.tags.contains("first"));
    assert!(note.tags.contains("second"));
    assert_eq!(note.headings[0].lines.start, 5);
}

#[test]
fn inline_html_comments_and_escaped_percent_signs_do_not_hide_following_tags() {
    let note = Structure::parse("start <!-- #hidden --> #here\n\\%% #visible\n# End");
    assert_eq!(
        note.tags.into_iter().collect::<Vec<_>>(),
        ["here", "visible"]
    );
    assert_eq!(note.headings.len(), 1);
}

#[test]
fn mixed_line_endings_do_not_merge_headings_or_shift_source_ranges() {
    let text = "# First\rbody ^id\r# Next\r\n![[map.png]]\nlast\r";
    let note = Structure::parse(text);
    assert_eq!(note.line_count(), 5);
    assert_eq!(note.headings[0].lines, Lines { start: 1, end: 2 });
    assert_eq!(note.headings[1].lines, Lines { start: 3, end: 5 });
    assert_eq!(note.images[0].lines.start, 4);
    assert_eq!(note.blocks[0].lines.start, 2);
    let range = note.bytes(note.headings[1].lines, text.len()).unwrap();
    assert_eq!(&text[range], "# Next\r\n![[map.png]]\nlast\r");
}

#[test]
fn comment_only_paragraph_does_not_steal_a_standalone_block_id() {
    let text = "> decision\n\n%% editorial note %%\n\n^result";
    let note = Structure::parse(text);
    assert_eq!(note.blocks[0].lines, Lines { start: 1, end: 5 });
}

#[test]
fn a_bom_before_frontmatter_must_not_create_an_extra_heading() {
    let note = Structure::parse("\u{feff}---\n# metadata\ncover: ![[hidden.png]]\n---\n# Real\n");
    assert_eq!(note.headings.len(), 1);
    assert_eq!(note.headings[0].lines.start, 5);
    assert!(note.images.is_empty());
}

#[test]
fn source_spans_keep_unicode_crlf_ancestry_and_sibling_boundaries() {
    let text = "Title\r\n=====\r\n### **Café** `α`\r\nbody\r\n### Next\r\n# Last";
    let note = Structure::parse(text);
    assert_eq!(note.line_count(), 6);
    assert_eq!(note.heading_path(4), ["Title", "Café α"]);
    assert_eq!(note.heading_path(5), ["Title", "Next"]);
    assert_eq!(note.heading_path(6), ["Last"]);
    assert_eq!(note.headings[0].lines, Lines { start: 1, end: 5 });
    let bytes = note.bytes(note.headings[1].lines, text.len()).unwrap();
    assert_eq!(&text[bytes], "### **Café** `α`\r\nbody\r\n");
    assert_eq!(Structure::parse("").line_count(), 0);
    assert_eq!(Structure::parse("a\n\n").line_count(), 2);
}

#[test]
fn retains_each_image_location_including_wiki_sizes_and_reference_destinations() {
    let text = "# Notes\n![[Art/猫.PNG|320x120]] ![alt](<a b.jpg> \"caption\")\n\
                ![ref][map]\n\n[map]: https://example.org/map?q=1\n\n\
                ![[Other Note]] ![[report.pdf]] [[link.png]]";
    let note = Structure::parse(text);
    let found: Vec<_> = note
        .images
        .iter()
        .map(|image| {
            (
                image.lines.start,
                image.wiki,
                image.target.as_ref(),
                &text[image.source.clone()],
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (2, true, "Art/猫.PNG", "![[Art/猫.PNG|320x120]]"),
            (2, false, "a b.jpg", "![alt](<a b.jpg> \"caption\")"),
            (3, false, "https://example.org/map?q=1", "![ref][map]"),
        ]
    );
}

#[test]
fn examples_and_private_metadata_are_inert() {
    let text = r#"---
# Metadata
cover: ![[private.png]]
---
%% comment
# Ignore
![[hidden.png]]
%%
<!--
# Secret
![bad](bad.png)
-->
~~~md
# Fake
![[code.png]] ^code
~~~
`![[inline.png]]` `^inline`
%% ![comment](comment.png) %% ![[ok.webp]]
# Real
\![[escaped.png]] \^escaped
"#;
    let note = Structure::parse(text);
    assert_eq!(note.headings.len(), 1);
    assert_eq!(note.headings[0].title, "Real");
    assert_eq!(note.images.len(), 1, "{:?}", note.images);
    assert_eq!(note.images[0].target.as_ref(), "ok.webp");
    assert!(note.blocks.is_empty());
}

#[test]
fn only_the_final_plain_text_marker_labels_a_block() {
    let note = Structure::parse("a ^id**bold** ^id  \n\n**^fake**\n\nnot^valid");
    assert_eq!(note.blocks.len(), 1);
    assert_eq!(note.blocks[0].id, "id");
}

#[test]
fn image_embeds_in_table_cells_retain_the_target_without_display_size() {
    let note = Structure::parse("| Map |\n| --- |\n| ![[map.png\\|200]] |\n");
    assert_eq!(note.images.len(), 1);
    assert_eq!(note.images[0].target.as_ref(), "map.png");
    assert_eq!(note.images[0].lines.start, 3);
}

#[test]
fn adjacent_labels_do_not_absorb_a_previously_labeled_block() {
    let note = Structure::parse("first ^a\nsecond ^b\n");
    assert_eq!(note.blocks.len(), 2);
    assert_eq!(note.blocks[1].lines, Lines { start: 2, end: 2 });
}

#[test]
fn block_ids_cover_paragraphs_list_items_and_separately_labeled_blocks() {
    let text = "two\nlines ^para-2\n\n- one ^a\n- two ^b\n\n> quoted\n> block\n\n^quote\n";
    let note = Structure::parse(text);
    let found: Vec<_> = note
        .blocks
        .iter()
        .map(|b| (b.id.as_str(), b.lines.start, b.lines.end))
        .collect();
    assert_eq!(
        found,
        [("para-2", 1, 2), ("a", 4, 4), ("b", 5, 5), ("quote", 7, 10)]
    );
}
