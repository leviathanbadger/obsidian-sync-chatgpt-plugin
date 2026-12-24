use super::*;
use obsidian_markdown::Structure;
use serde_json::Value;

fn plan(cfg: &Config, text: &str, ops: Value) -> Request {
    fs::write(cfg.root.join("List.md"), text).unwrap();
    let p = blocks(cfg, "List.md");
    serde_json::from_value(json!({"vault":"sample","idempotency_key":"fields",
        "destination":{"path":"List.md","revision":p.revision},"operations":ops}))
    .unwrap()
}
fn approved(cfg: &Config, r: Request) -> String {
    let path = cfg.root.join("List.md");
    let before = fs::read_to_string(&path).unwrap();
    let id = cfg.preview(r).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    cfg.review(&id, |_, _| true).unwrap();
    fs::read_to_string(&path).unwrap()
}

#[test]
fn create_frontmatter_preserving_body_and_stable_task_anchors() {
    let (_base, cfg) = fixture();
    let body = "\u{feff}## Plan\r\n- [ ] First #inline\r\n\r\nText";
    let p = plan(
        &cfg,
        body,
        json!([
            {"id":"state","op":"set_property","key":"state","value":"false"},
            {"id":"nested","op":"set_property","key":"review","value":{"ready":false,"ids":[12,"12"]}},
            {"id":"empty","op":"set_property","key":"empty","value":null},
            {"id":"when","op":"set_property","key":"due","value":"2026-01-10"},
            {"id":"tags","op":"add_tag","tag":"#Work/Plan"}
        ]),
    );
    let page = blocks(&cfg, "List.md");
    let task = page
        .blocks
        .iter()
        .find(|b| b.kind == obsidian_markdown::catalog::Kind::Task)
        .unwrap();
    let mut v = serde_json::to_value(p).unwrap();
    v["operations"].as_array_mut().unwrap().push(json!({"id":"done","op":"update_task","target":{"block_ref":task.block_ref},"expected_marker":" ","marker":"x"}));
    let after = approved(&cfg, serde_json::from_value(v).unwrap());
    assert!(after.starts_with("\u{feff}---\r\n"));
    assert!(after.ends_with("---\r\n## Plan\r\n- [x] First #inline\r\n\r\nText"));
    let doc = Structure::parse(&after);
    assert_eq!(doc.frontmatter.properties["state"], "false");
    assert_eq!(
        doc.frontmatter.properties["review"],
        json!({"ready":false,"ids":[12,"12"]})
    );
    assert!(doc.frontmatter.properties["empty"].is_null());
    assert_eq!(doc.frontmatter.properties["due"], "2026-01-10");
    assert!(doc.tags.contains("inline") && doc.tags.contains("work/plan"));
}

#[test]
fn field_splices_preserve_quotes_comments_order_and_unrelated_yaml() {
    let (_base, cfg) = fixture();
    let before = "---\n# Owner\n'owner: name':  'Pat #1'  # assigned\nnotes: |\n  A: B\n  Second\npriority: 3 # high\nretired: true  # keep this comment\nrefs: [42, '42']\n...\n\n# Body\n";
    let r = plan(
        &cfg,
        before,
        json!([
            {"id":"rename","op":"rename_property","key":"owner: name","new_key":"lead"},
            {"id":"owner","op":"set_property","key":"lead","value":"O'Brien #2"},
            {"id":"priority","op":"set_property","key":"priority","value":4},
            {"id":"remove","op":"remove_property","key":"retired"},
            {"id":"add","op":"add_property_value","key":"refs","value":false},
            {"id":"drop","op":"remove_property_value","key":"refs","value":42}
        ]),
    );
    assert_eq!(
        approved(&cfg, r),
        "---\n# Owner\n'lead':  'O''Brien #2'  # assigned\nnotes: |\n  A: B\n  Second\npriority: 4 # high\n# keep this comment\nrefs: ['42', false]\n...\n\n# Body\n"
    );
}

