use super::*;
use obsidian_vaults::{MountedVaults, Vaults};
use serde_json::{Value, from_value, json, to_value};
use std::{fs, sync::Arc};

struct Fixture {
    vaults: Arc<MountedVaults>,
    index: WatchedIndex,
    root: tempfile::TempDir,
}
fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let vault = root.path().join("Example");
    for path in [".obsidian", "Assets/nested", "Other", ".hidden"] {
        fs::create_dir_all(vault.join(path)).unwrap();
    }
    for path in [
        "Assets/a.pdf",
        "Assets/nested/b.bin",
        "Other/c.pdf",
        ".hidden/file",
        ".obsidian/settings.json",
    ] {
        fs::write(vault.join(path), [0u8, 1, 2]).unwrap();
    }
    fs::write(vault.join("other.bin"), [2u8, 1, 0]).unwrap();
    fs::write(vault.join("Assets/icon.JPG"), [0u8, 0]).unwrap();
    fs::write(vault.join("Other/icon.JPG"), [0u8, 3]).unwrap();
    fs::write(
        vault.join("Index.md"),
        "# Intro\nCafé ![[Assets/a.pdf]] and [again](Assets/a.pdf)\n![[icon.JPG]]\n`[[other.bin]]`",
    )
    .unwrap();
    let vaults = Arc::new(
        Vaults::new(vec!["Example".into()])
            .unwrap()
            .mount(root.path())
            .unwrap(),
    );
    let index = WatchedIndex::start(vaults.clone()).unwrap();
    Fixture {
        vaults,
        index,
        root,
    }
}

fn list(f: &Fixture, params: Value, unused: bool) -> Result<Value, String> {
    let req: ListAttachments = from_value(params).unwrap();
    req.run(&f.index, unused).map(|r| to_value(r).unwrap())
}
fn info(f: &Fixture, params: Value) -> Result<Value, String> {
    let req: GetAttachment = from_value(params).unwrap();
    req.run(&f.vaults["Example"], &f.index)
        .map(|r| to_value(r).unwrap())
}

