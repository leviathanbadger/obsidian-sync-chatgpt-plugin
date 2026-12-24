//! Video jobs are scoped by vault and canonical provider ID. Only the
//! background workers perform I/O. They publish to the current locations of that ID.
mod analysis;
use super::*;
use obsidian_markdown::VideoId;
use obsidian_videos::{Batch, Lookup, Metadata, TTL};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

const WINDOW: Duration = Duration::from_secs(10);
const PER_NOTE: usize = 32;
const PER_VAULT: usize = 1024;

#[derive(Default)]
pub(super) struct Queue(BTreeMap<String, Jobs>);

#[derive(Default)]
struct Jobs {
    entries: BTreeMap<VideoId, Job>,
    hits: u64,
    requests: u64,
    analysis: analysis::Progress,
}

struct Job {
    locations: Vec<(Arc<FileId>, usize)>,
    next: Instant,
    queued: bool,
    outcome: Outcome,
    analysis: analysis::JobAnalysis,
}

enum Work {
    Check(VideoId),
    Fetch(Vec<VideoId>),
}

impl Queue {
    pub(super) fn blocks(&self, name: &str, blocks: &mut ProviderBlocks) {
        let Some(jobs) = self.0.get(name) else { return };
        for job in jobs.entries.values() {
            if let Outcome::Failed(
                code @ ("provider_paused"
                | "authorization_or_quota"
                | "key_unavailable"
                | "transport_error"
                | "provider_error"),
            ) = job.outcome
            {
                *blocks.youtube.entry(code).or_default() += 1;
            }
            if jobs.analysis.enabled
                && matches!(job.outcome, Outcome::Ready(_))
                && let Some(
                    code @ ("provider_paused"
                    | "authorization_or_quota"
                    | "key_unavailable"
                    | "daily_limit"
                    | "daily_duration_limit"
                    | "network_retries_exhausted"
                    | "transient_network_error"
                    | "transport_error"
                    | "provider_error"
                    | "permission_denied"),
                ) = job.analysis.visible().reason
            {
                *blocks.gemini.entry(code).or_default() += 1;
            }
        }
    }
}

impl Jobs {
    fn resume_after_rotation(&mut self) {
        for job in self.entries.values_mut() {
            if matches!(
                job.outcome,
                Outcome::Failed("key_unavailable" | "authorization_or_quota" | "provider_paused")
            ) && !job.queued
            {
                // A credential probe is not a recovery. Preserve the last
                // observation and never extend or split a pending window.
                job.next = job.next.min(Instant::now());
            }
        }
    }

    fn queue_miss(&mut self, id: &VideoId) {
        let Some(job) = self.entries.get(id) else {
            return;
        };
        // Anchor to the first due lookup, including time spent probing Redis.
        // Joining a window never extends its deadline, even during a burst.
        let deadline = self
            .entries
            .iter()
            .filter(|(other, j)| {
                j.queued && other.provider() == id.provider() && j.next >= job.next
            })
            .map(|(_, j)| j.next)
            .min()
            .unwrap_or(job.next + WINDOW);
        let job = self.entries.get_mut(id).unwrap();
        job.next = deadline;
        job.queued = true;
    }

    fn work(&self, id: &VideoId, job: &Job) -> Work {
        if !job.queued {
            return Work::Check(id.clone());
        }
        Work::Fetch(
            self.entries
                .iter()
                .filter(|(other, j)| {
                    j.queued && other.provider() == id.provider() && j.next == job.next
                })
                .take(50)
                .map(|(id, _)| id.clone())
                .collect(),
        )
    }
}

