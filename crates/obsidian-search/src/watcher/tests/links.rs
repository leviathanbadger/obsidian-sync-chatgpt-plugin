use super::*;

#[test]
fn root_collisions_and_explicit_relative_links_agree_across_syntaxes() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    for path in ["Assets", "Folder/Assets"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    for path in [
        "Map.md",
        "Folder/Map.md",
        "Assets/map.png",
        "Folder/Assets/map.png",
    ] {
        fs::write(root.join(path), "fixture").unwrap();
    }
    let source = "Folder/Home.md";
    let cases = [
        ("[[Map]]", "Map.md"),
        ("[map](Map.md)", "Map.md"),
        ("[[./Map]]", "Folder/Map.md"),
        ("[map](./Map.md)", "Folder/Map.md"),
        ("[[/Map]]", "Map.md"),
        ("[map](../Map.md)", "Map.md"),
        ("![[Assets/map.png]]", "Assets/map.png"),
        ("![map](Assets/map.png)", "Assets/map.png"),
        ("![[./Assets/map.png]]", "Folder/Assets/map.png"),
    ];
    fs::write(root.join(source), cases.map(|(link, _)| link).join("\n")).unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |view| {
            let rows = view.links(source, None, false, 0, 20)?.links;
            assert_eq!(rows.len(), cases.len());
            for (row, (link, expected)) in rows.iter().zip(cases) {
                assert_eq!(row.resolution.path.as_deref(), Some(expected), "{link}");
                assert_eq!(
                    view.resolve(Some(source), link, None)?.path.as_deref(),
                    Some(expected)
                );
            }
            assert_eq!(view.links("Map.md", None, true, 0, 10)?.links.len(), 4);
            assert_eq!(
                view.links("Folder/Map.md", None, true, 0, 10)?.links.len(),
                2
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn links_follow_files_fragments_and_aliases_in_one_vault() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    fs::create_dir_all(root.join("Folder")).unwrap();
    let path = "Folder/Start.md";
    fs::write(
        root.join(path),
        concat!(
            "# Home\n[[Place#Main#Next|Station]]\n![[Place#^key]]\n",
            "[Plan](../The%20Plan.md#Next)\n[[#Home]]\n![[Sheet.pdf#page=2]]\n",
            "[[Unknown]] [[OtherVaultOnly]] ![icon](icon.png)\n",
            "[[.obsidian/config]] [hidden](%2Ehidden.md)\n",
            "[Site](https://example.org/test?x=1) ![image](data:image/png;base64,AAAA)\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("The Plan.md"),
        "---\naliases: [Place]\n---\n# Main\n## Next\nwords ^key\n# Another\n## Next\n[[End]]",
    )
    .unwrap();
    fs::write(root.join("Sheet.pdf"), [0; 1024]).unwrap();
    fs::write(root.join("icon.png"), [0; 16]).unwrap();
    fs::write(root.join("End.md"), "beyond one hop").unwrap();
    fs::write(
        root.join("Incoming.md"),
        "Intro\n[[Folder/Start]] line\n[[Folder/Start]]",
    )
    .unwrap();
    fs::write(tmp.path().join("B/OtherVaultOnly.md"), "[[Folder/Start]]").unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |view| {
            let links = view.links(path, None, false, 0, 50)?.links;
            assert_eq!(links.len(), 10);
            let first = &links[0];
            assert_eq!(first.resolution.path.as_deref(), Some("The Plan.md"));
            assert_eq!(first.line, 2);
            assert_eq!(first.resolution.range.as_ref().unwrap().start_line, 5);
            assert!(links[1].embed);
            assert_eq!(links[1].resolution.range.as_ref().unwrap().end_line, 6);
            assert_eq!(links[2].resolution.status, "ambiguous_fragment");
            assert_eq!(links[2].resolution.candidate_ranges.len(), 2);
            assert_eq!(links[3].resolution.path.as_deref(), Some(path));
            assert_eq!(links[4].resolution.kind, Some("attachment"));
            assert_eq!(links[5].resolution.status, "unresolved");
            assert_eq!(links[6].resolution.status, "unresolved");
            assert_eq!(links[7].image_index, Some(0));
            assert_eq!(links[8].resolution.target, "https://example.org/test");
            assert_eq!(links[9].resolution.target, "data:[omitted]");
            for raw in [
                "../.obsidian/config",
                "../../OtherVaultOnly",
                "%2E%2E/%2E%2E/file",
                "file:///file.md",
            ] {
                assert!(view.resolve(Some(path), raw, None).is_err());
            }
            let anchor = view.resolve(Some(path), "[[place#Missing|label]]", None)?;
            assert_eq!(anchor.status, "missing_fragment");
            assert_eq!(
                view.resolve(Some(path), "[Plan](../The%20Plan.md#%5Ekey)", None)?
                    .status,
                "resolved"
            );
            assert!(view.links(path, Some("old"), false, 0, 1).is_err());
            assert!(view.context(path, None, 21).is_err());
            let incoming = view.links(path, None, true, 0, 2)?;
            assert!(incoming.more);
            assert_eq!(incoming.links[0].source_path, path);
            assert_eq!(incoming.links[1].source_path, "Incoming.md");
            assert_eq!(view.links(path, None, true, 2, 2)?.links[0].line, 3);
            assert_eq!(view.links("The Plan.md", None, true, 0, 20)?.links.len(), 3);
            assert_eq!(view.links("Sheet.pdf", None, true, 0, 20)?.links.len(), 1);
            let context = view.context(path, None, 20)?;
            assert_eq!(context.unresolved_count, 2);
            assert_eq!(context.neighbors.len(), 4);
            assert!(!context.excerpt.contains("AAAA"));
            assert!(!context.excerpt.contains(".obsidian"));
            assert!(!context.excerpt.contains("x=1"));
            assert!(
                !context
                    .neighbors
                    .iter()
                    .any(|n| n.path == "End.md" || n.path == path)
            );
            let plan = context
                .neighbors
                .iter()
                .find(|n| n.path == "The Plan.md")
                .unwrap();
            assert_eq!(plan.line, Some(5));
            assert!(plan.excerpt.as_ref().unwrap().starts_with("## Next"));
            let incoming = &view.context(path, None, 1)?;
            assert!(incoming.more_neighbors);
            assert_eq!(incoming.neighbors.len(), 1);
            Ok(())
        })
        .unwrap();
}

#[test]
fn rename_alias_change_and_attachment_refresh_replace_both_directions() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    fs::write(
        root.join("Home.md"),
        "[[Old]] [[New]] [[Office]] [[picture.png]]",
    )
    .unwrap();
    fs::write(root.join("Old.md"), "---\naliases: [Office]\n---\n[[Home]]").unwrap();
    watcher.refresh(&vaults);
    let check = |expected: [&str; 4], target: &str, incoming: usize| {
        search
            .with_links("A", |view| {
                let rows = view.links("Home.md", None, false, 0, 10)?.links;
                let paths: Vec<_> = rows
                    .iter()
                    .map(|r| r.resolution.path.as_deref().unwrap_or("-"))
                    .collect();
                assert_eq!(paths, expected);
                assert_eq!(view.links(target, None, true, 0, 10)?.links.len(), incoming);
                Ok(())
            })
            .unwrap();
    };
    check(["Old.md", "-", "Old.md", "-"], "Old.md", 2);
    fs::rename(root.join("Old.md"), root.join("New.md")).unwrap();
    watcher.refresh(&vaults);
    check(["-", "New.md", "New.md", "-"], "New.md", 2);
    search
        .with_links("A", |view| {
            let ctx = view.context("Home.md", None, 3)?;
            assert_eq!(ctx.neighbors.len(), 1);
            assert_eq!(ctx.neighbors[0].direction, "both");
            Ok(())
        })
        .unwrap();
    fs::write(root.join("New.md"), "Updated").unwrap();
    watcher.refresh(&vaults);
    check(["-", "New.md", "-", "-"], "New.md", 1);
    let before = search.status("A").unwrap().generation;
    fs::write(root.join("picture.png"), [0, 1]).unwrap();
    watcher.refresh(&vaults);
    assert!(search.status("A").unwrap().generation > before);
    check(["-", "New.md", "-", "picture.png"], "picture.png", 1);
    fs::remove_file(root.join("picture.png")).unwrap();
    fs::remove_file(root.join("New.md")).unwrap();
    watcher.refresh(&vaults);
    check(["-", "-", "-", "-"], "Home.md", 0);
}

#[test]
fn competing_short_names_and_aliases_never_create_guessed_backlinks() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    for folder in ["First", "Second"] {
        fs::create_dir(root.join(folder)).unwrap();
        fs::write(
            root.join(folder).join("Map.md"),
            "---\nalias: Chart\n---\n[[Map]]",
        )
        .unwrap();
    }
    fs::write(root.join("Index.md"), "[[Map]] [[Chart]]").unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |v| {
            for row in v.links("Index.md", None, false, 0, 5)?.links {
                assert_eq!(row.resolution.status, "ambiguous");
                assert_eq!(
                    row.resolution.candidate_paths,
                    ["First/Map.md", "Second/Map.md"]
                );
            }
            let back = v.links("First/Map.md", None, true, 0, 5)?;
            assert_eq!(back.links.len(), 1);
            assert_eq!(back.links[0].source_path, "First/Map.md");
            Ok(())
        })
        .unwrap();
    fs::remove_file(root.join("Second/Map.md")).unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |v| {
            assert_eq!(v.links("First/Map.md", None, true, 0, 5)?.links.len(), 3);
            Ok(())
        })
        .unwrap();
}

