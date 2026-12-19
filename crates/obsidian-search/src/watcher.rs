use std::{
    collections::HashMap,
    io,
    sync::{Arc, RwLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use obsidian_vaults::{FileStamp, MountedVaults, VaultError};

use crate::{FileId, Hit, Index};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const AUDIT_INTERVAL: Duration = Duration::from_secs(60);

/// One watcher per server. Dropping the last handle disconnects the worker.
#[derive(Clone)]
pub struct WatchedIndex {
    index: Arc<RwLock<Index>>,
    _lifetime: mpsc::Sender<()>,
}

impl WatchedIndex {
    pub fn start(vaults: Arc<MountedVaults>) -> io::Result<Self> {
        Self::with_interval(vaults, POLL_INTERVAL)
    }

    fn with_interval(vaults: Arc<MountedVaults>, interval: Duration) -> io::Result<Self> {
        let index = Arc::new(RwLock::new(Index::default()));
        let mut watcher = Watcher {
            vaults,
            index: Arc::clone(&index),
            previous: HashMap::new(),
            last_audit: Instant::now(),
        };
        // Make the first query complete, even when the client connects immediately.
        watcher.refresh();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("vault-watcher".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = receiver.recv_timeout(interval) {
                    watcher.refresh();
                }
            })?;
        Ok(Self {
            index,
            _lifetime: sender,
        })
    }

    pub fn search(
        &self,
        query: &str,
        vault: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Hit>, &'static str> {
        self.index
            .read()
            .map_err(|_| "Search index unavailable")?
            .search(query, vault, limit)
    }
}

struct Watcher {
    vaults: Arc<MountedVaults>,
    index: Arc<RwLock<Index>>,
    previous: HashMap<FileId, FileStamp>,
    last_audit: Instant,
}

impl Watcher {
    fn refresh(&mut self) {
        // Docker bind mounts can miss OS events. Compare metadata on every
        // pass and periodically compare content for timestamp-preserving saves.
        let audit = self.last_audit.elapsed() >= AUDIT_INTERVAL;
        let mut current = HashMap::new();
        for (name, vault) in self.vaults.iter() {
            for (path, stamp) in vault.snapshot() {
                let id = FileId {
                    vault: name.clone(),
                    path,
                };
                if audit || self.previous.get(&id) != Some(&stamp) {
                    // Never hold the index lock across filesystem I/O.
                    match vault.read_file(&id.path) {
                        Ok(text) => self.index.write().unwrap().insert(id.clone(), text),
                        Err(error) => {
                            self.index.write().unwrap().remove(&id);
                            // Retry transient failures on the next pass.
                            if error != VaultError::NotText {
                                continue;
                            }
                        }
                    }
                }
                current.insert(id, stamp);
            }
        }
        let mut index = self.index.write().unwrap();
        for old in self.previous.keys() {
            if !current.contains_key(old) {
                index.remove(old);
            }
        }
        self.previous = current;
        if audit {
            self.last_audit = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::Vaults;
    use std::fs;

    #[test]
    fn watches_all_configured_vaults_and_drops_stale_content() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["A", "B", "Unconfigured"] {
            let root = tmp.path().join(name);
            fs::create_dir_all(root.join(".obsidian")).unwrap();
            fs::write(root.join(".obsidian/private.md"), "hiddenkeyword").unwrap();
            fs::write(root.join("Note.md"), "sharedkeyword").unwrap();
        }
        let vaults = Vaults::new(vec!["A".into(), "B".into()])
            .unwrap()
            .mount(tmp.path())
            .unwrap();
        let search =
            WatchedIndex::with_interval(Arc::new(vaults), Duration::from_millis(20)).unwrap();
        let count = |query| search.search(query, None, 10).unwrap().len();
        assert_eq!(count("sharedkeyword"), 2);
        assert_eq!(count("hiddenkeyword"), 0);
        let until = |ready: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !ready() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "watcher did not update"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        fs::write(tmp.path().join("A/Note.md"), "replacementkeyword").unwrap();
        fs::remove_file(tmp.path().join("B/Note.md")).unwrap();
        let folder = tmp.path().join("B/New");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("Item.md"), "brandnewkeyword").unwrap();
        until(&|| {
            count("replacementkeyword") == 1
                && count("sharedkeyword") == 0
                && count("brandnewkeyword") == 1
        });
        fs::write(folder.join("Item.md"), [0, 1, 2]).unwrap();
        until(&|| count("brandnewkeyword") == 0);
    }
}