enum Outcome {
    Pending,
    Ready(Metadata),
    Unavailable,
    Failed(&'static str),
}

#[derive(Default, Serialize, JsonSchema)]
pub struct VideoProgress {
    pub enabled: bool,
    /// Distinct videos, even if the same video occurs multiple times.
    pub tracked: usize,
    pub analysis: analysis::Progress,
    pub ready: usize,
    pub pending: usize,
    pub unavailable: usize,
    pub failed: usize,
    pub cache_hits: u64,
    /// HTTP requests, including failed attempts. One batch counts once.
    pub provider_attempts: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VideoStatus {
    Disabled,
    NotIndexed,
    Skipped,
    Pending,
    Ready,
    Unavailable,
    Failed,
}

#[derive(Serialize, JsonSchema)]
pub struct VideoLookup {
    /// Metadata lookup state, independent of the analysis status.
    pub status: VideoStatus,
    pub metadata: Option<Metadata>,
    /// Analysis status and description. Null when analysis is disabled or this reference is untracked.
    pub analysis: Option<analysis::Report>,
    pub error: Option<&'static str>,
}

impl Job {
    fn outcomes(&self, analysis_enabled: bool) -> [Option<processing::Outcome>; 2] {
        use crate::comments::MediaStatus;
        let (status, reason) = match self.outcome {
            Outcome::Pending => return [None, None],
            Outcome::Ready(_) => (MediaStatus::Ready, None),
            Outcome::Unavailable => (MediaStatus::Skipped, Some("metadata_unavailable")),
            Outcome::Failed(code) => (MediaStatus::Failed, Some(code)),
        };
        let metadata = processing::Outcome {
            stage: "metadata",
            status,
            reason,
        };
        let report = self.analysis.visible();
        let status = report.media_status();
        let analysis = (analysis_enabled
            && matches!(self.outcome, Outcome::Ready(_))
            && status != MediaStatus::Pending)
            .then_some(processing::Outcome {
                stage: "analysis",
                status,
                reason: report.reason,
            });
        [Some(metadata), analysis]
    }
}

impl VideoLookup {
    pub fn pending(&self) -> bool {
        matches!(self.status, VideoStatus::NotIndexed | VideoStatus::Pending)
            || (self.status == VideoStatus::Ready
                && self
                    .analysis
                    .as_ref()
                    .is_some_and(analysis::Report::pending))
    }
}

impl WatchedIndex {
    pub fn video_progress(&self, name: &str) -> Result<VideoProgress, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let Some(jobs) = state.videos.0.get(name) else {
            return Ok(VideoProgress::default());
        };
        let mut progress = VideoProgress {
            enabled: true,
            tracked: jobs.entries.len(),
            analysis: jobs.analysis.clone(),
            cache_hits: jobs.hits,
            provider_attempts: jobs.requests,
            ..Default::default()
        };
        for job in jobs.entries.values() {
            progress.analysis.count(&job.analysis);
            match job.outcome {
                Outcome::Ready(_) => progress.ready += 1,
                Outcome::Pending => progress.pending += 1,
                Outcome::Unavailable => progress.unavailable += 1,
                Outcome::Failed(_) => progress.failed += 1,
            }
        }
        Ok(progress)
    }

    pub fn video_metadata(
        &self,
        file: &FileId,
        revision: &str,
        video_index: usize,
        video: &VideoId,
    ) -> Result<VideoLookup, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let mut result = VideoLookup {
            status: VideoStatus::Disabled,
            metadata: None,
            analysis: None,
            error: None,
        };
        let Some(jobs) = state.videos.0.get(&file.vault) else {
            return Ok(result);
        };
        if state
            .status
            .get(&file.vault)
            .ok_or("Unknown vault")?
            .stale()
        {
            return Err("Video metadata unavailable during an incomplete scan");
        }
        if state
            .index
            .docs
            .get(file)
            .is_none_or(|d| d.metadata.revision != revision)
        {
            result.status = VideoStatus::NotIndexed;
            return Ok(result);
        }
        let job = jobs.entries.get(video).filter(|job| {
            job.locations
                .iter()
                .any(|(f, i)| f.as_ref() == file && *i == video_index)
        });
        if jobs.analysis.enabled
            && let Some(job) = job
        {
            result.analysis = Some(job.analysis.visible().clone());
        }
        result.status = match job.map(|j| &j.outcome) {
            None => VideoStatus::Skipped,
            Some(Outcome::Pending) => VideoStatus::Pending,
            Some(Outcome::Ready(data)) => {
                result.metadata = Some(data.clone());
                VideoStatus::Ready
            }
            Some(Outcome::Unavailable) => VideoStatus::Unavailable,
            Some(Outcome::Failed(code)) => {
                result.error = Some(code);
                VideoStatus::Failed
            }
        };
        Ok(result)
    }
}

