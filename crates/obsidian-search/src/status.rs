use std::time::{Duration, Instant, SystemTime};

/// Availability of one embed's caption in the current search index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DescriptionStatus {
    Ready,
    Disabled,
    /// The live note revision has not been indexed yet.
    NotIndexed,
    /// Missing, unsupported, excluded, or beyond the per-note limit.
    Skipped,
    Pending,
    /// The worker will retry this failure.
    Failed,
    /// No further requests for this unchanged image job.
    FailedPermanently,
}

#[derive(Default)]
pub struct ImageProgress {
    pub pending: usize,
    pub failed: usize,
    pub failed_permanently: usize,
    pub skipped: usize,
    pub last_error: Option<String>,
    pub next_retry: Option<SystemTime>,
}

/// Per-vault progress of the local reader. No remote Sync state is inferred.
#[derive(Clone, Debug)]
pub struct IndexStatus {
    pub last_scan_at: SystemTime,
    pub last_complete_scan_at: Option<SystemTime>,
    pub last_audit_at: Option<SystemTime>,
    pub generation: u64,
    pub eligible_files: usize,
    pub markdown_notes: usize,
    pub image_activity: obsidian_images::Activity,
    pub failures: usize,
    pub image_analysis: bool,
    pub image_references: usize,
    pub image_descriptions: usize,
    /// Digest of the indexed paths and bytes, for comparison with a Headless export.
    pub revision: String,
    finished: Instant,
}

impl IndexStatus {
    pub(crate) fn after_scan(
        previous: Option<&Self>,
        eligible_files: usize,
        failures: usize,
        audit: bool,
        changed: bool,
        revision: String,
    ) -> Self {
        let now = SystemTime::now();
        let mut status = Self {
            last_scan_at: now,
            last_complete_scan_at: previous.and_then(|s| s.last_complete_scan_at),
            last_audit_at: previous.and_then(|s| s.last_audit_at),
            generation: previous.map_or(0, |s| s.generation),
            eligible_files,
            markdown_notes: 0,
            image_activity: previous.map(|s| s.image_activity).unwrap_or_default(),
            failures,
            image_analysis: false,
            image_references: 0,
            image_descriptions: 0,
            revision,
            finished: Instant::now(),
        };
        if failures == 0 {
            if changed || previous.is_none_or(|s| s.failures > 0) {
                status.generation += 1;
            }
            status.last_complete_scan_at = Some(now);
            if audit {
                status.last_audit_at = Some(now);
            }
        }
        status
    }

    /// Use a monotonic clock so a wall clock adjustment cannot hide a stalled scan.
    pub fn stalled(&self) -> bool {
        self.finished.elapsed() >= Duration::from_secs(60)
    }

    pub fn stale(&self) -> bool {
        self.failures > 0 || self.stalled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_watcher_cannot_report_fresh_forever() {
        let mut status = IndexStatus::after_scan(None, 0, 0, true, false, String::new());
        assert!(!status.stale());
        status.failures = 1;
        assert!(status.stale());
        assert!(!status.stalled());
        status.failures = 0;
        status.finished -= Duration::from_secs(61);
        assert!(status.stale());
        assert!(status.stalled());
    }
}
