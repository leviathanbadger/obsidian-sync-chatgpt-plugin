use super::*;
use obsidian_vaults::{Vaults, content_revision};
use std::fs;

fn fixture() -> (tempfile::TempDir, MountedVaults, Watcher, WatchedIndex) {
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
        _lifetime: Arc::new(Worker(mpsc::channel().0)),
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
    let original = search.structure(&id, before);
    assert_eq!(original.images[0].target, "old.png");
    watcher.last_audit -= AUDIT_INTERVAL;
    watcher.refresh(&vaults);
    assert!(Arc::ptr_eq(&original, &search.structure(&id, before)));
    fs::write(&path, after).unwrap();
    assert_eq!(search.structure(&id, after).images[0].target, "new.jpg");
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
