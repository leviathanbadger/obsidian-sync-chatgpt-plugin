//! One atomic manifest per writer. Blobs are immutable, installed before
//! references and unlinked after removal. Crash leftovers are swept under
//! the same cross-process lock. Caller input never becomes a filesystem path.
use super::*;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::Write,
    path::Path,
};
use uuid::Uuid;

const MAX_COUNT: usize = 32;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const HISTORY: usize = 1024;
const UNAVAILABLE: &str = "Attachment storage unavailable";
pub(crate) const EXPIRED: &str = "Invalid or expired attachment cursor";
const REVIEW_TIMEOUT: u64 = 600;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Transition {
    Reviewing,
    Ready,
    NeedsReview,
    Extended,
    Expiring,
    Expired,
    Discarded,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Change {
    attachment_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_reference: Option<String>,
    status: Transition,
    expires_at_unix: u64,
    observed_at: String,
}

#[derive(Serialize, JsonSchema)]
pub struct Page {
    pub vault: String,
    pub baseline: bool,
    changes: Vec<Change>,
    pub next_cursor: String,
    pub has_more: bool,
}

#[derive(Serialize, Deserialize)]
struct Record {
    item: Staged,
    warned: bool,
}

#[derive(Serialize, Deserialize)]
struct Store {
    vault: String,
    items: Vec<Record>,
    predecessor: String,
    history: VecDeque<(String, Change)>,
}

fn token() -> String {
    Uuid::new_v4().to_string()
}

impl Store {
    fn cursor(&self) -> &str {
        self.history.back().map_or(&self.predecessor, |(id, _)| id)
    }
    fn push(&mut self, summary: &Summary, status: Transition, at: u64) {
        self.history.push_back((
            token(),
            Change {
                attachment_id: summary.attachment_id.clone(),
                client_reference: summary.client_reference.clone(),
                expires_at_unix: summary.expires_at_unix,
                observed_at: jiff::Timestamp::from_second(at as i64)
                    .expect("valid clock")
                    .to_string(),
                status,
            },
        ));
        if self.history.len() > HISTORY {
            self.predecessor = self.history.pop_front().unwrap().0;
        }
    }
    fn sweep(&mut self, at: u64) {
        let mut events = Vec::new();
        self.items.retain_mut(|r| {
            let expiry = r.item.summary.expires_at_unix;
            if at >= expiry {
                events.push((r.item.summary.clone(), Transition::Expired));
                return false;
            }
            if r.item.summary.status == Status::Reviewing
                && at >= r.item.summary.created_at_unix + REVIEW_TIMEOUT
            {
                r.item.finish(Outcome::warning("review_interrupted"));
                events.push((r.item.summary.clone(), Transition::NeedsReview));
            }
            if !r.warned && at + 3600 >= expiry {
                r.warned = true;
                events.push((r.item.summary.clone(), Transition::Expiring));
            }
            true
        });
        for (summary, event) in events {
            self.push(&summary, event, at);
        }
    }
    fn record(&mut self, id: &str) -> Result<&mut Record> {
        self.items
            .iter_mut()
            .find(|r| r.item.summary.attachment_id == id)
            .ok_or(MISSING)
    }
    fn used(&self) -> usize {
        self.items
            .iter()
            .map(|r| r.item.summary.metadata.size_bytes)
            .sum()
    }
    fn page(&self, query: ChangeQuery) -> Result<Page> {
        let limit = query.limit.unwrap_or(50);
        if !(1..=100).contains(&limit) {
            return Err("Use limit 1-100");
        }
        let start = match query.cursor.as_deref() {
            None => self.history.len(),
            Some(id) if id == self.predecessor => 0,
            Some(id) => {
                self.history
                    .iter()
                    .position(|(c, _)| c == id)
                    .ok_or(EXPIRED)?
                    + 1
            }
        };
        let end = (start + limit).min(self.history.len());
        Ok(Page {
            vault: self.vault.clone(),
            baseline: query.cursor.is_none(),
            changes: self
                .history
                .range(start..end)
                .map(|(_, c)| c.clone())
                .collect(),
            has_more: end < self.history.len(),
            next_cursor: if end == 0 {
                self.predecessor.clone()
            } else {
                self.history[end - 1].0.clone()
            },
        })
    }
    fn cleanup(&self, dir: &Path) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(|_| UNAVAILABLE)? {
            let path = entry.map_err(|_| UNAVAILABLE)?.path();
            let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                continue;
            };
            if name.starts_with(".tmp")
                || name.strip_suffix(".blob").is_some_and(|id| {
                    Uuid::parse_str(id).is_ok()
                        && !self
                            .items
                            .iter()
                            .any(|r| r.item.summary.attachment_id == id)
                })
            {
                fs::remove_file(path).map_err(|_| UNAVAILABLE)?;
            }
        }
        Ok(())
    }
}

fn persist(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| UNAVAILABLE)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| UNAVAILABLE)?;
    tmp.persist(dir.join(name)).map_err(|_| UNAVAILABLE)?;
    #[cfg(unix)]
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| UNAVAILABLE)?;
    Ok(())
}