#[test]
fn inventory_filters_and_scopes_are_checked() {
    let f = fixture();
    let all = list(&f, json!({"vault":"Example"}), false).unwrap();
    assert_eq!(all["attachments"].as_array().unwrap().len(), 6);
    let filtered=list(&f,json!({"vault":"Example","folder":"Assets","min_bytes":3,"max_bytes":3,"format":".PDF","reference_status":"referenced"}),false).unwrap();
    let row = &filtered["attachments"][0];
    assert_eq!(row["path"], "Assets/a.pdf");
    assert_eq!(row["reference_count"], 2);
    assert_eq!(row["first_referring_note"], "Index.md");
    assert_eq!(row["mime_type"], "application/pdf");
    let time = &row["modified_at"];
    for (key, n) in [("since", 1), ("before", 0)] {
        let page = list(
            &f,
            json!({"vault":"Example","folder":"Assets","format":"pdf",key:time}),
            false,
        )
        .unwrap();
        assert_eq!(page["attachments"].as_array().unwrap().len(), n);
    }
    let ambiguous = list(
        &f,
        json!({"vault":"Example","format":"jpeg","reference_status":"ambiguous"}),
        false,
    )
    .unwrap();
    assert_eq!(ambiguous["attachments"].as_array().unwrap().len(), 2);
    let page = list(&f, json!({"vault":"Example","limit":1}), true).unwrap();
    assert_eq!(page["attachments"][0]["path"], "Assets/nested/b.bin");
    let cursor = &page["next_cursor"];
    let tail = list(&f, json!({"vault":"Example","cursor":cursor}), true).unwrap();
    assert_eq!(tail["attachments"].as_array().unwrap().len(), 2);
    assert!(tail["next_cursor"].is_null());
    assert!(list(&f, json!({"vault":"Example","cursor":cursor}), false).is_err());
    assert!(
        list(
            &f,
            json!({"vault":"Example","cursor":cursor,"folder":"Other"}),
            true
        )
        .is_err()
    );
    for p in [
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"min_bytes":2,"max_bytes":1}),
        json!({"since":"tomorrow"}),
        json!({"folder":"../Other"}),
        json!({"reference_status":"referenced"}),
    ] {
        let mut p = p;
        p["vault"] = json!("Example");
        assert!(list(&f, p, true).is_err());
    }
}
#[test]
fn references_pin_each_occurrence_and_the_exact_source_block() {
    let f = fixture();
    let data = info(&f, json!({"vault":"Example","path":"Assets/a.pdf"})).unwrap();
    assert_eq!(
        data["sha256"],
        "ae4b3280e56e2faf83f414a6e3dabe9d5fbe18976544c05fed121accb85b53fc"
    );
    let text = f.vaults["Example"].read_file("Index.md").unwrap();
    for (i, expected) in ["![[Assets/a.pdf]]", "[again](Assets/a.pdf)"]
        .into_iter()
        .enumerate()
    {
        let link = &data["references"][i];
        assert_eq!(link["line"], 2);
        assert_eq!(link["embed"], i == 0);
        assert_eq!(
            link["source_revision"],
            obsidian_vaults::content_revision(&text)
        );
        assert!(link["block_ref"].is_string());
        assert_eq!(
            &text[link["start_byte"].as_u64().unwrap() as usize
                ..link["end_byte"].as_u64().unwrap() as usize],
            expected
        );
    }
    let refs = |cursor: Value| {
        let req: GetReferences =
            from_value(json!({"vault":"Example","path":"Assets/a.pdf","limit":1,"cursor":cursor}))
                .unwrap();
        to_value(req.run(&f.index).unwrap()).unwrap()
    };
    let a = refs(Value::Null);
    let b = refs(a["next_cursor"].clone());
    assert_eq!(b["references"][0], data["references"][1]);
    assert!(b["next_cursor"].is_null());
    assert!(
        info(
            &f,
            json!({"vault":"Example","path":"Assets/a.pdf","revision":"old"})
        )
        .is_err()
    );
    for path in [
        "Index.md",
        "../Assets/a.pdf",
        ".hidden/file",
        ".obsidian/settings.json",
        "file:///Assets/a.pdf",
        "a.pdf",
    ] {
        assert!(info(&f, json!({"vault":"Example","path":path})).is_err());
    }
}

#[test]
fn duplicate_groups_split_across_pages_without_matching_size_alone() {
    let f = fixture();
    let mut cursor = Value::Null;
    for (i, path) in ["Assets/a.pdf", "Assets/nested/b.bin", "Other/c.pdf"]
        .into_iter()
        .enumerate()
    {
        let req: ListAttachments =
            from_value(json!({"vault":"Example","limit":1,"cursor":cursor})).unwrap();
        let result = to_value(req.duplicates(&f.vaults["Example"], &f.index).unwrap()).unwrap();
        let group = &result["groups"][0];
        assert_eq!(group["paths"], json!([path]));
        assert_eq!(group["offset"], i);
        assert_eq!(group["count"], 3);
        cursor = result["next_cursor"].clone();
    }
    assert!(cursor.is_null());
    let req: ListAttachments = from_value(json!({"vault":"Example","folder":"Other"})).unwrap();
    let result = to_value(req.duplicates(&f.vaults["Example"], &f.index).unwrap()).unwrap();
    assert_eq!(result["groups"], json!([]));
}
#[test]
fn unavailable_or_replaced_files_never_supply_stale_binary_metadata() {
    let f = fixture();
    let path = "Assets/icon.JPG";
    let result = info(&f, json!({"vault":"Example","path":path})).unwrap();
    assert_eq!(result["analysis"]["status"], "disabled");
    assert!(result["warning"].is_string());
    assert!(result["image"].is_null());
    let file = f.root.path().join("Example").join(path);
    fs::write(&file, "changed").unwrap();
    assert!(
        info(
            &f,
            json!({"vault":"Example","path":path,"revision":result["revision"]})
        )
        .is_err()
    );
    fs::remove_file(&file).unwrap();
    assert!(info(&f, json!({"vault":"Example","path":path})).is_err());
}
