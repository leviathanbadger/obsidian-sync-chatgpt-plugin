//! The watcher serializes edits with complete scans. Redis I/O never holds
//! the search lock. Publish a user edit only after the durable compare-and-set.
use super::*;
use crate::comments::{Book, Capabilities, Comment, Edit, MAX_BODY, MAX_PER_NOTE, Options};
use obsidian_cache::ResultCache;
use std::collections::BTreeMap;

const OFFLINE: &str = "Comment storage unavailable. Check Redis and retry.";
const DISABLED: &str = "Comments are disabled or Redis is not configured.";

#[derive(Default)]
pub(super) struct Library {
    options: Options,
    cache: Option<ResultCache>,
    books: HashMap<String, Stored>,
}

#[derive(Default)]
pub(super) struct Stored {
    book: Book,
    persisted: String,
    dirty: bool,
    reload: bool,
}

impl Library {
    pub(super) fn new(options: Options) -> Self {
        Self {
            options,
            cache: options
                .enabled
                .then(ResultCache::configured)
                .and_then(Result::ok),
            ..Default::default()
        }
    }

    fn get(&self, name: &str) -> Result<&Stored, &'static str> {
        self.cache.as_ref().ok_or(DISABLED)?;
        self.books.get(name).filter(|s| !s.reload).ok_or(OFFLINE)
    }
}

impl State {
    fn capabilities(&self, name: &str) -> Capabilities {
        let enabled = self.comments.cache.is_some();
        let options = self.comments.options;
        let (metadata, analysis) = self.video_options(name);
        Capabilities {
            enabled,
            loaded: self.comments.get(name).is_ok(),
            image_analysis: enabled && options.image_analysis && self.images.enabled_for(name),
            video_metadata: enabled && options.video_analysis && metadata,
            video_analysis: enabled && options.video_analysis && analysis,
            max_comments_per_note: MAX_PER_NOTE,
            max_body_bytes: MAX_BODY,
        }
    }

    fn attach(&mut self, name: &str) -> bool {
        let options = self.capabilities(name);
        let mut by_file = BTreeMap::<FileId, Vec<&Comment>>::new();
        for file in self
            .index
            .docs
            .iter()
            .filter(|(id, d)| id.vault == name && !d.metadata.comments.is_empty())
            .map(|(id, _)| id)
        {
            by_file.insert(file.as_ref().clone(), vec![]);
        }
        for record in &self.comments.books[name].book.0 {
            if let Some(path) = &record.comment.path {
                by_file
                    .entry(file(name, path))
                    .or_default()
                    .push(&record.comment);
            }
        }
        let mut changed = false;
        for (id, comments) in by_file {
            changed |= self.index.attach_comments(&id, &comments, &options);
        }
        changed
    }

    pub(super) fn reconcile_comments(
        &mut self,
        name: &str,
        loaded: Option<Stored>,
        events: Vec<Change>,
        refresh: bool,
        overflow: bool,
    ) -> bool {
        let first = loaded.is_some();
        if let Some(stored) = loaded {
            self.comments.books.insert(name.to_owned(), stored);
        }
        let Some(stored) = self.comments.books.get_mut(name) else {
            return false;
        };
        if !first && (stored.book.0.is_empty() || (!refresh && !overflow && events.is_empty())) {
            return false;
        }
        let previous = stored.book.clone();
        stored
            .book
            .reconcile(name, &self.index, &events, first || overflow);
        stored.dirty |= previous != stored.book;
        self.attach(name)
    }
}

fn file(name: &str, path: &str) -> FileId {
    FileId {
        vault: name.to_owned(),
        path: path.to_owned(),
    }
}

