//! Route operations before invoking the single-note semantic compiler. Never
//! reinterpret a block selector or operation reference in another document.
use crate::workspace::{Config, Inputs, Plan};
use obsidian_edits::{
    Batch, Note, Policy, Result,
    request::{Request, Resolution},
};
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
            variant["properties"]["atomic_group"] = json!({
                "type":"string", "minLength":1, "maxLength":80, "pattern":"^[A-Za-z0-9._-]+$",
                "description":"Optional case-sensitive group ID. Under best_effort, if any member is skipped, all members are skipped, even across notes. Unchanged counts as success. No effect under all_or_nothing."
            });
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
        if fields.contains_key("atomic_groups") {
            return Err("Set atomic_group on individual operations");
        }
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
        for (path, mut operations) in groups {
            let mut atomic_groups = BTreeMap::new();
            for op in &mut operations {
                if let Some(group) = op.as_object_mut().unwrap().remove("atomic_group") {
                    let group = group.as_str().filter(|id| obsidian_edits::valid_id(id))
                        .ok_or("Invalid atomic_group. Use 1-80 ASCII letters, digits, dots, underscores or hyphens")?;
                    let id = op["id"].as_str().ok_or("Expected operation ID")?;
                    atomic_groups.insert(id.to_owned(), group.to_owned());
                }
            }
            let revision = revisions
                .remove(&path)
                .ok_or("Supply a pinned revision once per destination path")?;
            let mut file = header.clone();
            file["destination"] = json!({"path":path,"revision":revision});
            file["operations"] = Value::Array(operations);
            let mut request: Request = serde_json::from_value(file).map_err(
                |_| "Invalid proposal fields or operation. See get_edit_policy.operation_guide",
            )?;
            if request
                .operations
                .iter()
                .any(|op| !ids.insert(op.id().to_owned()))
            {
                return Err("Operation IDs must be unique across all files");
            }
            request.atomic_groups = atomic_groups;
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

pub(crate) type Compiled = (Batch, Resolution, Plan);

pub(crate) struct Draft {
    pub batch: Batch,
    pub resolution: Resolution,
    pub plan: Plan,
    // Only best-effort files with groups can need another pass. Never read
    // a newer revision from disk halfway through group resolution.
    replay: Option<Inputs>,
}

impl Draft {
    fn finish(self) -> Compiled {
        (self.batch, self.resolution, self.plan)
    }
}

impl Config {
    #[cfg(test)]
    pub fn compile(&self, request: Request) -> Result<Compiled> {
        Ok(self.compile_files([&request])?.remove(0))
    }

    pub(crate) fn compile_files<'a>(
        &self,
        requests: impl IntoIterator<Item = &'a Request>,
    ) -> Result<Vec<Compiled>> {
        let mut drafts = requests
            .into_iter()
            .map(|request| self.draft(request.clone(), true))
            .collect::<Result<Vec<_>>>()?;
        self.resolve_groups(&mut drafts, BTreeMap::new())?;
        Ok(drafts.into_iter().map(Draft::finish).collect())
    }

    pub(crate) fn draft(&self, request: Request, persist: bool) -> Result<Draft> {
        let (batch, resolution, inputs) = self.resolve_inputs(request, persist)?;
        let replay = (batch.failure_policy == Policy::BestEffort
            && !resolution.atomic_groups.is_empty())
        .then(|| inputs.clone());
        let plan = self.plan_captured(&batch, inputs)?;
        Ok(Draft {
            batch,
            resolution,
            plan,
            replay,
        })
    }

    /// Freeze failures, then rebuild affected files from their captured inputs.
    /// Removing a producer can break an operation_ref in another group. Every
    /// replay permanently skips at least one more operation (64 total at most).
    pub(crate) fn resolve_groups(
        &self,
        drafts: &mut [Draft],
        mut failed: BTreeMap<String, String>,
    ) -> Result<()> {
        loop {
            for draft in drafts.iter().filter(|d| d.replay.is_some()) {
                for outcome in &draft.plan.preview.outcomes {
                    if outcome.status == "skipped"
                        && let Some(group) = draft.resolution.atomic_groups.get(&outcome.id)
                    {
                        failed
                            .entry(group.clone())
                            .or_insert_with(|| outcome.id.clone());
                    }
                }
            }
            let mut changed = false;
            for draft in drafts.iter_mut() {
                let Some(inputs) = &draft.replay else {
                    continue;
                };
                let groups = &draft.resolution.atomic_groups;
                let blocker = |id: &str| {
                    let group = groups.get(id)?;
                    Some((group, failed.get(group)?))
                };
                let outcomes = &draft.plan.preview.outcomes;
                if !outcomes
                    .iter()
                    .any(|o| o.status != "skipped" && blocker(&o.id).is_some())
                {
                    continue;
                }
                for (op, outcome) in draft.batch.operations.iter_mut().zip(outcomes) {
                    // Keep the original diagnostic and never resurrect the other
                    // side of an overlap just because its peer was rolled back.
                    if outcome.status == "skipped" {
                        op.skip(
                            outcome
                                .reason
                                .clone()
                                .unwrap_or_else(|| "Unresolved operation".into()),
                        );
                    } else if let Some((group, id)) = blocker(&outcome.id) {
                        op.skip(format!(
                            "Atomic group {group} skipped because operation {id} failed"
                        ));
                    }
                }
                draft.plan = self.plan_captured(&draft.batch, inputs.clone())?;
                changed = true;
            }
            if !changed {
                return Ok(());
            }
        }
    }
}
