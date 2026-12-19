use std::{fs, path::Path};

use obsidian_vaults::{Vault, VaultError, Vaults};

fn mount(root: &Path) -> Vault {
    Vaults::new(vec!["Notes".into()])
        .unwrap()
        .mount(root)
        .unwrap()
        .remove("Notes")
        .unwrap()
}

#[test]
fn path_rules_apply_before_io_for_notes_images_and_directories() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("Notes/.obsidian")).unwrap();
    let vault = mount(tmp.path());
    assert!(obsidian_vaults::visible_path("Résumé/Item 1.md"));
    assert!(obsidian_vaults::visible_path(&"é".repeat(2048)));
    for path in [
        r"\\server\share\Item.png",
        r"\\?\C:\Windows\Item.png",
        r"\\.\GLOBALROOT\Device\Item.png",
        "C:Item.png",
        "file:///Item.png",
        "Item.md:stream.png",
        "Item.png::$DATA",
        "Item.png ",
        "Folder./Item.png",
        "Folder /Item.png",
        "Folder/../Item.png",
        "Folder//Item.png",
        "Folder/./Item.png",
        "Folder/*.png",
        "Folder/?.png",
        "Item\0.png",
        "aux.png",
        "cOn .txt.png",
        "conin$.png",
        "prn.png",
        "NUL/Item.png",
        "COM1.png",
        "lpt².md/Item.png",
        "OBSIDI~1/Item.png",
        "Notes/\nItem.png",
        "Folder\t1/Item.png",
        "A\u{85}B.png",
        &format!("{}.png", "x".repeat(4093)),
    ] {
        assert_eq!(
            vault.read_file(path),
            Err(VaultError::InvalidPath),
            "{path:?}"
        );
        assert_eq!(vault.note_info(path).unwrap_err(), VaultError::InvalidPath);
        assert_eq!(vault.read_image_bytes(path), Err(VaultError::InvalidPath));
        assert_eq!(
            vault.list_directory(path).unwrap_err(),
            VaultError::InvalidPath
        );
    }
}

#[test]
fn only_single_link_regular_files_enter_the_reader() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::write(root.join("First.md"), "fixture").unwrap();
    fs::hard_link(root.join("First.md"), root.join("Second.md")).unwrap();
    #[cfg(unix)]
    fs::write(root.join("Skip\tMe.md"), "fixture").unwrap();
    let vault = mount(tmp.path());
    assert!(vault.list_directory("").unwrap().is_empty());
    assert!(vault.snapshot().files.is_empty());
    assert_eq!(vault.read_file("First.md"), Err(VaultError::NotText));
    fs::remove_file(root.join("Second.md")).unwrap();
    assert_eq!(vault.read_file("First.md").unwrap(), "fixture");
    assert_eq!(vault.snapshot().files.len(), 1);
}

#[test]
fn lists_only_visible_children_and_reads_utf8_verbatim() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::create_dir(root.join("Folder")).unwrap();
    fs::write(root.join("Folder/α.md"), "title\r\nbody ☀\n").unwrap();
    fs::write(root.join("A.txt"), "top").unwrap();
    fs::write(root.join(".env"), "hidden").unwrap();
    let vault = mount(tmp.path());
    let entries = vault.list_directory("").unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "A.txt");
    assert!(!entries[0].is_directory);
    assert_eq!(entries[1].path, "Folder");
    assert!(entries[1].is_directory);
    assert_eq!(
        vault.list_directory("Folder").unwrap()[0].path,
        "Folder/α.md"
    );
    assert_eq!(vault.read_file("Folder/α.md").unwrap(), "title\r\nbody ☀\n");
    let info = vault.note_info("Folder/α.md").unwrap();
    assert_eq!(info.size_bytes, "title\r\nbody ☀\n".len());
    assert_eq!(
        info.modified_at,
        root.join("Folder/α.md")
            .metadata()
            .unwrap()
            .modified()
            .unwrap()
    );
}

#[test]
fn revisions_identify_exact_content_independently_of_path_and_time() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    let path = root.join("A.md");
    fs::write(&path, "abc").unwrap();
    fs::write(root.join("B.md"), "abc").unwrap();
    let vault = mount(tmp.path());
    let before = vault.note_info("A.md").unwrap();
    assert_eq!(
        before.revision,
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(vault.note_info("B.md").unwrap().revision, before.revision);
    fs::write(&path, "xyz").unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(before.modified_at)
        .unwrap();
    let after = vault.note_info("A.md").unwrap();
    assert_eq!(before.size_bytes, after.size_bytes);
    assert_eq!(before.modified_at, after.modified_at);
    assert_ne!(before.revision, after.revision);
}

