//! Bounded, per-vault completion journal. Only copy owner and outcome metadata.
use super::{FileId, Index, WatchedIndex};
use crate::{comments::MediaStatus, index::Passage};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

const CAPACITY: usize = 2048;
const EXPIRED: &str = "Invalid or expired media cursor. Start a new baseline.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    pub stage: &'static str,
    pub status: MediaStatus,
    pub reason: Option<&'static str>,
}

#[derive(Clone, serde::Deserialize, Serialize, JsonSchema)]
#[schemars(inline)]
pub struct MediaChange {
    pub path: String,
    pub revision: String,
    pub media_kind: String,
    /// Zero-based within this media kind and owner.
    pub media_index: usize,
    /// A comment-owned result can be read via get_comment with its version and analysis_offset.
    pub comment_id: Option<String>,
    pub comment_version: Option<String>,
    pub analysis_offset: Option<usize>,
    pub stage: String,
    pub(crate) status: MediaStatus,
    pub reason: Option<String>,
    pub observed_at: String,
}

#[derive(Serialize, JsonSchema)]
pub struct MediaChanges {
    pub vault: String,
    pub baseline: bool,
    pub changes: Vec<MediaChange>,
    pub next_cursor: String,
    pub has_more: bool,
}

#[derive(Clone, Serialize, serde::Deserialize)]
pub(super) struct History {
    predecessor: String,
    items: VecDeque<(String, MediaChange)>,
}

// Suppress the first identical outcome when rehydrating cached media.
#[derive(Hash, PartialEq, Eq)]
struct Slot(String, Option<String>, String, usize, String);
impl MediaChange {
    fn slot(&self) -> Slot {
        Slot(
            self.path.clone(),
            self.comment_id.clone(),
            self.media_kind.clone(),
            self.media_index,
            self.stage.clone(),
        )
    }
}

pub(super) struct Journal {
    instance: Uuid,
    restored: HashMap<String, HashMap<Slot, MediaChange>>,
    history: HashMap<String, History>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            instance: Uuid::new_v4(),
            restored: HashMap::new(),
            history: HashMap::new(),
        }
    }
}

impl Journal {
    pub(super) fn initialize(&mut self, vault: &str, saved: Option<History>) {
        let history = saved.unwrap_or_else(|| History {
            predecessor: self.initial(vault),
            items: VecDeque::new(),
        });
        if !history.items.is_empty() {
            self.restored.insert(
                vault.into(),
                history
                    .items
                    .iter()
                    .map(|(_, c)| (c.slot(), c.clone()))
                    .collect(),
            );
        }
        self.history.insert(vault.into(), history);
    }

    pub(super) fn history(&self, vault: &str) -> &History {
        &self.history[vault]
    }

    fn initial(&self, vault: &str) -> String {
        obsidian_vaults::content_revision(&format!("{}:{vault}", self.instance))
    }

    pub(super) fn record(&mut self, index: &Index, file: &FileId, slot: Passage, outcome: Outcome) {
        let Some(doc) = index.docs.get(file) else {
            return;
        };
        let (media_kind, i) = match slot {
            Passage::Image(i) => ("image", i),
            Passage::Video(i) => ("video", i),
            Passage::Comment(_) => return,
        };
        let owner = doc.metadata.comment_at(slot);
        let media_index = owner.and_then(|(_, n)| n).unwrap_or(i);
        let change = MediaChange {
            path: file.path.clone(),
            revision: doc.metadata.revision.clone(),
            media_kind: media_kind.into(),
            media_index,
            comment_id: owner.map(|(c, _)| c.id.clone()),
            comment_version: owner.map(|(c, _)| c.version.clone()),
            analysis_offset: owner.map(|(c, _)| {
                media_index
                    + if media_kind == "video" {
                        c.images.len()
                    } else {
                        0
                    }
            }),
            stage: outcome.stage.into(),
            status: outcome.status,
            reason: outcome.reason.map(str::to_owned),
            observed_at: jiff::Timestamp::now().to_string(),
        };
        if !self.history.contains_key(&file.vault) {
            self.initialize(&file.vault, None);
        }
        if let Some(restored) = self.restored.get_mut(&file.vault)
            && let Some(last) = restored.remove(&change.slot())
            && last.revision == change.revision
            && last.comment_version == change.comment_version
            && last.status == change.status
            && last.reason == change.reason
        {
            return;
        }
        let history = self.history.get_mut(&file.vault).unwrap();
        if history.items.len() == CAPACITY {
            history.predecessor = history.items.pop_front().unwrap().0;
        }
        history
            .items
            .push_back((Uuid::new_v4().to_string(), change));
    }

