//! Convert comment failures to tool results, including parameter errors
//! rejected by the router before a handler can run. Never echo input data.
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult};
use serde_json::{Value, json};

pub(super) fn comment_tool(name: &str) -> bool {
    matches!(
        name,
        "create_comment"
            | "get_comment"
            | "update_comment"
            | "delete_comment"
            | "reattach_comment"
            | "list_comments"
            | "list_orphan_comments"
            | "list_comment_changes"
    )
}

fn error(code: &str, message: &str, retryable: bool) -> Value {
    json!({"error":{"code":code,"message":message,"retryable":retryable}})
}

fn invalid(field: &str, why: &str) -> Value {
    let mut value = error("invalid_field", why, false);
    value["error"]["field"] = field.into();
    value
}

fn limit(field: &str, actual: u64, allowed: u64, unit: &str) -> Value {
    let mut value = invalid(field, "Reduce the value to the allowed limit.");
    let e = &mut value["error"];
    e["code"] = "limit_exceeded".into();
    e["actual"] = actual.into();
    e["limit"] = allowed.into();
    e["unit"] = unit.into();
    value
}

pub(super) fn validate(request: &CallToolRequestParams, comments: bool) -> Option<CallToolResult> {
    let name = request.name.as_ref();
    let args = request.arguments.as_ref()?;
    let fail = |v| Some(CallToolResult::structured_error(v));
    if !comments {
        if args
            .get("analysis_offset")
            .is_some_and(|v| !v.is_null() && !v.is_u64())
        {
            return fail(invalid("analysis_offset", "Use a nonnegative integer."));
        }
        return None;
    }
    for (field, max) in [
        ("source", 128),
        ("title", 256),
        ("body", obsidian_search::comments::MAX_BODY),
        ("idempotency_key", 128),
    ] {
        let Some(text) = args.get(field).and_then(Value::as_str) else {
            continue;
        };
        if text.len() > max {
            return fail(limit(field, text.len() as u64, max as u64, "utf8_bytes"));
        }
        if text.trim().is_empty() {
            return fail(invalid(field, "Supply nonblank text."));
        }
        if text
            .chars()
            .any(|c| c.is_control() && !(field == "body" && matches!(c, '\n' | '\r' | '\t')))
        {
            return fail(invalid(
                field,
                if field == "body" {
                    "Remove control characters."
                } else {
                    "Use a single line without control characters."
                },
            ));
        }
    }
    for (field, max) in [
        ("offset", u64::MAX),
        ("analysis_offset", u64::MAX),
        ("max_wait_seconds", 30),
        (
            "limit",
            if name == "list_comment_changes" {
                100
            } else {
                16
            },
        ),
    ] {
        let Some(value) = args.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(number) = value.as_u64() else {
            return fail(invalid(field, "Use a nonnegative integer."));
        };
        if field == "limit" && number == 0 {
            return fail(invalid(field, "Use a positive page size."));
        }
        if number > max {
            return fail(limit(
                field,
                number,
                max,
                if field == "max_wait_seconds" {
                    "seconds"
                } else {
                    "items"
                },
            ));
        }
    }
    let required: &[&str] = match name {
        "create_comment" => &["vault", "path", "source", "title", "body"],
        "reattach_comment" => &["vault", "comment_id", "path"],
        "update_comment" | "get_comment" | "delete_comment" => &["vault", "comment_id"],
        _ => &["vault"],
    };
    for field in required {
        if !args
            .get(*field)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return fail(invalid(field, "Supply a nonblank string."));
        }
    }
    None
}

