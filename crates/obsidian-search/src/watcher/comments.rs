//! The watcher serializes edits with complete scans. Redis I/O never holds
//! the search lock. Publish a user edit only after the durable compare-and-set.
use super::*;
use crate::comments::{Book, Capabilities, Comment, Edit, MAX_BODY, MAX_PER_NOTE, Options};
use obsidian_cache::{CacheError, ResultCache};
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

impl Stored {
    fn flushed(&mut self, new: String, result: Result<(), CacheError>) {
        match result {
            Ok(()) => {
                self.persisted = new;
                self.dirty = false;
            }
            // A newer snapshot won the compare-and-set. Reconcile against
            // that book on the next complete scan, never overwrite it.
            Err(CacheError::Busy) => self.reload = true,
            // On transport failure the same write is safe to retry.
            Err(_) => {}
        }
    }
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
        for record in &self.comments.books[name].book.records {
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
        if !first
            && (stored.book.records.is_empty() || (!refresh && !overflow && events.is_empty()))
        {
            return false;
        }
        let previous = stored.book.records.clone();
        stored.book.reconcile(
            name,
            &self.index,
            &events,
            first || overflow,
            self.journals.get(name),
        );
        stored.dirty |= previous != stored.book.records;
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
    fn reconcile(
        &mut self,
        name: &str,
        index: &Index,
        events: &[Change],
        first: bool,
        journal: Option<&changes::Journal>,
    ) {
        let mut counts = HashMap::<String, usize>::new();
        for record in &self.records {
            if let Some(path) = &record.comment.path {
                *counts.entry(path.clone()).or_default() += 1;
            }
        }
        for record in &mut self.records {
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
            let mut renamed = false;
            let mut removed = false;
            let mut reason = "no_confirmed_rename";
            for change in events {
                if change.kind == "renamed" && change.previous_path.as_ref() == Some(&path) {
                    path = change.path.clone();
                    renamed = true;
                    c.pending_rename = false;
                } else if change.kind == "removed" && change.path == path {
                    removed = true;
                    break;
                }
            }
            // Give a restored rename window time to close. Fall back to exact
            // recovery only when the journal has no evidence for this path.
            if first && !renamed && !journal.is_some_and(|j| j.pending_removal(&path)) {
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
                    reason = "no_unique_revision_match";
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
                        reason = "destination_at_capacity";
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
                    c.orphan_reason = Some(reason.into());
                }
            }
            if *c != original {
                c.touch();
                let kind = if c.pending_rename {
                    "pending_rename"
                } else if c.path.is_none() {
                    "orphaned"
                } else {
                    "renamed"
                };
                self.history
                    .push(kind, c, original.path.or(original.previous_path));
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
        let book = Book::decode(&persisted)?;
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
        let result = cache.save_comments(name, &old, &new);
        let mut state = self.state.write().unwrap();
        state
            .comments
            .books
            .get_mut(name)
            .unwrap()
            .flushed(new, result);
    }

    pub(super) fn edit_comment(
        &self,
        name: &str,
        edit: Edit,
    ) -> Result<(Comment, bool), &'static str> {
        let (cache, old, mut book) = {
            let state = self.state.read().map_err(|_| OFFLINE)?;
            let stored = state.comments.get(name)?;
            if stored.dirty || state.status.get(name).is_none_or(IndexStatus::stale) {
                return Err(OFFLINE);
            }
            if let Some(c) = edit.replay(&stored.book)? {
                return Ok((c, true));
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
        if data == old {
            return Ok((result, false));
        }
        if data.len() > 6 * 1024 * 1024
            && serde_json::to_vec(&book.records)
                .map_err(|_| OFFLINE)?
                .len()
                > 6 * 1024 * 1024
            && data.len() >= old.len()
        {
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
        Ok((result, false))
    }
}

impl State {
    fn comment_media(
        &self,
        name: &str,
        c: &Comment,
        offset: Option<usize>,
    ) -> Result<crate::comments::Media, &'static str> {
        use crate::comments::{Kind, Media};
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
                    media.image(
                        i,
                        self.image_description(&file, &doc.metadata.revision, image + i)?,
                    );
                }
                for (i, v) in p.videos.iter().enumerate() {
                    let (status, text, reason) = self.media_video(&file, video + i, &v.id);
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
            .records
            .iter()
            .find(|r| r.comment.id == id)
            .ok_or("Unknown comment in this vault")?;
        let media = state.comment_media(name, &record.comment, offset)?;
        Ok((record.comment.clone(), media))
    }
    /// Check the stable ID, including orphaned and pending records. An old
    /// version must never pick up descriptions from a later edit.
    pub fn replay_status(
        &self,
        name: &str,
        original: &Comment,
    ) -> Result<(crate::comments::ReplayState, crate::comments::Media), &'static str> {
        use crate::comments::{Media, ReplayState};
        let state = self.state.read().map_err(|_| OFFLINE)?;
        let records = &state.comments.get(name)?.book.records;
        match records.iter().find(|r| r.comment.id == original.id) {
            None => Ok((ReplayState::Deleted, Media::default())),
            Some(r) if r.comment.version != original.version => {
                Ok((ReplayState::Changed, Media::default()))
            }
            Some(_) => Ok((
                ReplayState::Current,
                state.comment_media(name, original, None)?,
            )),
        }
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
    /// Count attached annotations without cloning bodies or contacting Redis.
    /// A directory page can look up every visible note under one read lock.
    pub fn with_comment_counts<T>(
        &self,
        vault: &str,
        read: impl FnOnce(&dyn Fn(&str) -> usize) -> T,
    ) -> Result<T, &'static str> {
        let state = self.state.read().map_err(|_| OFFLINE)?;
        Ok(read(&|path| {
            state
                .index
                .docs
                .get(&file(vault, path))
                .map_or(0, |doc| doc.metadata.comments.len())
        }))
    }

    pub fn comment_capabilities(&self, name: &str) -> Result<Capabilities, &'static str> {
        Ok(self.state.read().map_err(|_| OFFLINE)?.capabilities(name))
    }
    pub fn edit_comment(&self, name: String, edit: Edit) -> Result<(Comment, bool), &'static str> {
        let (tx, rx) = mpsc::channel();
        self._lifetime
            .0
            .try_send(Command::Comment(name, Box::new(edit), tx))
            .map_err(|_| "Comment queue busy")?;
        rx.recv().map_err(|_| OFFLINE)?
    }

