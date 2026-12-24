//! Background enrichment. Network and Redis waits never hold the text index lock.
use super::*;
use crate::DescriptionStatus;
use obsidian_images::{Catalog, Source};
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

type Files = BTreeMap<String, FileStamp>;
type Id = (Arc<FileId>, usize);

#[derive(Clone)]
struct Job {
    metadata: Option<obsidian_images::ImageMetadata>,
    source: Source,
    retries: u8,
    next: Option<Instant>,
    failure: Option<(SystemTime, String)>,
}

// Cache and credential waits do not consume the provider retry allowance.
// Refusals, invalid results and lost acknowledgements must not incur another charge.
fn retry(reason: &str, retries: u8) -> Option<u8> {
    if obsidian_images::Analyzer::credential_failure(reason)
        || matches!(
            reason,
            "cache_unavailable_or_busy"
                | "cache_unavailable"
                | "service_unavailable"
                | "queue_full"
                | "daily_limit"
        )
    {
        return Some(retries);
    }
    match reason {
        "http_500" | "http_502" | "http_503" | "http_504" | "timeout" | "transport" | "connect"
        | "tls" | "dns"
            if retries < 2 =>
        {
            Some(retries + 1)
        }
        _ => None,
    }
}

fn retry_delay(reason: &str) -> Duration {
    // Redis can still be loading when the reader starts. No provider call
    // was made if we couldn't reserve the key.
    Duration::from_secs(
        if matches!(
            reason,
            "cache_unavailable_or_busy"
                | "cache_unavailable"
                | "service_unavailable"
                | "queue_full"
        ) {
            15
        } else {
            900
        },
    )
}

#[derive(Default)]
pub(super) struct Queue {
    private_hosts: BTreeSet<String>,
    skipped: BTreeMap<Id, &'static str>,
    enabled: HashMap<String, (Files, usize)>,
    jobs: BTreeMap<Id, Arc<Job>>,
    order: BTreeSet<(Instant, Id)>,
}

pub(super) fn start(
    state: &Arc<RwLock<State>>,
    vaults: Arc<MountedVaults>,
    analyzer: Analyzer,
) -> io::Result<()> {
    state
        .write()
        .unwrap()
        .images
        .private_hosts
        .clone_from(&analyzer.private_hosts);
    for name in vaults.keys() {
        let Some(limit) = analyzer.limits.get(name).copied() else {
            continue;
        };
        state
            .write()
            .unwrap()
            .images
            .enabled
            .insert(name.clone(), (Files::new(), limit));
    }
    // A weak handle prevents the HTTP client's lifetime from keeping a server
    // alive. Only a single request can be in progress across all vaults.
    let weak = Arc::downgrade(state);
    thread::Builder::new()
        .name("image-analysis".into())
        .spawn(move || {
            let mut checked = Instant::now();
            loop {
                let Some(state) = weak.upgrade() else { return };
                let rotated = crate::enrichment::retry_credentials(&mut checked);
                let work = {
                    let mut state = state.write().unwrap();
                    if rotated {
                        state.images.resume_after_rotation();
                    }
                    state.images.take()
                };
                drop(state);
                let Some((id, job)) = work else {
                    thread::sleep(Duration::from_secs(1));
                    continue;
                };
                let name = &id.0.vault;
                let mut activity = obsidian_images::Activity::default();
                let caption = analyzer.describe(name, &vaults[name], &job.source, &mut activity);
                let Some(state) = weak.upgrade() else { return };
                let mut state = state.write().unwrap();
                // The write lock keeps readers out until finish publishes the new status.
                state.updates.file(&id.0);
                let State {
                    images,
                    index,
                    status,
                    processing,
                    ..
                } = &mut *state;
                let status = status.get_mut(name).unwrap();
                // Count work even when the embed changed while a request was in flight.
                status.image_activity.cache_hits += activity.cache_hits;
                status.image_activity.provider_attempts += activity.provider_attempts;
                status.image_activity.provider_errors += activity.provider_errors;
                images.finish(processing, index, status, id, &job, caption);
            }
        })?;
    Ok(())
}

