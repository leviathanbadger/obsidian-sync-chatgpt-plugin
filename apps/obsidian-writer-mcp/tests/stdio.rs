use obsidian_vaults::content_revision;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

#[test]
fn stdio_client_can_queue_but_cannot_approve() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("notes");
    let state = base.path().join("private");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&state).unwrap();
    let text = "Earlier plan\n\n## Tasks\n- [ ] Original\n";
    fs::write(root.join("List.md"), text).unwrap();
    let yesterday = "- [ ] Prepare dinner\n\t- [x] Bring dessert\n";
    let today = "## Tasks\n- [ ] Existing\n";
    fs::write(root.join("Yesterday.md"), yesterday).unwrap();
    fs::write(root.join("Today.md"), today).unwrap();
    let policy = base.path().join("policy.json");
    fs::write(&policy,json!({"vault":"fixture","root":root,"state":state,"destinations":["List.md","Today.md"],"sources":["Yesterday.md"],"allow_offline_writes":true,"allow_patches":true}).to_string()).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_obsidian-writer-mcp"))
        .arg("serve")
        .arg(&policy)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut notices = Vec::new();
    let mut call = |id: u32, method: &str, params: Value| {
        let mut request = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            request["id"] = json!(id);
        }
        writeln!(input, "{request}").unwrap();
        if id == 0 {
            return Value::Null;
        }
        let response = loop {
            let mut s = String::new();
            output.read_line(&mut s).unwrap();
            let message: Value = serde_json::from_str(&s).unwrap();
            if message["method"] != "notifications/resources/updated" {
                break message;
            }
            notices.push(message["params"]["uri"].clone());
        };
        assert_eq!(response["id"], id);
        if id == 3030 {
            return response["error"].clone();
        }
        assert!(
            response["error"].is_null() && response["result"]["isError"] != true,
            "{response}"
        );
        response["result"].clone()
    };
    call(
        1,
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}),
    );
    call(0, "notifications/initialized", json!({}));
    let tools = call(2, "tools/list", json!({}));
    let list = tools["tools"].as_array().unwrap();
    assert_eq!(list.len(), 18);
    let stage = list
        .iter()
        .find(|t| t["name"] == "stage_attachment")
        .unwrap();
    assert_eq!(stage["_meta"]["openai/fileParams"], json!(["file"]));
    let schema = &stage["inputSchema"];
    assert_eq!(schema["required"], json!(["vault"]));
    assert_eq!(schema["properties"]["file"]["type"], "object");
    assert_eq!(schema["properties"]["url"]["type"], "string");
    assert!(!schema.to_string().contains("$ref"));
    assert!(
        stage["description"]
            .as_str()
            .unwrap()
            .contains("prepare_materialize")
    );
    let staged = call(
        91,
        "tools/call",
        json!({"name":"list_staged_attachments","arguments":{"vault":"fixture"}}),
    );
    assert_eq!(staged["structuredContent"]["attachments"], json!([]));
    let queue = call(
        99,
        "tools/call",
        json!({"name":"list_edit_queue","arguments":{"vault":"fixture"}}),
    );
    assert_eq!(queue["structuredContent"]["total"], 0);
    let policy_tool = list
        .iter()
        .find(|t| t["name"] == "get_edit_policy")
        .unwrap();
    assert_eq!(policy_tool["annotations"]["readOnlyHint"], true);
    for (id, path, granted) in [(100, "List.md", true), (101, "Other.md", false)] {
        let result = call(
            id,
            "tools/call",
            json!({"name":"get_edit_policy","arguments":{"vault":"fixture","path":path}}),
        );
        let info = &result["structuredContent"];
        assert_eq!(info["access"]["destination"], granted);
        assert_eq!(info["access"]["source"], granted);
        assert_eq!(info["allow_patches"], true);
        let guide = info["operation_guide"].as_array().unwrap();
        assert!(guide.iter().any(|s| {
            s.as_str()
                .unwrap()
                .starts_with("copy_task(destination, source, target, position?)")
        }));
        assert!(
            guide
                .iter()
                .any(|s| s.as_str().unwrap().starts_with("patch("))
        );
        let keys = info["allowed_properties"].as_array().unwrap();
        assert!(keys.contains(&json!("tags")) && !keys.contains(&json!("publish")));
        assert_eq!(info["exclude_templates"], true);
        assert_eq!(info["requires_operator_approval"], true);
        assert!(info.get("root").is_none());
    }
    let tool = list.iter().find(|t| t["name"] == "preview_edits").unwrap();
    assert!(
        tool["description"]
            .as_str()
            .unwrap()
            .contains("Prefer task and section operations")
    );
    // Exercise the actual published example, including its source alias and both
    // discovery scopes. A client can use this even when it cannot display oneOf.
    let mut args: Value = serde_json::from_str(
        tool["description"]
            .as_str()
            .unwrap()
            .split_once("Example ")
            .unwrap()
            .1,
    )
    .unwrap();
    args["vault"] = json!("fixture");
    let mut discover = |id, path: &str| {
        call(
            id,
            "tools/call",
            json!({"name":"list_blocks","arguments":{"vault":"fixture","path":path}}),
        )["structuredContent"]
            .clone()
    };
    let src = discover(301, args["sources"]["prev"]["path"].as_str().unwrap());
    let dest = discover(302, args["destination"]["path"].as_str().unwrap());
    let first_ref = |page: &Value, kind: &str| {
        page["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["kind"] == kind)
            .unwrap()["block_ref"]
            .clone()
    };
    args["sources"]["prev"]["revision"] = src["revision"].clone();
    args["destination"]["revision"] = dest["revision"].clone();
    args["operations"][0]["target"]["block_ref"] = first_ref(&src, "task");
    args["operations"][0]["destination"]["block_ref"] = first_ref(&dest, "list");
    // A different process owns the author lock throughout discovery and preview.
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.join("writer.lock"))
        .unwrap();
    guard.try_lock().unwrap();
    let checked = call(
        303,
        "tools/call",
        json!({"name":"check_edit_conflicts","arguments":args}),
    );
    assert_eq!(checked["structuredContent"]["conflicts"], json!([]));
    let copied = call(
        304,
        "tools/call",
        json!({"name":"preview_edits","arguments":args}),
    );
    let error = call(
        3030,
        "tools/call",
        json!({"name":"apply_edits","arguments":{"proposal_id":copied["structuredContent"]["proposal_id"]}}),
    );
    assert_eq!(error["code"], -32041, "{error}");
    assert_eq!(error["data"]["code"], "writer_busy");
    assert_eq!(error["data"]["retry_after_seconds"], 2);
    assert_eq!(error["data"]["retryable"], true);
    drop(guard);
    let inserted = copied["structuredContent"]["preview"]["inserted"]
        .as_str()
        .unwrap();
    assert!(
        inserted.contains("- [ ] Prepare dinner") && inserted.contains("- [x] Bring dessert"),
        "{inserted}"
    );
    assert_eq!(fs::read_to_string(root.join("Today.md")).unwrap(), today);
    assert_eq!(
        fs::read_to_string(root.join("Yesterday.md")).unwrap(),
        yesterday
    );

    let schema = tool["inputSchema"].to_string();
    for field in [
        "operations",
        "set_property",
        "remove_property",
        "rename_property",
        "add_property_value",
        "remove_property_value",
        "add_tag",
        "remove_tag",
        "rename_tag",
        "add_alias",
        "remove_alias",
        "rename_alias",
        "insert_block",
        "update_block",
        "move_block",
        "remove_block",
        "split_list",
        "merge_lists",
        "copy_task",
        "ensure_section",
        "move_section",
        "remove_section",
        "remove_empty_section",
        "update_section",
        "operation_ref",
        "block_ref",
        "block_id",
        "content_hash",
        "conflict_policy",
        "position",
        "expected_marker",
        "rebase_safe",
        "best_effort",
        "patch",
        "old_lines",
        "new_lines",
        "Prefer task and section operations",
        "no semantic conflict resolution",
    ] {
        assert!(schema.contains(field), "{field}")
    }
    for legacy in [
        "heading_line",
        "task_line",
        "list_member_line",
        "expected_end_line",
        "parent_line",
    ] {
        assert!(!schema.contains(legacy), "{legacy}");
    }
    let meta = call(
        10,
        "tools/call",
        json!({"name":"get_note_properties","arguments":{"vault":"fixture","path":"List.md"}}),
    );
    assert_eq!(meta["structuredContent"]["properties"], json!({}));
    let changed = call(
        11,
        "tools/call",
        json!({"name":"preview_edits","arguments":{
            "vault":"fixture","idempotency_key":"metadata",
            "destination":{"path":"List.md","revision":meta["structuredContent"]["revision"]},
            "operations":[{"id":"p","op":"set_property","key":"priority","value":2},{"id":"tag","op":"add_tag","tag":"Work"}]
        }}),
    );
    assert_eq!(
        changed["structuredContent"]["preview"]["inserted"],
        "---\npriority: 2\ntags: [Work]\n---\n"
    );
    assert_eq!(changed["structuredContent"]["preview"]["removed"], "");
    let discovery = call(
        7,
        "tools/call",
        json!({"name":"list_blocks","arguments":{"vault":"fixture","path":"List.md"}}),
    );
    let blocks = &discovery["structuredContent"]["blocks"];
    let added = call(
        8,
        "tools/call",
        json!({"name":"preview_edits","arguments":{
            "vault":"fixture","idempotency_key":"add-group",
            "destination":{"path":"List.md","revision":content_revision(text)},
            "operations":[
                {"op":"insert_block","id":"later","block":{"kind":"paragraph","text":"Later"},"destination":{"kind":"section","block_ref":blocks[1]["block_ref"]}},
                {"op":"insert_block","id":"group","block":{"kind":"list","tasks":[{"text":"New"}]},"destination":{"kind":"section","block_ref":blocks[1]["block_ref"]},"position":{"kind":"after","operation_ref":"later"}}
            ]
        }}),
    );
    assert_eq!(
        added["structuredContent"]["preview"]["inserted"],
        "\nLater\n\n- [ ] New\n"
    );
    let preview = call(
        3,
        "tools/call",
        json!({"name":"preview_edits","arguments":{
            "vault":"fixture","idempotency_key":"stdio",
            "destination":{"path":"List.md","revision":content_revision(text)},
            "operations":[
                {"id":"edit","op":"patch","target":{"block_ref":blocks[0]["block_ref"]},"old_lines":["Earlier plan"],"new_lines":["New plan","Further details"]},
                {"id":"add","op":"create_task","text":"Priority","destination":{"kind":"list","block_ref":blocks[2]["block_ref"]},"position":{"kind":"first"}}
            ]
        }}),
    );
    let receipt = &preview["structuredContent"];
    assert_eq!(receipt["status"], "preview");
    assert_eq!(receipt["preview"]["outcomes"][1]["line"], 5);
    assert_eq!(
        receipt["preview"]["inserted"],
        "New plan\nFurther details\n\n## Tasks\n- [ ] Priority\n"
    );
    let uri = format!(
        "obsidian-edit://proposal/{}",
        receipt["proposal_id"].as_str().unwrap()
    );
    let resource = call(111, "resources/read", json!({"uri":uri}));
    let status: Value =
        serde_json::from_str(resource["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status["status"], "preview");
    assert!(!resource.to_string().contains("Earlier plan"));
    call(112, "resources/subscribe", json!({"uri":uri}));
    let args = json!({"proposal_id":receipt["proposal_id"]});
    for (id, name) in [(4, "apply_edits"), (5, "get_edit_status")] {
        let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(response["structuredContent"]["status"], "awaiting_approval");
    }
    let sections = call(
        6,
        "tools/call",
        json!({
            "name":"preview_edits","arguments":{
                "vault":"fixture","idempotency_key":"sections",
                "destination":{"path":"List.md","revision":content_revision(text)},
                "operations":[
                    {"id":"new","op":"ensure_section","title":"New","destination":{"kind":"root"},"position":{"kind":"first"}},
                    {"id":"move","op":"move_section","target":{"block_ref":blocks[1]["block_ref"]},"destination":{"kind":"section","operation_ref":"new"},"position":{"kind":"last"}},
                    {"id":"rename","op":"update_section","target":{"operation_ref":"move"},"title":"Open tasks"}
                ]
            }
        }),
    );
    assert_eq!(
        sections["structuredContent"]["preview"]["inserted"],
        "## New\n### Open tasks\n"
    );
    let pair = json!({
        "vault":"fixture","idempotency_key":"multi",
        "operations":[
            {"id":"list","op":"add_tag","tag":"test","path":"List.md","revision":content_revision(text)},
            {"id":"today","op":"add_tag","tag":"review","path":"Today.md","revision":content_revision(today)}
        ]
    });
    let combined = call(
        210,
        "tools/call",
        json!({"name":"preview_edits","arguments":pair}),
    );
    let combined = &combined["structuredContent"];
    assert_eq!(combined["path"], "List.md");
    assert_eq!(combined["additional_files"][0]["path"], "Today.md");
    assert_eq!(
        combined["additional_files"][0]["preview"]["outcomes"][0]["id"],
        "today"
    );
    let mut invalid = pair;
    for op in invalid["operations"].as_array_mut().unwrap() {
        op["tag"] = json!("invalid//tag");
    }
    let issues = call(
        211,
        "tools/call",
        json!({"name":"check_edit_conflicts","arguments":invalid}),
    );
    let issues = &issues["structuredContent"]["conflicts"];
    assert_eq!(issues[0]["path"], "List.md");
    assert_eq!(issues[1]["path"], "Today.md");
    let diagnostics = call(
        50,
        "tools/call",
        json!({
            "name":"check_edit_conflicts","arguments":{
                "vault":"fixture","idempotency_key":"diagnose",
                "destination":{"path":"List.md","revision":content_revision(text)},
                "operations":[
                    {"id":"a","op":"patch","start_line":1,"old_lines":["Earlier plan"],"new_lines":["One"]},
                    {"id":"denied","op":"set_property","key":"publish","value":"private-value"},
                    {"id":"b","op":"patch","start_line":1,"old_lines":["Earlier plan"],"new_lines":["Two"]},
                    {"id":"selector","op":"update_block","target":{},"text":"Change"},
                    {"id":"placement","op":"create_task","text":"Test","destination":{"kind":"root"},
                     "position":{"kind":"before","operation_ref":"missing"}},
                    {"id":"allowed","op":"add_tag","tag":"review"}
                ]
            }
        }),
    );
    let issues = diagnostics["structuredContent"]["conflicts"]
        .as_array()
        .unwrap();
    assert_eq!(
        issues
            .iter()
            .map(|issue| issue["operation_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["a", "denied", "b", "selector", "placement"]
    );
    assert_eq!(issues[0]["code"], "overlap");
    assert_eq!(issues[1]["code"], "property_denied");
    assert_eq!(issues[2]["code"], "overlap");
    assert!(!diagnostics.to_string().contains("private-value"));
    let rebased = call(
        51,
        "tools/call",
        json!({"name":"rebase_edits","arguments":{
            "proposal_id":sections["structuredContent"]["proposal_id"],"idempotency_key":"sections-new"
        }}),
    );
    assert_eq!(rebased["structuredContent"]["status"], "preview");
    assert_eq!(rebased["structuredContent"]["origin"]["kind"], "rebase");
    std::thread::sleep(std::time::Duration::from_millis(2300));
    call(113, "resources/unsubscribe", json!({"uri":uri}));
    assert_eq!(notices, vec![json!(uri)]);
    drop(input);
    assert!(server.wait().unwrap().success());
    let review = Command::new(env!("CARGO_BIN_EXE_obsidian-writer-mcp"))
        .arg("review")
        .arg(&policy)
        .arg(receipt["proposal_id"].as_str().unwrap())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(review.status.success());
    assert_eq!(String::from_utf8(review.stdout).unwrap().trim(), "Denied");
    assert_eq!(fs::read_to_string(root.join("List.md")).unwrap(), text);
}