    pub fn replay_create(&self, name: &str, edit: &Edit) -> Result<Option<Comment>, &'static str> {
        let state = self.state.read().map_err(|_| OFFLINE)?;
        edit.replay(&state.comments.get(name)?.book)
    }

    pub fn comment_changes(
        &self,
        name: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<crate::comments::Changes, &'static str> {
        if !(1..=100).contains(&limit) {
            return Err("Use a change limit from 1 to 100");
        }
        let state = self.state.read().map_err(|_| OFFLINE)?;
        let stored = state.comments.get(name)?;
        if stored.dirty {
            return Err(OFFLINE);
        }
        stored.book.history.page(name, cursor, limit)
    }

    pub fn list_comments(
        &self,
        name: &str,
        scope: crate::comments::Scope<'_>,
        snapshot: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<crate::comments::Listing, &'static str> {
        let state = self.state.read().map_err(|_| OFFLINE)?;
        let stored = state.comments.get(name)?;
        stored.book.list(name, scope, snapshot, offset, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comments::Record;
    use obsidian_vaults::content_revision;

    #[test]
    fn reconcile_retries_outages_but_reloads_on_a_superseded_snapshot() {
        let mut stored = Stored {
            dirty: true,
            persisted: "old".into(),
            ..Default::default()
        };
        stored.flushed("new".into(), Err(CacheError::Unavailable));
        assert!(stored.dirty && !stored.reload);
        stored.flushed("new".into(), Ok(()));
        assert_eq!(stored.persisted, "new");
        assert!(!stored.dirty);
        stored.dirty = true;
        stored.flushed("stale".into(), Err(CacheError::Busy));
        assert!(stored.reload);
        assert_eq!(stored.persisted, "new");
    }

    fn create(body: &str) -> Edit {
        Edit::Create {
            key: None,
            path: "Anchor.md".into(),
            revision: content_revision("note"),
            source: "Example".into(),
            title: "Background".into(),
            body: body.into(),
        }
    }

    #[test]
    fn keyed_create_recovers_after_lost_reply_without_recreating_deleted_data() {
        use crate::comments::{CreateKey, Scope};
        let keyed = |body: &str| {
            let mut e = create(body);
            if let Edit::Create {
                key,
                path,
                source,
                title,
                ..
            } = &mut e
            {
                *key = Some(CreateKey::new("request", path, None, source, title, body).unwrap());
            }
            e
        };
        let mut book = Book::decode("[]").unwrap();
        let initial = book.history.cursor("A");
        let original = book.edit(keyed("first")).unwrap();
        let persisted = serde_json::to_string(&book).unwrap();
        let mut book = Book::decode(&persisted).unwrap();
        assert_eq!(
            keyed("first").replay(&book).unwrap(),
            Some(original.clone())
        );
        assert!(keyed("changed").replay(&book).is_err());
        assert_eq!(book.records.len(), 1);
        let list = book.list("A", Scope::Vault, None, 0, 1).unwrap();
        let update = Edit::Update {
            id: original.id.clone(),
            expected_version: Some(original.version.clone()),
            title: Some(original.title.clone()),
            body: None,
            source: None,
        };
        assert_eq!(book.edit(update).unwrap(), original);
        assert_eq!(book.history.cursor("A"), list.change_cursor);
        book.edit(create("second")).unwrap();
        assert!(
            book.list("A", Scope::Vault, Some(&list.snapshot), 1, 1)
                .is_err()
        );
        let after_insert = book.list("A", Scope::Vault, None, 0, 1).unwrap();
        book.edit(Edit::Delete {
            id: original.id.clone(),
            expected_version: Some(original.version.clone()),
        })
        .unwrap();
        assert!(
            book.list("A", Scope::Vault, Some(&after_insert.snapshot), 1, 1)
                .is_err()
        );
        let data = serde_json::to_string(&book).unwrap();
        assert!(!data.contains("first"));
        let book = Book::decode(&data).unwrap();
        assert_eq!(
            keyed("first").replay(&book).unwrap(),
            Some(original.clone())
        );
        let page = book.history.page("A", Some(&initial), 2).unwrap();
        assert!(page.has_more);
        assert_eq!(page.changes[0].version, original.version);
        let next = book.history.page("A", Some(&page.next_cursor), 2).unwrap();
        assert!(!next.has_more);
        assert_eq!(next.changes[0].comment_id, original.id);
        assert_eq!(next.changes[0].kind, "deleted");
        assert_eq!(next.changes[0].new_path, None);
        assert!(book.history.page("A", Some("expired"), 2).is_err());
        let legacy = Book::decode(&serde_json::to_string(&book.records).unwrap()).unwrap();
        assert_eq!(legacy.records, book.records);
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
        book.reconcile("A", &index, &[], true, None);
        assert_eq!(book.records[0].comment.path.as_deref(), Some("Moved.md"));
        index.remove(&file("A", "Moved.md"));
        for name in ["Copy.md", "Other.md"] {
            index.insert(file("A", name), "note".into());
        }
        book.reconcile("A", &index, &[], true, None);
        index.remove(&file("A", "Other.md"));
        book.reconcile("A", &index, &[], true, None);
        let Record { comment, .. } = &book.records[0];
        assert!(comment.path.is_none() && !comment.pending_rename);
        assert_eq!(comment.previous_path.as_deref(), Some("Moved.md"));
        assert_eq!(comment.id, c.id);
        assert_eq!(
            comment.orphan_reason.as_deref(),
            Some("no_unique_revision_match")
        );
        let changes = book.history.page("A", None, 5).unwrap();
        assert_eq!(
            changes
                .changes
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["created", "renamed", "orphaned"]
        );
        assert_eq!(
            changes.changes.last().unwrap().reason,
            comment.orphan_reason
        );
    }

    #[test]
    fn delayed_deletion_ignores_new_comments_at_reused_path() {
        let mut book = Book::default();
        let old = book.edit(create("original")).unwrap();
        let mut index = Index::default();
        book.reconcile("A", &index, &[], false, None);
        assert!(book.records[0].comment.pending_rename);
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
            before: Default::default(),
            after: Default::default(),
            delta: None,
            path: "Anchor.md".into(),
            kind: "removed",
            previous_path: None,
            previous_revision: Some(content_revision("note")),
            revision: None,
            rename_basis: None,
            similarity: None,
            observed_at: std::time::SystemTime::now(),
        };
        book.reconcile("A", &index, &[event], false, None);
        assert!(book.records[0].comment.path.is_none() && !book.records[0].comment.pending_rename);
        assert_eq!(book.records[1].comment, new);
    }

    #[test]
    fn search_pins_the_fifth_comment_and_local_media_position() {
        use crate::{Filters, Origin};
        let mut index = Index::default();
        let file = Arc::new(file("A", "Anchor.md"));
        index.insert((*file).clone(), "Harbor ![](first.png)".into());
        let mut book = Book::default();
        for _ in 0..4 {
            book.edit(create("![](earlier.png)")).unwrap();
        }
        let last = book
            .edit(create(&format!(
                "Harbor beacon {} [film](https://youtu.be/aBc_1234-XY)",
                "![](photo.png) ".repeat(5)
            )))
            .unwrap();
        let mut caps = State::default().capabilities("A");
        caps.image_analysis = true;
        caps.video_metadata = true;
        index.attach_comments(
            &file,
            &book.records.iter().map(|r| &r.comment).collect::<Vec<_>>(),
            &caps,
        );
        let mut journal = processing::Journal::default();
        let cursor = journal.page("A", None, 1).unwrap().next_cursor;
        for slot in [
            crate::index::Passage::Image(9),
            crate::index::Passage::Video(0),
        ] {
            journal.record(
                &index,
                &file,
                slot,
                processing::Outcome {
                    stage: "analysis",
                    status: crate::comments::MediaStatus::Ready,
                    reason: None,
                },
            );
        }
        let changes = journal.page("A", Some(&cursor), 5).unwrap().changes;
        for (event, (local, offset)) in changes.iter().zip([(4, 4), (0, 5)]) {
            assert_eq!(event.comment_id.as_ref(), Some(&last.id));
            assert_eq!(event.comment_version.as_ref(), Some(&last.version));
            assert_eq!(
                (event.media_index, event.analysis_offset),
                (local, Some(offset))
            );
        }
        index.set_caption(&file, 9, Some("Harbor quartz".into()));
        index.set_video(&file, 0, Some(("publisher\nsandstone".into(), Some(10))));
        let find = |query: Option<&str>, phrase: Option<&str>, source| {
            index
                .search_filtered(
                    query,
                    None,
                    1,
                    Filters {
                        source,
                        phrase: phrase.map(str::to_owned),
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let hits = find(None, Some("quartz"), None);
        let hit = &hits[0];
        assert_eq!(hit.provenance.origin, Origin::CommentMediaAnalysis);
        assert_eq!(hit.provenance.comment_version.as_ref(), Some(&last.version));
        assert_eq!(hit.provenance.media_index, Some(4));
        assert_eq!(hit.provenance.analysis_offset, Some(4));
        assert_eq!(hit.image_index, None);
        for word in ["quartz", "beacon", "publisher", "sandstone"] {
            assert!(find(Some(word), None, Some(Origin::NoteText)).is_empty());
            assert!(find(None, Some(word), Some(Origin::NoteText)).is_empty());
        }
        for source in [
            Origin::CommentMediaAnalysis,
            Origin::CommentText,
            Origin::NoteText,
        ] {
            assert_eq!(
                find(Some("harbor"), None, Some(source))[0]
                    .provenance
                    .origin,
                source
            );
        }
        for (word, source) in [
            ("publisher", Origin::CommentVideoMetadata),
            ("sandstone", Origin::CommentMediaAnalysis),
        ] {
            let hits = find(Some(word), None, Some(source));
            assert_eq!(hits[0].snippet, word);
            assert_eq!(hits[0].provenance.media_index, Some(0));
            assert_eq!(hits[0].provenance.analysis_offset, Some(5));
        }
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