#[test]
fn bounded_ambiguity_and_excerpts_keep_page_offsets_and_unicode_intact() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    for i in 0..18 {
        fs::write(
            root.join(format!("map-{i:02}.md")),
            "---\naliases: [Atlas]\n---\n",
        )
        .unwrap();
    }
    let label = "é".repeat(210);
    let text = format!(
        "---\ntitle: Short\n---\n{}\n{}",
        "é".repeat(350),
        format!("[[Atlas|{label}]]\n").repeat(55)
    );
    fs::write(root.join("Source.md"), text).unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |v| {
            let page = v.links("Source.md", None, false, 0, 50)?;
            assert!(page.more);
            assert_eq!(page.links.len(), 50);
            assert_eq!(page.links[0].resolution.candidate_paths.len(), 16);
            assert!(page.links[0].resolution.more_candidates);
            let last = v.links("Source.md", None, false, 50, 50)?;
            assert_eq!(last.links.len(), 5);
            assert!(!last.more);
            let context = v.context("Source.md", None, 3)?;
            assert_eq!(context.excerpt, "é".repeat(320));
            assert_eq!(context.line, 4);
            assert_eq!(context.unresolved_count, 55);
            assert!(context.neighbors.is_empty());
            Ok(())
        })
        .unwrap();
    watcher.scan(
        "A",
        &vaults["A"],
        Snapshot {
            failures: 1,
            ..Default::default()
        },
        true,
    );
    assert!(
        search
            .with_links("A", |v| v.resolve(None, "Atlas", None))
            .is_err()
    );
    watcher.refresh(&vaults);
    assert_eq!(
        search
            .with_links("A", |v| v.resolve(None, "Atlas", None))
            .unwrap()
            .status,
        "ambiguous"
    );
}

