//! Persisted in the same Redis compare-and-set as the records. Receipts
//! contain fingerprints and generated fields, never another copy of a body.
use super::{Book, Comment};
use obsidian_vaults::content_revision;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use uuid::Uuid;

const RECEIPTS: usize = 1024;
const EVENTS: usize = 512;
const EVENT_BYTES: usize = 384 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateKey {
    key: String,
    payload: String,
}

impl CreateKey {
    pub fn new(
        key: &str,
        path: &str,
        revision: Option<&str>,
        source: &str,
        title: &str,
        body: &str,
    ) -> Result<Self, &'static str> {
        if key.trim().is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
            return Err("Use a nonblank single-line idempotency_key of at most 128 UTF-8 bytes");
        }
        Ok(Self {
            key: content_revision(key),
            payload: content_revision(
                &serde_json::to_string(&(path, revision, source, title, body)).unwrap(),
            ),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Receipt {
    request: CreateKey,
    id: String,
    version: String,
    created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[schemars(inline)]
pub struct CommentChange {
    pub cursor: String,
    pub kind: String,
    pub comment_id: String,
    /// Last live version for a deletion.
    pub version: String,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub reason: Option<String>,
    pub observed_at: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct History {
    receipts: VecDeque<Receipt>,
    events: VecDeque<CommentChange>,
    predecessor: Option<String>,
    #[serde(skip)]
    bytes: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Changes {
    pub changes: Vec<CommentChange>,
    pub next_cursor: String,
    pub has_more: bool,
}

impl Book {
    pub(crate) fn decode(data: &str) -> Option<Self> {
        let mut book = if data.is_empty() {
            Self::default()
        } else if data.trim_start().starts_with('[') {
            // Original, pre-history vault snapshots are arrays of records.
            Self {
                records: serde_json::from_str(data).ok()?,
                ..Default::default()
            }
        } else {
            serde_json::from_str(data).ok()?
        };
        book.validate().ok()?;
        book.history.bytes = book.history.events.iter().map(size).sum();
        Some(book)
    }
}

fn size(event: &CommentChange) -> usize {
    serde_json::to_vec(event).unwrap().len() + 1
}

impl History {
    pub(crate) fn replay(
        &self,
        key: &CreateKey,
        path: &str,
        source: &str,
        title: &str,
        body: &str,
    ) -> Result<Option<Comment>, &'static str> {
        let Some(receipt) = self.receipts.iter().find(|r| r.request.key == key.key) else {
            return Ok(None);
        };
        if receipt.request != *key {
            return Err("Idempotency key already used for a different create request");
        }
        Ok(Some(Comment {
            id: receipt.id.clone(),
            version: receipt.version.clone(),
            created_at: receipt.created_at.clone(),
            updated_at: receipt.created_at.clone(),
            previous_path: None,
            path: Some(path.to_owned()),
            pending_rename: false,
            orphan_reason: None,
            source: source.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
        }))
    }

    pub(super) fn remember(&mut self, request: CreateKey, c: &Comment) {
        if self.receipts.len() >= RECEIPTS {
            self.receipts.pop_front();
        }
        self.receipts.push_back(Receipt {
            request,
            id: c.id.clone(),
            version: c.version.clone(),
            created_at: c.created_at.clone(),
        });
    }

    pub(crate) fn push(&mut self, kind: &str, c: &Comment, old_path: Option<String>) {
        let event = CommentChange {
            cursor: Uuid::new_v4().to_string(),
            kind: kind.into(),
            comment_id: c.id.clone(),
            version: c.version.clone(),
            old_path,
            new_path: if kind == "deleted" {
                None
            } else {
                c.path.clone()
            },
            reason: c.orphan_reason.clone(),
            observed_at: jiff::Timestamp::now().to_string(),
        };
        self.bytes += size(&event);
        self.events.push_back(event);
        while self.events.len() > EVENTS || self.bytes > EVENT_BYTES {
            let old = self.events.pop_front().unwrap();
            self.bytes -= size(&old);
            self.predecessor = Some(old.cursor);
        }
    }

    fn baseline(name: &str) -> String {
        content_revision(&format!("comment-feed:{name}"))
    }
    pub(crate) fn cursor(&self, name: &str) -> String {
        self.events
            .back()
            .map(|e| e.cursor.clone())
            .or_else(|| self.predecessor.clone())
            .unwrap_or_else(|| Self::baseline(name))
    }
    pub(crate) fn page(
        &self,
        name: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<Changes, &'static str> {
        let first = self
            .predecessor
            .clone()
            .unwrap_or_else(|| Self::baseline(name));
        let start =
            match cursor {
                None => 0,
                Some(c) if c == first => 0,
                Some(c) => self.events.iter().position(|e| e.cursor == c).ok_or(
                    "Comment cursor expired or invalid. Restart with a vault-wide list_comments.",
                )? + 1,
            };
        let mut changes = Vec::new();
        let mut bytes = 0;
        for event in self.events.iter().skip(start).take(limit) {
            bytes += size(event);
            if bytes > 80 * 1024 && !changes.is_empty() {
                break;
            }
            changes.push(event.clone());
        }
        Ok(Changes {
            next_cursor: changes
                .last()
                .map(|e| e.cursor.clone())
                .unwrap_or_else(|| self.cursor(name)),
            has_more: start + changes.len() < self.events.len(),
            changes,
        })
    }
}
