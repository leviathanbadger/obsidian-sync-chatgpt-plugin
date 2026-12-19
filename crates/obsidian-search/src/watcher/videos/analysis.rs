//! Analysis runs independently of metadata retrieval and the filesystem watcher.
use super::*;
use obsidian_videos::{Analyzer, Attempt};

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
        match job.report.status {
            Status::Ready => self.ready += 1,
            Status::Pending => self.pending += 1,
            Status::Skipped => self.skipped += 1,
            Status::Deferred => self.deferred += 1,
            Status::Failed => self.failed += 1,
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    #[default]
    Pending,
    Ready,
    Skipped,
    Deferred,
    Failed,
}

#[derive(Clone, Default, Serialize, JsonSchema)]
pub struct Report {
    status: Status,
    pub text: Option<String>,
    pub reason: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct JobAnalysis {
    seconds: Option<u32>,
    next: Option<Instant>,
    pub(super) report: Report,
}

impl JobAnalysis {
    pub(super) fn update(&mut self, outcome: &Outcome, limit: u32) {
        let eligible = match outcome {
            Outcome::Ready(data) => data.eligible_seconds(limit),
            _ => Err("metadata_unavailable"),
        };
        match eligible {
            Ok(seconds) if self.seconds == Some(seconds) => (),
            Ok(seconds) => {
                *self = Self {
                    seconds: Some(seconds),
                    next: Some(Instant::now()),
                    ..Default::default()
                }
            }
            Err(reason) => {
                *self = Self {
                    report: Report {
                        status: Status::Skipped,
                        text: None,
                        reason: Some(reason),
                    },
                    ..Default::default()
                }
            }
        }
    }
}

impl Job {
    pub(super) fn text(&self) -> Option<String> {
        let Outcome::Ready(data) = &self.outcome else {
            return None;
        };
        let mut text = data.searchable_text();
        if let Some(summary) = &self.analysis.report.text {
            text.push('\n');
            text.push_str(summary);
        }
        Some(text)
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
            Err(code) => {
                let status = if matches!(
                    code,
                    "daily_limit" | "daily_duration_limit" | "provider_paused"
                ) {
                    Status::Deferred
                } else {
                    Status::Failed
                };
                let delay = attempt.retry_after.unwrap_or(match code {
                    "cache_unavailable" => Duration::from_secs(30),
                    "key_unavailable"
                    | "authorization_or_quota"
                    | "transport_error"
                    | "provider_error" => Duration::from_secs(900),
                    _ => TTL,
                });
                analysis.next = Some(Instant::now() + delay);
                analysis.report = Report {
                    status,
                    text: None,
                    reason: Some(code),
                };
            }
        }
        self.publish_video(&task.vault, &task.id);
    }
}

pub(super) fn start(state: &Arc<RwLock<State>>, mut analyzer: Analyzer) -> io::Result<()> {
    for (name, jobs) in &mut state.write().unwrap().videos.0 {
        if let Some(settings) = analyzer.settings(name) {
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
            loop {
                let Some(state) = weak.upgrade() else { return };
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
            assert_eq!(job.report.reason, Some(reason));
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