    #[cfg(test)]
    pub(super) fn page(
        &self,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<MediaChanges, &'static str> {
        self.page_with(None, vault, cursor, limit)
    }

    fn page_with(
        &self,
        saved: Option<&History>,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<MediaChanges, &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        let page = MediaChanges {
            vault: vault.into(),
            baseline: cursor.is_none(),
            changes: vec![],
            next_cursor: self.initial(vault),
            has_more: false,
        };
        let Some(history) = saved.or_else(|| self.history.get(vault)) else {
            if cursor.is_some_and(|c| c != page.next_cursor) {
                return Err(EXPIRED);
            }
            return Ok(page);
        };
        history.page(page, cursor, limit)
    }
}

impl History {
    pub(super) fn tail(&self) -> &str {
        self.items.back().map_or(&self.predecessor, |(id, _)| id)
    }

    fn page(
        &self,
        mut page: MediaChanges,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<MediaChanges, &'static str> {
        let items = &self.items;
        let start = match cursor {
            None => items.len(),
            Some(c) if c == self.predecessor => 0,
            Some(c) => items.iter().rposition(|(id, _)| id == c).ok_or(EXPIRED)? + 1,
        };
        let end = (start + limit).min(items.len());
        page.changes = items
            .range(start..end)
            .map(|(_, item)| item.clone())
            .collect();
        page.next_cursor = if end == 0 {
            self.predecessor.clone()
        } else {
            items[end - 1].0.clone()
        };
        page.has_more = end < items.len();
        Ok(page)
    }
}

/// Count affected jobs, never link targets, provider messages or credentials.
#[derive(Default, Serialize, JsonSchema)]
#[schemars(inline)]
pub struct ProviderBlocks {
    pub openai: std::collections::BTreeMap<&'static str, usize>,
    pub youtube: std::collections::BTreeMap<&'static str, usize>,
    pub gemini: std::collections::BTreeMap<&'static str, usize>,
}

impl WatchedIndex {
    pub fn provider_blocks(&self, vault: &str) -> Result<ProviderBlocks, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let mut blocks = ProviderBlocks::default();
        state.images.blocks(vault, &mut blocks);
        state.videos.blocks(vault, &mut blocks);
        Ok(blocks)
    }

    pub fn media_changes(
        &self,
        vault: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<MediaChanges, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        if state.status.get(vault).ok_or("Unknown vault")?.stale() {
            return Err("Media history unavailable during an incomplete scan");
        }
        let saved = state.saved.get(vault).map(|s| s.media()).transpose()?;
        state.processing.page_with(saved, vault, cursor, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_history_is_local_to_one_vault_and_reader() {
        let mut journal = Journal::default();
        let mut index = Index::default();
        let file = FileId {
            vault: "A".into(),
            path: "Fixture.md".into(),
        };
        index.insert(file.clone(), "![](art.png)".into());
        let cursor = journal.page("A", None, 1).unwrap().next_cursor;
        assert!(journal.page("B", Some(&cursor), 1).is_err());
        assert!(Journal::default().page("A", Some(&cursor), 1).is_err());
        let outcome = Outcome {
            stage: "analysis",
            status: MediaStatus::Ready,
            reason: None,
        };
        journal.record(&index, &file, Passage::Image(0), outcome);
        let first = journal.page("A", Some(&cursor), 1).unwrap();
        assert!(!first.baseline && !first.has_more);
        for _ in 0..CAPACITY {
            journal.record(&index, &file, Passage::Image(0), outcome);
        }
        assert!(journal.page("A", Some(&cursor), 1).is_err());
        let retained = journal.page("A", Some(&first.next_cursor), 2).unwrap();
        assert!(retained.has_more);
        assert_eq!(retained.changes.len(), 2);
        assert!(journal.page("A", None, 1).unwrap().changes.is_empty());
    }
}
