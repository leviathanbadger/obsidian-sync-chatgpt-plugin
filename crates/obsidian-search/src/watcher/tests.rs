use super::*;
use obsidian_vaults::{Vaults, content_revision};
use std::fs;

mod changes;
mod links;

#[test]
fn filtered_search_observes_time_boundaries_and_edited_metadata() {
    use crate::Filters;
    let (tmp, vaults, mut watcher, index) = fixture();
    let path = tmp.path().join("A/test.md");
    fs::write(&path, "---\nstate: open\n---\n#work apple").unwrap();
    let start = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let end = start + Duration::from_secs(60);
    let touch = |t| {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    let search = |since, before, state: &str| {
        index.search_filtered(
            Some("apple"),
            Some("A"),
            1,
            Filters {
                since,
                before,
                properties: [("state".into(), state.into())].into(),
                ..Default::default()
            },
        )
    };
    touch(start);
    watcher.refresh(&vaults);
    assert_eq!(search(Some(start), Some(end), "open").unwrap().len(), 1);
    assert!(search(Some(end), Some(start), "open").is_err());
    touch(end);
    watcher.refresh(&vaults);
    assert!(search(Some(start), Some(end), "open").unwrap().is_empty());
    fs::write(&path, "---\nstate: closed\n---\n#done apple").unwrap();
    watcher.refresh(&vaults);
    assert!(search(None, None, "open").unwrap().is_empty());
    assert_eq!(search(None, None, "closed").unwrap().len(), 1);
}

#[test]
fn metadata_counts_distinct_notes_and_tracks_replacements_and_removals() {
    use crate::Inventory::{Properties, Tags};
    let (tmp, vaults, mut watcher, index) = fixture();
    for path in ["A/One.md", "B/One.md", "A/.hidden.md", "A/other.txt"] {
        fs::write(
            tmp.path().join(path),
            "---\ntags: [work, work/rust]\npriority: 2\n---\n#WORK #work",
        )
        .unwrap();
    }
    let other = tmp.path().join("A/Two.md");
    fs::write(&other, "---\npriority: '2'\nempty:\n---\n#work #workshop").unwrap();
    watcher.refresh(&vaults);
    let tags = || {
        index
            .inventory("A", Tags, 0, 100)
            .unwrap()
            .0
            .into_iter()
            .map(|r| (r.name, r.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        tags(),
        [
            ("work".into(), 2),
            ("work/rust".into(), 1),
            ("workshop".into(), 1)
        ]
    );
    let (props, more) = index.inventory("A", Properties, 0, 2).unwrap();
    assert!(more);
    assert_eq!(props[0].types["null"], 1);
    assert_eq!(props[1].name, "priority");
    assert_eq!(props[1].types["string"], 1);
    assert_eq!(props[1].types["number"], 1);
    let (last, more) = index.inventory("A", Properties, 2, 2).unwrap();
    assert!(!more);
    assert_eq!(last[0].name, "tags");
    fs::write(&other, "---\npriority: [broken\n---\n#changed").unwrap();
    fs::remove_file(tmp.path().join("A/One.md")).unwrap();
    watcher.refresh(&vaults);
    assert_eq!(tags(), [("changed".into(), 1)]);
    assert!(
        index
            .inventory("A", Properties, 0, 10)
            .unwrap()
            .0
            .is_empty()
    );
    assert_eq!(index.inventory("B", Properties, 0, 10).unwrap().0.len(), 2);
}

#[test]
fn discovery_is_scoped_sorted_and_refreshed_with_the_note() {
    use crate::Discovery::{Find, Recent};
    let (tmp, vaults, mut watcher, index) = fixture();
    let root = tmp.path();
    fs::create_dir(root.join("A/Folder")).unwrap();
    for path in [
        "A/Folder/Note.md",
        "A/Note.md",
        "B/Note.md",
        "A/.hidden.md",
        "A/Note.txt",
    ] {
        fs::write(
            root.join(path),
            "\u{feff}---\naliases: [Résumé, Other]\ntitle: Schedule\n---\nbodyonly",
        )
        .unwrap();
    }
    fs::write(
        root.join("A/Bad.md"),
        "---\naliases: [broken\n---\nsearchable",
    )
    .unwrap();
    let touch = |path: &str, seconds| {
        fs::File::options()
            .write(true)
            .open(root.join(path))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap()
    };
    for file in ["A/Folder/Note.md", "A/Note.md", "A/Bad.md"] {
        touch(file, 1_600_000_000)
    }
    watcher.refresh(&vaults);
    let find = |q: &str| index.discover("A", Find(q), 0, 50).unwrap().0;
    assert_eq!(find("resume").len(), 2);
    assert_eq!(find("SCHEDULE").len(), 2);
    assert_eq!(find("folder/No")[0].path, "Folder/Note.md");
    assert!(find("bodyonly").is_empty());
    assert!(find("bad")[0].warning.is_some());
    assert_eq!(index.search("searchable", None, 1).unwrap().len(), 1);
    let (first, more) = index.discover("A", Find("note"), 0, 1).unwrap();
    assert!(more);
    assert_eq!(first[0].path, "Folder/Note.md");
    let (second, more) = index.discover("A", Find("note"), 1, 1).unwrap();
    assert!(!more);
    assert_eq!(second[0].path, "Note.md");
    let recent = || {
        index
            .discover(
                "A",
                Recent {
                    since: None,
                    before: None,
                },
                0,
                50,
            )
            .unwrap()
            .0
    };
    assert_eq!(recent()[0].path, "Bad.md");
    let status = index.status("A").unwrap();
    touch("A/Note.md", 1_600_000_001);
    watcher.refresh(&vaults);
    let newer = index.status("A").unwrap();
    assert_eq!(newer.revision, status.revision);
    assert_eq!(newer.generation, status.generation + 1);
    let notes = recent();
    assert_eq!(notes[0].path, "Note.md");
    let time = notes[0].modified;
    assert_eq!(
        index
            .discover(
                "A",
                Recent {
                    since: Some(time),
                    before: None
                },
                0,
                50
            )
            .unwrap()
            .0
            .len(),
        1
    );
    assert_eq!(
        index
            .discover(
                "A",
                Recent {
                    since: None,
                    before: Some(time)
                },
                0,
                50
            )
            .unwrap()
            .0
            .len(),
        2
    );
    fs::rename(root.join("A/Note.md"), root.join("A/New.md")).unwrap();
    fs::remove_file(root.join("A/Folder/Note.md")).unwrap();
    watcher.refresh(&vaults);
    assert_eq!(find("other")[0].path, "New.md");
    assert!(find("note.md").is_empty());
    fs::write(root.join("A/New.md"), "# Fresh title").unwrap();
    watcher.refresh(&vaults);
    assert!(find("other").is_empty());
    assert_eq!(find("Fresh title")[0].path, "New.md");
}

pub(super) fn fixture() -> (tempfile::TempDir, MountedVaults, Watcher, WatchedIndex) {
    let tmp = tempfile::tempdir().unwrap();
    for vault in ["A", "B"] {
        fs::create_dir_all(tmp.path().join(vault).join(".obsidian")).unwrap();
    }
    let vaults = Vaults::new(vec!["A".into(), "B".into()])
        .unwrap()
        .mount(tmp.path())
        .unwrap();
    let search = WatchedIndex {
        state: Arc::default(),
        _lifetime: Arc::new(Worker(mpsc::sync_channel(1).0)),
    };
    let watcher = Watcher::new(Arc::clone(&search.state));
    (tmp, vaults, watcher, search)
}

#[test]
fn structure_follows_the_indexed_revision_and_never_masks_a_live_edit() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let id = FileId {
        vault: "A".into(),
        path: "Plan.MD".into(),
    };
    let path = tmp.path().join("A/Plan.MD");
    let before = "# Plan\n![[old.png]]";
    let after = "# Plan\n![new](new.jpg)";
    fs::write(&path, before).unwrap();
    watcher.refresh(&vaults);
    let (revision, original) = search.cached_note(&id, before).unwrap();
    assert_eq!(revision, content_revision(before));
    assert!(search.cached_note(&id, after).is_none());
    assert_eq!(original.images[0].target.as_ref(), "old.png");
    watcher.last_audit -= AUDIT_INTERVAL;
    watcher.refresh(&vaults);
    assert!(Arc::ptr_eq(&original, &search.structure(&id, before)));
    fs::write(&path, after).unwrap();
    assert_eq!(
        search.structure(&id, after).images[0].target.as_ref(),
        "new.jpg"
    );
    assert_eq!(
        search.search("Plan", None, 1).unwrap()[0].revision,
        content_revision(before)
    );
    watcher.refresh(&vaults);
    let updated = search.structure(&id, after);
    assert!(Arc::ptr_eq(&updated, &search.structure(&id, after)));
    assert_eq!(
        search.search("Plan", None, 1).unwrap()[0].revision,
        content_revision(after)
    );
    fs::remove_file(path).unwrap();
    watcher.refresh(&vaults);
    assert!(search.indexed_revision(&id).unwrap().is_none());
}

#[test]
fn final_handle_wakes_the_watcher_and_releases_vaults() {
    let (_tmp, vaults, ..) = fixture();
    let vaults = Arc::new(vaults);
    let weak = Arc::downgrade(&vaults);
    let index = WatchedIndex::with_interval(vaults, Duration::from_secs(60)).unwrap();
    let other = index.clone();
    drop(index);
    assert!(weak.upgrade().is_some());
    drop(other);
    assert!(weak.upgrade().is_none());
}

#[test]
#[cfg(unix)]
fn atomic_export_with_identical_stamp_is_visible_on_next_poll() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let path = tmp.path().join("A/Test.md");
    fs::write(&path, "#old").unwrap();
    watcher.refresh(&vaults);
    let before = search.status("A").unwrap();
    let incoming = path.with_file_name(".writing");
    fs::write(&incoming, "#new").unwrap();
    fs::File::options()
        .write(true)
        .open(&incoming)
        .unwrap()
        .set_modified(path.metadata().unwrap().modified().unwrap())
        .unwrap();
    fs::rename(incoming, path).unwrap();
    watcher.refresh(&vaults);
    let after = search.status("A").unwrap();
    assert_ne!(after.revision, before.revision);
    assert_eq!(after.generation, before.generation + 1);
    assert_eq!(after.last_audit_at, before.last_audit_at);
    let (tags, _) = search
        .inventory("A", crate::Inventory::Tags, 0, 10)
        .unwrap();
    assert_eq!(tags[0].name, "new");
}

#[test]
fn audit_catches_same_stamp_edit_without_advancing_idle_generations() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let path = tmp.path().join("A/Test.md");
    fs::write(&path, "abc").unwrap();
    fs::write(tmp.path().join("A/binary"), [0, 1]).unwrap();
    fs::write(tmp.path().join("A/large"), vec![b'x'; 256 * 1024 + 1]).unwrap();
    watcher.refresh(&vaults);
    let before = search.status("A").unwrap();
    assert_eq!(
        (before.generation, before.eligible_files, before.failures),
        (1, 1, 0)
    );
    assert!(before.last_audit_at.is_some());
    assert!(!before.stale());
    assert!(search.status("Unknown").is_err());
    let stamp = path.metadata().unwrap().modified().unwrap();
    fs::write(&path, "xyz").unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let id = FileId {
        vault: "A".into(),
        path: "Test.md".into(),
    };
    watcher.refresh(&vaults);
    assert_eq!(search.status("A").unwrap().generation, 1);
    assert_eq!(
        search.indexed_revision(&id).unwrap(),
        Some(content_revision("abc"))
    );
    watcher.last_audit -= AUDIT_INTERVAL;
    watcher.refresh(&vaults);
    assert_eq!(
        search.indexed_revision(&id).unwrap(),
        Some(content_revision("xyz"))
    );
    assert_eq!(search.status("A").unwrap().generation, 2);
    assert_eq!(search.status("B").unwrap().generation, 1);
}

