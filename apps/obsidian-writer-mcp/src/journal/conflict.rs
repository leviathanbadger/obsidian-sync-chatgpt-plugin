use super::*;
use obsidian_edits::Policy;

/// Explanations contain planner diagnostics, never note text or property values.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Conflict {
    pub operation_id: Option<String>,
    pub code: String,
    pub reason: String,
    pub next_step: String,
}

impl Conflict {
    pub(super) fn skipped(preview: &Preview) -> Vec<Self> {
        preview
            .outcomes
            .iter()
            .filter(|item| item.status == "skipped")
            .map(|item| {
                Self::new(
                    Some(item.id.clone()),
                    item.reason.as_deref().unwrap_or("Unresolved operation"),
                )
            })
            .collect()
    }

    pub fn new(operation_id: Option<String>, reason: &str) -> Self {
        let (code, next) = match reason {
            "Overlapping edits or relocated anchor" => (
                "overlap",
                "Combine changes to the same target or separate conflicting operations",
            ),
            _ if reason.contains("operation_ref") => (
                "invalid_operation_ref",
                "Check get_edit_policy.operation_guide. Use the final values on creation or select an original block from writer discovery",
            ),
            "Property changed since discovery. Refresh get_note_properties" => (
                "property_changed",
                "Read get_note_properties and reconcile the affected field",
            ),
            "Stale patch. Reread and replan exact changes" => {
                ("stale_patch", "Reread the note and rebuild the exact patch")
            }
            "Idempotency key already used for another batch" => (
                "key_reused",
                "Check the original receipt before choosing a new key",
            ),
            "Reconcile interrupted save first"
            | "Reconcile Sync divergence first"
            | "Resolve pending Headless Sync first" => (
                "recovery_required",
                "Stop submitting edits and request local reconciliation",
            ),
            "Approval queue full. Review or deny pending edits" => (
                "queue_full",
                "Inspect list_edit_queue and wait for an available slot",
            ),
            _ if reason.contains("marker") => (
                "marker_changed",
                "Check the current task and expected marker",
            ),
            _ if reason.contains("mbiguous") || reason.contains("Duplicate native") => (
                "ambiguous_target",
                "Rediscover the target and verify its identity",
            ),
            _ if reason.contains("snapshot")
                || reason.contains("revision")
                || reason.contains("Refresh")
                || reason.contains("identity") =>
            {
                (
                    "stale_input",
                    "Refresh the affected inputs and verify the requested change",
                )
            }
            _ => (
                "rejected",
                "Review the diagnostic and correct the request before retrying",
            ),
        };
        Self {
            operation_id,
            code: code.into(),
            reason: reason.into(),
            next_step: next.into(),
        }
    }

    pub fn error(reason: &'static str) -> rmcp::ErrorData {
        rmcp::ErrorData::invalid_params(reason, Some(serde_json::json!(Self::new(None, reason))))
    }
}

impl Config {
    /// Dry-run the same compiler with best-effort isolation, without issuing
    /// a proposal or changing the requested transaction's failure policy.
    pub fn conflicts(&self, mut request: Request) -> Vec<Conflict> {
        let check = || -> Result<Vec<Conflict>> {
            let _guard = self.lock()?;
            request.validate()?;
            request.failure_policy = Policy::BestEffort;
            let (batch, _) = self.compile(request)?;
            Ok(Conflict::skipped(&self.plan(&batch)?.preview))
        };
        check().unwrap_or_else(|reason| vec![Conflict::new(None, reason)])
    }
}
