use super::*;

#[test]
fn writer_enforces_grants_exclusions_and_source_only_access() {
    let (base, cfg) = fixture();
    let path = base.path().join("policy.json");
    fs::write(
        &path,
        json!({
            "vault":cfg.vault, "root":cfg.root, "state":cfg.state,
            "destinations":["L?st.md"], "sources":["**/*.md"],
            "exclusions":["**/SeCrEt/**", "**/Draft*.md"],
            "allow_offline_writes":true
        })
        .to_string(),
    )
    .unwrap();
    let cfg = Config::load(&path).unwrap();
    for name in [
        "secret/N.md",
        "A/Secret/N.md",
        "Draft.md",
        "A/Draft.md",
        "Templates/A.md",
        "a/PLUGINS/x.md",
        "A/../List.md",
        ".obsidian/Note.md",
        "Readme.txt",
        "L?st.md",
    ] {
        let access = cfg.access(name).unwrap();
        assert!(!access.source && !access.destination, "{name}");
    }
    let mut reversed = request(&cfg);
    reversed.destination.path = "Source.md".into();
    assert!(matches!(
        cfg.preview(reversed),
        Err("Destination outside operator policy")
    ));
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    assert!(
        fs::read_to_string(cfg.root.join("List.md"))
            .unwrap()
            .contains("One")
    );
}

#[test]
fn synced_settings_deny_template_inputs_not_their_output_folders() {
    let (_base, mut cfg) = fixture();
    cfg.destinations = ["**".into()].into();
    let dir = cfg.root.join(".obsidian");
    let plugin = dir.join("plugins/templater-obsidian");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(dir.join("templates.json"), r#"{"folder":"Core Forms/"}"#).unwrap();
    fs::write(
        dir.join("daily-notes.json"),
        r#"{"folder":"Daily","template":"Setup/Day"}"#,
    )
    .unwrap();
    let data = plugin.join("data.json");
    fs::write(
        &data,
        json!({
            "templates_folder":"Forms","user_scripts_folder":"Automation",
            "folder_templates":[{"folder":"Daily","template":"Seed.md"}],
            "file_templates":[{"regex":"ignored","template":"Notes/Base"}],
            "startup_templates":["Boot.md"],
            "enabled_templates_hotkeys":["Old.md", {"template":"Key.md"}]
        })
        .to_string(),
    )
    .unwrap();
    for name in [
        "core forms/X.md",
        "Setup/Day.md",
        "Forms/Sub/Y.md",
        "Automation/Run.md",
        "Other/Seed.md",
        "Notes/Base.md",
        "Boot.md",
        "Key.md",
        "Old.md",
    ] {
        let access = cfg.access(name).unwrap();
        assert!(!access.source && !access.destination, "{name}");
    }
    for name in ["FormsExtra/Y.md", "Daily/Today.md", "Other/Today.md"] {
        assert!(cfg.access(name).unwrap().destination);
    }
    fs::write(&data, "{").unwrap();
    assert!(cfg.access("List.md").is_err());
    fs::write(&data, r#"{"templates_folder":"../bad"}"#).unwrap();
    assert!(cfg.access("List.md").is_err());
    cfg.exclude_templates = false;
    assert!(cfg.access("Forms/X.md").unwrap().destination);
    assert!(!cfg.access("Templates/X.md").unwrap().source);
}

#[test]
fn settings_hardlinks_are_never_read() {
    let (_base, cfg) = fixture();
    let dir = cfg.root.join(".obsidian");
    fs::create_dir(&dir).unwrap();
    let file = cfg.root.join("other.json");
    fs::write(&file, "{}").unwrap();
    fs::hard_link(file, dir.join("templates.json")).unwrap();
    assert!(cfg.access("List.md").is_err());
}