fn failure_reason(code: &str) -> &'static str {
    match code {
        "service_unavailable" | "queue_full" => "service_unavailable",
        "daily_limit" => "daily_limit",
        "submission_uncertain" => "submission_uncertain",
        "invalid_request" => "invalid_request",
        "incomplete_or_refused" => "incomplete_or_refused",
        "invalid_image" => "invalid_image",
        "private_image" => "private_image",
        "missing_key" => "missing_key",
        "http_401" | "http_403" => "provider_access_denied",
        "http_429" | "rate_limit_exceeded" => "provider_rate_limited",
        "insufficient_quota" | "credit_balance_exhausted" => "provider_quota_exhausted",
        "http_400" | "http_413" | "http_415" | "http_422" => "provider_rejected_image",
        "cache_unavailable_or_busy" | "cache_unavailable" => "cache_unavailable_or_busy",
        "cache_publish_failed" => "cache_publish_failed",
        "invalid_cached_caption" => "invalid_cached_caption",
        "invalid_response" => "invalid_provider_response",
        "timeout" | "transport" | "connect" | "tls" | "dns" => "provider_network_error",
        "http_500" | "http_502" | "http_503" | "http_504" => "provider_error",
        _ => "image_processing_failed",
    }
}

impl WatchedIndex {
    /// Look only at current note embeds. Never reuse captions from a
    /// different vault, comment, remote URL or different image bytes.
    pub fn attachment_analysis(
        &self,
        vault: &str,
        path: &str,
        sha256: &str,
    ) -> Result<crate::ImageReport<String>, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let status = state.status.get(vault).ok_or("Unknown vault")?;
        let mut result = crate::ImageReport {
            metadata: None,
            description: None,
            status: if status.image_analysis {
                DescriptionStatus::NotIndexed
            } else {
                DescriptionStatus::Disabled
            },
            reason: None,
            retryable: false,
        };
        for ((file, i), job) in &state.images.jobs {
            if file.vault != vault || !matches!(&job.source,Source::Local(p,_) if p==path) {
                continue;
            }
            let Some(doc) = state.index.docs.get(file) else {
                continue;
            };
            if doc
                .metadata
                .structure
                .as_ref()
                .is_none_or(|s| *i >= s.images.len())
            {
                continue;
            }
            let report = state.image_description(file, &doc.metadata.revision, *i)?;
            if report.metadata.as_ref().is_some_and(|m| m.sha256 != sha256)
                || (report.description.is_some() && report.metadata.is_none())
            {
                continue;
            }
            result = crate::ImageReport {
                metadata: report.metadata,
                status: report.status,
                reason: report.reason,
                retryable: report.retryable,
                description: report.description.map(str::to_owned),
            };
            if result.description.is_some() {
                break;
            }
        }
        Ok(result)
    }
}

impl State {
    pub(super) fn image_description(
        &self,
        file: &FileId,
        revision: &str,
        image_index: usize,
    ) -> Result<crate::ImageReport<&str>, &'static str> {
        let report = |status, description, reason, retryable| {
            Ok(crate::ImageReport {
                metadata: None,
                status,
                description,
                reason,
                retryable,
            })
        };
        let status = self.status.get(&file.vault).ok_or("Unknown vault")?;
        if !status.image_analysis {
            return report(
                DescriptionStatus::Disabled,
                None,
                Some("image_analysis_disabled"),
                false,
            );
        }
        if status.stale() {
            return Err("Image descriptions unavailable during an incomplete scan");
        }
        // An edit can reorder the embeds between the live read and the next scan.
        let Some((id, doc)) = self
            .index
            .docs
            .get_key_value(file)
            .filter(|(_, doc)| doc.metadata.revision == revision)
        else {
            return report(
                DescriptionStatus::NotIndexed,
                None,
                Some("awaiting_index"),
                true,
            );
        };
        let key = (id.clone(), image_index);
        let report = |status, description, reason, retryable| {
            let mut result = report(status, description, reason, retryable)?;
            result.metadata = self
                .images
                .jobs
                .get(&key)
                .and_then(|job| job.metadata.clone());
            Ok(result)
        };
        if let Some(text) = doc.metadata.captions.get(&image_index) {
            return report(DescriptionStatus::Ready, Some(text.as_str()), None, false);
        }
        match self.images.jobs.get(&key) {
            None => {
                let reason = if self
                    .images
                    .enabled
                    .get(&file.vault)
                    .is_some_and(|(_, limit)| image_index >= *limit)
                {
                    "image_limit_reached"
                } else {
                    self.images
                        .skipped
                        .get(&key)
                        .copied()
                        .unwrap_or("image_untracked")
                };
                report(DescriptionStatus::Skipped, None, Some(reason), false)
            }
            Some(job) => match &job.failure {
                Some((_, code)) => report(
                    if job.next.is_some() {
                        DescriptionStatus::Failed
                    } else {
                        DescriptionStatus::FailedPermanently
                    },
                    None,
                    Some(failure_reason(code)),
                    job.next.is_some(),
                ),
                None => report(DescriptionStatus::Pending, None, None, true),
            },
        }
    }
}

