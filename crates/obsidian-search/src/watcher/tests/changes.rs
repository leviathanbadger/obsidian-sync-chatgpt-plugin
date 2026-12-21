use super::*;

fn settle(search: &WatchedIndex) {
    let mut state = search.state.write().unwrap();
    let State {
        journals, index, ..
    } = &mut *state;
    journals.get_mut("A").unwrap().confirm(
        index,
        std::time::SystemTime::now(),
        Instant::now() + Duration::from_secs(4),
    );
}

#[test]
fn journal_replays_in_path_order_across_scans_and_expires_on_restart() {
    let (tmp, vaults, mut watcher, index) = fixture();
    let path = tmp.path().join("A/Plan.md");
    fs::write(&path, "before").unwrap();
    watcher.refresh(&vaults);
    let start = index.changes("A", None, 2).unwrap();
    assert!(start.changes.is_empty() && !start.has_more);
    let cursor = Some(start.next_cursor.as_str());
    assert!(index.changes("B", cursor, 5).is_err());
    for file in ["B/Extra.md", "A/.hidden.md", "A/info.txt", "A/Extra.md"] {
        fs::write(tmp.path().join(file), "note").unwrap();
    }
    fs::write(&path, "after").unwrap();
    watcher.refresh(&vaults);
    assert!(index.changes("A", cursor, 1).unwrap().changes.is_empty());
    settle(&index);
    let first = index.changes("A", cursor, 1).unwrap();
    assert!(first.has_more);
    assert_eq!(first.changes[0].path, "Extra.md");
    assert_eq!(first.changes[0].kind, "created");
    fs::rename(&path, tmp.path().join("A/New.md")).unwrap();
    watcher.refresh(&vaults);
    settle(&index);
    let rest = index.changes("A", Some(&first.next_cursor), 10).unwrap();
    assert_eq!(
        rest.changes
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect::<Vec<_>>(),
        [("Plan.md", "modified"), ("New.md", "renamed")]
    );
    assert_eq!(
        rest.changes[0].previous_revision,
        Some(content_revision("before"))
    );
    assert_eq!(
        rest.changes[1].previous_revision,
        Some(content_revision("after"))
    );
    assert_eq!(rest.changes[0].delta.unwrap().bytes, -1);
    assert!(rest.changes[1].delta.is_none());
    let renamed = &rest.changes[1];
    assert_eq!(renamed.previous_path.as_deref(), Some("Plan.md"));
    assert_eq!(renamed.rename_basis, Some("exact"));
    assert_eq!(renamed.similarity, Some(1.0));
    assert_eq!(renamed.revision, renamed.previous_revision);
    assert!(!rest.has_more);
    watcher.refresh(&vaults);
    assert!(
        index
            .changes("A", Some(&rest.next_cursor), 5)
            .unwrap()
            .changes
            .is_empty()
    );
    let restarted = WatchedIndex::start(Arc::new(vaults)).unwrap();
    assert!(
        restarted
            .changes("A", cursor, 1)
            .err()
            .unwrap()
            .contains("expired")
    );
}

#[test]
fn incomplete_scans_never_publish_false_removals_or_hide_real_edits() {
    let (tmp, vaults, mut watcher, index) = fixture();
    let path = tmp.path().join("A/Plan.md");
    fs::write(&path, "first").unwrap();
    watcher.refresh(&vaults);
    let token = index.changes("A", None, 5).unwrap().next_cursor;
    let since = || index.changes("A", Some(&token), 5);
    let partial = Snapshot {
        failures: 1,
        ..Default::default()
    };
    watcher.scan("A", &vaults["A"], partial, false);
    assert!(since().is_err());
    watcher.refresh(&vaults);
    assert!(since().unwrap().changes.is_empty());
    fs::write(&path, "new").unwrap();
    let mut partial = vaults["A"].snapshot();
    partial.failures = 1;
    watcher.scan("A", &vaults["A"], partial, true);
    watcher.refresh(&vaults);
    let page = since().unwrap();
    assert_eq!(page.changes.len(), 1);
    assert_eq!(page.changes[0].kind, "modified");
    assert_eq!(page.changes[0].revision, Some(content_revision("new")));
}