#[test]
fn exact_tags_aliases_and_block_list_comments() {
    let (_base, cfg) = fixture();
    let before = "---\ntags: # grouping\n  - 'Work' # team\n  - Work/Child\n  - More # retain\nalias: Old Name\n---\n\n#Work and #inline\n";
    let r = plan(
        &cfg,
        before,
        json!([
            {"op":"add_tag","id":"dup","tag":"#work"},
            {"op":"remove_tag","id":"remove","tag":"#WORK"},
            {"op":"rename_tag","id":"rename","tag":"more","new_tag":"Idea"},
            {"op":"add_tag","id":"add","tag":"#Home"},
            {"op":"add_alias","id":"new","alias":"Second, Name"},
            {"op":"rename_alias","id":"alias","alias":"Old Name","new_alias":"First"},
            {"op":"remove_alias","id":"drop","alias":"Second, Name"}
        ]),
    );
    let after = approved(&cfg, r);
    assert_eq!(
        after,
        "---\ntags: # grouping\n  # team\n  - Work/Child\n  - Idea # retain\n  - Home\nalias: [First]\n---\n\n#Work and #inline\n"
    );
    let doc = Structure::parse(&after);
    assert_eq!(doc.frontmatter.aliases, ["First"]);
    assert!(
        doc.tags.contains("work") && doc.tags.contains("work/child") && doc.tags.contains("idea")
    );
}

#[test]
fn duplicate_additions_or_absent_removals_preserve_the_original_bytes() {
    let (_base, cfg) = fixture();
    let r = plan(
        &cfg,
        "---\ntag: 'Café, Two'\nitems: [42, null]\n---\nBody",
        json!([
            {"op":"add_tag","id":"dup","tag":"#CAFE\u{301}"},
            {"op":"remove_alias","id":"missing","alias":"Other"},
            {"op":"remove_property","id":"no","key":"absent"},
            {"op":"add_property_value","id":"exists","key":"items","value":42},
            {"op":"remove_property_value","id":"wrongtype","key":"items","value":"42"}
        ]),
    );
    assert_eq!(cfg.preview(r).unwrap().status, Status::Unchanged);
}