#[test]
fn incomplete_walk_is_not_an_empty_vault_and_recovers_independently() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let failed_walk = || Snapshot {
        failures: 1,
        ..Default::default()
    };
    watcher.scan("A", &vaults["A"], failed_walk(), true);
    let failed = search.status("A").unwrap();
    assert!(failed.stale());
    assert_eq!(failed.generation, 0);
    assert_eq!(failed.last_complete_scan_at, None);
    assert_eq!(failed.last_audit_at, None);
    fs::write(tmp.path().join("A/Note.md"), "unconfirmedkeyword").unwrap();
    watcher.refresh(&vaults);
    let good = search.status("A").unwrap();
    assert_eq!(good.generation, 1);
    assert_eq!(good.eligible_files, 1);
    watcher.scan("A", &vaults["A"], failed_walk(), false);
    let partial = search.status("A").unwrap();
    assert!(partial.stale());
    assert_eq!(partial.failures, 1);
    assert_eq!(partial.eligible_files, 0);
    assert_eq!(partial.generation, good.generation);
    assert_eq!(partial.last_complete_scan_at, good.last_complete_scan_at);
    assert!(
        search
            .search("unconfirmedkeyword", None, 5)
            .unwrap()
            .is_empty()
    );
    let empty = search.status("B").unwrap();
    assert!(!empty.stale());
    assert_eq!((empty.eligible_files, empty.failures), (0, 0));
    watcher.refresh(&vaults);
    assert!(!search.status("A").unwrap().stale());
    assert_eq!(search.status("A").unwrap().generation, 2);
    assert_eq!(
        search.search("unconfirmedkeyword", None, 5).unwrap().len(),
        1
    );
}

