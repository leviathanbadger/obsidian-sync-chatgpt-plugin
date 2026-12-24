//! Route operations before invoking the single-note semantic compiler. Never
//! reinterpret a block selector or operation reference in another document.
use obsidian_edits::{Note, Result, request::Request};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

pub(crate) const MAX_FILES: usize = 8;

#[derive(Deserialize)]
#[serde(transparent)]
pub(crate) struct ProposalInput(pub Value);

impl JsonSchema for ProposalInput {
    fn schema_name() -> Cow<'static, str> {
        "EditProposal".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = Request::json_schema(generator);
        let fields = schema.as_object_mut().expect("request object");
        fields
            .get_mut("required")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .retain(|v| v != "destination");
        let props = fields.get_mut("properties").unwrap();
        props["destination"]["description"] = json!(
            "Optional default note with path and revision. Without it every operation needs path. Pin each distinct path once with revision. Up to 8 existing notes in one vault share one decision and upload. best_effort may skip operations at planning. Sync delivery across devices is not atomic."
        );
        for variant in props["operations"]["items"]["oneOf"]
            .as_array_mut()
            .unwrap()
        {
            variant["properties"]["path"] = json!({"type":"string","description":"Override the default note with this exact vault-relative .md path. Required without a proposal destination. Operation references stay in this file."});
            variant["properties"]["revision"] = json!({"type":"string","description":"Pinned revision from list_edit_blocks. Supply once per path outside the default destination. Repeated revisions must agree."});
        }
        schema
    }
}

impl ProposalInput {
    pub fn split(self) -> Result<Vec<Request>> {
        if serde_json::to_vec(&self.0)
            .map_err(|_| "Invalid proposal")?
            .len()
            > 65536
        {
            return Err("Request exceeds 64 KiB");
        }
        let mut header = self.0;
        let fields = header.as_object_mut().ok_or("Expected a proposal object")?;
        let default: Option<Note> = fields
            .remove("destination")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Expected destination with path and revision")?;
        let Some(Value::Array(operations)) = fields.remove("operations") else {
            return Err("Expected operations");
        };
        if !(1..=64).contains(&operations.len()) {
            return Err("Use 1-64 operations across the proposal");
        }
        let mut revisions = BTreeMap::new();
        if let Some(note) = &default {
            revisions.insert(note.path.clone(), note.revision.clone());
        }
        let mut groups = Vec::<(String, Vec<Value>)>::new();
        for mut op in operations {
            let fields = op.as_object_mut().ok_or("Expected operation object")?;
            let path = match fields.remove("path") {
                None => default
                    .as_ref()
                    .ok_or("Each operation needs path when destination is omitted")?
                    .path
                    .clone(),
                Some(Value::String(path)) => path,
                _ => return Err("Expected operation path as a string"),
            };
            if let Some(rev) = fields.remove("revision") {
                let rev = rev
                    .as_str()
                    .ok_or("Expected operation revision as a string")?;
                if revisions
                    .insert(path.clone(), rev.into())
                    .is_some_and(|old| old != rev)
                {
                    return Err("Conflicting revisions for the same destination path");
                }
            }
            if let Some((_, items)) = groups.iter_mut().find(|(p, _)| p == &path) {
                items.push(op);
            } else {
                if groups.len() == MAX_FILES {
                    return Err("At most eight destination notes per proposal");
                }
                groups.push((path, vec![op]));
            }
        }
        let mut ids = BTreeSet::new();
        let mut result = Vec::new();
        for (path, operations) in groups {
            let revision = revisions
                .remove(&path)
                .ok_or("Supply a pinned revision once per destination path")?;
            let mut file = header.clone();
            file["destination"] = json!({"path":path,"revision":revision});
            file["operations"] = Value::Array(operations);
            let request: Request = serde_json::from_value(file).map_err(
                |_| "Invalid proposal fields or operation. See get_edit_policy.operation_guide",
            )?;
            if request
                .operations
                .iter()
                .any(|op| !ids.insert(op.id().to_owned()))
            {
                return Err("Operation IDs must be unique across all files");
            }
            result.push(request);
        }
        if result.len() > 1
            && result.iter().any(|r| {
                r.sources
                    .values()
                    .any(|s| result.iter().any(|d| d.destination.path == s.path))
            })
        {
            return Err("A read-only source cannot also be edited in the same proposal");
        }
        Ok(result)
    }
}
