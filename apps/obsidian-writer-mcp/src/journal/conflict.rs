use super::*;
use crate::workspace::{PATCH_DISABLED, PROPERTY_DENIED};
use obsidian_edits::Policy;

/// Explanations contain planner diagnostics, never note text or property values.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Conflict {
    pub operation_id: Option<String>,
    pub code: String,
    pub reason: String,
    pub next_step: String,
}

#[derive(Debug)]
pub struct SubmissionError {
    pub reason: &'static str,
    pub(super) blocker: Option<String>,
}

impl From<&'static str> for SubmissionError {
    fn from(reason: &'static str) -> Self {
        Self {
            reason,
            blocker: None,
        }
    }
}

impl SubmissionError {
    pub fn into_rpc(self) -> rmcp::ErrorData {
        use rmcp::model::ErrorCode;
        let issue = Conflict::new(None, self.reason);
        let (code, delay) = match issue.code.as_str() {
            "writer_busy" => (ErrorCode(-32041), Some(2)),
            "sync_pending" => (ErrorCode(-32042), Some(5)),
            "recovery_required" => (ErrorCode(-32043), None),
            _ => {
                return rmcp::ErrorData::invalid_params(
                    self.reason,
                    Some(serde_json::json!(issue)),
                );
            }
        };
        let mut data = serde_json::json!(issue);
        data["retryable"] = delay.is_some().into();
        let mut message = format!("{}: {}. {}", issue.code, self.reason, issue.next_step);
        if let Some(seconds) = delay {
            data["retry_after_seconds"] = seconds.into();
            message.push_str(&format!(". Retry after {seconds}s"));
        }
        if let Some(id) = self.blocker {
            data["blocking_proposal_id"] = id.into();
        }
        rmcp::ErrorData::new(code, message, Some(data))
    }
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
            POLICY_CHANGED => (
                "policy_changed",
                "Check get_edit_policy, refresh the affected notes and create a new preview with a fresh key",
            ),
            PROPERTY_DENIED => (
                "property_denied",
                "Remove this operation or use an allowed property. Check both keys for a rename",
            ),
            PATCH_DISABLED => (
                "patch_disabled",
                "Remove this patch or replace it with a permitted semantic edit",
            ),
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
            "Writer busy" => (
                "writer_busy",
                "Wait and retry the same request. For apply_edits check get_edit_status first and retry only a preview",
            ),
            "Resolve pending Headless Sync first" => (
                "sync_pending",
                "Wait for verification of the blocking proposal. Check get_edit_status and retry only the original preview",
            ),
            "Reconcile interrupted save first"
            | "Reconcile Sync divergence first"
            | "Reconcile uncertain Headless Sync first" => (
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
        SubmissionError::from(reason).into_rpc()
    }
}

impl Config {
    /// Dry-run the same compiler with best-effort isolation, without issuing
    /// a proposal or changing the requested transaction's failure policy.
    pub fn conflicts(&self, mut request: Request) -> Result<Vec<Conflict>> {
        // Validate the original size, IDs and destination before filtering.
        if let Err(reason) = request
            .validate()
            .and_then(|_| self.check_destination(&request))
        {
            return Ok(vec![Conflict::new(None, reason)]);
        }
        let mut issues = Vec::new();
        let mut order = BTreeMap::new();
        request.operations.retain(|edit| {
            order.insert(edit.id().to_owned(), order.len());
            if let Err(reason) = self.check_edit_permission(edit) {
                issues.push(Conflict::new(Some(edit.id().to_owned()), reason));
                return false;
            }
            true
        });
        if request.operations.is_empty() {
            return Ok(issues);
        }

        // Plan permitted edits together so anchors and overlaps still interact.
        // A batch-wide failure must not erase the policy findings.
        request.failure_policy = Policy::BestEffort;
        match self.compile_inputs(request, false) {
            Ok((_, _, plan)) => {
                let skipped = Conflict::skipped(&plan.preview);
                if issues.is_empty() {
                    return Ok(skipped);
                }
                issues.extend(skipped);
                issues
                    .sort_by_key(|issue| issue.operation_id.as_ref().and_then(|id| order.get(id)));
            }
            Err(reason) => issues.push(Conflict::new(None, reason)),
        }
        Ok(issues)
    }
}
