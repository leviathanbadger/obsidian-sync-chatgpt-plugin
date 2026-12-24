//! ChatGPT can display an array of unknowns for a tagged oneOf. Advertise a
//! concrete object at the Gateway boundary only. The strict Rust request type
//! still validates every call and supplies both the fields and the usage guide.
use rmcp::model::JsonObject;
use serde_json::{Value, json};

fn operations(schema: &JsonObject) -> &[Value] {
    schema["properties"]["operations"]["items"]["oneOf"]
        .as_array()
        .expect("tagged edit variants")
}

fn signature(variant: &Value) -> String {
    let op = variant["properties"]["op"]["const"].as_str().unwrap();
    let required = variant["required"].as_array().unwrap();
    let mut fields = Vec::new();
    let mut optional = Vec::new();
    for name in variant["properties"].as_object().unwrap().keys() {
        if matches!(
            name.as_str(),
            "op" | "id" | "path" | "revision" | "atomic_group"
        ) {
            continue;
        }
        if required.iter().any(|v| v == name) {
            fields.push(name.clone());
        } else {
            optional.push(format!("{name}?"));
        }
    }
    fields.extend(optional);
    format!("{op}({})", fields.join(", "))
}

pub(super) fn guide(schema: &JsonObject) -> Vec<String> {
    let mut lines = vec![
        "Each operation has op, globally unique id, optional path and revision, and the fields below. ? marks optional fields. Omit path to use destination. Otherwise specify path on every operation and pin each file with revision once.".into(),
        "Optional atomic_group on any operation uses the same syntax as id. Under best_effort, one skipped member skips the entire group across notes. Unchanged counts as success. The default all_or_nothing still requires every operation.".into(),
        "Select original blocks by block_ref, block_id or unique content_hash. Add content_hash to pin a subtree. copy_task.target selects an original task in its named source.".into(),
        "Use operation_ref as the only selector for a successful earlier result in this file. Only update_section and move_section accept target.operation_ref. All other targets, split_list.before and merge_lists.second and separator require original blocks.".into(),
        "ensure_section, update_section and move_section return a section. Removals return no target. create_task, copy_task, move_task and update_task return a task. insert_block, update_block and move_block return a paragraph or list. split_list returns the second list and merge_lists the combined list.".into(),
        "Use section results as section destinations or heading siblings. Use task results as parent tasks or task siblings. Use paragraph/list results as block siblings and list results as list destinations. Root, first and last take no selector.".into(),
        r#"For destination use {"kind":"root"} or kind section, list or task with selector fields alongside kind. Use root or section for headings and blocks. copy_task.source is a sources alias."#.into(),
        r#"For position use {"kind":"first"} or {"kind":"last"}, or kind before or after with sibling selector fields alongside kind."#.into(),
        r#"For block use {"kind":"paragraph","text":"Example"} or {"kind":"list","tasks":[{"text":"Example","marker":" "}]}. Use one character per checkbox marker."#.into(),
    ];
    for variant in operations(schema) {
        let mut line = signature(variant);
        if let Some(help) = variant["description"].as_str() {
            line.push_str(" — ");
            line.push_str(help);
        }
        lines.push(line);
    }
    lines
}

pub(super) fn for_gateway(schema: &mut JsonObject) {
    let items = tagged(operations(schema), "op", &schema["$defs"]);
    schema["properties"]["operations"]["items"] = items;
    schema.remove("$defs");
}

// Keep shared required fields on the object and document the others in
// the generated signatures. Section targets allow one extra selector.
fn tagged(variants: &[Value], tag: &str, defs: &Value) -> Value {
    let mut fields = JsonObject::new();
    let mut names = Vec::new();
    for variant in variants {
        let properties = variant["properties"].as_object().unwrap();
        names.push(properties[tag]["const"].clone());
        for (key, value) in properties {
            if key == "target" && properties[tag]["const"] == "update_section" {
                fields.insert(key.clone(), field(value, defs));
            } else if key != tag {
                fields
                    .entry(key.clone())
                    .or_insert_with(|| field(value, defs));
            }
        }
    }
    let mut discriminator = json!({"type":"string","enum":names});
    if tag == "op" {
        let signatures = variants
            .iter()
            .map(signature)
            .collect::<Vec<_>>()
            .join("; ");
        discriminator["description"] = json!(format!(
            "Include id and these fields (? optional). {signatures}"
        ));
    }
    fields.insert(tag.to_owned(), discriminator);
    let required = if tag == "op" {
        vec!["op", "id"]
    } else {
        vec!["kind"]
    };
    json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
}