impl Config {
    fn attachments<T>(
        &self,
        vault: &str,
        run: impl FnOnce(&mut Store, &Path, u64) -> Result<T>,
    ) -> Result<T> {
        if vault != self.vault {
            return Err("Unknown writer vault");
        }
        let dir = self.state.join("attachments");
        fs::create_dir_all(&dir).map_err(|_| UNAVAILABLE)?;
        let guard = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("lock"))
            .map_err(|_| UNAVAILABLE)?;
        guard.lock().map_err(|_| UNAVAILABLE)?;
        let (mut store, fresh) = match File::open(dir.join("manifest.json")) {
            Ok(file) => (
                serde_json::from_reader::<_, Store>(file).map_err(|_| UNAVAILABLE)?,
                false,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
                Store {
                    vault: vault.to_owned(),
                    items: vec![],
                    predecessor: token(),
                    history: VecDeque::new(),
                },
                true,
            ),
            _ => return Err(UNAVAILABLE),
        };
        if store.vault != vault {
            return Err(UNAVAILABLE);
        }
        let before = store.cursor().to_owned();
        let at = now()?;
        store.sweep(at);
        let result = run(&mut store, &dir, at);
        if fresh || before != store.cursor() {
            persist(
                &dir,
                "manifest.json",
                &serde_json::to_vec(&store).map_err(|_| UNAVAILABLE)?,
            )?;
        }
        store.cleanup(&dir)?;
        result
    }

    pub(super) fn sweep_staging(&self) -> Result<()> {
        if self.state.join("attachments").exists() {
            self.attachments(&self.vault, |_, _, _| Ok(()))?;
        }
        Ok(())
    }

    pub(super) fn store_picture(
        &self,
        picture: &Picture,
        reference: Option<String>,
    ) -> Result<(Staged, bool)> {
        let metadata = picture.metadata()?;
        self.attachments(&self.vault, |db, dir, at| {
            if let Some(existing) = db.items.iter().find(|r| {
                r.item.summary.metadata == metadata && r.item.summary.client_reference == reference
            }) {
                return Ok((existing.item.clone(), false));
            }
            if db.items.len() >= MAX_COUNT || db.used() + metadata.size_bytes > MAX_BYTES {
                return Err("Staging full. Discard unused attachments or wait for expiry");
            }
            let mut item = Staged {
                summary: Summary {
                    attachment_id: token(),
                    client_reference: reference,
                    metadata,
                    created_at_unix: at,
                    expires_at_unix: at + DAY,
                    status: Status::Reviewing,
                    requires_human_review: true,
                    analysis_enabled: self.media_review.images,
                    moderation_enabled: self.moderation.enabled && self.moderation.images,
                },
                review: Outcome::Pending,
            };
            if !item.summary.analysis_enabled && !item.summary.moderation_enabled {
                item.finish(Outcome::warning("review_disabled"));
            } else if self.review_image_limit == Some(0) {
                item.finish(Outcome::warning("image_review_limit"));
            }
            let start = item.summary.status == Status::Reviewing;
            persist(
                dir,
                &format!("{}.blob", item.summary.attachment_id),
                &picture.bytes,
            )?;
            db.push(
                &item.summary,
                if start {
                    Transition::Reviewing
                } else {
                    Transition::NeedsReview
                },
                at,
            );
            db.items.push(Record {
                item: item.clone(),
                warned: false,
            });
            Ok((item, start))
        })
    }

    pub(super) fn finish_review(&self, id: &str, outcome: Outcome) -> Result<()> {
        self.attachments(&self.vault, |db, _, at| {
            let item = &mut db.record(id)?.item;
            if item.summary.status == Status::Reviewing {
                item.finish(outcome);
                let summary = item.summary.clone();
                let event = if summary.requires_human_review {
                    Transition::NeedsReview
                } else {
                    Transition::Ready
                };
                db.push(&summary, event, at);
            }
            Ok(())
        })
    }

    pub(super) fn staged(&self, key: &Key) -> Result<Staged> {
        self.attachments(&key.vault, |db, _, _| {
            Ok(db.record(&key.attachment_id)?.item.clone())
        })
    }

    pub(crate) fn staged_list(&self, query: Vault) -> Result<Listing> {
        self.attachments(&query.vault, |db, _, _| {
            Ok(Listing {
                attachments: db.items.iter().map(|r| r.item.summary.clone()).collect(),
                bytes_used: db.used(),
                max_bytes: MAX_BYTES,
                max_count: MAX_COUNT,
            })
        })
    }
    pub(crate) fn extend_stage(&self, query: Extend) -> Result<Summary> {
        if !(25..=168).contains(&query.retention_hours) {
            return Err("Use retention_hours 25-168");
        }
        self.attachments(&query.key.vault, |db, _, at| {
            let r = db.record(&query.key.attachment_id)?;
            let summary = &mut r.item.summary;
            let deadline = summary.created_at_unix + 3600 * u64::from(query.retention_hours);
            if deadline <= summary.expires_at_unix {
                return Ok(summary.clone());
            }
            summary.expires_at_unix = deadline;
            r.warned = false;
            let updated = summary.clone();
            db.push(&updated, Transition::Extended, at);
            Ok(updated)
        })
    }
    pub(crate) fn discard_stage(&self, key: Key) -> Result<Discarded> {
        self.attachments(&key.vault, |db, _, at| {
            let summary = db.record(&key.attachment_id)?.item.summary.clone();
            db.items
                .retain(|r| r.item.summary.attachment_id != key.attachment_id);
            db.push(&summary, Transition::Discarded, at);
            Ok(Discarded {
                attachment_id: key.attachment_id,
                discarded: true,
            })
        })
    }
    pub(crate) fn attachment_page(&self, query: ChangeQuery) -> Result<Page> {
        self.attachments(&query.vault.clone(), |db, _, _| db.page(query))
    }
}
