//! Ordered metadata on the same private volume as the writer records. The
//! changes lock is held only for local journal IO, never for planning or Sync.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

const CAPACITY: usize = 1024;
pub(crate) const EXPIRED: &str = "Invalid or expired edit cursor";
const UNAVAILABLE: &str = "Edit history unavailable";
const HISTORY: &str = "edit-changes.json";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeQuery {
    pub vault: String,
    /// Omit to start watching from now. Use only in the original vault.
    pub cursor: Option<String>,
    /// 1 to 100, default 50.
    pub limit: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
pub struct ChangePage {
    pub vault: String,
    pub baseline: bool,
    pub changes: Vec<Change>,
    pub next_cursor: String,
    pub has_more: bool,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum State {
    Preview,
    Unchanged,
    AwaitingApproval,
    Approved,
    Conflicted,
    Denied,
    Cancelled,
    Expired,
    Superseded,
    Saving,
    RecoveryRequired,
    OriginalIntact,
    SavedLocally,
    Publishing,
    Uncertain,
    Published,
    Verified,
    Reconciled,
    Rebased,
}

impl Receipt {
    fn change_state(&self) -> State {
        match self.transfer {
            Some(Transfer::Publishing { .. }) if self.status == Status::Saving => State::Saving,
            Some(Transfer::Publishing { .. }) => State::Publishing,
            Some(Transfer::Uncertain { .. }) => State::Uncertain,
            Some(Transfer::Published { .. }) => State::Published,
            Some(Transfer::Verified { .. }) => State::Verified,
            Some(Transfer::Reconciled { .. }) => State::Reconciled,
            None => match self.status {
                Status::Preview => State::Preview,
                Status::Unchanged => State::Unchanged,
                Status::AwaitingApproval => State::AwaitingApproval,
                Status::Approved => State::Approved,
                Status::Conflicted => State::Conflicted,
                Status::Denied => State::Denied,
                Status::Cancelled => State::Cancelled,
                Status::Expired => State::Expired,
                Status::Superseded => State::Superseded,
                Status::Saving => State::Saving,
                Status::RecoveryRequired => State::RecoveryRequired,
                Status::OriginalIntact => State::OriginalIntact,
                Status::SavedLocally => State::SavedLocally,
            },
        }
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    proposal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_reference: Option<String>,
    path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paths: Vec<String>,
    previous_status: Option<State>,
    status: State,
    preview_version: u64,
    rebased: bool,
    /// Counts of effective operations in the proposal, not proof of publication.
    operations: BTreeMap<String, usize>,
    observed_at: String,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    cursor: String,
    change: Change,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    digest: [u8; 32],
    relocated: bool,
    change: Change,
    expires: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct History {
    policy: String,
    predecessor: String,
    entries: VecDeque<Entry>,
    pending: Option<Pending>,
    // Timed expiry and loss of a publication guard can change the visible
    // state without writing another record. Track even after ring eviction.
    watching: BTreeMap<String, (State, Option<u64>)>,
}

impl History {
    fn append(&mut self, change: Change, expires: Option<u64>) {
        let id = &change.proposal_id;
        match change.status {
            State::Saving
            | State::Publishing
            | State::Preview
            | State::Approved
            | State::Conflicted
            | State::AwaitingApproval => {
                self.watching.insert(id.clone(), (change.status, expires));
            }
            _ => {
                self.watching.remove(id);
            }
        }
        self.entries.push_back(Entry {
            cursor: Uuid::new_v4().to_string(),
            change,
        });
        if self.entries.len() > CAPACITY {
            self.predecessor = self.entries.pop_front().unwrap().cursor;
        }
    }

    fn page(&self, query: ChangeQuery) -> Result<ChangePage> {
        let start = match query.cursor.as_deref() {
            None => self.entries.len(),
            Some(value) if value == self.predecessor => 0,
            Some(value) => {
                self.entries
                    .iter()
                    .position(|e| e.cursor == value)
                    .ok_or(EXPIRED)?
                    + 1
            }
        };
        let end = (start + query.limit.unwrap_or(50)).min(self.entries.len());
        Ok(ChangePage {
            vault: query.vault,
            baseline: query.cursor.is_none(),
            changes: self
                .entries
                .range(start..end)
                .map(|e| e.change.clone())
                .collect(),
            next_cursor: if end == 0 {
                self.predecessor.clone()
            } else {
                self.entries[end - 1].cursor.clone()
            },
            has_more: end < self.entries.len(),
        })
    }
}

impl Record {
    fn change(&self, previous_status: Option<State>, status: State) -> Change {
        let mut operations = BTreeMap::new();
        if matches!(self.receipt.origin, Some(Origin::Undo { .. })) {
            operations.insert("undo".into(), 1);
        } else {
            for effect in self
                .files()
                .flat_map(|f| &f.batch.operations)
                .flat_map(|op| op.effects())
            {
                *operations.entry(effect.into()).or_default() += 1;
            }
        }
        Change {
            proposal_id: self.receipt.proposal_id.clone(),
            client_reference: self.receipt.client_reference.clone(),
            path: self.batch.destination.path.clone(),
            paths: self.multi_paths(),
            previous_status,
            status,
            preview_version: self.receipt.preview_version,
            rebased: self.rebased(),
            operations,
            observed_at: jiff::Timestamp::now().to_string(),
        }
    }
}

impl Config {
    fn persist_history(&self, h: &History) -> Result<()> {
        self.persist(
            self.state.join(HISTORY),
            &serde_json::to_vec(h).map_err(|_| UNAVAILABLE)?,
        )
    }

    fn history(&self) -> Result<(File, History, bool)> {
        let guard = self.open_lock("changes.lock")?;
        guard.lock().map_err(|_| UNAVAILABLE)?;
        let policy = self.policy();
        let path = self.state.join(HISTORY);
        let saved: Option<History> = match std::fs::read(path) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(UNAVAILABLE),
        };
        // A changed grant must never expose a previously visible path.
        let Some(mut h) = saved.filter(|h| h.policy == policy) else {
            return Ok((
                guard,
                History {
                    policy,
                    predecessor: Uuid::new_v4().to_string(),
                    entries: VecDeque::new(),
                    pending: None,
                    watching: BTreeMap::new(),
                },
                true,
            ));
        };
        let dirty = self.finish_pending(&mut h)?;
        let observed = self.observe_changes(&mut h)?;
        Ok((guard, h, dirty || observed))
    }

    fn finish_pending(&self, h: &mut History) -> Result<bool> {
        // A crash may precede or follow the atomic proposal rename. Commit
        // the staged transition only when the exact record made it to disk.
        if let Some(p) = h.pending.take() {
            let path = self.record_path(key(&p.change.proposal_id)?);
            match std::fs::read(path) {
                Ok(bytes) if Sha256::digest(&bytes).as_slice() == p.digest => {
                    let mut change = p.change;
                    if p.relocated {
                        h.append(
                            Change {
                                status: State::Rebased,
                                ..change.clone()
                            },
                            None,
                        );
                        change.previous_status = Some(State::Rebased);
                    }
                    h.append(change, p.expires);
                }
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(UNAVAILABLE),
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn observe_changes(&self, h: &mut History) -> Result<bool> {
        let at = now()?;
        let mut updates = vec![];
        for (id, &(old, expires)) in &h.watching {
            if matches!(old, State::Publishing | State::Saving) {
                // A group can hold many guards across multiple journal writes.
                // Only read a full proposal if its publisher is no longer active.
                if self.publication_active(id)? {
                    continue;
                }
                let record = self.stored_record(key(id)?)?;
                let state = if record.receipt.transfer.is_some() {
                    State::Uncertain
                } else {
                    // Only probe the writer lock. Never wait on it under changes.lock.
                    match self.lock() {
                        Err("Writer busy") => continue,
                        Err(err) => return Err(err),
                        Ok(_) => State::RecoveryRequired,
                    }
                };
                updates.push(record.change(Some(old), state));
            } else if expires.is_some_and(|t| t <= at) {
                updates.push(
                    self.stored_record(key(id)?)?
                        .change(Some(old), State::Expired),
                );
            }
        }
        let changed = !updates.is_empty();
        for change in updates {
            h.append(change, None);
        }
        Ok(changed)
    }

    pub(super) fn save(&self, record: &Record) -> Result<()> {
        let bytes = super::files::encode(record)?;
        let (_guard, mut h, dirty) = self.history()?;
        let r = &record.receipt;
        let token = key(&r.proposal_id)?;
        let path = self.record_path(token);
        let old = if path.try_exists().map_err(|_| UNAVAILABLE)? {
            Some(self.stored_record(token)?)
        } else {
            None
        };
        let prior = old
            .as_ref()
            .filter(|o| o.receipt.proposal_id == r.proposal_id);
        let previous = h
            .watching
            .get(&r.proposal_id)
            .map(|x| x.0)
            .or_else(|| {
                h.entries
                    .iter()
                    .rev()
                    .find(|e| e.change.proposal_id == r.proposal_id)
                    .map(|e| e.change.status)
            })
            .or_else(|| prior.map(|o| o.receipt.change_state()));
        let status = match r.transfer {
            Some(Transfer::Uncertain { .. }) if self.publication_active(&r.proposal_id)? => {
                if r.status == Status::RecoveryRequired {
                    State::Saving
                } else {
                    State::Publishing
                }
            }
            None if r.status == Status::RecoveryRequired
                && prior.is_some_and(|o| o.receipt.status != Status::RecoveryRequired) =>
            {
                State::Saving
            }
            _ => r.change_state(),
        };
        if record.policy == h.policy
            && (previous != Some(status)
                || prior.is_some_and(|o| {
                    o.receipt.preview_version != r.preview_version
                        || o.receipt.expires_at_unix != r.expires_at_unix
                }))
        {
            h.pending = Some(Pending {
                digest: Sha256::digest(&bytes).into(),
                relocated: record.rebased()
                    && prior.is_some_and(|o| o.receipt.preview_version < r.preview_version),
                change: record.change(previous, status),
                expires: r.expires_at_unix,
            });
            self.persist_history(&h)?;
        } else if dirty {
            self.persist_history(&h)?;
        }
        self.persist(path, &bytes)
    }

    pub(super) fn checkpoint_changes(&self) -> Result<()> {
        let (_guard, h, dirty) = self.history()?;
        if dirty {
            self.persist_history(&h)?;
        }
        Ok(())
    }

    pub(crate) fn change_page(&self, query: ChangeQuery) -> Result<ChangePage> {
        if query.vault != self.vault || !(1..=100).contains(&query.limit.unwrap_or(50)) {
            return Err("Expected the configured vault and limit 1 to 100");
        }
        let (_guard, h, dirty) = self.history()?;
        if dirty {
            self.persist_history(&h)?;
        }
        h.page(query)
    }
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
