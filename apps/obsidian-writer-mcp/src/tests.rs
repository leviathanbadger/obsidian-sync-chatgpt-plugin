mod access;
mod blocks;
mod images;
mod metadata;
mod recovery;
use super::*;
use crate::journal::Status;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

pub(crate) fn fixture() -> (TempDir, Config) {
    let base = TempDir::new().unwrap();
    let root = base.path().join("notes");
    let state = base.path().join("private");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&state).unwrap();
    fs::write(root.join("List.md"), "## Tasks\n- [ ] Temp\n").unwrap();
    fs::write(root.join("Source.md"), "- [x] One\n\t- [ ] Two\n").unwrap();
    let path = base.path().join("policy.json");
    let mut allowed_properties = obsidian_vaults::write_policy::default_properties();
    allowed_properties.extend(
        [
            "a",
            "absent",
            "b",
            "empty",
            "field: a # b",
            "finish_field",
            "items",
            "lead",
            "notes",
            "old",
            "one",
            "owner: name",
            "refs",
            "retired",
            "review",
            "start_field",
            "state",
            "other",
            "important",
            "manual",
            "draft",
            "locked",
            "ready",
            "first",
            "second",
            "original",
            "backlog",
        ]
        .into_iter()
        .map(String::from),
    );
    fs::write(&path,json!({"allowed_properties":allowed_properties,"vault":"sample","root":root,"state":state,"allow_offline_writes":true,"destinations":["List.md"],"sources":["Source.md"]}).to_string()).unwrap();
    let cfg = Config::load(&path).unwrap();
    (base, cfg)
}

pub(crate) fn blocks(cfg: &Config, path: &str) -> BlockPage {
    cfg.discover(serde_json::from_value(json!({"path":path,"vault":"sample"})).unwrap())
        .unwrap()
}

pub(crate) fn request(cfg: &Config) -> Request {
    serde_json::from_value(json!({"vault":"sample","idempotency_key":"a",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "sources":{"input":{"path":"Source.md","revision":cfg.revision("Source.md").unwrap()}},
        "operations":[{"id":"copy","op":"copy_task","source":"input","target":{"block_ref":blocks(cfg,"Source.md").blocks[1].block_ref},"destination":{"kind":"section","block_ref":blocks(cfg,"List.md").blocks[0].block_ref}},
            {"id":"finish","op":"update_task","target":{"block_ref":blocks(cfg,"List.md").blocks[2].block_ref},"expected_marker":" ","marker":"x"}]
    }))
    .unwrap()
}

#[test]
fn patch_requires_permission_and_fresh_approval_even_for_best_effort() {
    let (_base, mut cfg) = fixture();
    let path = cfg.root.join("List.md");
    fs::write(&path, "Draft\n").unwrap();
    let make_batch = |key: &str| -> Request {
        serde_json::from_value(json!({
            "vault":"sample","idempotency_key":key,"failure_policy":"best_effort",
            "destination":{"path":"List.md","revision":obsidian_vaults::content_revision("Draft\n")},
            "operations":[{"id":"edit","op":"patch","start_line":1,"old_lines":["Draft"],"new_lines":["Reviewed"]}]
        })).unwrap()
    };
    assert!(matches!(cfg.preview(make_batch("one")),Err(e) if e.contains("allow_patches")));
    cfg.allow_patches = true;
    let id = cfg.preview(make_batch("one")).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    fs::write(&path, "Draft\nAdded elsewhere\n").unwrap();
    assert!(matches!(
        cfg.review(&id, |_, _| true),
        Err("Inputs changed. Inspect the updated proposal before approving")
    ));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "Draft\nAdded elsewhere\n"
    );
    cfg.review(&id, |_, _| false).unwrap();
    fs::write(&path, "Draft\n").unwrap();
    let id = cfg.preview(make_batch("two")).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    assert_eq!(
        cfg.review(&id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "Reviewed\n");
    assert_eq!(
        cfg.preview(make_batch("two")).unwrap().status,
        Status::SavedLocally
    );
}