impl Book {
    fn reconcile(&mut self, name: &str, index: &Index, events: &[Change], first: bool) {
        let mut counts = HashMap::<String, usize>::new();
        for record in &self.0 {
            if let Some(path) = &record.comment.path {
                *counts.entry(path.clone()).or_default() += 1;
            }
        }
        for record in &mut self.0 {
            let c = &mut record.comment;
            if c.path.is_none() && !c.pending_rename {
                continue;
            }
            let original = c.clone();
            let Some(mut path) = c.path.clone().or_else(|| c.previous_path.clone()) else {
                continue;
            };
            // A removal can be published after a new note and new comments
            // already exist at that path. Only move the missing note's records.
            if !c.pending_rename
                && let Some(doc) = index.docs.get(&file(name, &path))
            {
                record.revision = doc.metadata.revision.clone();
                continue;
            }
            let mut removed = false;
            for change in events {
                if change.kind == "renamed" && change.previous_path.as_ref() == Some(&path) {
                    path = change.path.clone();
                    c.pending_rename = false;
                } else if change.kind == "removed" && change.path == path {
                    removed = true;
                    break;
                }
            }
            // On restart the in-memory journal is gone. Only recover a unique
            // exact match for a missing path. Never revive confirmed orphans.
            if first {
                let mut candidates = index.docs.iter().filter(|(id, d)| {
                    id.vault == name
                        && d.metadata.structure.is_some()
                        && !d.text.trim().is_empty()
                        && d.metadata.revision == record.revision
                });
                if let Some((id, _)) = candidates.next()
                    && candidates.next().is_none()
                {
                    path = id.path.clone();
                } else {
                    removed = true;
                }
                c.pending_rename = false;
            }
            if !removed
                && !c.pending_rename
                && let Some(doc) = index.docs.get(&file(name, &path))
            {
                if c.path.as_ref() != Some(&path) {
                    let count = counts.entry(path.clone()).or_default();
                    if *count < MAX_PER_NOTE {
                        *count += 1;
                        if c.path.is_some() {
                            c.previous_path = c.path.take();
                        }
                        c.path = Some(path.clone());
                    } else {
                        removed = true;
                    }
                }
                record.revision = doc.metadata.revision.clone();
            } else if !removed {
                c.pending_rename = true;
            }
            if removed || c.pending_rename {
                if let Some(old) = c.path.take() {
                    c.previous_path = Some(old);
                }
                if removed {
                    c.pending_rename = false;
                }
            }
            if *c != original {
                c.touch();
            }
        }
    }
}

impl Watcher {
    pub(super) fn load_comments(&self, name: &str) -> Option<Stored> {
        let cache = {
            let state = self.state.read().ok()?;
            if state.comments.books.get(name).is_some_and(|s| !s.reload) {
                return None;
            }
            state.comments.cache.clone()?
        };
        let persisted = cache.load_comments(name).ok()?;
        let book: Book = if persisted.is_empty() {
            Book::default()
        } else {
            serde_json::from_str(&persisted).ok()?
        };
        book.validate().ok()?;
        Some(Stored {
            book,
            persisted,
            dirty: false,
            reload: false,
        })
    }

    pub(super) fn flush_comments(&self, name: &str) {
        let (cache, old, new) = {
            let state = self.state.read().unwrap();
            let Ok(stored) = state.comments.get(name) else {
                return;
            };
            if !stored.dirty {
                return;
            }
            (
                state.comments.cache.clone().unwrap(),
                stored.persisted.clone(),
                serde_json::to_string(&stored.book).unwrap(),
            )
        };
        if cache.save_comments(name, &old, &new).is_ok() {
            let mut state = self.state.write().unwrap();
            let stored = state.comments.books.get_mut(name).unwrap();
            stored.persisted = new;
            stored.dirty = false;
        }
    }

    pub(super) fn edit_comment(&self, name: &str, edit: Edit) -> Result<Comment, &'static str> {
        let (cache, old, mut book) = {
            let state = self.state.read().map_err(|_| OFFLINE)?;
            let stored = state.comments.get(name)?;
            if stored.dirty || state.status.get(name).is_none_or(IndexStatus::stale) {
                return Err(OFFLINE);
            }
            if let Some((path, rev)) = edit.destination()
                && state.index.docs.get(&file(name, path)).is_none_or(|doc| {
                    doc.metadata.structure.is_none() || doc.metadata.revision != rev
                })
            {
                return Err(
                    "Expected a current indexed Markdown note. Refresh the path and revision.",
                );
            }
            (
                state.comments.cache.clone().unwrap(),
                stored.persisted.clone(),
                stored.book.clone(),
            )
        };
        let result = book.edit(edit)?;
        let data = serde_json::to_string(&book).map_err(|_| OFFLINE)?;
        // Reserve headroom for path and lifecycle metadata during automatic moves.
        if data.len() > 6 * 1024 * 1024 && data.len() >= old.len() {
            return Err("Vault comment storage limit reached");
        }
        if cache.save_comments(name, &old, &data).is_err() {
            // A lost reply may hide a successful commit. Reload the authoritative
            // snapshot on the next scan before accepting another edit.
            let mut state = self.state.write().map_err(|_| OFFLINE)?;
            state.comments.books.get_mut(name).unwrap().reload = true;
            return Err(
                "Comment save could not be confirmed. Check the comment list before retrying.",
            );
        }
        let mut state = self.state.write().map_err(|_| OFFLINE)?;
        state.comments.books.insert(
            name.into(),
            Stored {
                book,
                persisted: data,
                dirty: false,
                reload: false,
            },
        );
        state.updates.vault(name);
        if state.attach(name) {
            let State {
                images,
                index,
                status,
                ..
            } = &mut *state;
            let current = status.get_mut(name).unwrap();
            current.generation += 1;
            images.refresh_comments(name, index, current);
            state.refresh_videos(name);
        }
        Ok(result)
    }
}