#[test]
fn context_ends_before_partial_words_and_whole_link_spans() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    let intro = "é".repeat(310);
    for (path, tail) in [
        ("Prose.md", "internationalization"),
        ("Wiki.md", "[[New York City|A long label]]"),
        ("Embed.md", "![[A big diagram.png|200]]"),
        ("Markdown.md", "[Map of the world](Atlas.md)"),
    ] {
        fs::write(root.join(path), format!("{intro} {tail}")).unwrap();
    }
    // The next character after the limit is whitespace inside the target.
    fs::write(
        root.join("Neighbor.md"),
        format!("Ignored\n{intro} [[Central Station]]"),
    )
    .unwrap();
    fs::write(root.join("Central Station.md"), "Home").unwrap();
    fs::write(
        root.join("Oversized.md"),
        format!("[[{}]]", "long name ".repeat(40)),
    )
    .unwrap();
    let exact = format!("{intro} [[Atlas]]");
    fs::write(root.join("Exact.md"), format!("{exact} more")).unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |view| {
            for path in ["Prose.md", "Wiki.md", "Embed.md", "Markdown.md"] {
                assert_eq!(view.context(path, None, 1)?.excerpt, intro, "{path}");
            }
            let context = view.context("Central Station.md", None, 1)?;
            let neighbor = &context.neighbors[0];
            assert_eq!(neighbor.line, Some(2));
            assert_eq!(neighbor.excerpt.as_deref(), Some(intro.as_str()));
            let expanded = view.context_with_excerpt("Central Station.md", None, 1, Some(4096))?;
            assert_eq!(
                expanded.neighbors[0].excerpt,
                Some(format!("{intro} [[Central Station]]"))
            );
            let small = view.context_with_excerpt("Central Station.md", None, 1, Some(1))?;
            assert_eq!(small.excerpt, "H");
            assert_eq!(small.neighbors[0].excerpt.as_deref(), Some("é"));
            assert_eq!(view.context("Exact.md", None, 1)?.excerpt, exact);
            assert_eq!(view.context("Oversized.md", None, 1)?.excerpt, "…");
            Ok(())
        })
        .unwrap();
}

