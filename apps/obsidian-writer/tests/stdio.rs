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
    let text = "## Tasks\n- [ ] Original\n";
    fs::write(root.join("List.md"), text).unwrap();
    let policy = base.path().join("policy.json");
    fs::write(&policy,json!({"vault":"fixture","root":root,"state":state,"destinations":["List.md"],"allow_offline_writes":true}).to_string()).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_obsidian-writer"))
        .arg("serve")
        .arg(&policy)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut call = |id: u32, method: &str, params: Value| {
        let mut request = json!({"jsonrpc":"2.0","method":method,"params":params});
        if id != 0 {
            request["id"] = json!(id);
        }
        writeln!(input, "{request}").unwrap();
        if id == 0 {
            return Value::Null;
        }
        let mut s = String::new();
        output.read_line(&mut s).unwrap();
        let response: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(response["id"], id);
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
    assert_eq!(list.len(), 3);
    let schema =
        list.iter().find(|t| t["name"] == "preview_edits").unwrap()["inputSchema"].to_string();
    for field in [
        "operations",
        "copy_task",
        "ensure_section",
        "position",
        "expected_marker",
        "task_ref",
        "best_effort",
    ] {
        assert!(schema.contains(field), "{field}")
    }
    let preview = call(
        3,
        "tools/call",
        json!({"name":"preview_edits","arguments":{"vault":"fixture","idempotency_key":"stdio","destination":{"path":"List.md","revision":content_revision(text)},"operations":[{"id":"add","op":"create_task","text":"Priority","heading_line":1,"position":{"kind":"first"}}]}}),
    );
    let receipt = &preview["structuredContent"];
    assert_eq!(receipt["status"], "preview");
    let args = json!({"proposal_id":receipt["proposal_id"]});
    for (id, name) in [(4, "apply_edits"), (5, "get_edit_status")] {
        let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(response["structuredContent"]["status"], "awaiting_approval");
    }
    drop(input);
    assert!(server.wait().unwrap().success());
    let review = Command::new(env!("CARGO_BIN_EXE_obsidian-writer"))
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
