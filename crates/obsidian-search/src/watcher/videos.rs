//! Video jobs are scoped by vault and canonical provider ID. Only the
//! worker performs I/O. It publishes to the current locations of that ID.
use super::*;
use crate::index::Passage;
use obsidian_markdown::VideoId;
use obsidian_videos::{Activity, Fetcher, Metadata, TTL};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

const PER_NOTE: usize = 32;
const PER_VAULT: usize = 1024;

#[derive(Default)]
pub(super) struct Queue(BTreeMap<String, Jobs>);

#[derive(Default)]
struct Jobs {
    entries: BTreeMap<VideoId, Job>,
    hits: u64,
    requests: u64,
}

struct Job {
    locations: Vec<(Arc<FileId>, usize)>,
    next: Instant,
    outcome: Outcome,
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
    pub ready: usize,
    pub pending: usize,
    pub unavailable: usize,
    pub failed: usize,
    pub cache_hits: u64,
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
    pub status: VideoStatus,
    pub metadata: Option<Metadata>,
    pub error: Option<&'static str>,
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
            cache_hits: jobs.hits,
            provider_attempts: jobs.requests,
            ..Default::default()
        };
        for job in jobs.entries.values() {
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
                    && d.metadata
                        .structure
                        .as_ref()
                        .is_some_and(|s| !s.videos.is_empty())
            })
            .collect();
        files.sort_unstable_by_key(|(f, _)| *f);
        for (file, doc) in files {
            let note = doc.metadata.structure.as_ref().unwrap();
            let limit = remaining.min(PER_NOTE).min(note.videos.len());
            remaining -= limit;
            for (i, video) in note.videos.iter().take(limit).enumerate() {
                let job = jobs.entries.entry(video.id.clone()).or_insert_with(|| {
                    let mut job = previous.remove(&video.id).unwrap_or_else(|| Job {
                        locations: vec![],
                        next: Instant::now(),
                        outcome: Outcome::Pending,
                    });
                    job.locations.clear();
                    job
                });
                job.locations.push((file.clone(), i));
                if let Outcome::Ready(metadata) = &job.outcome
                    && !doc.metadata.video_text.contains_key(&i)
                {
                    changes.push((file.clone(), i, Some(metadata.searchable_text())));
                }
            }
            for (&i, _) in doc.metadata.video_text.range(limit..) {
                changes.push((file.clone(), i, None));
            }
        }
        for (file, i, value) in changes {
            self.index.set_passage(&file, Passage::Video(i), value);
        }
    }

    fn next_video(&self) -> Option<(String, VideoId)> {
        let now = Instant::now();
        self.videos
            .0
            .iter()
            .filter(|(name, _)| self.status.get(*name).is_some_and(|s| !s.stale()))
            .flat_map(|(name, jobs)| jobs.entries.iter().map(move |(id, j)| (name, id, j.next)))
            .filter(|(_, _, next)| *next <= now)
            .min_by_key(|(_, _, next)| *next)
            .map(|(name, id, _)| (name.clone(), id.clone()))
    }

    fn finish_video(
        &mut self,
        name: &str,
        video: &VideoId,
        result: Result<Option<Metadata>, &'static str>,
        activity: &Activity,
    ) {
        let Some(jobs) = self.videos.0.get_mut(name) else {
            return;
        };
        jobs.requests += u64::from(activity.requested);
        jobs.hits += u64::from(activity.cache_hit);
        let Some(job) = jobs.entries.get_mut(video) else {
            return;
        };
        let delay = match result {
            Ok(_) => TTL,
            Err("cache_unavailable") => Duration::from_secs(30),
            Err(_) => Duration::from_secs(900),
        };
        job.next = Instant::now() + delay;
        job.outcome = match result {
            Ok(Some(data)) => Outcome::Ready(data),
            Ok(None) => Outcome::Unavailable,
            Err(code) => Outcome::Failed(code),
        };
        let text = match &job.outcome {
            Outcome::Ready(data) => Some(data.searchable_text()),
            _ => None,
        };
        let mut changed = false;
        for (file, i) in &job.locations {
            changed |= self
                .index
                .set_passage(file, Passage::Video(*i), text.clone());
        }
        if changed {
            self.status.get_mut(name).unwrap().generation += 1;
        }
    }
}

pub(super) fn start(state: &Arc<RwLock<State>>, mut fetcher: Fetcher) -> io::Result<()> {
    for name in &fetcher.vaults {
        state
            .write()
            .unwrap()
            .videos
            .0
            .entry(name.clone())
            .or_default();
    }
    let weak = Arc::downgrade(state);
    thread::Builder::new()
        .name("video-metadata".into())
        .spawn(move || {
            loop {
                let Some(state) = weak.upgrade() else { return };
                let work = state.read().unwrap().next_video();
                drop(state);
                let Some((name, id)) = work else {
                    thread::sleep(Duration::from_secs(1));
                    continue;
                };
                let mut activity = Activity::default();
                let result = fetcher.fetch(&name, &id, &mut activity);
                if let Some(state) = weak.upgrade() {
                    state
                        .write()
                        .unwrap()
                        .finish_video(&name, &id, result, &activity);
                }
                if activity.requested {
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

    fn sample() -> Metadata {
        Metadata {
            title: "Reef exploration".into(),
            channel: "Dive club".into(),
            channel_id: "channel".into(),
            published_at: "2025-01-01T12:00:00Z".into(),
            duration: Some("PT2M".into()),
            description: "A cuttlefish in the sand".into(),
            tags: vec!["cephalopod".into()],
        }
    }

    #[test]
    fn one_job_per_vault_and_id_retargets_edits_and_drops_stale_results() {
        let (tmp, vaults, mut watcher, search) = super::super::tests::fixture();
        let file = FileId {
            vault: "A".into(),
            path: "Note.md".into(),
        };
        let path = tmp.path().join("A/Note.md");
        let text = "![art](a.jpg)\n![](https://youtu.be/abcABC_1234)\n![](https://youtube.com/watch?v=abcABC_1234&t=7)";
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
        let (name, id) = search.state.read().unwrap().next_video().unwrap();
        assert_eq!(name, "A");
        assert_eq!(search.video_progress("A").unwrap().pending, 1);
        assert!(!search.video_progress("B").unwrap().enabled);
        let publish = |result| {
            search
                .state
                .write()
                .unwrap()
                .finish_video("A", &id, result, &Activity::default())
        };
        let status = |source: &str| {
            search
                .video_metadata(&file, &content_revision(source), 0, &id)
                .unwrap()
                .status
        };
        assert_eq!(status(text), VideoStatus::Pending);
        publish(Ok(Some(sample())));
        assert_eq!(status(text), VideoStatus::Ready);
        assert!(search.state.read().unwrap().next_video().is_none());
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
        let edited = "Preface\nMore\n![](https://youtu.be/abcABC_1234)";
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
