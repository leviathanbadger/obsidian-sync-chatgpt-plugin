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

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadProperties {
    pub vault: String,
    pub path: String,
    pub revision: Option<String>,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Properties {
    vault: String,
    path: String,
    revision: String,
    properties: BTreeMap<String, serde_json::Value>,
    /// Inline and frontmatter tags combined. Only frontmatter is editable here.
    effective_tags: std::collections::BTreeSet<String>,
    aliases: Vec<String>,
    invalid_yaml: bool,
    warning: Option<&'static str>,
}

const LIFETIME: Duration = Duration::from_secs(3600);
const PREFIX: &str = "blocks-v1-";
const MAX_BYTES: u64 = 32 * 1024 * 1024;

impl Config {
    pub(crate) fn snapshot_path(&self, path: &str, revision: &str, identity: &Identity) -> PathBuf {
        let key = content_revision(
            &serde_json::to_string(&(self.policy(), path, revision, identity)).unwrap(),
        );
        self.state.join(format!("{PREFIX}{}.json", &key[7..]))
    }

    pub(crate) fn prune(&self) -> Result<()> {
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
        if entries.len() <= 32
            && entries.last().is_none_or(|(age, _, _)| *age < LIFETIME)
            && entries.iter().map(|(_, _, size)| size).sum::<u64>() <= MAX_BYTES
        {
            return Ok(());
        }
        let pins = self.pinned_snapshots()?;
        let mut total = 0;
        for (i, (age, path, size)) in entries
            .into_iter()
            .filter(|(_, path, _)| !pins.contains(path))
            .enumerate()
        {
            total += size;
            if age >= LIFETIME || i >= 32 || total > MAX_BYTES {
                fs::remove_file(path).map_err(|_| "Cannot expire snapshot")?;
            }
        }
        Ok(())
    }

    pub fn discover(&self, request: ListBlocks) -> Result<BlockPage> {
        self.inspect(
            &request.vault.clone(),
            &request.path.clone(),
            |doc, text, revision| request.page(&doc, text, revision),
        )
    }

    pub fn properties(&self, request: ReadProperties) -> Result<Properties> {
        self.inspect(&request.vault, &request.path, |doc, _, revision| {
            if request.revision.is_some_and(|r| r != revision) {
                return Err("Revision mismatch. Refresh get_note_properties");
            }
            Ok(Properties {
                vault: request.vault.clone(),
                path: request.path.clone(),
                revision,
                properties: doc.frontmatter.properties.into_iter().collect(),
                effective_tags: doc.tags,
                aliases: doc.frontmatter.aliases,
                invalid_yaml: doc.frontmatter.invalid_yaml,
                warning: doc.frontmatter.warning,
            })
        })
    }

    fn inspect<T>(
        &self,
        vault: &str,
        note_path: &str,
        project: impl FnOnce(Structure, &str, String) -> Result<T>,
    ) -> Result<T> {
        self.check_workspace()?;
        if vault != self.vault {
            return Err("Wrong vault");
        }
        let _lock = self.lock()?;
        let (text, identity) = self.snapshot(note_path)?;
        let doc = Structure::parse(&text);
        let snapshot = Snapshot::capture(&self.vault, note_path, &text, &doc)?;
        let path = self.snapshot_path(note_path, &snapshot.revision, &identity);
        let page = project(doc, &text, snapshot.revision.clone())?;
        self.store_snapshot(&snapshot, path)?;
        self.prune()?;
        Ok(page)
    }

    fn store_snapshot(&self, snapshot: &Snapshot, path: PathBuf) -> Result<()> {
        let mut temp = NamedTempFile::new_in(&self.state).map_err(|_| "Snapshot unavailable")?;
        serde_json::to_writer(&mut temp, &snapshot).map_err(|_| "Cannot cache snapshot")?;
        temp.persist(path).map_err(|_| "Cannot persist snapshot")?;
        Ok(())
    }

    fn pair(&self, note: &Note, policy: ConflictPolicy, persist: bool) -> Result<InputPair> {
        let (text, id) = self.snapshot(&note.path)?;
        let current = Snapshot::capture(&self.vault, &note.path, &text, &Structure::parse(&text))?;
        let original = if current.revision == note.revision {
            // Even revision-only previews need a baseline for a later rebase.
            let path = self.snapshot_path(&note.path, &current.revision, &id);
            if persist && !path.try_exists().map_err(|_| "Cannot check snapshot")? {
                self.store_snapshot(&current, path)?;
            }
            None
        } else if policy == ConflictPolicy::Strict {
            return Err("Strict revision mismatch");
        } else {
            let path = self.snapshot_path(&note.path, &note.revision, &id);
            let file = File::open(&path)
                .map_err(|_| "Original snapshot unavailable. Refresh writer list_blocks")?;
            // A dry run never prunes or extends the lifetime of a baseline.
            // Eviction can race opening it, but the open file is immutable.
            if !persist
                && file
                    .metadata()
                    .and_then(|m| m.modified())
                    .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                    .map_err(|_| "Invalid snapshot clock")?
                    >= LIFETIME
                && !self.pinned_snapshots()?.contains(&path)
            {
                return Err("Original snapshot unavailable. Refresh writer list_blocks");
            }
            Some(serde_json::from_reader(file).map_err(|_| "Invalid original snapshot")?)
        };
        Ok(InputPair { original, current })
    }

    pub fn compile(&self, request: Request) -> Result<(Batch, Resolution)> {
        self.compile_inputs(request, true)
    }

    pub(crate) fn compile_inputs(
        &self,
        request: Request,
        persist: bool,
    ) -> Result<(Batch, Resolution)> {
        self.check_workspace()?;
        if request.vault != self.vault || !self.access(&request.destination.path)?.destination {
            return Err("Destination outside operator policy");
        }
        // Check even operations that a best-effort rebase might skip.
        for edit in &request.operations {
            use Edit::*;
            match edit {
                SetProperty { key, .. }
                | RemoveProperty { key, .. }
                | AddPropertyValue { key, .. }
                | RemovePropertyValue { key, .. } => self.check_property(key)?,
                RenameProperty { key, new_key, .. } => {
                    self.check_property(key)?;
                    self.check_property(new_key)?;
                }
                AddTag { .. } | RemoveTag { .. } | RenameTag { .. } => {
                    self.check_property("tags")?
                }
                AddAlias { .. } | RemoveAlias { .. } | RenameAlias { .. } => {
                    self.check_property("aliases")?
                }
                _ => {}
            }
        }
        if !self.allow_patches
            && request
                .operations
                .iter()
                .any(|op| matches!(op, Edit::Patch { .. }))
        {
            return Err("Patches disabled by writer policy (allow_patches)");
        }
        if persist {
            self.prune()?;
        }
        let dest = self.pair(&request.destination, request.conflict_policy, persist)?;
        let mut sources = BTreeMap::new();
        for (alias, note) in &request.sources {
            sources.insert(
                alias.clone(),
                self.pair(note, request.conflict_policy, persist)?,
            );
        }
        request.compile(&dest, &sources)
    }
}
