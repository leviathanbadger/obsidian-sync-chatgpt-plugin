//! Background enrichment. Network and Redis waits never hold the text index lock.
use super::*;
use obsidian_images::Source;
use std::collections::{BTreeMap, BTreeSet};

type Files = BTreeMap<String, FileStamp>;
type Id = (Arc<FileId>, usize);

struct Job {
    revision: String,
    source: Source,
    next: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Queue {
    enabled: HashMap<String, Files>,
    jobs: BTreeMap<Id, Arc<Job>>,
    order: BTreeSet<(Instant, Id)>,
}

pub(super) fn start(
    state: &Arc<RwLock<State>>,
    vaults: Arc<MountedVaults>,
    analyzer: Analyzer,
) -> io::Result<()> {
    for name in vaults.keys().filter(|name| analyzer.enabled(name)) {
        state
            .write()
            .unwrap()
            .images
            .enabled
            .insert(name.clone(), Files::new());
    }
    // A weak handle prevents the HTTP client's lifetime from keeping a server
    // alive. Only a single request can be in progress across all vaults.
    let weak = Arc::downgrade(state);
    thread::Builder::new()
        .name("image-analysis".into())
        .spawn(move || {
            loop {
                let Some(state) = weak.upgrade() else { return };
                let work = state.write().unwrap().images.take();
                drop(state);
                let Some((id, job)) = work else {
                    thread::sleep(Duration::from_secs(1));
                    continue;
                };
                let name = &id.0.vault;
                let caption = analyzer.describe(name, &vaults[name], &job.source);
                let Some(state) = weak.upgrade() else { return };
                let mut state = state.write().unwrap();
                let State {
                    images,
                    index,
                    status,
                } = &mut *state;
                images.finish(index, status.get_mut(name).unwrap(), id, &job, caption);
            }
        })?;
    Ok(())
}

impl Queue {
    pub(super) fn refresh(
        &mut self,
        name: &str,
        index: &mut Index,
        status: &mut IndexStatus,
        files: Files,
        changed: bool,
    ) {
        let Some(old) = self.enabled.get_mut(name) else {
            return;
        };
        status.image_analysis = true;
        if changed || files != *old {
            *old = files;
            let mut jobs = BTreeMap::new();
            let mut stale = Vec::new();
            for (file, doc) in &index.docs {
                if file.vault != name {
                    continue;
                }
                let Some(note) = &doc.metadata.structure else {
                    continue;
                };
                for (i, image) in note.images.iter().enumerate() {
                    let id = (file.clone(), i);
                    let source = Source::resolve(&file.path, image, old);
                    if let Some(job) = self.jobs.get(&id)
                        && job.revision == doc.metadata.revision
                        && Some(&job.source) == source.as_ref()
                    {
                        jobs.insert(id, job.clone());
                        continue;
                    }
                    if doc.metadata.captions.contains_key(&i) {
                        stale.push(id.clone())
                    }
                    if let Some(source) = source {
                        jobs.insert(
                            id,
                            Arc::new(Job {
                                revision: doc.metadata.revision.clone(),
                                source,
                                next: Some(Instant::now()),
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
        for (file, doc) in &index.docs {
            if file.vault == name
                && let Some(note) = &doc.metadata.structure
            {
                status.image_references += note.images.len();
                status.image_descriptions += doc.metadata.captions.len();
            }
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
        index: &mut Index,
        status: &mut IndexStatus,
        id: Id,
        job: &Arc<Job>,
        caption: Option<String>,
    ) {
        // An edit, file replacement, rename or removal supersedes in-flight work.
        let Some(current) = self.jobs.get_mut(&id) else {
            return;
        };
        if !Arc::ptr_eq(job, current) {
            return;
        }
        let retry = caption.is_none();
        if let Some(caption) = caption {
            replace(index, status, &id, Some(caption));
        }
        // Rehash local images periodically to catch preserved timestamps.
        // Unchanged content only performs a cache lookup.
        let next = if retry {
            Some(Instant::now() + Duration::from_secs(900))
        } else if matches!(job.source, Source::Local(..)) {
            Some(Instant::now() + Duration::from_secs(300))
        } else {
            None
        };
        // Another poll may have rebuilt the schedule while we waited.
        if let Some(old) = job.next {
            self.order.remove(&(old, id.clone()));
        }
        if let Some(when) = next {
            self.order.insert((when, id));
        }
        *current = Arc::new(Job {
            source: job.source.clone(),
            revision: job.revision.clone(),
            next,
        });
    }
}

fn replace(index: &mut Index, status: &mut IndexStatus, (file, i): &Id, value: Option<String>) {
    let doc = &index.docs[file];
    if doc.metadata.captions.get(i) == value.as_ref() {
        return;
    }
    let mut metadata = doc.metadata.clone();
    if let Some(text) = value {
        if metadata.captions.insert(*i, text).is_none() {
            status.image_descriptions += 1
        }
    } else {
        metadata.captions.remove(i);
        status.image_descriptions = status.image_descriptions.saturating_sub(1);
    }
    index.insert_prepared((**file).clone(), doc.text.clone(), metadata);
    status.generation += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::{Vaults, content_revision};
    use std::fs;

    #[test]
    fn captions_are_searchable_but_never_change_note_offsets_or_survive_image_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("One");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let text = "Title\n![[art.png]]\n![](https://example.org/img)\n";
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
            .insert("One".into(), Files::new());
        watcher.refresh(&vaults);
        let (id, pending) = {
            let mut lock = state.write().unwrap();
            let State {
                images,
                index,
                status,
            } = &mut *lock;
            assert_eq!(status["One"].image_references, 2);
            let (id, job) = images.take().unwrap();
            images.finish(
                index,
                status.get_mut("One").unwrap(),
                id,
                &job,
                Some("Blue sailboat in a harbor".into()),
            );
            let hits = index.search("blue sailboat", None, 1).unwrap();
            assert_eq!(hits[0].snippet, "Blue sailboat in a harbor");
            assert_eq!(hits[0].line, Some(2));
            assert_eq!(hits[0].image_index, Some(0));
            assert_eq!(hits[0].revision, content_revision(text));
            assert_eq!(status["One"].image_descriptions, 1);
            images.take().unwrap()
        };
        fs::remove_file(root.join("art.png")).unwrap();
        watcher.refresh(&vaults);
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
        } = &mut *lock;
        images.finish(
            index,
            status.get_mut("One").unwrap(),
            id,
            &pending,
            Some("stale".into()),
        );
        assert!(index.search("stale", None, 1).unwrap().is_empty());
        assert_eq!(status["One"].image_descriptions, 0);
    }
}