impl Queue {
    pub(super) fn blocks(&self, vault: &str, blocks: &mut ProviderBlocks) {
        for ((file, _), job) in &self.jobs {
            if file.vault == vault
                && let Some((_, code)) = &job.failure
            {
                let reason = failure_reason(code);
                if matches!(
                    reason,
                    "missing_key"
                        | "provider_access_denied"
                        | "provider_rate_limited"
                        | "provider_quota_exhausted"
                        | "provider_network_error"
                        | "provider_error"
                ) {
                    *blocks.openai.entry(reason).or_default() += 1;
                }
            }
        }
    }

    pub(super) fn enabled_for(&self, name: &str) -> bool {
        self.enabled.contains_key(name)
    }

    fn resume_after_rotation(&mut self) {
        let now = Instant::now();
        for (id, job) in &mut self.jobs {
            if let Some((_, reason)) = &job.failure
                && obsidian_images::Analyzer::credential_failure(reason)
                && let Some(old) = job.next
            {
                self.order.remove(&(old, id.clone()));
                let job = Arc::make_mut(job);
                job.next = Some(now);
                // Keep the current failure visible until a real outcome arrives.
                // Periodic credential probes must not emit duplicate transitions.
                self.order.insert((now, id.clone()));
            }
        }
    }

    // Analysis sees only the resolved image. Preserve results across edits
    // at the same embed index if the URL, data or local file stamp still matches.
    pub(super) fn retain_captions(
        &self,
        index: &Index,
        id: &FileId,
        metadata: &mut Metadata,
        catalog: &Catalog<'_>,
    ) {
        let Some((file, old)) = index.docs.get_key_value(id) else {
            return;
        };
        let Some(note) = &metadata.structure else {
            return;
        };
        for (&i, caption) in &old.metadata.captions {
            if let Some(image) = note.images.get(i)
                && let Some(job) = self.jobs.get(&(file.clone(), i))
                && catalog.resolve(&id.path, image).as_ref() == Some(&job.source)
            {
                metadata.captions.insert(i, caption.clone());
            }
        }
    }

    pub(super) fn progress(&self, name: &str, status: &IndexStatus) -> crate::ImageProgress {
        let mut progress = crate::ImageProgress::default();
        let mut latest = None;
        let mut known = 0;
        for ((file, _), job) in &self.jobs {
            if file.vault != name {
                continue;
            }
            known += 1;
            if let Some((when, error)) = &job.failure {
                progress.failed += 1;
                if latest.is_none_or(|t| *when > t) {
                    latest = Some(*when);
                    progress.last_error = Some(error.clone());
                }
                if job.next.is_some() {
                    let retry = *when + retry_delay(error);
                    progress.next_retry = Some(progress.next_retry.map_or(retry, |r| r.min(retry)));
                } else {
                    progress.failed_permanently += 1;
                }
            }
        }
        progress.skipped = status.image_references.saturating_sub(known);
        progress.pending = known.saturating_sub(status.image_descriptions + progress.failed);
        progress
    }

    pub(super) fn refresh_comments(
        &mut self,
        name: &str,
        index: &mut Index,
        status: &mut IndexStatus,
    ) {
        if let Some((files, _)) = self.enabled.get(name) {
            self.refresh(name, index, status, files.clone(), true);
        }
    }