#[test]
fn blocks_paths_outside_the_visible_vault_and_non_text_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::write(tmp.path().join("secret"), "outside").unwrap();
    fs::write(root.join(".obsidian/secret"), "settings").unwrap();
    fs::write(root.join("binary"), [0, 1]).unwrap();
    fs::write(root.join("invalid"), [0xff]).unwrap();
    fs::write(root.join("large"), vec![b'x'; 256 * 1024 + 1]).unwrap();
    let vault = mount(tmp.path());
    for path in [
        "../secret",
        "/secret",
        r"C:\secret",
        r"..\secret",
        ".obsidian/secret",
        "./secret",
        "a:b",
        "",
        "foo\0bar",
    ] {
        assert_eq!(
            vault.read_file(path),
            Err(VaultError::InvalidPath),
            "{path:?}"
        );
    }
    for path in ["..", ".obsidian", "/etc", "a//b", r"C:\"] {
        assert!(vault.list_directory(path).is_err());
    }
    for path in ["binary", "invalid"] {
        assert_eq!(vault.read_file(path), Err(VaultError::NotText));
    }
    for path in [
        "binary",
        "invalid",
        "large",
        "../secret",
        ".obsidian/secret",
        "missing",
        "/secret",
    ] {
        assert_eq!(
            vault.note_info(path).unwrap_err(),
            vault.read_file(path).unwrap_err()
        );
    }
    assert_eq!(vault.read_file("large"), Err(VaultError::TooLarge));
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_in_directory_and_file_positions() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::write(root.join(".obsidian/private"), "secret").unwrap();
    symlink(".obsidian", root.join("link")).unwrap();
    symlink(".obsidian/private", root.join("linked.md")).unwrap();
    symlink("..", root.join("up")).unwrap();
    let vault = mount(tmp.path());
    assert!(vault.list_directory("").unwrap().is_empty());
    assert!(vault.list_directory("link").is_err());
    assert!(vault.list_directory("up").is_err());
    assert!(vault.read_file("link/private").is_err());
    assert!(vault.read_file("linked.md").is_err());
    assert!(vault.note_info("link/private").is_err());
    assert!(vault.note_info("linked.md").is_err());
}

#[test]
fn daily_notes_use_real_dates_and_refresh_settings_between_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::write(root.join("2024-02-29.md"), "default").unwrap();
    let vault = mount(tmp.path());
    let original = vault.daily_notes().unwrap();
    assert_eq!(vault.read_daily_note("2024-02-29").unwrap().1, "default");
    let settings = root.join(".obsidian/daily-notes.json");
    fs::write(
        &settings,
        r#"{"folder":"Daily Notes","format":"YYYY/MM/YYYY-MM-DD"}"#,
    )
    .unwrap();
    assert_eq!(
        original.path("2024-02-29".parse().unwrap()).unwrap(),
        "2024-02-29.md"
    );
    for date in [
        "2025-02-29",
        "20240229",
        "2024-2-9",
        "2024-02-29T00:00:00",
        "../secret",
    ] {
        assert_eq!(vault.read_daily_note(date), Err(VaultError::InvalidDate));
    }
    let path = "Daily Notes/2024/02/2024-02-29.md";
    fs::create_dir_all(root.join("Daily Notes/2024/02")).unwrap();
    fs::write(root.join(path), "custom").unwrap();
    assert_eq!(
        vault.read_daily_note("2024-02-29").unwrap(),
        (path.into(), "custom".into())
    );
    fs::write(
        &settings,
        "\u{feff}{\"folder\":\"Daily Notes\",\"format\":\"YYYY/MM/YYYY-MM-DD\"}",
    )
    .unwrap();
    assert_eq!(
        mount(tmp.path()).read_daily_note("2024-02-29").unwrap().0,
        path
    );
    fs::write(&settings, r#"{"folder":"../outside"}"#).unwrap();
    assert_eq!(
        mount(tmp.path()).read_daily_note("2024-02-29"),
        Err(VaultError::InvalidPath)
    );
    fs::write(&settings, r#"{"format":"DD MMMM YYYY"}"#).unwrap();
    let vault = mount(tmp.path());
    assert_eq!(
        vault.read_daily_note("2024-02-29"),
        Err(VaultError::DailySettings)
    );
    assert_eq!(vault.read_file("2024-02-29.md").unwrap(), "default");
}

#[test]
fn names_stay_literal_and_daily_settings_cannot_add_special_components() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    for name in [
        "CONtents.md",
        "COM10.md",
        "100% complete.md",
        "%2e%2e%2fsecret.md",
    ] {
        fs::write(root.join(name), name).unwrap();
        assert_eq!(mount(tmp.path()).read_file(name).unwrap(), name);
    }
    for folder in [
        "aux",
        "Folder.",
        "A /B",
        "OBSIDI~1",
        "D:dir",
        "//server/share",
    ] {
        fs::write(
            root.join(".obsidian/daily-notes.json"),
            serde_json::json!({"folder":folder}).to_string(),
        )
        .unwrap();
        assert_eq!(
            mount(tmp.path()).daily_path("2024-01-01"),
            Err(VaultError::InvalidPath)
        );
    }
}

#[cfg(unix)]
#[test]
fn snapshots_listings_and_daily_settings_skip_unsafe_entries() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Notes");
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::create_dir(root.join("aux")).unwrap();
    fs::write(root.join("aux/Inside.md"), "private").unwrap();
    fs::write(root.join("OBSIDI~1.md"), "private").unwrap();
    fs::write(root.join("NUL.png"), b"image").unwrap();
    let settings = tmp.path().join("layout");
    fs::write(&settings, "{}").unwrap();
    symlink(settings, root.join(".obsidian/daily-notes.json")).unwrap();
    let vault = mount(tmp.path());
    assert_eq!(
        vault.daily_path("2024-01-01"),
        Err(VaultError::DailySettings)
    );
    assert!(vault.list_directory("").unwrap().is_empty());
    let snapshot = vault.snapshot();
    assert!(
        snapshot.files.is_empty() && snapshot.images.is_empty() && snapshot.attachments.is_empty()
    );
    assert_eq!(snapshot.failures, 0);
}