#[test]
fn failed_read_after_snapshot_is_retried() {
    let (tmp, vaults, mut watcher, search) = fixture();
    let path = tmp.path().join("A/Test.md");
    fs::write(&path, "abc").unwrap();
    let snapshot = vaults["A"].snapshot();
    fs::remove_file(&path).unwrap();
    watcher.scan("A", &vaults["A"], snapshot, true);
    assert_eq!(search.status("A").unwrap().failures, 1);
    fs::write(&path, "abc").unwrap();
    watcher.refresh(&vaults);
    let recovered = search.status("A").unwrap();
    assert!(!recovered.stale());
    assert_eq!(recovered.eligible_files, 1);
}

#[test]
fn watches_all_configured_vaults_and_drops_stale_content() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["A", "B", "Unconfigured"] {
        let root = tmp.path().join(name);
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/private.md"), "hiddenkeyword").unwrap();
        fs::write(root.join("Note.md"), "sharedkeyword").unwrap();
    }
    let vaults = Vaults::new(vec!["A".into(), "B".into()])
        .unwrap()
        .mount(tmp.path())
        .unwrap();
    let search = WatchedIndex::with_interval(Arc::new(vaults), Duration::from_millis(20)).unwrap();
    let count = |query| search.search(query, None, 10).unwrap().len();
    assert_eq!(count("sharedkeyword"), 2);
    assert_eq!(count("hiddenkeyword"), 0);
    let until = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "watcher did not update"
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    fs::write(tmp.path().join("A/Note.md"), "replacementkeyword").unwrap();
    fs::remove_file(tmp.path().join("B/Note.md")).unwrap();
    let folder = tmp.path().join("B/New");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("Item.md"), "brandnewkeyword").unwrap();
    until(&|| {
        count("replacementkeyword") == 1
            && count("sharedkeyword") == 0
            && count("brandnewkeyword") == 1
    });
    fs::write(folder.join("Item.md"), [0, 1, 2]).unwrap();
    until(&|| count("brandnewkeyword") == 0);
}