impl State {
    pub(super) fn video_options(&self, name: &str) -> (bool, bool) {
        (
            self.videos.0.contains_key(name),
            self.videos.0.get(name).is_some_and(|j| j.analysis.enabled),
        )
    }

    pub(super) fn media_video(
        &self,
        file: &FileId,
        index: usize,
        id: &VideoId,
    ) -> (
        crate::comments::MediaStatus,
        Option<&str>,
        Option<&'static str>,
    ) {
        use crate::comments::MediaStatus as Status;
        let Some(jobs) = self.videos.0.get(&file.vault) else {
            return (Status::Disabled, None, None);
        };
        let job = jobs.entries.get(id).filter(|j| {
            j.locations
                .iter()
                .any(|(f, i)| f.as_ref() == file && *i == index)
        });
        let Some(job) = job else {
            return (Status::Skipped, None, None);
        };
        match job.outcome {
            Outcome::Ready(_) if jobs.analysis.enabled => {
                let report = job.analysis.visible();
                (report.media_status(), report.text.as_deref(), report.reason)
            }
            Outcome::Ready(_) => (Status::MetadataOnly, None, None),
            Outcome::Unavailable => (Status::Skipped, None, Some("metadata_unavailable")),
            Outcome::Pending => (Status::Pending, None, None),
            Outcome::Failed(code) => (Status::Failed, None, Some(code)),
        }
    }

    pub(super) fn refresh_videos(&mut self, name: &str) {
        let Some(jobs) = self.videos.0.get_mut(name) else {
            return;
        };
        let mut previous = std::mem::take(&mut jobs.entries);
        let mut remaining = PER_VAULT;
        let mut changes = Vec::new();
        // Stable path order also makes the vault limit deterministic.
        let mut files: Vec<_> = self
            .index
            .docs
            .iter()
            .filter(|(f, d)| {
                f.vault == name
                    && d.metadata.structure.as_ref().is_some_and(|s| {
                        !s.videos.is_empty()
                            || d.metadata.comments.iter().any(|p| !p.videos.is_empty())
                    })
            })
            .collect();
        files.sort_unstable_by_key(|(f, _)| *f);
        for (file, doc) in files {
            let note = doc.metadata.structure.as_ref().unwrap();
            let videos = note
                .videos
                .iter()
                .chain(doc.metadata.comments.iter().flat_map(|p| &p.videos));
            let mut limit = 0;
            for (i, video) in videos.take(remaining.min(PER_NOTE)).enumerate() {
                limit += 1;
                remaining -= 1;
                let job = jobs.entries.entry(video.id.clone()).or_insert_with(|| {
                    let mut job = previous.remove(&video.id).unwrap_or_else(|| Job {
                        locations: vec![],
                        next: Instant::now(),
                        queued: false,
                        outcome: Outcome::Pending,
                        analysis: Default::default(),
                    });
                    job.locations.clear();
                    job
                });
                job.locations.push((file.clone(), i));
                if matches!(job.outcome, Outcome::Ready(_))
                    && !doc.metadata.video_text.contains_key(&i)
                {
                    changes.push((file.clone(), i, job.text()));
                }
            }
            for (&i, _) in doc.metadata.video_text.range(limit..) {
                changes.push((file.clone(), i, None));
            }
        }
        for (file, i, value) in changes {
            self.index.set_video(&file, i, value);
        }
    }

    fn next_video(&self, now: Instant) -> Option<(String, Work)> {
        self.videos
            .0
            .iter()
            .filter(|(name, _)| self.status.get(*name).is_some_and(|s| !s.stale()))
            .flat_map(|(name, jobs)| jobs.entries.iter().map(move |(id, j)| (name, jobs, id, j)))
            .filter(|(_, _, _, job)| job.next <= now)
            .min_by_key(|(_, _, _, job)| job.next)
            .map(|(name, jobs, id, job)| (name.clone(), jobs.work(id, job)))
    }

    fn finish_batch(&mut self, name: &str, batch: Batch) {
        let Some(jobs) = self.videos.0.get_mut(name) else {
            return;
        };
        jobs.requests += u64::from(batch.requested);
        jobs.hits += batch.cache_hits;
        for (id, result) in batch.results {
            self.finish_video(name, &id, result);
        }
    }