// The underlying reader still shares string errors across tools. Translate
// known domain failures here, keeping serialization and private paths out
// of the wire contract. Unknown decoder errors get a fixed, safe message.
fn classify(message: &str) -> Value {
    match message {
        "Note already has 64 comments" => limit("path", 65, 64, "comments"),
        "Vault comment limit reached" => limit("vault", 4097, 4096, "comments"),
        "Vault comment storage limit reached" => error("storage_limit", message, false),
        "Unknown comment in this vault" => error("comment_not_found", message, false),
        "Entry not found or inaccessible" => error("note_not_found", message, false),
        "Revision mismatch" => error("revision_conflict", message, false),
        "Only confirmed orphan comments can be reattached" => error("not_orphan", message, false),
        "Idempotency key already used for a different create request" => {
            error("idempotency_conflict", message, false)
        }
        "Comment has changed. Read it again before editing."
        | "Note or comment changed while waiting. Refresh before retrying."
        | "Comment changed during the read. Refresh before retrying." => error(
            "version_conflict",
            "Comment changed. Read the latest version before continuing.",
            false,
        ),
        "analysis_offset requires include_analysis" => invalid("analysis_offset", message),
        "analysis_snapshot requires include_analysis" => invalid("analysis_snapshot", message),
        "Positive max_wait_seconds requires include_analysis" => {
            invalid("max_wait_seconds", message)
        }
        "Expected a Markdown note"
        | "Use a relative path with / separators and no hidden or parent components" => {
            invalid("path", message)
        }
        "Use 1 to 16 comment_ids without a path" => invalid("comment_ids", message),
        "Supply a title, body or source to update" => error("no_changes_supplied", message, false),
        s if s.starts_with("Unknown vault.") => error("unknown_vault", s, false),
        s if s.starts_with("Comments are disabled") => error("comments_disabled", s, false),
        s if s.starts_with("Comment snapshot changed")
            || s.starts_with("Analysis snapshot changed") =>
        {
            error("snapshot_changed", s, false)
        }
        s if s.starts_with("Comment cursor expired") => error("cursor_expired", s, false),
        s if s.starts_with("Comment save could not be confirmed") => {
            error("commit_unconfirmed", s, false)
        }
        s if s.starts_with("Comment storage unavailable") => error("storage_unavailable", s, true),
        s if s.starts_with("Vault data temporarily unavailable")
            || s.starts_with("Expected a current indexed")
            || s.starts_with("Image descriptions unavailable") =>
        {
            error("vault_unavailable", s, true)
        }
        s if s.starts_with("Too many waiting requests") || s == "Comment queue busy" => {
            error("busy", s, true)
        }
        _ => error(
            "invalid_argument",
            "Check required fields, types and supported comment options.",
            false,
        ),
    }
}

type Response = Result<CallToolResponse, rmcp::ErrorData>;
pub(super) fn normalize(
    response: Response,
    comments: bool,
    keyed_create: Option<bool>,
) -> Response {
    let message = match &response {
        Ok(CallToolResponse::Complete(result)) if result.is_error == Some(true) => result
            .content
            .first()
            .and_then(|v| v.as_text())
            .map_or("", |t| t.text.as_str()),
        Err(_) if comments => "",
        _ => return response,
    };
    if comments
        || message.ends_with(" requires include_analysis")
        || message.starts_with("Analysis snapshot changed")
        || message.starts_with("Comment changed during the read")
    {
        let mut failure = classify(message);
        // A sync transition after persistence can also conceal a successful
        // create. Only a keyed replay is safe when the outcome is ambiguous.
        if let Some(keyed) = keyed_create
            && matches!(
                failure["error"]["code"].as_str(),
                Some("commit_unconfirmed" | "vault_unavailable")
            )
        {
            failure["error"]["retryable"] = keyed.into();
            failure["error"]["message"] = if keyed {
                "Retry with the same idempotency key and identical arguments."
            } else {
                "The create may have succeeded. Check list_comments before retrying."
            }
            .into();
        }
        return Ok(CallToolResult::structured_error(failure).into());
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_arguments_have_safe_bounded_diagnostics() {
        for (field, value) in [
            ("offset", json!(-1)),
            ("title", json!("line\nbreak")),
            ("source", json!("é".repeat(65))),
            ("max_wait_seconds", json!(31)),
        ] {
            let request =
                serde_json::from_value(json!({"name":"create_comment","arguments":{field:value}}))
                    .unwrap();
            let result = validate(&request, true)
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(result["error"]["field"], field);
            assert_eq!(result["error"]["retryable"], false);
            if field == "source" {
                assert_eq!(result["error"]["actual"], 130);
                assert_eq!(result["error"]["limit"], 128);
            }
        }
        assert_eq!(
            classify("Comment storage unavailable.")["error"]["retryable"],
            true
        );
        assert!(
            !classify("unexpected usize private input")
                .to_string()
                .contains("usize")
        );
    }
}