#[test]
fn context_keeps_external_labels_without_exposing_destinations() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    let text = concat!(
        "---\ntitle: Example\n---\n",
        "Published [here](https://example.org/path?token=private#part \"title\").\n",
        "From [this **discussion**][ref], see [[Next]].\n\n",
        "[ref]: http://example.org/private\n"
    );
    fs::write(root.join("Example.md"), text).unwrap();
    fs::write(root.join("Next.md"), "Next").unwrap();
    fs::write(
        root.join("Labels.md"),
        "([Café](https://example.org))[東京](https://example.org)!",
    )
    .unwrap();
    fs::write(
        root.join("Hidden.md"),
        concat!(
            "Start <https://example.org/private> [https://example.org/private](https://example.org) ",
            "![alt](https://example.org/private.png) [skip](data:text/plain,private) ",
            "[`= this.private`](https://example.org) end"
        ),
    )
    .unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |view| {
            let context = view.context("Example.md", None, 1)?;
            assert_eq!(
                context.excerpt,
                "Published here.\nFrom this discussion, see [[Next]]."
            );
            assert_eq!(context.line, 4);
            assert_eq!(context.revision, content_revision(text));
            let reverse = view.context("Next.md", None, 1)?;
            assert_eq!(reverse.neighbors[0].line, Some(5));
            assert_eq!(
                reverse.neighbors[0].excerpt.as_deref(),
                Some("From this discussion, see [[Next]].")
            );
            assert_eq!(view.context("Labels.md", None, 1)?.excerpt, "(Café)東京!");
            assert_eq!(view.context("Hidden.md", None, 1)?.excerpt, "Start end");
            for (limit, expected) in [
                (13, "Published"),
                (14, "Published here"),
                (15, "Published here."),
            ] {
                let short = view.context_with_excerpt("Example.md", None, 1, Some(limit))?;
                assert_eq!(short.excerpt, expected);
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn context_skips_dataview_before_budgeting_and_preserves_source_lines() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    let text = format!(
        concat!(
            "---\r\ntitle: Example\r\n---\r\n",
            "```dataview\r\nTABLE {}\r\n```\r\n",
            "`= this.title`\r\n",
            "~~~dataviewjs\r\ndv.table([])\r\n~~~\r\n",
            "First `$= dv.current().file.name` paragraph, `=this.value` then [[Next]].\r\n",
            "Keep `x = 1` and `cost`.\r\n```rust\r\nlet code = 2;\r\n```"
        ),
        "field, ".repeat(90)
    );
    fs::write(root.join("Example.md"), &text).unwrap();
    fs::write(root.join("Next.md"), "Next").unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |view| {
            let context = view.context("Example.md", None, 1)?;
            assert_eq!(context.line, 11);
            assert_eq!(
                context.excerpt,
                concat!(
                    "First paragraph, then [[Next]].\r\n",
                    "Keep `x = 1` and `cost`.\r\n```rust\r\nlet code = 2;\r\n```"
                )
            );
            assert_eq!(context.revision, content_revision(&text));
            let reverse = view.context("Next.md", None, 1)?;
            assert_eq!(reverse.neighbors[0].line, Some(11));
            assert_eq!(
                reverse.neighbors[0].excerpt.as_ref(),
                Some(&context.excerpt)
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn attachment_stamps_refresh_even_without_a_markdown_change() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    let path = root.join("diagram.png");
    fs::write(&path, b"one").unwrap();
    fs::write(root.join("Index.md"), "![[diagram.png]]").unwrap();
    watcher.refresh(&vaults);
    let before = search.generation("A").unwrap();
    watcher.refresh(&vaults);
    assert_eq!(search.generation("A").unwrap(), before);
    fs::write(&path, b"two!").unwrap();
    watcher.refresh(&vaults);
    assert!(search.generation("A").unwrap() > before);
    search
        .with_links("A", |v| {
            let row = v.attachment("diagram.png")?;
            assert_eq!(row.stamp.size_bytes(), 4);
            assert_eq!(row.reference_count, 1);
            Ok(())
        })
        .unwrap();
    assert!(
        search
            .with_links("B", |v| v.attachment("diagram.png").map(|_| ()))
            .is_err()
    );
    fs::remove_file(path).unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |v| {
            assert_eq!(v.attachments().count(), 0);
            assert_eq!(
                v.links("Index.md", None, false, 0, 1)?.links[0]
                    .resolution
                    .status,
                "unresolved"
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn ambiguous_attachment_candidates_survive_the_link_display_limit() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let root = tmp.path().join("A");
    for n in 0..21 {
        let dir = root.join(n.to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Map.png"), b"test").unwrap();
    }
    fs::write(root.join("Index.md"), "![[Map.png]]").unwrap();
    watcher.refresh(&vaults);
    search
        .with_links("A", |v| {
            assert_eq!(
                v.attachments()
                    .filter(|a| a.ambiguous && a.reference_count == 0)
                    .count(),
                21
            );
            Ok(())
        })
        .unwrap();
}
