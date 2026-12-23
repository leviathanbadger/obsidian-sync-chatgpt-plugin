//! Operator-supplied paths only. MCP requests can select exact allowlisted
//! Markdown files but cannot supply a filesystem root or state path.
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use obsidian_edits::{Batch, Operation, Preview, Result};
use obsidian_fs::{open_child, open_file, open_root, regular_file, visible_path};
use obsidian_vaults::{content_revision, is_markdown};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub vault: String,
    pub root: PathBuf,
    pub state: PathBuf,
    pub destinations: BTreeSet<String>,
    #[serde(default)]
    pub sources: BTreeSet<String>,
    #[serde(default)]
    pub heading_levels: Vec<u8>,
    #[serde(default)]
    pub allow_offline_writes: bool,
    // Keep existing policy fingerprints valid while the new capability is off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_patches: bool,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity(u64, u64);

pub struct Plan {
    pub before: String,
    pub after: String,
    pub identities: BTreeMap<String, Identity>,
    pub preview: Preview,
}

fn approved_path(path: &str) -> bool {
    visible_path(path)
        && is_markdown(path)
        && !path.split('/').any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "templates" | "templater" | "scripts" | "plugins"
            )
        })
}

pub fn read(file: &File) -> Result<String> {
    let mut text = String::new();
    file.take(262145)
        .read_to_string(&mut text)
        .map_err(|_| "Unreadable note")?;
    if text.len() > 262144 {
        return Err("Note exceeds 256 KiB");
    }
    Ok(text)
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config: Self =
            serde_json::from_reader(File::open(path).map_err(|_| "Configuration missing")?)
                .map_err(|_| "Invalid writer configuration")?;
        config.root = config
            .root
            .canonicalize()
            .map_err(|_| "Workspace missing")?;
        config.state = config
            .state
            .canonicalize()
            .map_err(|_| "Private state directory missing")?;
        if config.root.starts_with(&config.state)
            || config.state.starts_with(&config.root)
            || config.vault.trim().is_empty()
            || config.destinations.is_empty()
            || !config
                .sources
                .iter()
                .chain(&config.destinations)
                .all(|p| approved_path(p))
            || config.heading_levels.len() > 6
            || config.heading_levels.iter().any(|v| !(1..=6).contains(v))
            || config.heading_levels.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("Invalid policy, path, heading levels or overlapping directories");
        }
        if config.heading_levels.is_empty() {
            config.heading_levels = vec![2, 3, 4, 5, 6]
        }
        config.check_offline()?;
        Ok(config)
    }

    pub fn check_offline(&self) -> Result<()> {
        for path in [&self.root, &self.state] {
            for parent in path.ancestors() {
                if parent
                    .join(".obsidian")
                    .try_exists()
                    .map_err(|_| "Cannot check workspace")?
                {
                    return Err("Use an isolated offline workspace outside any Obsidian vault");
                }
            }
        }
        Ok(())
    }

    pub fn policy(&self) -> String {
        content_revision(&serde_json::to_string(self).expect("validated paths"))
    }

    fn parent(&self, path: &str) -> Result<Dir> {
        let mut dir = open_root(&self.root).map_err(|_| "Workspace inaccessible")?;
        if let Some((folder, _)) = path.rsplit_once('/') {
            for part in folder.split('/') {
                dir = open_child(&dir, part).map_err(|_| "Folder inaccessible")?;
                match dir.symlink_metadata(".obsidian") {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return Err("Nested vault or inaccessible folder"),
                }
            }
        }
        Ok(dir)
    }

    pub(crate) fn snapshot(&self, path: &str) -> Result<(String, Identity)> {
        if !approved_path(path)
            || !(self.destinations.contains(path) || self.sources.contains(path))
        {
            return Err("Path outside operator policy");
        }
        let dir = self.parent(path)?;
        let (file, meta) = open_file(&dir, path.rsplit('/').next().unwrap())
            .map_err(|_| "Note missing or inaccessible")?;
        Ok((read(&file.into_std())?, Identity(meta.dev(), meta.ino())))
    }

    pub fn revision(&self, path: &str) -> Result<String> {
        self.snapshot(path).map(|(s, _)| content_revision(&s))
    }

    pub fn plan(&self, batch: &Batch) -> Result<Plan> {
        self.check_offline()?;
        batch.validate()?;
        if !self.allow_patches
            && batch
                .operations
                .iter()
                .any(|op| matches!(op, Operation::Patch { .. }))
        {
            return Err("Patches disabled by writer policy (allow_patches)");
        }
        let path = &batch.destination.path;
        if batch.vault != self.vault || !self.destinations.contains(path) {
            return Err("Destination outside operator policy");
        }
        let (before, identity) = self.snapshot(path)?;
        let mut inputs = BTreeMap::new();
        let mut identities = BTreeMap::new();
        for (alias, note) in &batch.sources {
            let (source, id) = self.snapshot(&note.path)?;
            if id == identity {
                return Err("Source must be separate from destination");
            }
            inputs.insert(alias.clone(), source);
            identities.insert(note.path.clone(), id);
        }
        identities.insert(path.clone(), identity);
        let (preview, after) = batch.plan(&before, &inputs, &self.heading_levels)?;
        Ok(Plan {
            before,
            after,
            identities,
            preview,
        })
    }

    // Only reachable from terminal review. Open without creating or truncating.
    pub fn locked_destination(&self, path: &str, identity: &Identity) -> Result<File> {
        if !self.allow_offline_writes || !self.destinations.contains(path) || !approved_path(path) {
            return Err("Offline writes disabled");
        }
        let dir = self.parent(path)?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).follow(FollowSymlinks::No);
        #[cfg(windows)]
        {
            use cap_fs_ext::OpenOptionsExt;
            opts.share_mode(0);
        }
        #[cfg(unix)]
        {
            use cap_fs_ext::OpenOptionsExt;
            opts.custom_flags(libc::O_NONBLOCK);
        }
        let file = dir
            .open_with(path.rsplit('/').next().unwrap(), &opts)
            .map_err(|_| "Cannot open existing destination exclusively")?;
        let meta = file.metadata().map_err(|_| "Cannot verify destination")?;
        if !regular_file(&meta) || *identity != Identity(meta.dev(), meta.ino()) {
            return Err("Destination changed");
        }
        let file = file.into_std();
        file.try_lock().map_err(|_| "Destination busy")?;
        Ok(file)
    }
}
