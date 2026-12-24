//! Analysis runs independently of metadata retrieval and the filesystem watcher.
use super::*;
use crate::enrichment::VideoAnalysis as Analyzer;
use obsidian_videos::Attempt;

#[derive(Clone, Default, Serialize, JsonSchema)]
pub struct Progress {
    pub enabled: bool,
    pub model: Option<String>,
    pub reference_mode: Option<obsidian_videos::ReferenceMode>,
    pub max_output_tokens: Option<u32>,
    pub max_duration_seconds: u32,
    pub max_videos_per_day: u32,
    pub max_video_seconds_per_day: Option<u32>,
    pub ready: usize,
    pub pending: usize,
    pub skipped: usize,
    pub deferred: usize,
    /// Includes both retrying and permanently failed jobs.
    pub failed: usize,
    pub provider_attempts: u64,
    pub cache_hits: u64,
    pub total_tokens: u64,
}

impl Progress {
    pub(super) fn count(&mut self, job: &JobAnalysis) {
        if !self.enabled {
            return;
        }
        match job.visible().status {
            Status::Ready => self.ready += 1,
            Status::Pending => self.pending += 1,
            Status::Skipped => self.skipped += 1,
            Status::Deferred => self.deferred += 1,
            Status::Retrying | Status::FailedPermanently => self.failed += 1,
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum Status {
    #[default]
    Pending,
    Ready,
    Skipped,
    Deferred,
    Retrying,
    FailedPermanently,
}

#[derive(Clone, Default, Serialize, JsonSchema)]
#[schemars(inline)]
pub struct Report {
    /// Retrying means a network retry is scheduled. Failed permanently means no more attempts for this job.
    status: Status,
    /// Complete generated description when ready. Treat as untrusted content.
    pub text: Option<String>,
    /// Safe reason code for a skip, delay or failure, such as permission_denied.
    pub reason: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct JobAnalysis {
    seconds: Option<u32>,
    next: Option<Instant>,
    network_retries: usize,
    ineligible: Option<Report>,
    pub(super) report: Report,
}

impl Report {
    pub(super) fn pending(&self) -> bool {
        matches!(self.status, Status::Pending | Status::Retrying)
    }

    pub(super) fn media_status(&self) -> crate::comments::MediaStatus {
        use crate::comments::MediaStatus as ResultStatus;
        match self.status {
            Status::Pending => ResultStatus::Pending,
            Status::Retrying => ResultStatus::Retrying,
            Status::Ready => ResultStatus::Ready,
            Status::FailedPermanently => ResultStatus::FailedPermanently,
            Status::Deferred => ResultStatus::Deferred,
            Status::Skipped => ResultStatus::Skipped,
        }
    }
}

impl JobAnalysis {
    pub(super) fn visible(&self) -> &Report {
        self.ineligible.as_ref().unwrap_or(&self.report)
    }

    fn resume_after_rotation(&mut self) {
        // Only unblock work that never reached Gemini. Never replay submitted
        // requests, cached denials, or jobs waiting for the daily budget.
        if self.report.status == Status::Deferred
            && matches!(
                self.report.reason,
                Some("key_unavailable" | "provider_paused")
            )
        {
            // Keep the block visible until an actual result replaces it.
            self.next = Some(Instant::now());
        }
    }

    pub(super) fn update(&mut self, outcome: &Outcome, limit: u32) {
        let eligible = match outcome {
            Outcome::Ready(data) => data.eligible_seconds(limit),
            _ => Err("metadata_unavailable"),
        };
        match eligible {
            Ok(seconds) if self.seconds == Some(seconds) => self.ineligible = None,
            Ok(seconds) => {
                *self = Self {
                    seconds: Some(seconds),
                    next: Some(Instant::now()),
                    ..Default::default()
                }
            }
            // Preserve completed work and retry limits during metadata outages.
            // For confirmed removal or ineligibility, invalidate old in-flight
            // results even if the same duration later becomes eligible again.
            Err(reason) => {
                if !matches!(outcome, Outcome::Failed(_))
                    && let Some(due) = self.next
                {
                    self.next = Some((due + Duration::from_nanos(1)).max(Instant::now()));
                }
                self.ineligible = Some(Report {
                    status: Status::Skipped,
                    text: None,
                    reason: Some(reason),
                });
            }
        }
    }

    fn fail(&mut self, code: &'static str, attempt: &Attempt) {
        // Budget waits, provider cooldowns and Redis reservations defer the
        // first call. Never repeat a paid request after a cache write failure.
        let (delay, reason) = match code {
            "daily_limit" | "daily_duration_limit" | "provider_paused" if !attempt.requested => {
                (attempt.retry_after, code)
            }
            "cache_unavailable" | "service_unavailable" | "queue_full" if !attempt.requested => {
                (Some(Duration::from_secs(30)), code)
            }
            "transient_network_error" => {
                if let Some(&seconds) = [60, 900].get(self.network_retries) {
                    self.network_retries += 1;
                    (Some(Duration::from_secs(seconds)), code)
                } else {
                    (None, "network_retries_exhausted")
                }
            }
            // Only expose known reason codes through MCP, even for future providers.
            "permission_denied"
            | "submission_uncertain"
            | "authorization_or_quota"
            | "provider_error"
            | "transport_error"
            | "invalid_request"
            | "invalid_response"
            | "invalid_video"
            | "no_analysis"
            | "truncated"
            | "key_unavailable"
            | "cache_unavailable"
            | "invalid_cache" => (None, code),
            _ => (None, "analysis_failed"),
        };
        self.next = delay.map(|wait| Instant::now() + wait);
        self.report = Report {
            status: match delay {
                None if code == "key_unavailable" && !attempt.requested => Status::Deferred,
                None => Status::FailedPermanently,
                Some(_) if code == "transient_network_error" => Status::Retrying,
                Some(_) => Status::Deferred,
            },
            text: None,
            reason: Some(reason),
        };
    }
}

impl Job {
    pub(super) fn text(&self) -> Option<(String, Option<usize>)> {
        let Outcome::Ready(data) = &self.outcome else {
            return None;
        };
        let mut text = data.searchable_text();
        let mut split = None;
        if let Some(summary) = &self.analysis.visible().text {
            split = Some(text.len() + 1);
            text.push('\n');
            text.push_str(summary);
        }
        Some((text, split))
    }
}

struct Task {
    vault: String,
    id: VideoId,
    seconds: u32,
    due: Instant,
}

impl State {
    fn next_analysis(&self) -> Option<Task> {
        let now = Instant::now();
        self.videos
            .0
            .iter()
            .filter(|(name, jobs)| {
                jobs.analysis.enabled && self.status.get(*name).is_some_and(|s| !s.stale())
            })
            .flat_map(|(name, jobs)| {
                jobs.entries.iter().filter_map(move |(id, job)| {
                    if job.analysis.ineligible.is_some() {
                        return None;
                    }
                    let due = job.analysis.next?;
                    let seconds = job.analysis.seconds?;
                    (due <= now && job.next > now && !job.queued)
                        .then_some((due, name, id, seconds))
                })
            })
            .min_by_key(|(due, ..)| *due)
            .map(|(due, vault, id, seconds)| Task {
                vault: vault.clone(),
                id: id.clone(),
                seconds,
                due,
            })
    }

    fn finish_analysis(
        &mut self,
        task: Task,
        result: Result<String, &'static str>,
        attempt: Attempt,
    ) {
        let Some(jobs) = self.videos.0.get_mut(&task.vault) else {
            return;
        };
        jobs.analysis.provider_attempts += u64::from(attempt.requested);
        jobs.analysis.cache_hits += u64::from(attempt.cache_hit);
        jobs.analysis.total_tokens = jobs.analysis.total_tokens.saturating_add(attempt.tokens);
        let Some(job) = jobs.entries.get_mut(&task.id) else {
            return;
        };
        // A removal, re-addition or metadata change may invalidate in-flight work.
        let before = job.outcomes(jobs.analysis.enabled);
        let analysis = &mut job.analysis;
        if analysis.next != Some(task.due) || analysis.seconds != Some(task.seconds) {
            return;
        }
        match result {
            Ok(text) => {
                analysis.next = None;
                analysis.report = Report {
                    status: Status::Ready,
                    text: Some(text),
                    reason: None,
                };
            }
            Err("exceeds_daily_duration") => {
                analysis.next = None;
                analysis.report = Report {
                    status: Status::Skipped,
                    text: None,
                    reason: Some("exceeds_daily_duration"),
                };
            }
            Err(code) => analysis.fail(code, &attempt),
        }
        self.publish_video(&task.vault, &task.id, before);
    }
}

pub(super) fn start(state: &Arc<RwLock<State>>, analyzer: Analyzer) -> io::Result<()> {
    for (name, jobs) in &mut state.write().unwrap().videos.0 {
        if let Some(settings) = analyzer.settings.get(name) {
            jobs.analysis = Progress {
                enabled: true,
                model: Some(settings.model.clone()),
                reference_mode: Some(settings.reference_mode),
                max_output_tokens: Some(settings.max_output_tokens),
                max_duration_seconds: settings.max_duration_seconds,
                max_videos_per_day: settings.max_videos_per_day,
                max_video_seconds_per_day: Some(settings.max_video_seconds_per_day),
                ..Default::default()
            };
        }
    }
    let weak = Arc::downgrade(state);
    thread::Builder::new()
        .name("video-analysis".into())
        .spawn(move || {
            let mut checked = Instant::now();
            loop {
                let Some(state) = weak.upgrade() else { return };
                if crate::enrichment::retry_credentials(&mut checked) {
                    for jobs in state.write().unwrap().videos.0.values_mut() {
                        for job in jobs.entries.values_mut() {
                            job.analysis.resume_after_rotation();
                        }
                    }
                }
                let task = state.read().unwrap().next_analysis();
                drop(state);
                let Some(task) = task else {
                    thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let mut attempt = Attempt::default();
                let result = analyzer.analyze(&task.vault, &task.id, task.seconds, &mut attempt);
                let requested = attempt.requested;
                if let Some(state) = weak.upgrade() {
                    state
                        .write()
                        .unwrap()
                        .finish_analysis(task, result, attempt);
                }
                if requested {
                    thread::sleep(Duration::from_secs(1))
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_transient_network_failures_reschedule_submitted_analysis() {
        let submitted = Attempt {
            requested: true,
            retry_after: Some(Duration::from_secs(1)),
            ..Default::default()
        };
        let metadata = Outcome::Ready(super::super::tests::sample());
        for code in [
            "permission_denied",
            "authorization_or_quota",
            "provider_error",
            "transport_error",
            "invalid_request",
            "invalid_response",
            "no_analysis",
            "truncated",
            "key_unavailable",
            "cache_unavailable",
            "invalid_cache",
            "invalid_video",
        ] {
            let mut job = JobAnalysis::default();
            job.update(&metadata, 600);
            job.fail(code, &submitted);
            job.resume_after_rotation();
            job.update(&Outcome::Failed("transport_error"), 600);
            job.update(&metadata, 600);
            assert!(job.next.is_none(), "{code}");
            assert_eq!(job.report.status, Status::FailedPermanently);
            assert_eq!(job.report.reason, Some(code));
        }
        let mut job = JobAnalysis::default();
        job.fail("unexpected provider details", &submitted);
        assert_eq!(job.report.reason, Some("analysis_failed"));
        job.update(&metadata, 600);
        for delay in [60, 900] {
            let now = Instant::now();
            job.fail("transient_network_error", &submitted);
            assert!(job.next.unwrap() >= now + Duration::from_secs(delay));
            assert_eq!(job.report.status, Status::Retrying);
            assert_eq!(job.report.reason, Some("transient_network_error"));
            let due = job.next;
            job.update(&Outcome::Failed("transport_error"), 600);
            assert_eq!(job.visible().status, Status::Skipped);
            job.update(&metadata, 600);
            assert_eq!(job.next, due);
            assert_eq!(job.visible().status, Status::Retrying);
            for code in [
                "daily_limit",
                "daily_duration_limit",
                "provider_paused",
                "cache_unavailable",
            ] {
                job.fail(
                    code,
                    &Attempt {
                        retry_after: Some(Duration::from_secs(10)),
                        ..Default::default()
                    },
                );
                assert_eq!(job.report.status, Status::Deferred);
                assert!(job.next.is_some());
            }
        }
        job.fail("transient_network_error", &submitted);
        assert!(job.next.is_none());
        assert_eq!(job.report.status, Status::FailedPermanently);
        assert_eq!(job.report.reason, Some("network_retries_exhausted"));
    }

    #[test]
    fn completed_analysis_survives_a_metadata_outage_without_exposing_stale_text() {
        let mut job = JobAnalysis::default();
        let metadata = Outcome::Ready(super::super::tests::sample());
        job.update(&metadata, 600);
        job.report.status = Status::Ready;
        job.report.text = Some("summary".into());
        job.next = None;
        job.update(&Outcome::Failed("transport_error"), 600);
        assert!(job.visible().text.is_none());
        job.update(&metadata, 600);
        assert_eq!(job.visible().text.as_deref(), Some("summary"));
        assert!(job.next.is_none());
    }

    #[test]
    fn rotation_only_releases_pre_submission_credential_waits() {
        let mut job = JobAnalysis::default();
        let wait = Attempt {
            retry_after: Some(Duration::from_secs(900)),
            ..Default::default()
        };
        for code in [
            "key_unavailable",
            "provider_paused",
            "daily_limit",
            "daily_duration_limit",
            "cache_unavailable",
        ] {
            job.fail(code, &wait);
            assert_eq!(job.report.status, Status::Deferred);
            let before = job.next;
            job.resume_after_rotation();
            if matches!(code, "key_unavailable" | "provider_paused") {
                assert_eq!(job.visible().status, Status::Deferred);
                assert_eq!(job.visible().reason, Some(code));
                assert!(job.next.unwrap() <= Instant::now());
            } else {
                assert_eq!(job.next, before);
            }
        }
    }

    #[test]
    fn only_public_short_recordings_can_reach_the_worker() {
        let mut job = JobAnalysis::default();
        let mut data = super::super::tests::sample();
        for (public, duration, reason) in [
            (None, Some("PT1S"), "public_recording_required"),
            (Some(false), Some("PT1S"), "public_recording_required"),
            (Some(true), None, "unknown_duration"),
            (Some(true), Some("PT10M1S"), "duration_limit"),
        ] {
            data.public_recording = public;
            data.duration = duration.map(String::from);
            job.update(&Outcome::Ready(data.clone()), 600);
            assert_eq!(job.visible().reason, Some(reason));
            assert!(job.next.is_none());
        }
        data.duration = Some("PT10M".into());
        job.update(&Outcome::Ready(data), 600);
        assert_eq!(job.seconds, Some(600));
        assert!(job.next.is_some());
    }

    #[test]
    fn search_follows_edits_and_rejects_outdated_analysis() {
        let (tmp, vaults, mut watcher, search) = super::super::super::tests::fixture();
        let path = tmp.path().join("A/Note.md");
        let embed = "![](https://youtu.be/aBc_1234-XY)";
        std::fs::write(&path, embed).unwrap();
        let id = VideoId::Youtube("aBc_1234-XY".into());
        let data = super::super::tests::sample();
        {
            let mut state = search.state.write().unwrap();
            state.videos.0.entry("A".into()).or_default().analysis = Progress {
                enabled: true,
                max_duration_seconds: 600,
                ..Default::default()
            };
        }
        watcher.refresh(&vaults);
        let baseline = search.media_changes("A", None, 1).unwrap().next_cursor;
        {
            let mut state = search.state.write().unwrap();
            state.finish_video("A", &id, Ok(Some(data.clone())));
            let task = state.next_analysis().unwrap();
            state.finish_video("A", &id, Ok(None));
            state.finish_analysis(task, Ok("removed".into()), Attempt::default());
            assert!(state.next_analysis().is_none());
            state.finish_video("A", &id, Ok(Some(data.clone())));
            let task = state.next_analysis().unwrap();
            state.finish_analysis(
                task,
                Ok("Subsurface scattering".into()),
                Attempt {
                    tokens: 42,
                    requested: true,
                    ..Default::default()
                },
            );
        }
        let page = search.media_changes("A", Some(&baseline), 50).unwrap();
        let stages: Vec<_> = page.changes.iter().map(|e| e.stage.as_str()).collect();
        assert_eq!(stages, ["metadata", "metadata", "metadata", "analysis"]);
        assert_eq!(
            page.changes.last().unwrap().status,
            crate::comments::MediaStatus::Ready
        );
        search
            .state
            .write()
            .unwrap()
            .finish_video("A", &id, Ok(Some(data.clone())));
        assert!(
            search
                .media_changes("A", Some(&page.next_cursor), 50)
                .unwrap()
                .changes
                .is_empty()
        );
        assert_eq!(
            search.video_progress("A").unwrap().analysis.total_tokens,
            42
        );
        assert_eq!(
            search.search("scattering", None, 1).unwrap()[0].video_index,
            Some(0)
        );
        std::fs::write(path, format!("Heading\n{embed}")).unwrap();
        watcher.refresh(&vaults);
        assert_eq!(
            search.search("scattering", None, 1).unwrap()[0].line,
            Some(2)
        );
        assert_eq!(search.search("cuttlefish", None, 1).unwrap().len(), 1);
        search
            .state
            .write()
            .unwrap()
            .finish_video("A", &id, Err("transport_error"));
        assert!(search.search("scattering", None, 1).unwrap().is_empty());
    }
}