    fn finish_video(&mut self, name: &str, video: &VideoId, result: Lookup) {
        let Some(jobs) = self.videos.0.get_mut(name) else {
            return;
        };
        let Some(job) = jobs.entries.get_mut(video) else {
            return;
        };
        let before = job.outcomes(jobs.analysis.enabled);
        let delay = match result {
            Ok(_) => TTL,
            Err("cache_unavailable" | "service_unavailable" | "queue_full") => {
                Duration::from_secs(30)
            }
            Err(_) => Duration::from_secs(900),
        };
        job.queued = false;
        job.next = Instant::now() + delay;
        job.outcome = match result {
            Ok(Some(data)) => Outcome::Ready(data),
            Ok(None) => Outcome::Unavailable,
            Err(code) => Outcome::Failed(code),
        };
        if jobs.analysis.enabled {
            job.analysis
                .update(&job.outcome, jobs.analysis.max_duration_seconds);
        }
        self.publish_video(name, video, before);
    }

    fn publish_video(
        &mut self,
        name: &str,
        video: &VideoId,
        before: [Option<processing::Outcome>; 2],
    ) {
        let job = &self.videos.0[name].entries[video];
        let text = job.text();
        let after = job.outcomes(self.videos.0[name].analysis.enabled);
        let mut changed = false;
        for (file, i) in &job.locations {
            // Failures and skips also release waiters even if indexed text did not change.
            self.updates.file(file);
            changed |= self.index.set_video(file, *i, text.clone());
            for (old, new) in before.into_iter().zip(after) {
                if old != new
                    && let Some(outcome) = new
                {
                    self.processing.record(
                        &self.index,
                        file,
                        crate::index::Passage::Video(*i),
                        outcome,
                    );
                }
            }
        }
        if changed {
            self.status.get_mut(name).unwrap().generation += 1;
        }
    }
}