impl State {
    fn comment_media(
        &self,
        name: &str,
        c: &Comment,
        offset: Option<usize>,
    ) -> Result<crate::comments::Media, &'static str> {
        use crate::{
            DescriptionStatus,
            comments::{Kind, Media, MediaStatus},
        };
        let mut media = Media::new(offset);
        let Some(path) = &c.path else {
            return Ok(media);
        };
        let file = file(name, path);
        let Some(doc) = self.index.docs.get(&file) else {
            return Ok(media);
        };
        let Some(note) = &doc.metadata.structure else {
            return Ok(media);
        };
        let mut image = note.images.len();
        let mut video = note.videos.len();
        for p in &doc.metadata.comments {
            if p.version == c.version {
                for i in 0..p.images.len() {
                    let (status, text) =
                        self.image_description(&file, &doc.metadata.revision, image + i)?;
                    let status = match status {
                        DescriptionStatus::Pending => MediaStatus::Pending,
                        DescriptionStatus::Ready => MediaStatus::Ready,
                        DescriptionStatus::Failed => MediaStatus::Failed,
                        _ => MediaStatus::Skipped,
                    };
                    media.record(Kind::Image, i, status, text, None);
                }
                for (i, v) in p.videos.iter().enumerate() {
                    let (status, text, reason) = self.comment_video(&file, video + i, &v.id);
                    media.record(Kind::Video, i, status, text, reason);
                }
                break;
            }
            image += p.images.len();
            video += p.videos.len();
        }
        Ok(media)
    }
}