    pub(super) fn refresh(
        &mut self,
        name: &str,
        index: &mut Index,
        status: &mut IndexStatus,
        files: Files,
        changed: bool,
    ) {
        if let Some(corpus) = index.corpora.get(name) {
            status.markdown_notes = corpus.notes;
            status.image_references = corpus.images;
            status.image_descriptions = corpus.captions;
        }
        let Some((old, limit)) = self.enabled.get_mut(name) else {
            return;
        };
        status.image_analysis = true;
        if changed || files != *old {
            *old = files;
            let catalog = Catalog::new(old);
            self.skipped.retain(|(file, _), _| file.vault != name);
            // Inserting an earlier embed changes indices, not the rejected
            // input. Keep terminal outcomes for this note across reordering.
            let rejected = self
                .jobs
                .iter()
                .filter(|((file, _), job)| {
                    file.vault == name && job.failure.is_some() && job.next.is_none()
                })
                .map(|((file, _), job)| ((file.path.as_str(), &job.source), job))
                .collect::<HashMap<_, _>>();
            let mut jobs = BTreeMap::new();
            let mut stale = Vec::new();
            for (file, doc) in &index.docs {
                if file.vault != name {
                    continue;
                }
                let Some(note) = &doc.metadata.structure else {
                    continue;
                };
                // Count source positions before resolution so the work is bounded
                // even for missing links. All positions remain readable by index.
                let images = note
                    .images
                    .iter()
                    .chain(doc.metadata.comments.iter().flat_map(|p| &p.images));
                for (i, image) in images.take(*limit).enumerate() {
                    let id = (file.clone(), i);
                    let source = match catalog.resolve_checked(&file.path, image) {
                        Ok(source) if source.can_analyze(&self.private_hosts) => Some(source),
                        skipped => {
                            self.skipped
                                .insert(id.clone(), skipped.err().unwrap_or("private_image"));
                            None
                        }
                    };
                    if let Some(job) = self.jobs.get(&id)
                        && Some(&job.source) == source.as_ref()
                        && (job.failure.is_some()
                            || doc.metadata.captions.contains_key(&i)
                            || job.next.is_some_and(|t| t <= Instant::now()))
                    {
                        jobs.insert(id, job.clone());
                        continue;
                    }
                    if doc.metadata.captions.contains_key(&i) {
                        stale.push(id.clone())
                    }
                    if let Some(source) = source {
                        if let Some(job) = rejected.get(&(file.path.as_str(), &source)) {
                            jobs.insert(id, Arc::clone(job));
                            continue;
                        }
                        jobs.insert(
                            id,
                            Arc::new(Job {
                                metadata: None,
                                retries: 0,
                                source,
                                next: Some(Instant::now()),
                                failure: None,
                            }),
                        );
                    }
                }
            }
            for id in stale {
                replace(index, status, &id, None)
            }
            self.jobs.retain(|(file, _), _| file.vault != name);
            self.jobs.extend(jobs);
            self.order.retain(|(_, (file, _))| file.vault != name);
            self.order.extend(
                self.jobs
                    .iter()
                    .filter(|((file, _), _)| file.vault == name)
                    .filter_map(|(id, job)| job.next.map(|next| (next, id.clone()))),
            );
        }
    }

    fn take(&mut self) -> Option<(Id, Arc<Job>)> {
        if self.order.first()?.0 > Instant::now() {
            return None;
        }
        let (_, id) = self.order.pop_first()?;
        let job = self.jobs[&id].clone();
        Some((id, job))
    }

    fn finish(
        &mut self,
        processing: &mut processing::Journal,
        index: &mut Index,
        status: &mut IndexStatus,
        id: Id,
        job: &Arc<Job>,
        (caption, metadata): (
            Result<String, String>,
            Option<obsidian_images::ImageMetadata>,
        ),
    ) {
        // A changed source, rename or removal supersedes in-flight work.
        let Some(current) = self.jobs.get_mut(&id) else {
            return;
        };
        if !Arc::ptr_eq(job, current) {
            return;
        }
        let failure = caption
            .as_ref()
            .err()
            .map(|code| (SystemTime::now(), code.clone()));
        // A failed recheck must not leave an obsolete description searchable.
        let generation = status.generation;
        replace(index, status, &id, caption.ok());
        // Rehash local images periodically to catch preserved timestamps.
        // Unchanged content only performs a cache lookup.
        let mut retries = 0;
        let next = if let Some((_, reason)) = &failure {
            retry(reason, job.retries).map(|count| {
                retries = count;
                Instant::now() + retry_delay(reason)
            })
        } else if matches!(job.source, Source::Local(..)) {
            Some(Instant::now() + Duration::from_secs(300))
        } else {
            None
        };
        // Suppress identical cache rechecks and repeated failures of the same kind.
        let reason = failure.as_ref().map(|(_, code)| failure_reason(code));
        if generation != status.generation
            || (next.is_none() && job.next.is_some() && failure.is_some())
            || reason != job.failure.as_ref().map(|(_, code)| failure_reason(code))
        {
            use crate::comments::MediaStatus;
            let status = match (reason, next) {
                (None, _) => MediaStatus::Ready,
                (Some(_), Some(_)) => MediaStatus::Failed,
                (Some(_), None) => MediaStatus::FailedPermanently,
            };
            processing.record(
                index,
                &id.0,
                crate::index::Passage::Image(id.1),
                processing::Outcome {
                    stage: "analysis",
                    status,
                    reason,
                },
            );
        }
        // Another poll may have rebuilt the schedule while we waited.
        if let Some(old) = job.next {
            self.order.remove(&(old, id.clone()));
        }
        if let Some(when) = next {
            self.order.insert((when, id));
        }
        *current = Arc::new(Job {
            metadata,
            source: job.source.clone(),
            retries,
            next,
            failure,
        });
    }
}