fn field(input: &Value, defs: &Value) -> Value {
    // serde_json::Value deliberately accepts any JSON value, including null.
    if input == true {
        return json!({"description":"Typed JSON property value. Null is distinct from removal."});
    }
    let mut node = input;
    if let Some(options) = node["anyOf"].as_array() {
        node = options.iter().find(|o| o["type"] != "null").unwrap();
    }
    if let Some(name) = node["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
    {
        node = &defs[name];
    }
    let mut result = if let Some(variants) = node["oneOf"].as_array() {
        tagged(variants, "kind", defs)
    } else {
        let mut object = node.clone();
        if let Some(types) = node["type"].as_array() {
            object["type"] = types.iter().find(|t| **t != "null").unwrap().clone();
        }
        // IndexMut would insert a null properties keyword on every scalar.
        if let Some(fields) = object.get_mut("properties").and_then(Value::as_object_mut) {
            for value in fields.values_mut() {
                *value = field(value, defs);
            }
        }
        if let Some(items) = object.get_mut("items") {
            *items = field(items, defs);
        }
        object
    };
    if let Some(description) = node.get("description") {
        result["description"] = description.clone();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PolicyQuery, Request, tests::fixture};

    fn check_properties(schema: &Value) {
        if let Some(fields) = schema.get("properties") {
            for field in fields
                .as_object()
                .expect("properties must be an object")
                .values()
            {
                check_properties(field);
            }
        }
        for key in ["items", "additionalProperties"] {
            if let Some(child) = schema.get(key) {
                check_properties(child);
            }
        }
    }

    #[test]
    fn gateway_has_concrete_fields_and_a_per_vault_guide_for_every_op() {
        let (_dir, mut cfg) = fixture();
        cfg.tunnel_session = true;
        for patches in [false, true] {
            cfg.allow_patches = patches;
            let policy = cfg
                .edit_policy(PolicyQuery {
                    vault: cfg.vault.clone(),
                    path: None,
                })
                .unwrap();
            let help = policy.operation_guide.join("\n");
            assert!(help.contains("atomic_group"));
            assert_eq!(help.contains("patch("), patches);
            assert!(help.contains("create_task(destination, text, marker?, position?)"));
            assert!(
                help.contains("Only update_section and move_section accept target.operation_ref")
            );
            let router = cfg.exposed_tools();
            for name in ["preview_edits", "check_edit_conflicts"] {
                let route = router.get(name).unwrap();
                let strict = &route.input_schema;
                let mut gateway = (**strict).clone();
                for_gateway(&mut gateway);
                assert!(
                    !gateway["required"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|key| key == "destination")
                );
                let serialized = serde_json::to_string(&gateway).unwrap();
                for unsupported in ["$ref", "$defs", "oneOf", "anyOf", "allOf"] {
                    assert!(!serialized.contains(unsupported), "{unsupported}");
                }
                let item = &gateway["properties"]["operations"]["items"];
                check_properties(item);
                assert_eq!(item["type"], "object");
                assert_eq!(item["required"], json!(["op", "id"]));
                let fields = &item["properties"];
                assert_eq!(fields["atomic_group"]["type"], "string");
                assert!(gateway["properties"].get("atomic_groups").is_none());
                let ops = fields["op"]["enum"].as_array().unwrap();
                assert_eq!(ops.len(), operations(strict).len());
                assert_eq!(ops.contains(&json!("patch")), patches);
                assert_eq!(fields.get("old_lines").is_some(), patches);
                for v in operations(strict) {
                    assert!(ops.contains(&v["properties"]["op"]["const"]));
                    assert!(help.contains(&signature(v)));
                    let op = v["properties"]["op"]["const"].as_str().unwrap();
                    for name in ["target", "before", "second", "separator"] {
                        if let Some(selector) = v["properties"].get(name) {
                            assert_eq!(
                                field(selector, &strict["$defs"])["properties"]
                                    .get("operation_ref")
                                    .is_some(),
                                name == "target" && matches!(op, "update_section" | "move_section"),
                                "{op}.{name}"
                            );
                        }
                    }
                    for key in v["properties"].as_object().unwrap().keys() {
                        assert!(fields.get(key).is_some(), "{key}");
                    }
                }
                assert_eq!(fields["path"]["type"], "string");
                assert_eq!(fields["revision"]["type"], "string");
                assert_eq!(
                    fields["target"]["properties"]["block_ref"]["type"],
                    "string"
                );
                assert_eq!(
                    fields["target"]["properties"]["operation_ref"]["type"],
                    "string"
                );
                for key in ["before", "second", "separator"] {
                    assert!(fields[key]["properties"].get("operation_ref").is_none());
                }
                assert_eq!(
                    fields["destination"]["properties"]["kind"]["enum"],
                    json!(["root", "section", "list", "task"])
                );
                assert_eq!(
                    fields["position"]["properties"]["kind"]["enum"],
                    json!(["first", "last", "before", "after"])
                );
                assert_eq!(
                    fields["block"]["properties"]["tasks"]["items"]["properties"]["text"]["type"],
                    "string"
                );
                let example = route
                    .description
                    .as_deref()
                    .unwrap()
                    .split_once("Example ")
                    .unwrap()
                    .1;
                let mut batch: Value = serde_json::from_str(example).unwrap();
                assert!(serde_json::from_value::<Request>(batch.clone()).is_ok());
                // The transport lists fields across all variants. The handler still
                // rejects unrelated fields and missing per-variant requirements.
                batch["operations"][0]["text"] = json!("invalid for copy_task");
                assert!(serde_json::from_value::<Request>(batch.clone()).is_err());
                let copy = batch["operations"][0].as_object_mut().unwrap();
                copy.remove("text");
                copy.remove("source");
                assert!(serde_json::from_value::<Request>(batch).is_err());
            }
        }
    }
}
