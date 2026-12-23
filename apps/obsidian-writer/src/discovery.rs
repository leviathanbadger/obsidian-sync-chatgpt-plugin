//! The original snapshot is required to distinguish a moved reference from
//! a different occurrence at the old coordinates. The private journal lock
//! serializes discovery, eviction and preview across CLI and stdio processes.
use crate::workspace::{Config, Identity};
use obsidian_edits::{
    Batch, Note, Result,
    request::{ConflictPolicy, Edit, Request, Resolution},
    snapshot::{InputPair, Snapshot},
};
use obsidian_markdown::{
    Structure,
    catalog::{BlockPage, ListBlocks},
};
use obsidian_vaults::content_revision;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::PathBuf,
    time::Duration,
};
use tempfile::NamedTempFile;

const LIFETIME: Duration = Duration::from_secs(3600);
const PREFIX: &str = "blocks-v1-";
const MAX_BYTES: u64 = 32 * 1024 * 1024;

impl Config {
    fn snapshot_path(&self, path: &str, revision: &str, identity: &Identity) -> PathBuf {
        let key = content_revision(
            &serde_json::to_string(&(self.policy(), path, revision, identity)).unwrap(),
        );
        self.state.join(format!("{PREFIX}{}.json", &key[7..]))
    }

    fn prune(&self) -> Result<()> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.state).map_err(|_| "Cannot inspect snapshots")? {
            let entry = entry.map_err(|_| "Cannot inspect snapshot")?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|n| n.strip_prefix(PREFIX))
                .and_then(|n| n.strip_suffix(".json"))
            else {
                continue;
            };
            if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            let meta = entry.metadata().map_err(|_| "Snapshot inaccessible")?;
            let age = meta
                .modified()
                .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                .map_err(|_| "Invalid snapshot clock")?;
            entries.push((age, entry.path(), meta.len()));
        }
        entries.sort_unstable();
        let mut total = 0;
        for (i, (age, path, size)) in entries.into_iter().enumerate() {
            total += size;
            if age >= LIFETIME || i >= 32 || total > MAX_BYTES {
                fs::remove_file(path).map_err(|_| "Cannot expire snapshot")?;
            }
        }
        Ok(())
    }

    pub fn discover(&self, request: ListBlocks) -> Result<BlockPage> {
        self.check_offline()?;
        if request.vault != self.vault {
            return Err("Wrong vault");
        }
        let _lock = self.lock()?;
        let (text, identity) = self.snapshot(&request.path)?;
        let doc = Structure::parse(&text);
        let snapshot = Snapshot::capture(&self.vault, &request.path, &text, &doc)?;
        let path = self.snapshot_path(&request.path, &snapshot.revision, &identity);
        let page = request.page(&doc, &text, snapshot.revision.clone())?;
        let mut temp = NamedTempFile::new_in(&self.state).map_err(|_| "Snapshot unavailable")?;
        serde_json::to_writer(&mut temp, &snapshot).map_err(|_| "Cannot cache snapshot")?;
        temp.persist(path).map_err(|_| "Cannot persist snapshot")?;
        self.prune()?;
        Ok(page)
    }

    fn pair(&self, note: &Note, policy: ConflictPolicy) -> Result<InputPair> {
        let (text, id) = self.snapshot(&note.path)?;
        let current = Snapshot::capture(&self.vault, &note.path, &text, &Structure::parse(&text))?;
        let original = if current.revision == note.revision {
            None
        } else if policy == ConflictPolicy::Strict {
            return Err("Strict revision mismatch");
        } else {
            let path = self.snapshot_path(&note.path, &note.revision, &id);
            let file = File::open(path)
                .map_err(|_| "Original snapshot unavailable. Refresh writer list_blocks")?;
            Some(serde_json::from_reader(file).map_err(|_| "Invalid original snapshot")?)
        };
        Ok(InputPair { original, current })
    }

    pub fn compile(&self, request: Request) -> Result<(Batch, Resolution)> {
        self.check_offline()?;
        if request.vault != self.vault || !self.destinations.contains(&request.destination.path) {
            return Err("Destination outside operator policy");
        }
        if !self.allow_patches
            && request
                .operations
                .iter()
                .any(|op| matches!(op, Edit::Patch { .. }))
        {
            return Err("Patches disabled by writer policy (allow_patches)");
        }
        self.prune()?;
        let dest = self.pair(&request.destination, request.conflict_policy)?;
        let mut sources = BTreeMap::new();
        for (alias, note) in &request.sources {
            sources.insert(alias.clone(), self.pair(note, request.conflict_policy)?);
        }
        request.compile(&dest, &sources)
    }
}