fn fields(cfg: &Config, key: &str, operations: Value) -> Request {
    serde_json::from_value(json!({"vault":"sample","idempotency_key":key,
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":operations}))
    .unwrap()
}

#[test]
fn removing_last_writer_property_restores_exact_body_across_restarts() {
    for original in [
        "Body",
        "\u{feff}## Heading\r\n\r\n- [ ] Task\r\n",
        "",
        "Intro\n```\nprotected\n```\n",
    ] {
        let (base, cfg) = fixture();
        fs::write(cfg.root.join("List.md"), original).unwrap();
        let set = fields(
            &cfg,
            "add",
            json!([{"id":"set","op":"set_property","key":"status","value":"open"}]),
        );
        let added = approved(&cfg, set);
        assert!(Structure::parse(&added).body_start > 3);
        let cfg = Config::load(&base.path().join("policy.json")).unwrap();
        let remove = fields(
            &cfg,
            "remove",
            json!([{"id":"rm","op":"remove_property","key":"status"}]),
        );
        assert_eq!(approved(&cfg, remove), original);
    }
}

#[test]
fn writer_frontmatter_survives_intermediate_saves_until_it_is_empty() {
    let (_base, cfg) = fixture();
    let original = fs::read_to_string(cfg.root.join("List.md")).unwrap();
    for (op, key) in [
        ("set_property", "a"),
        ("set_property", "b"),
        ("remove_property", "a"),
        ("remove_property", "b"),
    ] {
        let mut edit = json!({"id":"edit","op":op,"key":key});
        if op == "set_property" {
            edit["value"] = json!(true);
        }
        let r = fields(&cfg, &format!("{op}-{key}"), json!([edit]));
        let text = approved(&cfg, r);
        if op == "remove_property" && key == "b" {
            assert_eq!(text, original);
        } else {
            assert!(text.starts_with("---\n"));
        }
    }
}

#[test]
fn set_and_remove_in_one_batch_preserves_existing_header_or_absence() {
    for original in ["Body\n", "---\n---\nBody\n"] {
        let (_base, cfg) = fixture();
        let request = plan(
            &cfg,
            original,
            json!([
                {"id":"add","op":"set_property","key":"status","value":"open"},
                {"id":"delete","op":"remove_property","key":"status"}
            ]),
        );
        assert_eq!(cfg.preview(request).unwrap().status, Status::Unchanged);
    }
}

#[test]
fn no_cleanup_for_existing_yaml_or_changed_or_replaced_notes() {
    for scenario in ["existing", "external", "replace", "preview"] {
        let (_base, cfg) = fixture();
        let path = cfg.root.join("List.md");
        let set = plan(
            &cfg,
            if scenario == "existing" {
                "---\n---\nBody\n"
            } else {
                "Body\n"
            },
            json!([{"id":"set","op":"set_property","key":"status","value":"open"}]),
        );
        if scenario == "preview" {
            cfg.preview(set).unwrap();
            fs::write(&path, "---\nstatus: open\n---\nBody\n").unwrap();
        } else {
            let added = approved(&cfg, set);
            if scenario == "external" {
                fs::write(&path, added.replace("Body", "Changed")).unwrap();
            } else if scenario == "replace" {
                fs::rename(&path, cfg.root.join("Backup.md")).unwrap();
                fs::write(&path, added).unwrap();
            }
        }
        let remove = fields(
            &cfg,
            "rm",
            json!([{"id":"rm","op":"remove_property","key":"status"}]),
        );
        assert!(
            approved(&cfg, remove).starts_with("---\n---\n"),
            "{scenario}"
        );
    }
}

#[test]
fn removing_final_property_preserves_comment_only_frontmatter() {
    let (_base, cfg) = fixture();
    let r = plan(
        &cfg,
        "---\n# details\none: 1 # keep\n---\ntext",
        json!([{"id":"rm","op":"remove_property","key":"one"}]),
    );
    let after = approved(&cfg, r);
    assert_eq!(after, "---\n# details\n# keep\n---\ntext");
    assert!(!Structure::parse(&after).frontmatter.invalid_yaml);
}

#[test]
fn stale_metadata_rebases_only_for_unchanged_target_fields() {
    let (_base, cfg) = fixture();
    let mut r = plan(
        &cfg,
        "---\npriority: 1\ntags: [A]\n---\nBody",
        json!([
            {"op":"set_property","id":"change","key":"priority","value":2},
            {"op":"add_tag","id":"tag","tag":"B"},
            {"op":"add_alias","id":"alias","alias":"New"}
        ]),
    );
    fs::write(
        cfg.root.join("List.md"),
        "---\npriority: 3\ntags: [A]\nalias: Old\n---\nExtra\nBody",
    )
    .unwrap();
    r.failure_policy = obsidian_edits::Policy::BestEffort;
    let receipt = cfg.preview(r).unwrap();
    assert!(receipt.resolution.rebased);
    assert_eq!(
        receipt
            .preview
            .outcomes
            .iter()
            .map(|s| s.status.as_str())
            .collect::<Vec<_>>(),
        ["skipped", "planned", "skipped"]
    );
    assert_eq!(receipt.preview.inserted, "tags: [A, B]\n");
    cfg.submit(&receipt.proposal_id).unwrap();
    fs::write(cfg.root.join("List.md"), "Later").unwrap();
    assert!(cfg.review(&receipt.proposal_id, |_, _| true).is_err());
}

#[test]
fn invalid_metadata_and_unsafe_edits_fail_without_touching_body() {
    let (_base, cfg) = fixture();
    let op = json!({"id":"set","op":"set_property","key":"a","value":true});
    for text in [
        "---\na: b\na: c\n---\nBody",
        "---\na: 1\nBody",
        "---\na: &anchor 1\nb: *anchor\n---\nBody",
        "---\n{a: 1, b: 2}\n---\nBody",
    ] {
        assert!(
            cfg.preview(plan(&cfg, text, json!([op]))).is_err(),
            "{text}"
        );
        assert_eq!(fs::read_to_string(cfg.root.join("List.md")).unwrap(), text);
    }
    for bad in [
        json!({"op":"rename_property","key":"a","new_key":"b"}),
        json!({"op":"add_property_value","key":"a","value":1}),
        json!({"op":"set_property","key":"a\n---","value":"abc"}),
        json!({"op":"set_property","key":"a","value":{"template":"<% danger %>"}}),
        json!({"op":"set_property","key":"a","value":"x".repeat(4097)}),
        json!({"op":"set_property","key":"tags","value":[false]}),
        json!({"op":"add_tag","tag":"123"}),
        json!({"op":"add_tag","tag":"one//two"}),
        json!({"op":"remove_tag","tag":"work"}),
        json!({"op":"add_alias","alias":"  "}),
    ] {
        let mut edit = bad.clone();
        edit["id"] = json!("bad");
        assert!(
            cfg.preview(plan(
                &cfg,
                "---\na: 1\nb: 2\ntag: work\ntags: [Work]\n---\n",
                json!([edit])
            ))
            .is_err(),
            "{bad}"
        );
    }
}

#[test]
fn quoted_and_multiline_strings_cannot_inject_yaml_or_body() {
    let (_base, cfg) = fixture();
    let value = "first\n---\n# heading\nnew_key: value";
    let r = plan(
        &cfg,
        "body",
        json!([{"op":"set_property","id":"p","key":"field: a # b","value":value}]),
    );
    let after = approved(&cfg, r);
    let doc = Structure::parse(&after);
    assert_eq!(doc.frontmatter.properties.len(), 1);
    assert_eq!(doc.frontmatter.properties["field: a # b"], value);
    assert_eq!(&after[doc.body_start..], "body");
}

#[test]
fn adding_yaml_does_not_include_a_large_body_in_the_preview() {
    let (_base, cfg) = fixture();
    let r = plan(
        &cfg,
        &"x".repeat(140_000),
        json!([{"id":"a","op":"set_property","key":"status","value":"active"}]),
    );
    let preview = cfg.preview(r).unwrap().preview;
    assert!(preview.removed.is_empty());
    assert_eq!(preview.inserted, "---\nstatus: active\n---\n");
}

#[test]
fn stale_rename_checks_both_ends_and_private_snapshots_only_store_fingerprints() {
    let (_base, cfg) = fixture();
    let r = plan(
        &cfg,
        "---\nstart_field: SensitiveExample\n---\nText",
        json!([{"op":"rename_property","id":"move","key":"start_field","new_key":"finish_field"}]),
    );
    let request = || serde_json::from_value(json!({"vault":"sample","path":"List.md"})).unwrap();
    let result = serde_json::to_value(cfg.properties(request()).unwrap()).unwrap();
    assert_eq!(result["properties"]["start_field"], "SensitiveExample");
    assert!(
        cfg.properties(
            serde_json::from_value(json!({"vault":"sample","path":"List.md","revision":"stale"}))
                .unwrap()
        )
        .is_err()
    );
    for entry in fs::read_dir(&cfg.state).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("blocks-") {
            let data = fs::read_to_string(entry.path()).unwrap();
            assert!(!data.contains("start_field") && !data.contains("SensitiveExample"));
        }
    }
    fs::write(
        cfg.root.join("List.md"),
        "---\nstart_field: SensitiveExample\nfinish_field: 0\n---\nText",
    )
    .unwrap();
    assert!(matches!(cfg.preview(r),Err(e) if e.contains("changed since discovery")));
}

#[test]
fn retained_flow_items_keep_quotes_and_removed_scalar_lines_do_not_become_comments() {
    let (_base, cfg) = fixture();
    let before = "---\nnotes: | # title\n  # private line\n  content\n# unrelated\ntags: ['One',\"Two\",Three] # end\n---\n";
    let r = plan(
        &cfg,
        before,
        json!([
            {"id":"remove","op":"remove_property","key":"notes"},
            {"id":"rename","op":"rename_tag","tag":"three","new_tag":"Next"},
            {"id":"add","op":"add_tag","tag":"Four"}
        ]),
    );
    assert_eq!(
        approved(&cfg, r),
        "---\n# title\n# unrelated\ntags: ['One',\"Two\",Next,Four] # end\n---\n"
    );
}
#[test]
fn safe_merge_only_accepts_convergence_or_preserved_list_prefixes() {
    for (tags, ok) in [
        ("[a,b,c]", true),
        ("[a]", false),
        ("[b,a]", false),
        ("a", false),
    ] {
        let (_base, cfg) = fixture();
        let r = plan(
            &cfg,
            "---\nstatus: pending\nold: 1\ntags: [a,b]\n---\n",
            json!([
                {"op":"set_property","id":"a","key":"status","value":"done"},
                {"op":"remove_property","id":"b","key":"old"},
                {"op":"add_tag","id":"c","tag":"extra"}
            ]),
        );
        fs::write(
            cfg.root.join("List.md"),
            format!("---\nstatus: done\ntags: {tags}\n---\n"),
        )
        .unwrap();
        if ok {
            let receipt = cfg.preview(r).unwrap();
            assert_eq!(
                receipt
                    .preview
                    .outcomes
                    .iter()
                    .map(|o| o.status.as_str())
                    .collect::<Vec<_>>(),
                ["unchanged", "unchanged", "planned"]
            );
            assert!(receipt.preview.inserted.contains("c,extra"));
        } else {
            assert!(cfg.preview(r).is_err());
        }
    }
}

#[test]
fn property_grants_cover_both_names_dedicated_edits_and_compiled_plans() {
    let (_base, mut cfg) = fixture();
    cfg.allowed_properties = obsidian_vaults::write_policy::default_properties();
    let note = "---\ntags: [task]\nalias: Old\npublish: true\n---\nBody\n";
    for op in [
        json!({"op":"set_property","key":"publish","value":false}),
        json!({"op":"remove_property","key":"publish"}),
        json!({"op":"rename_property","key":"publish","new_key":"status"}),
        json!({"op":"rename_property","key":"tags","new_key":"plugin"}),
        json!({"op":"add_property_value","key":"plugin","value":"x"}),
        json!({"op":"remove_property_value","key":"plugin","value":"x"}),
        json!({"op":"set_property","key":"Status","value":"x"}),
    ] {
        let mut op = op;
        op["id"] = json!("test");
        let mut r = plan(&cfg, note, json!([op]));
        r.failure_policy = obsidian_edits::Policy::BestEffort;
        assert!(matches!(cfg.compile(r), Err(e) if e.contains("Property denied")));
    }
    let r = plan(
        &cfg,
        note,
        json!([
            {"id":"one","op":"add_tag","tag":"done"},
            {"id":"two","op":"add_alias","alias":"New"},
            {"id":"three","op":"set_property","key":"cssclasses","value":["wide-note"]},
            {"id":"four","op":"set_property","key":"status","value":"done"}
        ]),
    );
    let (batch, _, _) = cfg.compile(r).unwrap();
    assert!(cfg.plan(&batch).is_ok());
    cfg.allowed_properties.clear();
    assert!(cfg.plan(&batch).is_err());
    for op in [
        json!({"id":"a","op":"add_tag","tag":"task"}),
        json!({"id":"a","op":"remove_alias","alias":"Old"}),
        json!({"id":"a","op":"set_property","key":"tag","value":"urgent"}),
    ] {
        assert!(cfg.preview(plan(&cfg, note, json!([op]))).is_err());
    }
    cfg.allowed_properties.insert("custom".into());
    assert!(
        cfg.preview(plan(
            &cfg,
            note,
            json!([{"id":"a","op":"set_property","key":"custom","value":5}])
        ))
        .is_ok()
    );
}

#[test]
fn denied_edits_are_isolated_only_for_diagnostics() {
    let (_base, cfg) = fixture();
    let mut r = plan(
        &cfg,
        "Body\n",
        json!([
            {"id":"rename","op":"rename_property","key":"status","new_key":"publish"},
            {"id":"bad","op":"update_task","target":{"operation_ref":"missing"},"text":"Changed"},
            {"id":"patch","op":"patch","start_line":1,"old_lines":["Body"],"new_lines":["Changed"]},
            {"id":"ok","op":"add_tag","tag":"checked"}
        ]),
    );
    for policy in [
        obsidian_edits::Policy::AllOrNothing,
        obsidian_edits::Policy::BestEffort,
    ] {
        r.failure_policy = policy;
        let issues = cfg.conflicts(r.clone()).unwrap();
        assert_eq!(
            issues
                .iter()
                .map(|issue| (issue.operation_id.as_deref().unwrap(), issue.code.as_str()))
                .collect::<Vec<_>>(),
            [
                ("rename", "property_denied"),
                ("bad", "invalid_operation_ref"),
                ("patch", "patch_disabled"),
            ]
        );
        assert!(matches!(
            cfg.preview(r.clone()),
            Err(workspace::PROPERTY_DENIED)
        ));
    }
    // Filtering an entirely denied request must not manufacture an empty-batch error.
    r.operations
        .retain(|edit| matches!(edit.id(), "patch" | "rename"));
    let issues = cfg.conflicts(r.clone()).unwrap();
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().all(|issue| issue.operation_id.is_some()));
    r.operations.remove(0);
    assert!(matches!(cfg.preview(r), Err(workspace::PATCH_DISABLED)));
}

#[test]
fn diagnostics_respect_request_and_note_boundaries() {
    let (_base, cfg) = fixture();
    let mut r = plan(
        &cfg,
        "Body\n",
        json!([
            {"id":"edit","op":"set_property","key":"publish","value":true},
            {"id":"edit","op":"update_block","target":{},"text":"Other"}
        ]),
    );
    let issues = cfg.conflicts(r.clone()).unwrap();
    assert_eq!(issues.len(), 1);
    assert!(issues[0].operation_id.is_none());
    assert!(issues[0].reason.contains("uniquely named"));

    r.operations.pop();
    r.operations.push(
        serde_json::from_value(json!({
            "id":"other","op":"update_block","target":{},"text":"Other"
        }))
        .unwrap(),
    );
    r.destination.path = "Source.md".into();
    let issues = cfg.conflicts(r.clone()).unwrap();
    assert_eq!(issues.len(), 1);
    assert!(issues[0].operation_id.is_none());
    assert_eq!(issues[0].reason, "Destination outside operator policy");

    r.destination.path = "List.md".into();
    r.destination.revision = obsidian_vaults::content_revision("Stale");
    r.conflict_policy = obsidian_edits::request::ConflictPolicy::Strict;
    let issues = cfg.conflicts(r).unwrap();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].code, "property_denied");
    assert!(issues[1].operation_id.is_none());
    assert_eq!(issues[1].code, "stale_input");
}

#[test]
fn cssclasses_only_accept_class_tokens() {
    let (_base, cfg) = fixture();
    for value in [
        json!("a b"),
        json!(["a", "url(x)"]),
        json!(true),
        json!({"name":"class"}),
    ] {
        assert!(
            cfg.preview(plan(
                &cfg,
                "Body\n",
                json!([{"id":"css","op":"set_property","key":"cssclasses","value":value}])
            ))
            .is_err()
        );
    }
}

#[test]
fn grouped_metadata_preserves_multiline_protected_regions() {
    let (_base, cfg) = fixture();
    for (open, close) in [("<%*", "%>"), ("{{", "}}"), ("%%", "%%")] {
        let note = format!("---\n# {open}\nstatus: draft\npriority: 2\n# {close}\n---\nBody\n");
        let request = plan(
            &cfg,
            &note,
            json!([
                {"op":"set_property","id":"one","key":"status","value":"done"},
                {"op":"set_property","id":"two","key":"priority","value":1}
            ]),
        );
        assert!(matches!(cfg.preview(request), Err(reason) if reason.contains("protected")));
    }
}