fn replace(index: &mut Index, status: &mut IndexStatus, (file, i): &Id, value: Option<String>) {
    if index.set_caption(file, *i, value) {
        status.image_descriptions = index.corpora[&file.vault].captions;
        status.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::{Vaults, content_revision};
    use std::fs;

    #[test]
    fn rejected_image_survives_reordering_without_provider_alerts_or_retries() {
        use crate::comments::MediaStatus;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("One");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let path = root.join("Note.md");
        let text = "![](https://example.org/missing.png)";
        fs::write(&path, text).unwrap();
        let vaults = Vaults::new(vec!["One".into()])
            .unwrap()
            .mount(tmp.path())
            .unwrap();
        let state = Arc::new(RwLock::new(State::default()));
        let mut watcher = Watcher::new(state.clone());
        state
            .write()
            .unwrap()
            .images
            .enabled
            .insert("One".into(), (Files::new(), 4));
        watcher.refresh(&vaults);
        let file = FileId {
            vault: "One".into(),
            path: "Note.md".into(),
        };
        let baseline = state
            .read()
            .unwrap()
            .processing
            .page("One", None, 1)
            .unwrap()
            .next_cursor;
        let finish = |reason: &str| {
            let mut lock = state.write().unwrap();
            let State {
                images,
                index,
                status,
                processing,
                ..
            } = &mut *lock;
            let (id, job) = images.take().unwrap();
            images.finish(
                processing,
                index,
                status.get_mut("One").unwrap(),
                id,
                &job,
                (Err(reason.into()), None),
            );
        };
        finish("http_400");
        let edited = format!("More prose\n![](missing.png)\n{text}");
        for (revision, i) in [(text, 0), (edited.as_str(), 1)] {
            fs::write(&path, revision).unwrap();
            watcher.refresh(&vaults);
            let mut lock = state.write().unwrap();
            lock.images.resume_after_rotation();
            assert!(lock.images.take().is_none());
            let report = lock
                .image_description(&file, &content_revision(revision), i)
                .unwrap();
            assert_eq!(report.status, DescriptionStatus::FailedPermanently);
            assert_eq!(report.reason, Some("provider_rejected_image"));
            assert!(!report.retryable);
            let progress = lock.images.progress("One", &lock.status["One"]);
            assert_eq!((progress.failed, progress.failed_permanently), (1, 1));
            assert!(progress.next_retry.is_none());
            let mut blocks = ProviderBlocks::default();
            lock.images.blocks("One", &mut blocks);
            assert!(blocks.openai.is_empty());
            let events = lock.processing.page("One", Some(&baseline), 50).unwrap();
            assert_eq!(events.changes.len(), 1);
            assert_eq!(events.changes[0].status, MediaStatus::FailedPermanently);
        }
        let fixed = edited.replace("missing.png)", "replacement.png)");
        fs::write(&path, &fixed).unwrap();
        watcher.refresh(&vaults);
        finish("http_503");
        let lock = state.read().unwrap();
        let report = lock
            .image_description(&file, &content_revision(&fixed), 1)
            .unwrap();
        assert_eq!(report.status, DescriptionStatus::Failed);
        assert!(report.retryable);
        assert!(
            lock.images
                .progress("One", &lock.status["One"])
                .next_retry
                .is_some()
        );
    }

    #[test]
    fn failures_after_dispatch_have_a_finite_retry_budget() {
        for reason in [
            "submission_uncertain",
            "cache_publish_failed",
            "incomplete_or_refused",
            "invalid_response",
            "invalid_request",
            "invalid_cached_caption",
            "http_400",
            "unknown",
        ] {
            assert_eq!(retry(reason, 0), None, "{reason}");
        }
        assert_eq!(retry("timeout", 0), Some(1));
        assert_eq!(retry("daily_limit", 1), Some(1));
        assert_eq!(retry("http_503", 1), Some(2));
        assert_eq!(retry("connect", 2), None);
    }

    #[test]
    fn only_pre_request_cache_failures_get_a_short_retry() {
        for reason in ["cache_unavailable_or_busy", "cache_unavailable"] {
            assert_eq!(retry_delay(reason).as_secs(), 15);
            assert_eq!(failure_reason(reason), "cache_unavailable_or_busy");
        }
        for reason in ["cache_publish_failed", "http_429", "timeout"] {
            assert_eq!(retry_delay(reason).as_secs(), 900);
        }
    }

    #[test]
    fn captions_are_searchable_but_never_change_note_offsets_or_survive_image_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("One");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let text =
            "Houdini\n![art](art.png \"Moonlight\")\n![](https://example.org/img)\n![](art.png)\n";
        fs::write(root.join("Note.md"), text).unwrap();
        fs::write(root.join("art.png"), b"fake").unwrap();
        let vaults = Vaults::new(vec!["One".into()])
            .unwrap()
            .mount(tmp.path())
            .unwrap();
        let state = Arc::new(RwLock::new(State::default()));
        let mut watcher = Watcher::new(state.clone());
        state
            .write()
            .unwrap()
            .images
            .enabled
            .insert("One".into(), (Files::new(), 2));
        watcher.refresh(&vaults);
        let file = FileId {
            vault: "One".into(),
            path: "Note.md".into(),
        };
        let lookup = |source: &str, image_index| {
            state
                .read()
                .unwrap()
                .image_description(&file, &content_revision(source), image_index)
                .map(|result| (result.status, result.description.map(str::to_owned)))
                .unwrap()
        };
        assert_eq!(lookup(text, 0), (DescriptionStatus::Pending, None));
        assert_eq!(lookup(text, 2), (DescriptionStatus::Skipped, None));
        let baseline = state
            .read()
            .unwrap()
            .processing
            .page("One", None, 1)
            .unwrap()
            .next_cursor;
        let (id, pending) = {
            let mut lock = state.write().unwrap();
            let State {
                images,
                index,
                status,
                processing,
                ..
            } = &mut *lock;
            assert_eq!(status["One"].image_references, 3);
            assert_eq!(status["One"].markdown_notes, 1);
            status.get_mut("One").unwrap().image_activity.cache_hits = 2;
            let initial = images.progress("One", &status["One"]);
            assert_eq!((initial.pending, initial.skipped), (2, 1));
            assert_eq!(images.jobs.len(), 2);
            let (id, job) = images.take().unwrap();
            images.finish(
                processing,
                index,
                status.get_mut("One").unwrap(),
                id,
                &job,
                (
                    Ok("Blue sailboat in a harbor".into()),
                    Some(obsidian_images::ImageMetadata {
                        format: "png".into(),
                        mime_type: "image/png".into(),
                        width: 640,
                        height: 480,
                        size_bytes: 12345,
                        sha256: "a".repeat(64),
                    }),
                ),
            );
            let hits = index.search("blue sailboat", None, 1).unwrap();
            assert_eq!(hits[0].snippet, "Blue sailboat in a harbor");
            assert_eq!(hits[0].line, Some(2));
            assert_eq!(hits[0].image_index, Some(0));
            let filter = crate::Filters {
                phrase: Some("sailboat in a harbor".into()),
                ..Default::default()
            };
            let hit = index
                .search_filtered(Some("Houdini"), None, 1, filter)
                .unwrap();
            assert_eq!(hit[0].image_index, Some(0));
            assert_eq!(hit[0].line, Some(2));
            let exclude = crate::Filters {
                exclude: vec!["sailboat".into()],
                ..Default::default()
            };
            assert!(
                index
                    .search_filtered(Some("Houdini"), None, 1, exclude)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(hits[0].revision, content_revision(text));
            let combined = index.search("Houdini Moonlight sailboat", None, 1).unwrap();
            assert_eq!(
                combined[0].matched_terms,
                ["houdini", "moonlight", "sailboat"]
            );
            assert_eq!(status["One"].image_descriptions, 1);
            let (id, job) = images.take().unwrap();
            images.finish(
                processing,
                index,
                status.get_mut("One").unwrap(),
                id.clone(),
                &job,
                (Err("http_429".into()), None),
            );
            let progress = images.progress("One", &status["One"]);
            assert_eq!(progress.failed, 1);
            assert_eq!(progress.pending, 0);
            assert_eq!(progress.last_error.as_deref(), Some("http_429"));
            let mut blocks = ProviderBlocks::default();
            images.blocks("One", &mut blocks);
            assert_eq!(blocks.openai["provider_rate_limited"], 1);
            assert!(progress.next_retry.is_some());
            assert!(!status["One"].stale());
            (id, job)
        };
        assert_eq!(
            lookup(text, 0),
            (
                DescriptionStatus::Ready,
                Some("Blue sailboat in a harbor".into())
            )
        );
        assert_eq!(
            state
                .read()
                .unwrap()
                .image_description(&file, &content_revision(text), 0)
                .unwrap()
                .metadata
                .unwrap()
                .width,
            640
        );
        assert_eq!(lookup(text, 1), (DescriptionStatus::Failed, None));
        let search = WatchedIndex {
            state: state.clone(),
            _lifetime: Arc::new(Worker(mpsc::sync_channel(1).0)),
        };
        let attachment = |sha: &str| {
            search
                .attachment_analysis("One", "art.png", sha)
                .unwrap()
                .description
        };
        assert_eq!(
            attachment(&"a".repeat(64)).as_deref(),
            Some("Blue sailboat in a harbor")
        );
        assert!(attachment(&"b".repeat(64)).is_none());
        // Editing prose must not clear captions or bypass a failed image's
        // retry delay. The same embeds now appear one line later.
        let edited = format!("Preface\n{text}");
        fs::write(root.join("Note.md"), &edited).unwrap();
        assert_eq!(lookup(&edited, 0), (DescriptionStatus::NotIndexed, None));
        watcher.refresh(&vaults);
        assert_eq!(lookup(text, 0), (DescriptionStatus::NotIndexed, None));
        assert_eq!(lookup(&edited, 0).0, DescriptionStatus::Ready);
        {
            let mut lock = state.write().unwrap();
            let hit = lock.index.search("sailboat", None, 1).unwrap();
            assert_eq!(hit.len(), 1);
            assert_eq!(hit[0].revision, content_revision(&edited));
            assert_eq!(hit[0].line, Some(3));
            assert_eq!(lock.status["One"].image_descriptions, 1);
            assert_eq!(lock.status["One"].image_activity.cache_hits, 2);
            assert_eq!(lock.status["One"].markdown_notes, 1);
            assert_eq!(lock.images.progress("One", &lock.status["One"]).failed, 1);
            assert!(lock.images.take().is_none());
            lock.images.resume_after_rotation();
            let (retry, job) = lock.images.take().unwrap();
            assert_eq!(retry, id);
            let State {
                images,
                processing,
                index,
                status,
                ..
            } = &mut *lock;
            images.finish(
                processing,
                index,
                status.get_mut("One").unwrap(),
                retry,
                &job,
                (Err("http_429".into()), None),
            );
            assert!(lock.images.take().is_none());
        }
        fs::remove_file(root.join("art.png")).unwrap();
        watcher.refresh(&vaults);
        assert_eq!(lookup(&edited, 0), (DescriptionStatus::Skipped, None));
        assert!(
            state
                .read()
                .unwrap()
                .index
                .search("sailboat", None, 1)
                .unwrap()
                .is_empty()
        );
        fs::write(root.join("Note.md"), "changed").unwrap();
        watcher.refresh(&vaults);
        let mut lock = state.write().unwrap();
        let State {
            images,
            index,
            status,
            processing,
            ..
        } = &mut *lock;
        images.finish(
            processing,
            index,
            status.get_mut("One").unwrap(),
            id,
            &pending,
            (Ok("stale".into()), None),
        );
        assert!(index.search("stale", None, 1).unwrap().is_empty());
        assert_eq!(status["One"].image_descriptions, 0);
        let events = processing.page("One", Some(&baseline), 50).unwrap();
        assert_eq!(events.changes.len(), 2);
        assert_eq!(
            events.changes[0].status,
            crate::comments::MediaStatus::Ready
        );
        assert_eq!(
            events.changes[1].reason.as_deref(),
            Some("provider_rate_limited")
        );
        assert!(!serde_json::to_string(&events).unwrap().contains("sailboat"));
    }
}