impl WatchedIndex {
    pub fn read_comment(
        &self,
        name: &str,
        id: &str,
        offset: Option<usize>,
    ) -> Result<(Comment, crate::comments::Media), &'static str> {
        let state = self.state.read().map_err(|_| OFFLINE)?;
        let stored = state.comments.get(name)?;
        let record = stored
            .book
            .0
            .iter()
            .find(|r| r.comment.id == id)
            .ok_or("Unknown comment in this vault")?;
        let media = state.comment_media(name, &record.comment, offset)?;
        Ok((record.comment.clone(), media))
    }
    pub fn comment_media(
        &self,
        name: &str,
        c: &Comment,
    ) -> Result<crate::comments::Media, &'static str> {
        self.state
            .read()
            .map_err(|_| OFFLINE)?
            .comment_media(name, c, None)
    }
    pub fn comment_capabilities(&self, name: &str) -> Result<Capabilities, &'static str> {
        Ok(self.state.read().map_err(|_| OFFLINE)?.capabilities(name))
    }
    pub fn edit_comment(&self, name: String, edit: Edit) -> Result<Comment, &'static str> {
        let (tx, rx) = mpsc::channel();
        self._lifetime
            .0
            .try_send(Command::Comment(name, Box::new(edit), tx))
            .map_err(|_| "Comment queue busy")?;
        rx.recv().map_err(|_| OFFLINE)?
    }

    pub fn list_comments(
        &self,
        name: &str,
        path: Option<&str>,
        id: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Comment>, usize), &'static str> {
        let state = self.state.read().map_err(|_| OFFLINE)?;
        let stored = state.comments.get(name)?;
        let mut total = 0;
        let mut result = vec![];
        for r in &stored.book.0 {
            let c = &r.comment;
            if id.map_or(!c.pending_rename && c.path.as_deref() == path, |id| {
                c.id == id
            }) {
                if total >= offset && result.len() < limit {
                    result.push(c.clone());
                }
                total += 1;
            }
        }
        Ok((result, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::Record;
    use obsidian_vaults::content_revision;

    fn create(body: &str) -> Edit {
        Edit::Create {
            path: "Anchor.md".into(),
            revision: content_revision("note"),
            source: "Example".into(),
            title: "Background".into(),
            body: body.into(),
        }
    }

    #[test]
    fn enforce_count_bytes_and_optimistic_versions() {
        for text in [" ", "\x07", &"é".repeat(MAX_BODY / 2 + 1)] {
            assert!(Book::default().edit(create(text)).is_err());
        }
        let mut book = Book::default();
        let first = book.edit(create(&"é".repeat(MAX_BODY / 2))).unwrap();
        assert!(
            book.edit(Edit::Delete {
                id: first.id.clone(),
                expected_version: Some("old".into())
            })
            .is_err()
        );
        for _ in 1..MAX_PER_NOTE {
            book.edit(create("body")).unwrap();
        }
        assert!(book.clone().edit(create("one too many")).is_err());
        book.edit(Edit::Delete {
            id: first.id,
            expected_version: Some(first.version),
        })
        .unwrap();
        book.edit(create("replacement")).unwrap();
    }

    #[test]
    fn only_unambiguous_restart_moves_are_recovered_and_orphans_stay_detached() {
        let mut book = Book::default();
        let c = book.edit(create("body")).unwrap();
        let mut index = Index::default();
        index.insert(file("A", "Moved.md"), "note".into());
        index.insert(file("B", "Different.md"), "note".into());
        book.reconcile("A", &index, &[], true);
        assert_eq!(book.0[0].comment.path.as_deref(), Some("Moved.md"));
        index.remove(&file("A", "Moved.md"));
        for name in ["Copy.md", "Other.md"] {
            index.insert(file("A", name), "note".into());
        }
        book.reconcile("A", &index, &[], true);
        index.remove(&file("A", "Other.md"));
        book.reconcile("A", &index, &[], true);
        let Record { comment, .. } = &book.0[0];
        assert!(comment.path.is_none() && !comment.pending_rename);
        assert_eq!(comment.previous_path.as_deref(), Some("Moved.md"));
        assert_eq!(comment.id, c.id);
    }

    #[test]
    fn delayed_deletion_ignores_new_comments_at_reused_path() {
        let mut book = Book::default();
        let old = book.edit(create("original")).unwrap();
        let mut index = Index::default();
        book.reconcile("A", &index, &[], false);
        assert!(book.0[0].comment.pending_rename);
        assert!(
            book.edit(Edit::Reattach {
                id: old.id,
                expected_version: None,
                path: "New.md".into(),
                revision: "rev".into()
            })
            .is_err()
        );
        index.insert(file("A", "Anchor.md"), "replacement".into());
        let new = book.edit(create("second")).unwrap();
        let event = Change {
            path: "Anchor.md".into(),
            kind: "removed",
            previous_path: None,
            previous_revision: Some(content_revision("note")),
            revision: None,
            rename_basis: None,
            similarity: None,
            observed_at: std::time::SystemTime::now(),
        };
        book.reconcile("A", &index, &[event], false);
        assert!(book.0[0].comment.path.is_none() && !book.0[0].comment.pending_rename);
        assert_eq!(book.0[1].comment, new);
    }

    #[test]
    fn separate_comment_passages_preserve_note_and_media_offsets() {
        let mut index = Index::default();
        let file = file("A", "Anchor.md");
        let text = "Example note\n![](note.png)";
        index.insert(file.clone(), text.into());
        let file = Arc::new(file);
        index.set_caption(&file, 0, Some("otter".into()));
        let mut book = Book::default();
        let first = book.edit(create("crystal ![](a.png)")).unwrap();
        let second = book.edit(create("pendulum")).unwrap();
        let mut caps = State::default().capabilities("A");
        index.attach_comments(&file, &[&first, &second], &caps);
        assert_eq!(index.corpora["A"].images, 1);
        assert_eq!(
            index.search("pendulum", None, 1).unwrap()[0].comment_id,
            Some(second.id.clone())
        );
        caps.image_analysis = true;
        index.attach_comments(&file, &[&first], &caps);
        assert_eq!(index.corpora["A"].images, 2);
        index.set_caption(&file, 1, Some("platinum".into()));
        let hits = index.search("platinum", None, 1).unwrap();
        assert_eq!(hits[0].comment_id.as_ref(), Some(&first.id));
        assert_eq!(hits[0].line, None);
        assert_eq!(hits[0].image_index, None);
        index.attach_comments(&file, &[], &caps);
        assert!(index.search("platinum", None, 1).unwrap().is_empty());
        let hit = index.search("otter", None, 1).unwrap().remove(0);
        assert_eq!(hit.image_index, Some(0));
        assert_eq!(hit.comment_count, 0);
        assert_eq!(hit.revision, content_revision(text));
    }
}