#[test]
fn section_edits_require_review_and_save_one_exact_result() {
    let (_base, cfg) = fixture();
    let path = cfg.root.join("List.md");
    let original = fs::read_to_string(&path).unwrap();
    let batch=serde_json::from_value(json!({
        "vault":"sample","idempotency_key":"sections",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[
            {"id":"new","op":"ensure_section","title":"Next","destination":{"kind":"root"},"position":{"kind":"after","block_ref":blocks(&cfg,"List.md").blocks[0].block_ref}},
            {"id":"rename","op":"update_section","target":{"block_ref":blocks(&cfg,"List.md").blocks[0].block_ref},"title":"Today"},
            {"id":"move","op":"move_section","target":{"operation_ref":"new"},"position":{"kind":"before","operation_ref":"rename"}}
        ]
    })).unwrap();
    let id = cfg.preview(batch).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(
        cfg.review(&id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "## Next\n## Today\n- [ ] Temp\n"
    );
}

#[test]
fn approval_is_separate_and_repeat_delivery_is_historical() {
    let (base, cfg) = fixture();
    let retry = request(&cfg);
    let preview = cfg.preview(request(&cfg)).unwrap();
    let id = &preview.proposal_id;
    assert_eq!(
        cfg.review(id, |_, _| panic!()).unwrap().status,
        Status::Preview
    );
    assert_eq!(cfg.submit(id).unwrap().status, Status::AwaitingApproval);
    assert_eq!(cfg.submit(id).unwrap().status, Status::AwaitingApproval);
    assert_eq!(
        cfg.revision("List.md").unwrap(),
        preview.preview.before_revision
    );
    assert_eq!(
        cfg.review(id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    assert_eq!(
        fs::read_to_string(cfg.root.join("List.md")).unwrap(),
        "## Tasks\n- [x] Temp\n- [x] One\n\t- [ ] Two\n"
    );
    assert_eq!(
        fs::read_to_string(cfg.root.join("Source.md")).unwrap(),
        "- [x] One\n\t- [ ] Two\n"
    );
    let cfg = Config::load(&base.path().join("policy.json")).unwrap();
    assert_eq!(cfg.preview(retry).unwrap().status, Status::SavedLocally);
    assert!(cfg.preview(request(&cfg)).is_err());
    assert_eq!(
        cfg.review(id, |_, _| panic!()).unwrap().status,
        Status::SavedLocally
    );
    let backup = fs::read_dir(&cfg.state)
        .unwrap()
        .flatten()
        .find(|p| p.path().extension().is_some_and(|v| v == "bak"))
        .unwrap();
    assert_eq!(
        fs::read_to_string(backup.path()).unwrap(),
        "## Tasks\n- [ ] Temp\n"
    );
}

#[test]
fn rejects_stale_source_target_or_removed_file_after_review() {
    for path in ["List.md", "Source.md", "removed"] {
        let (_base, cfg) = fixture();
        let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
        cfg.submit(&id).unwrap();
        assert!(
            cfg.review(&id, |_, _| {
                if path == "removed" {
                    fs::rename(cfg.root.join("List.md"), cfg.root.join("Moved.md")).unwrap()
                } else {
                    fs::write(cfg.root.join(path), "edited").unwrap()
                }
                true
            })
            .is_err()
        );
        if path == "removed" {
            assert!(!cfg.root.join("List.md").exists())
        } else {
            assert_eq!(fs::read_to_string(cfg.root.join(path)).unwrap(), "edited")
        }
    }
}

#[test]
fn deny_preview_only_and_preserve_independent_approvals() {
    let (_base, cfg) = fixture();
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    let mut second = request(&cfg);
    second.idempotency_key = "b".into();
    let next = cfg.preview(second).unwrap().proposal_id;
    assert_eq!(cfg.submit(&next).unwrap().status, Status::AwaitingApproval);
    assert_eq!(
        cfg.review(&id, |_, _| false).unwrap().status,
        Status::Denied
    );
    assert_eq!(cfg.submit(&id).unwrap().status, Status::Denied);
    assert_eq!(cfg.submit(&next).unwrap().status, Status::AwaitingApproval);
    let (_base, mut cfg) = fixture();
    cfg.allow_offline_writes = false;
    let mut third = request(&cfg);
    third.idempotency_key = "c".into();
    let preview = cfg.preview(third).unwrap();
    assert!(cfg.submit(&preview.proposal_id).is_err());
}

#[test]
fn path_policy_and_file_identity() {
    let (_base, cfg) = fixture();
    for bad in [
        "../List.md",
        "List.md:stream",
        "some\\List.md",
        ".obsidian/x.md",
        "Other.md",
        "Templates/a.md",
    ] {
        assert!(cfg.revision(bad).is_err());
    }
    assert!(cfg.status("../x").is_err());
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    let file = cfg.root.join("List.md");
    let moved = cfg.root.join("Arch.md");
    fs::rename(&file, &moved).unwrap();
    fs::copy(&moved, &file).unwrap();
    assert!(cfg.review(&id, |_, _| true).is_err());
    fs::hard_link(&file, cfg.root.join("Alias.md")).unwrap();
    assert!(cfg.revision("List.md").is_err());
    fs::create_dir(cfg.root.join(".obsidian")).unwrap();
    assert!(cfg.check_workspace().is_err());
}

#[test]
fn expired_and_interrupted_requests_cannot_be_applied() {
    let (_base, cfg) = fixture();
    let preview = cfg.preview(request(&cfg)).unwrap();
    let id = preview.proposal_id;
    let key = id.split_once('.').unwrap().0;
    let file = cfg.state.join(format!("request-{key}.json"));
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["receipt"]["expires_at_unix"] = json!(0);
    fs::write(&file, record.to_string()).unwrap();
    assert_eq!(cfg.submit(&id).unwrap().status, Status::Expired);
    record["receipt"]["status"] = json!("recovery_required");
    fs::write(&file, record.to_string()).unwrap();
    assert_eq!(
        cfg.review(&id, |_, _| panic!()).unwrap().status,
        Status::RecoveryRequired
    );
    let mut second = request(&cfg);
    second.idempotency_key = "different".into();
    let next = cfg.preview(second).unwrap();
    assert!(cfg.submit(&next.proposal_id).is_err());
    assert_eq!(
        cfg.revision("List.md").unwrap(),
        preview.preview.before_revision
    );
}

#[test]
fn tunnel_planner_excludes_recovery_and_superseding_tools() {
    let (_dir, mut cfg) = fixture();
    let policy = cfg.policy();
    cfg.tunnel_session = true;
    assert_eq!(cfg.policy(), policy);
    let tools = cfg.exposed_tools().list_all();
    assert_eq!(tools.len(), 10);
    let apply = tools
        .iter()
        .find(|tool| tool.name == "apply_edits")
        .unwrap();
    let help = apply.description.as_deref().unwrap();
    assert!(help.len() <= 1000);
    for field in [
        "INVALID_ARGUMENT",
        "error.code",
        "error.retryable",
        "retry_after_seconds",
    ] {
        assert!(help.contains(field));
    }
    assert!(
        !tools
            .iter()
            .any(|tool| matches!(tool.name.as_ref(), "preview_undo" | "rebase_edits"))
    );
}

#[test]
fn patch_discovery_tracks_permissions_and_previews_conditional_decisions() {
    let (_dir, mut cfg) = fixture();
    let advertised = |cfg: &Config, expected: bool| {
        let policy = cfg
            .edit_policy(PolicyQuery {
                vault: cfg.vault.clone(),
                path: None,
            })
            .unwrap();
        assert!(
            policy
                .restrictions
                .iter()
                .any(|line| line.contains("eight existing Markdown destinations"))
        );
        let router = cfg.exposed_tools();
        for tool in ["preview_edits", "check_edit_conflicts"] {
            let tool = router.get(tool).unwrap();
            let help = tool.description.as_deref().unwrap();
            assert!(
                help.contains("copy_task")
                    && help.replace("list_blocks", "list_edit_blocks").len() <= 1024
            );
            let fields = &tool.input_schema["properties"];
            for note in [
                &fields["destination"],
                &fields["sources"]["additionalProperties"],
            ] {
                assert_eq!(note["type"], "object");
                for key in ["path", "revision"] {
                    assert_eq!(note["properties"][key]["type"], "string");
                    assert!(note["required"].as_array().unwrap().contains(&json!(key)));
                }
            }
            let variants = fields["operations"]["items"]["oneOf"].as_array().unwrap();
            let copy = variants
                .iter()
                .find(|v| v["properties"]["op"]["const"] == "copy_task")
                .unwrap();
            assert_eq!(
                copy["properties"]["target"]["properties"]["block_ref"]["type"],
                json!(["string", "null"])
            );
            assert!(copy["properties"]["destination"]["oneOf"].is_array());
            let schema = serde_json::to_string(&tool.input_schema).unwrap();
            assert!(schema.contains("create_task"));
            assert_eq!(schema.contains("patch"), expected);
        }
    };
    advertised(&cfg, false);
    cfg.tunnel_session = true;
    advertised(&cfg, false);
    cfg.allow_patches = true;
    advertised(&cfg, true);
    cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
        "default":"automatic","rules":[{"action":"manual","operations":["patch"]}]
    }}))
    .unwrap();
    fs::write(cfg.root.join("List.md"), "Draft\n").unwrap();
    for (key, automatic) in [("restricted", false), ("normal", true)] {
        let batch = serde_json::from_value(json!({
            "vault":"sample","idempotency_key":key,
            "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
            "operations":[{"id":"edit","op":"patch","start_line":1,"old_lines":["Draft"],"new_lines":["Reviewed"]}]
        })).unwrap();
        let receipt = cfg.preview(batch).unwrap();
        let forecast = receipt.approval_preview.unwrap();
        assert_eq!(forecast.would_auto_approve, automatic);
        assert!(receipt.approval_history.is_empty());
        let submitted = cfg.submit(&receipt.proposal_id).unwrap();
        assert!(submitted.approval_preview.is_none());
        assert_eq!(submitted.last_assessment(), Some(&forecast));
        cfg.approval.conditional.as_mut().unwrap().rules.clear();
    }
}
