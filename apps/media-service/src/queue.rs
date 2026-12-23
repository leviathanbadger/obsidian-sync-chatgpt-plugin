//! Single active pod. Persist work before acknowledging, then rename before
//! calling any provider. A crash after dispatch must never replay a paid call.
use crate::engine::{self, Engines};
use media_client::{Job, Operation, Priority, Report, Request};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

const ACTIVE: usize = 64;
const HISTORY: usize = 256;
const TTL: Duration = Duration::from_secs(900);
type Ticket = watch::Receiver<Job>;

struct Entry {
    digest: [u8; 32],
    updated: Instant,
    priority: Priority,
    tx: watch::Sender<Job>,
}
#[derive(Default)]
struct State {
    jobs: BTreeMap<String, Entry>,
    stopped: bool,
    promoted: u64,
    merged: u64,
    completed: u64,
    errors: u64,
    tokens: u64,
    hits: u64,
    elapsed: f64,
}
pub struct Queue {
    dir: PathBuf,
    version: String,
    state: Mutex<State>,
    wake: Condvar,
}

fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

impl Queue {
    pub fn open(dir: PathBuf, version: String) -> io::Result<Arc<Self>> {
        fs::create_dir_all(&dir)?;
        let q = Self {
            dir,
            version,
            state: Default::default(),
            wake: Condvar::new(),
        };
        for f in fs::read_dir(&q.dir)? {
            let path = f?.path();
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
            else {
                continue;
            };
            let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
                continue;
            };
            let mut priority = Priority::Normal;
            let mut digest = [0; 32];
            let mut job = Job {
                id: id.into(),
                status: "queued".into(),
                result: None,
            };
            match ext {
                "done" => {
                    if path.metadata()?.modified()?.elapsed().unwrap_or_default() >= TTL {
                        fs::remove_file(path)?;
                        continue;
                    }
                    job = serde_json::from_slice(&fs::read(&path)?)?;
                }
                "pending" | "running" => {
                    let bytes = fs::read(&path)?;
                    let (rev, op, mut r): (String, Operation, Request) =
                        serde_json::from_slice(&bytes)?;
                    priority = std::mem::take(&mut r.priority);
                    digest = Sha256::digest(serde_json::to_vec(&(&rev, op, &r))?).into();
                    if ext == "running" || rev != q.version || !engine::valid(op, &r) {
                        if !q.file(id, "done").exists() {
                            job.status = "failed".into();
                            job.result = Some(Report::error("interrupted"));
                            write(&q.file(id, "done"), &serde_json::to_vec(&job)?)?;
                        } else {
                            job = serde_json::from_slice(&fs::read(q.file(id, "done"))?)?;
                        }
                        fs::remove_file(&path)?;
                    }
                }
                _ => continue,
            }
            q.state.lock().unwrap().jobs.insert(
                id.into(),
                Entry {
                    digest,
                    updated: Instant::now(),
                    priority,
                    tx: watch::channel(job).0,
                },
            );
        }
        Ok(Arc::new(q))
    }

    fn file(&self, id: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }
    fn cleanup(&self, s: &mut State) {
        let mut old: Vec<_> = s
            .jobs
            .iter()
            .filter(|(_, e)| e.tx.borrow().result.is_some())
            .map(|(id, e)| (e.updated, id.clone()))
            .collect();
        old.sort();
        let excess = old.len().saturating_sub(HISTORY);
        for (i, (at, id)) in old.into_iter().enumerate() {
            if i >= excess && at.elapsed() < TTL {
                break;
            }
            s.jobs.remove(&id);
            let _ = fs::remove_file(self.file(&id, "done"));
        }
    }
    pub fn submit(&self, op: Operation, mut r: Request) -> io::Result<Option<Ticket>> {
        r.max_wait_seconds = 0;
        let priority = std::mem::take(&mut r.priority);
        let digest = Sha256::digest(serde_json::to_vec(&(&self.version, op, &r))?).into();
        r.priority = priority;
        let mut s = self.state.lock().unwrap();
        self.cleanup(&mut s);
        if s.stopped {
            return Ok(None);
        }
        if let Some(entry) = s
            .jobs
            .values_mut()
            .find(|e| e.digest == digest && e.tx.borrow().result.is_none())
        {
            let rx = entry.tx.subscribe();
            if priority > entry.priority {
                entry.priority = priority;
                s.promoted += 1;
                self.wake.notify_all();
            }
            s.merged += 1;
            return Ok(Some(rx));
        }
        let active = s
            .jobs
            .values()
            .filter(|e| e.tx.borrow().result.is_none())
            .count();
        if active >= ACTIVE || (priority != Priority::Interactive && active >= ACTIVE - 8) {
            return Ok(None);
        }
        let id = uuid::Uuid::new_v4().to_string();
        write(
            &self.file(&id, "pending"),
            &serde_json::to_vec(&(&self.version, op, r))?,
        )?;
        let (tx, rx) = watch::channel(Job {
            id: id.clone(),
            status: "queued".into(),
            result: None,
        });
        s.jobs.insert(
            id,
            Entry {
                digest,
                priority,
                tx,
                updated: Instant::now(),
            },
        );
        self.wake.notify_all();
        Ok(Some(rx))
    }
    pub fn get(&self, id: &str) -> Option<Ticket> {
        self.state
            .lock()
            .unwrap()
            .jobs
            .get(id)
            .map(|e| e.tx.subscribe())
    }
    pub fn cancel(&self, id: &str) -> Option<Job> {
        let mut s = self.state.lock().unwrap();
        let entry = s.jobs.get_mut(id)?;
        if entry.tx.borrow().status != "queued" {
            return Some(entry.tx.borrow().clone());
        }
        fs::remove_file(self.file(id, "pending")).ok()?;
        let job = Job {
            id: id.into(),
            status: "cancelled".into(),
            result: Some(Report::error("cancelled")),
        };
        entry.tx.send_replace(job.clone());
        Some(job)
    }
    fn take(&self, reserved: bool) -> Option<String> {
        let mut s = self.state.lock().unwrap();
        while !s.stopped {
            self.cleanup(&mut s);
            let next = s
                .jobs
                .iter()
                .filter(|(_, e)| {
                    (!reserved || e.priority == Priority::Interactive)
                        && e.tx.borrow().status == "queued"
                })
                .max_by_key(|(_, e)| (e.priority, std::cmp::Reverse(e.updated)));
            if let Some((id, e)) = next {
                e.tx.send_modify(|j| j.status = "running".into());
                return Some(id.clone());
            }
            s = self
                .wake
                .wait_timeout(s, Duration::from_secs(30))
                .unwrap()
                .0;
        }
        None
    }
    pub fn worker(&self, mut engines: Engines, reserved: bool) {
        while let Some(id) = self.take(reserved) {
            let start = Instant::now();
            let running = self.file(&id, "running");
            let mut run = || -> io::Result<Report> {
                fs::rename(self.file(&id, "pending"), &running)?;
                let (_, op, r): (String, Operation, Request) =
                    serde_json::from_slice(&fs::read(&running)?)?;
                Ok(match engines.get_mut(&r.profile) {
                    Some(engine) => engine.process(op, r),
                    None => Report::error("disabled"),
                })
            };
            let result = run().unwrap_or_else(|_| Report::error("storage_error"));
            let status = if result.reason.is_some() {
                "failed"
            } else {
                "ready"
            };
            let job = Job {
                id: id.clone(),
                status: status.into(),
                result: Some(result),
            };
            if write(&self.file(&id, "done"), &serde_json::to_vec(&job).unwrap()).is_ok() {
                let _ = fs::remove_file(running);
            }
            let mut s = self.state.lock().unwrap();
            let report = job.result.as_ref().unwrap();
            s.completed += 1;
            s.errors += u64::from(report.reason.is_some());
            s.hits += report.cache_hits;
            s.tokens += report.tokens;
            s.elapsed += start.elapsed().as_secs_f64();
            let e = s.jobs.get_mut(&id).unwrap();
            e.updated = Instant::now();
            e.tx.send_replace(job);
        }
    }
    pub fn stop(&self) {
        self.state.lock().unwrap().stopped = true;
        self.wake.notify_all();
    }
    pub fn metrics(&self) -> String {
        let s = self.state.lock().unwrap();
        let count = |status: &str| {
            s.jobs
                .values()
                .filter(|e| e.tx.borrow().status == status)
                .count()
        };
        format!(
            "media_queued {}\nmedia_running {}\nmedia_completed_total {}\nmedia_failures_total {}\nmedia_cache_hits_total {}\nmedia_video_tokens_total {}\nmedia_processing_seconds_sum {}\nmedia_deduplicated_total {}\nmedia_promoted_total {}\n",
            count("queued"),
            count("running"),
            s.completed,
            s.errors,
            s.hits,
            s.tokens,
            s.elapsed,
            s.merged,
            s.promoted
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(text: &str, p: Priority) -> Request {
        Request {
            profile: "test".into(),
            priority: p,
            max_wait_seconds: 0,
            moderate: false,
            input: media_client::Input::Text { text: text.into() },
        }
    }
    #[test]
    fn promotion_cancellation_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Queue::open(dir.path().into(), "v1".into()).unwrap();
        let q = open();
        let add = |s, p| {
            q.submit(Operation::Moderate, item(s, p))
                .unwrap()
                .unwrap()
                .borrow()
                .id
                .clone()
        };
        let one = add("one", Priority::Background);
        let two = add("two", Priority::Normal);
        let three = add("three", Priority::Normal);
        assert_eq!(one, add("one", Priority::Interactive));
        assert_eq!(q.take(true), Some(one.clone()));
        assert_eq!(q.cancel(&two).unwrap().status, "cancelled");
        assert_eq!(q.cancel(&one).unwrap().status, "running");
        fs::rename(q.file(&one, "pending"), q.file(&one, "running")).unwrap();
        let next = open();
        assert_eq!(next.get(&one).unwrap().borrow().status, "failed");
        assert!(next.get(&two).is_none());
        assert_eq!(next.take(false), Some(three));
    }
}