pub(super) fn start(
    state: &Arc<RwLock<State>>,
    mut fetcher: crate::enrichment::Videos,
) -> io::Result<()> {
    for name in &fetcher.vaults {
        state
            .write()
            .unwrap()
            .videos
            .0
            .entry(name.clone())
            .or_default();
    }
    if let Some(analyzer) = fetcher.analyzer.take() {
        analysis::start(state, analyzer)?;
    }
    let weak = Arc::downgrade(state);
    thread::Builder::new()
        .name("video-metadata".into())
        .spawn(move || {
            let mut checked = Instant::now();
            loop {
                let Some(state) = weak.upgrade() else { return };
                if crate::enrichment::retry_credentials(&mut checked) {
                    for jobs in state.write().unwrap().videos.0.values_mut() {
                        jobs.resume_after_rotation();
                    }
                }
                let work = state.read().unwrap().next_video(Instant::now());
                drop(state);
                let Some((name, work)) = work else {
                    thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let batch = match work {
                    Work::Check(id) => {
                        // Probe up to one provider batch at a time. Queue just the
                        // misses for the original fixed window, even on a busy cache.
                        let Some(state) = weak.upgrade() else { return };
                        let ids = {
                            let guard = state.read().unwrap();
                            let Some(jobs) = guard.videos.0.get(&name) else {
                                continue;
                            };
                            let now = Instant::now();
                            std::iter::once(id.clone())
                                .chain(
                                    jobs.entries
                                        .iter()
                                        .filter(|(v, j)| **v != id && !j.queued && j.next <= now)
                                        .map(|(v, _)| v.clone()),
                                )
                                .take(50)
                                .collect::<Vec<_>>()
                        };
                        drop(state);
                        let hits = fetcher.fetch_batch(&name, ids.clone(), true);
                        if let Some(state) = weak.upgrade()
                            && let Some(jobs) = state.write().unwrap().videos.0.get_mut(&name)
                        {
                            for id in ids {
                                if !hits.results.iter().any(|(v, _)| *v == id) {
                                    jobs.queue_miss(&id);
                                }
                            }
                        }
                        hits
                    }
                    Work::Fetch(ids) => fetcher.fetch_batch(&name, ids, false),
                };
                let requested = batch.requested;
                if let Some(state) = weak.upgrade() {
                    state.write().unwrap().finish_batch(&name, batch);
                }
                if requested {
                    thread::sleep(Duration::from_secs(1));
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::content_revision;
    use std::fs;

    pub(super) fn sample() -> Metadata {
        Metadata {
            public_recording: Some(true),
            title: "Reef exploration".into(),
            channel: "Dive club".into(),
            channel_id: "channel".into(),
            published_at: "2025-01-01T12:00:00Z".into(),
            duration: Some("PT2M".into()),
            description: "A cuttlefish in the sand".into(),
            tags: vec!["cephalopod".into()],
        }
    }

    fn enqueue(state: &mut State, name: &str, id: &VideoId, now: Instant) {
        let jobs = state.videos.0.entry(name.into()).or_default();
        jobs.entries.insert(
            id.clone(),
            Job {
                locations: vec![],
                next: now,
                queued: false,
                outcome: Outcome::Pending,
                analysis: Default::default(),
            },
        );
        assert!(
            matches!(state.next_video(now), Some((vault, Work::Check(video))) if vault == name && video == *id)
        );
        state.videos.0.get_mut(name).unwrap().queue_miss(id);
    }

    #[test]
    fn provider_blocks_are_scoped_and_ignore_unavailable_content() {
        let (_tmp, vaults, mut watcher, search) = super::super::tests::fixture();
        watcher.refresh(&vaults);
        let id = VideoId::Youtube("00000000001".into());
        {
            let mut state = search.state.write().unwrap();
            enqueue(&mut state, "A", &id, Instant::now());
            state.finish_video("A", &id, Err("authorization_or_quota"));
            let jobs = state.videos.0.get_mut("A").unwrap();
            jobs.resume_after_rotation();
            assert!(jobs.entries[&id].next <= Instant::now());
            jobs.queue_miss(&id);
            let deadline = jobs.entries[&id].next;
            jobs.resume_after_rotation();
            assert_eq!(jobs.entries[&id].next, deadline);
        }
        assert_eq!(
            search.provider_blocks("A").unwrap().youtube["authorization_or_quota"],
            1
        );
        assert!(search.provider_blocks("B").unwrap().youtube.is_empty());
        {
            let mut state = search.state.write().unwrap();
            state.finish_video("A", &id, Ok(Some(sample())));
            let jobs = state.videos.0.get_mut("A").unwrap();
            jobs.analysis.enabled = true;
            jobs.entries.get_mut(&id).unwrap().analysis.report.reason =
                Some("daily_duration_limit");
        }
        let blocks = search.provider_blocks("A").unwrap();
        assert!(blocks.youtube.is_empty());
        assert_eq!(blocks.gemini["daily_duration_limit"], 1);
        search
            .state
            .write()
            .unwrap()
            .finish_video("A", &id, Ok(None));
        assert!(search.provider_blocks("A").unwrap().gemini.is_empty());
    }

    #[test]
    fn fixed_windows_isolate_vaults_and_dispatch_singletons() {
        let (_tmp, vaults, mut watcher, search) = super::super::tests::fixture();
        watcher.refresh(&vaults);
        let mut state = search.state.write().unwrap();
        let start = Instant::now();
        let first = VideoId::Youtube("00000000001".into());
        let late = VideoId::Youtube("00000000002".into());
        enqueue(&mut state, "A", &first, start);
        enqueue(&mut state, "B", &first, start + Duration::from_secs(1));
        enqueue(&mut state, "A", &late, start + Duration::from_secs(9));
        let due = start + Duration::from_secs(10);
        assert!(state.next_video(due - Duration::from_millis(1)).is_none());
        let Some((name, Work::Fetch(ids))) = state.next_video(due) else {
            panic!()
        };
        assert_eq!(name, "A");
        assert_eq!(ids, [first.clone(), late]);
        state.finish_batch(
            "A",
            Batch {
                requested: true,
                cache_hits: 0,
                results: ids.into_iter().map(|id| (id, Ok(None))).collect(),
            },
        );
        assert_eq!(state.videos.0["A"].requests, 1);
        assert!(state.next_video(due).is_none());
        let Some((name, Work::Fetch(ids))) = state.next_video(due + Duration::from_secs(1)) else {
            panic!()
        };
        assert_eq!(name, "B");
        assert_eq!(ids, [first]);
    }

    #[test]
    fn remainder_is_due_immediately_and_removals_during_window_are_skipped() {
        let (_tmp, vaults, mut watcher, search) = super::super::tests::fixture();
        watcher.refresh(&vaults);
        let mut state = search.state.write().unwrap();
        let start = Instant::now();
        for i in 0..52 {
            enqueue(
                &mut state,
                "A",
                &VideoId::Youtube(format!("{i:011}")),
                start + Duration::from_millis(i),
            );
        }
        state
            .videos
            .0
            .get_mut("A")
            .unwrap()
            .entries
            .remove(&VideoId::Youtube("00000000000".into()));
        let due = start + WINDOW;
        let Some((_, Work::Fetch(ids))) = state.next_video(due) else {
            panic!()
        };
        assert_eq!(ids.len(), 50);
        let last = VideoId::Youtube(format!("{:011}", 51));
        assert!(!ids.contains(&last));
        state.finish_batch(
            "A",
            Batch {
                requested: true,
                cache_hits: 0,
                results: ids.into_iter().map(|id| (id, Ok(None))).collect(),
            },
        );
        assert!(matches!(state.next_video(due), Some((_, Work::Fetch(ids))) if ids == [last]));
    }

    #[test]
    fn one_job_per_vault_and_id_retargets_edits_and_drops_stale_results() {
        let (tmp, vaults, mut watcher, search) = super::super::tests::fixture();
        let file = FileId {
            vault: "A".into(),
            path: "Note.md".into(),
        };
        let path = tmp.path().join("A/Note.md");
        let text = "![art](a.jpg)\n[watch](https://youtu.be/abcABC_1234)\n![](https://youtube.com/watch?v=abcABC_1234&t=7)";
        for v in ["A", "B"] {
            fs::write(tmp.path().join(v).join("Note.md"), text).unwrap();
        }
        search
            .state
            .write()
            .unwrap()
            .videos
            .0
            .entry("A".into())
            .or_default();
        watcher.refresh(&vaults);
        let (name, Work::Check(id)) = search
            .state
            .read()
            .unwrap()
            .next_video(Instant::now())
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(name, "A");
        assert_eq!(search.video_progress("A").unwrap().pending, 1);
        assert!(!search.video_progress("B").unwrap().enabled);
        let publish = |result| search.state.write().unwrap().finish_video("A", &id, result);
        let status = |source: &str| {
            search
                .video_metadata(&file, &content_revision(source), 0, &id)
                .unwrap()
                .status
        };
        assert_eq!(status(text), VideoStatus::Pending);
        publish(Ok(Some(sample())));
        assert_eq!(status(text), VideoStatus::Ready);
        assert!(
            search
                .state
                .read()
                .unwrap()
                .next_video(Instant::now())
                .is_none()
        );
        {
            let mut state = search.state.write().unwrap();
            state
                .index
                .set_caption(&Arc::new(file.clone()), 0, Some("orange lighthouse".into()));
        }
        let hits = search.search("cuttlefish", None, 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (hits[0].video_index, hits[0].image_index, hits[0].line),
            (Some(0), None, Some(2))
        );
        assert_eq!(
            search.search("lighthouse", None, 1).unwrap()[0].image_index,
            Some(0)
        );
        let edited = "Preface\nMore\nhttps://youtu.be/abcABC_1234";
        fs::write(&path, edited).unwrap();
        assert_eq!(status(edited), VideoStatus::NotIndexed);
        watcher.refresh(&vaults);
        assert_eq!(status(edited), VideoStatus::Ready);
        assert_eq!(
            search.search("cephalopod", None, 1).unwrap()[0].line,
            Some(3)
        );
        publish(Err("transport_error"));
        assert_eq!(status(edited), VideoStatus::Failed);
        assert!(search.search("cuttlefish", None, 1).unwrap().is_empty());
        publish(Ok(None));
        assert_eq!(status(edited), VideoStatus::Unavailable);
        fs::remove_file(&path).unwrap();
        watcher.refresh(&vaults);
        publish(Ok(Some(sample())));
        assert!(search.search("cuttlefish", None, 1).unwrap().is_empty());
        assert_eq!(search.video_progress("A").unwrap().tracked, 0);
    }
}
