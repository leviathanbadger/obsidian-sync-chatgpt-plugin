//! The original snapshot is required to distinguish a moved reference from
//! a different occurrence at the old coordinates. Snapshot eviction shares
//! the planning lock with preview creation, independently of publication.
use crate::workspace::{Config, Identity, Plan};
use obsidian_edits::{
    Batch, Note, Result,
    request::{ConflictPolicy, Request, Resolution},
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
        let (text, identity) = self.snapshot(note_path)?;
        let doc = Structure::parse(&text);
        let snapshot = Snapshot::capture(&self.vault, note_path, &text, &doc)?;
        let path = self.snapshot_path(note_path, &snapshot.revision, &identity);
        let page = project(doc, &text, snapshot.revision.clone())?;
        let _lock = self.planning_lock()?;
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

    fn pair(
        &self,
        note: &Note,
        text: &str,
        id: &Identity,
        policy: ConflictPolicy,
        persist: bool,
    ) -> Result<InputPair> {
        let current = Snapshot::capture(&self.vault, &note.path, text, &Structure::parse(text))?;
        let original = if current.revision == note.revision {
            // Even revision-only previews need a baseline for a later rebase.
            let path = self.snapshot_path(&note.path, &current.revision, id);
            if persist && !path.try_exists().map_err(|_| "Cannot check snapshot")? {
                self.store_snapshot(&current, path)?;
            }
            None
        } else if policy == ConflictPolicy::Strict {
            return Err("Strict revision mismatch");
        } else {
            let path = self.snapshot_path(&note.path, &note.revision, id);
            let unavailable = if self.tunnel_session {
                "Original snapshot unavailable. Refresh list_edit_blocks"
            } else {
                "Original snapshot unavailable. Refresh writer list_blocks"
            };
            let file = File::open(&path).map_err(|_| unavailable)?;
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
                return Err(unavailable);
            }
            Some(serde_json::from_reader(file).map_err(|_| "Invalid original snapshot")?)
        };
        Ok(InputPair { original, current })
    }

    pub fn compile(&self, request: Request) -> Result<(Batch, Resolution, Plan)> {
        self.check_destination(&request)?;
        // A real preview must reject even edits that best-effort would skip.
        for edit in &request.operations {
            self.check_edit_permission(edit)?;
        }
        self.compile_inputs(request, true)
    }

    pub(crate) fn check_destination(&self, request: &Request) -> Result<()> {
        self.check_workspace()?;
        if request.vault != self.vault || !self.access(&request.destination.path)?.destination {
            return Err("Destination outside operator policy");
        }
        Ok(())
    }

    pub(crate) fn compile_inputs(
        &self,
        request: Request,
        persist: bool,
    ) -> Result<(Batch, Resolution, Plan)> {
        request.validate()?;
        let inputs = self.capture(&request.destination, &request.sources)?;
        let pair = |note: &Note, text: &str| {
            self.pair(
                note,
                text,
                &inputs.identities[&note.path],
                request.conflict_policy,
                persist,
            )
        };
        let dest = pair(&request.destination, &inputs.before)?;
        let mut sources = BTreeMap::new();
        for (alias, note) in &request.sources {
            sources.insert(alias.clone(), pair(note, &inputs.sources[alias])?);
        }
        let (batch, resolution) = request.compile(&dest, &sources)?;
        let plan = self.plan_captured(&batch, inputs)?;
        Ok((batch, resolution, plan))
    }
}
