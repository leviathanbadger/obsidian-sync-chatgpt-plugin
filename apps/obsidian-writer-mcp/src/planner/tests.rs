use super::*;
use crate::Conflict;
use serde_json::{Value, json};

#[tokio::test]
async fn busy_submission_returns_a_tool_error_over_http() {
    let (_dir, mut cfg) = crate::tests::fixture();
    cfg.tunnel_session = true;
    let id = cfg
        .preview(crate::tests::request(&cfg))
        .unwrap()
        .proposal_id;
    let _lock = cfg.lock().unwrap();
    let request = json!({
        "jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"apply_edits", "arguments":{"vault":cfg.vault,"proposal_id":id}}
    });
    let planner = Planner(Arc::new(BTreeMap::from([(cfg.vault.clone(), cfg)])));
    let service: StreamableHttpService<Planner, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(planner.clone()),
        Default::default(),
        http_config(),
    );
    let request = Request::post("http://127.0.0.1:8766/mcp")
        .header("host", "127.0.0.1:8766")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(request.to_string()))
        .unwrap();
    let response = service.handle(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(Body::new(response.into_body()), 8192)
        .await
        .unwrap();
    let reply: Value = serde_json::from_slice(&body).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["isError"], true, "{reply}");
    let error = &result["structuredContent"]["error"];
    assert_eq!(error["code"], "writer_busy");
    assert_eq!(error["retry_after_seconds"], 2);
}

#[test]
fn gateway_preserves_writer_state_in_structured_and_text_errors() {
    for (reason, code, number, delay) in [
        ("Writer busy", "writer_busy", -32041, Some(2)),
        (
            "Resolve pending Headless Sync first",
            "sync_pending",
            -32042,
            Some(5),
        ),
        (
            "Reconcile interrupted save first",
            "recovery_required",
            -32043,
            None,
        ),
    ] {
        let mut rpc = Conflict::error(reason);
        if code != "writer_busy" {
            rpc.data.as_mut().unwrap()["blocking_proposal_id"] = json!("previous");
        }
        let mut expected = rpc.data.clone().unwrap();
        expected["rpc_code"] = json!(number);
        let CallToolResponse::Complete(result) = gateway_error(rpc).unwrap() else {
            panic!("expected a completed tool error");
        };
        let result = serde_json::to_value(result).unwrap();
        assert_eq!(result["isError"], true);
        let payload = &result["structuredContent"];
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *payload);
        assert_eq!(payload["error"], expected);
        assert_eq!(payload["error"]["code"], code);
        assert_eq!(payload["error"]["retryable"], delay.is_some());
        assert_eq!(
            payload["error"].get("retry_after_seconds"),
            delay.map(|d| json!(d)).as_ref()
        );
    }
}

#[test]
fn gateway_leaves_other_rpc_errors_intact() {
    let invalid = Conflict::error("Invalid request");
    assert_eq!(gateway_error(invalid.clone()).unwrap_err(), invalid);
    let missing = ErrorData::new(ErrorCode(-32041), "no details", None);
    assert_eq!(gateway_error(missing.clone()).unwrap_err(), missing);
}
