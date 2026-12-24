//! Operator-supplied policy only. MCP requests can select concrete authorized
//! Markdown files but cannot supply a filesystem root or state path.
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use obsidian_edits::{Batch, Note, Operation, Preview, Result, request::Edit};
use obsidian_fs::{open_child, open_file, open_root, regular_file};
use obsidian_vaults::{
    content_revision,
    write_policy::{self, WritePolicy, valid_pattern},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const PROPERTY_DENIED: &str =
    "Property denied by writer policy. Check allowed_properties in get_edit_policy";
pub(crate) const PATCH_DISABLED: &str = "Patches disabled by writer policy (allow_patches)";

fn using_defaults(properties: &BTreeSet<String>) -> bool {
    *properties == write_policy::default_properties()
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(skip)]
    pub media_service: Option<media_client::Service>,
    #[serde(skip)]
    pub watches: crate::journal::Watches,
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    pub headless: bool,
    // Transport settings never change a proposal's policy fingerprint.
    #[serde(skip)]
    pub tunnel_session: bool,
    #[serde(skip)]
    pub verification_wait_seconds: u8,
    // Queue tuning is not a path grant. Existing receipts retain their
    // own expiry and manual submissions never become automatic.
    #[serde(default, skip_serializing)]
    pub approval: write_policy::Approval,
    // Changing review policy must not strand unrelated historical receipts.
    // The media manifest is recomputed at submission, rebase and save.
    #[serde(default, skip_serializing)]
    pub media_review: write_policy::MediaReview,
    #[serde(default, skip_serializing)]
    pub moderation: write_policy::Moderation,
    #[serde(skip)]
    pub review_image_limit: Option<usize>,
    #[serde(default, skip_serializing)]
    pub remote_images: Vec<write_policy::RemoteOrigin>,
    pub vault: String,
    pub root: PathBuf,
    pub state: PathBuf,
    pub destinations: BTreeSet<String>,
    #[serde(default)]
    pub sources: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exclusions: BTreeSet<String>,
    #[serde(
        default = "write_policy::default_exclude_templates",
        skip_serializing_if = "is_true"
    )]
    pub exclude_templates: bool,
    #[serde(default)]
    pub heading_levels: Vec<u8>,
    #[serde(default)]
    pub allow_offline_writes: bool,
    // Keep existing policy fingerprints valid while the new capability is off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_patches: bool,
    // Private staging never changes which edits can be submitted or saved.
    #[serde(default, skip_serializing)]
    pub attachment_staging: bool,
    #[serde(
        default = "write_policy::default_properties",
        skip_serializing_if = "using_defaults"
    )]
    pub allowed_properties: BTreeSet<String>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Identity(u64, u64);

/// An optimistic read of each input. Selector resolution and rendering must
/// agree on these exact bytes, even if Sync replaces a note between steps.
#[derive(Clone)]
pub(crate) struct Inputs {
    pub before: String,
    pub sources: Arc<BTreeMap<String, String>>,
    pub identities: BTreeMap<String, Identity>,
}

pub struct Plan {
    pub writer_frontmatter: bool,
    pub review: crate::media::Manifest,
    pub unreviewed: std::collections::BTreeSet<crate::media::Subject>,
    pub before: String,
    pub after: String,
    pub identities: BTreeMap<String, Identity>,
    pub image_digests: BTreeMap<String, [u8; 32]>,
    pub preview: Preview,
}

#[derive(Deserialize)]
struct ImageLimits {
    #[serde(rename = "maxImagesPerNote")]
    max_images_per_note: Option<usize>,
}

#[derive(Deserialize)]
struct Deployment {
    #[serde(rename = "mediaService")]
    media_service: Option<media_client::Service>,
    #[serde(default, rename = "remoteImages")]
    remote: BTreeMap<String, Vec<write_policy::RemoteOrigin>>,
    #[serde(default, rename = "imageAnalysis")]
    image_limits: BTreeMap<String, ImageLimits>,
    vaults: Vec<String>,
    headless: BTreeSet<String>,
    writes: BTreeMap<String, WritePolicy>,
}

pub const LIVE_POLICY: &str = "/etc/obsidian-mcp/config.yaml";

impl Deployment {
    fn select(mut self, vault: String) -> Result<Config> {
        write_policy::validate(&self.writes, &self.vaults, &self.headless)?;
        let policy = self
            .writes
            .remove(&vault)
            .filter(|p| p.enabled)
            .ok_or("Headless writes disabled")?;
        let review_image_limit = self
            .image_limits
            .get(&vault)
            .and_then(|settings| settings.max_images_per_note);
        let workspace = if std::env::var_os("PLANNER_WORKSPACES").is_some() {
            let i = self
                .vaults
                .iter()
                .position(|name| name == &vault)
                .ok_or("Missing vault binding")?;
            PathBuf::from(format!("/workspaces/{i}"))
        } else {
            PathBuf::from("/private")
        };
        Ok(Config {
            media_service: self.media_service,
            watches: Default::default(),
            remote_images: self.remote.remove(&vault).unwrap_or_default(),
            vault,
            root: workspace.join("replica"),
            state: workspace.join("journal"),
            approval: policy.approval,
            media_review: policy.media_review,
            moderation: policy.moderation,
            review_image_limit,
            destinations: policy.destinations,
            sources: policy.sources,
            exclusions: policy.exclusions,
            exclude_templates: policy.exclude_templates,
            heading_levels: policy.heading_levels,
            allow_patches: policy.allow_patches,
            attachment_staging: policy.attachment_staging,
            allowed_properties: policy.allowed_properties,
            allow_offline_writes: false,
            headless: true,
            tunnel_session: false,
            verification_wait_seconds: policy.verification_wait_seconds.unwrap_or(60),
        })
    }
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
        let live = std::env::var_os("OBSIDIAN_WRITER_ROLE").is_some();
        if live && path != Path::new(LIVE_POLICY) {
            return Err("Use the mounted writer configuration");
        }
        let file = File::open(path).map_err(|_| "Configuration missing")?;
        let config: Self = if live {
            let deployment: Deployment =
                yaml_serde::from_reader(file).map_err(|_| "Invalid writer configuration")?;
            deployment.select(std::env::var("VAULT").map_err(|_| "Missing vault binding")?)?
        } else {
            serde_json::from_reader(file).map_err(|_| "Invalid writer configuration")?
        };
        Self::validate(config)
    }

    pub fn planners() -> Result<BTreeMap<String, Self>> {
        if std::env::var("OBSIDIAN_WRITER_ROLE").as_deref() != Ok("planner") {
            return Err("Planner container required");
        }
        let text = std::fs::read_to_string(LIVE_POLICY).map_err(|_| "Configuration missing")?;
        let parse = || {
            yaml_serde::from_str::<Deployment>(&text).map_err(|_| "Invalid writer configuration")
        };
        let mut configs = BTreeMap::new();
        for (vault, policy) in parse()?.writes {
            if policy.enabled {
                let mut config = parse()?.select(vault.clone())?;
                config.tunnel_session = true;
                configs.insert(vault, Self::validate(config)?);
            }
        }
        if configs.is_empty() {
            return Err("No planners enabled");
        }
        Ok(configs)
    }

    fn validate(mut config: Self) -> Result<Self> {
        config.root = config
            .root
            .canonicalize()
            .map_err(|_| "Workspace missing")?;
        config.state = config
            .state
            .canonicalize()
            .map_err(|_| "Private state directory missing")?;
        if config.media_review.allow_remote_images
            && (!config.media_review.images || config.remote_images.is_empty())
        {
            return Err("allowRemoteImages requires image review and remoteImages");
        }
        if !config.moderation.valid(config.media_review)
            || !config.approval.valid()
            || !write_policy::valid_properties(&config.allowed_properties)
            || config.root.starts_with(&config.state)
            || config.state.starts_with(&config.root)
            || config.vault.trim().is_empty()
            || config.destinations.is_empty()
            || !config
                .sources
                .iter()
                .chain(&config.destinations)
                .all(|p| valid_pattern(p, false))
            || !config.exclusions.iter().all(|p| valid_pattern(p, true))
            || config.heading_levels.len() > 6
            || config.heading_levels.iter().any(|v| !(1..=6).contains(v))
            || config.heading_levels.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("Invalid policy, path, heading levels or overlapping directories");
        }
        if config.heading_levels.is_empty() {
            config.heading_levels = vec![2, 3, 4, 5, 6]
        }
        config.check_workspace()?;
        Ok(config)
    }

    pub fn check_workspace(&self) -> Result<()> {
        if self.headless {
            if std::env::var("OBSIDIAN_WRITER_ROLE").as_deref() == Ok("planner")
                && std::env::var_os("PLANNER_WORKSPACES").is_some()
                && let Some(parent) = self.root.parent()
                && parent
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.parse::<usize>().is_ok())
                && parent.parent() == Some(Path::new("/workspaces"))
                && self.root == parent.join("replica")
                && self.state == parent.join("journal")
            {
                return Ok(());
            }
            // Only this container's fixed isolated replica may belong to Sync.
            if self.root != Path::new("/private/replica")
                || self.state != Path::new("/private/journal")
            {
                return Err("Unexpected Headless workspace");
            }
            return Ok(());
        }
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
        // Planner and author share one journal under different mount paths.
        if self.headless && self.root != Path::new("/private/replica") {
            let mut author = self.clone();
            author.root = "/private/replica".into();
            author.state = "/private/journal".into();
            return author.policy();
        }
        content_revision(&serde_json::to_string(self).expect("validated paths"))
    }

    fn parent(root: &Path, path: &str) -> Result<Dir> {
        Self::open_parent(root, path).map_err(|_| "Nested vault or inaccessible folder")
    }
    pub(crate) fn open_parent(root: &Path, path: &str) -> std::io::Result<Dir> {
        let mut dir = open_root(root)?;
        if let Some((folder, _)) = path.rsplit_once('/') {
            for part in folder.split('/') {
                dir = open_child(&dir, part)?;
                match dir.symlink_metadata(".obsidian") {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return Err(std::io::ErrorKind::PermissionDenied.into()),
                }
            }
        }
        Ok(dir)
    }

    pub(crate) fn snapshot(&self, path: &str) -> Result<(String, Identity)> {
        if !self.access(path)?.source {
            return Err("Path outside operator policy");
        }
        let dir = Self::parent(&self.root, path)?;
        // A rename leaves our open handle valid. Retry an observed in-place
        // write rather than caching an incomplete baseline for a later rebase.
        for _ in 0..3 {
            let (file, meta) = open_file(&dir, path.rsplit('/').next().unwrap())
                .map_err(|_| "Note missing or inaccessible")?;
            let file = file.into_std();
            let text = read(&file);
            let after = file.metadata().map_err(|_| "Cannot verify note")?;
            if meta.len() == after.len()
                && meta.modified().ok().map(|at| at.into_std()) == after.modified().ok()
            {
                let text = text?;
                if text.len() as u64 == after.len() {
                    return Ok((text, Identity(meta.dev(), meta.ino())));
                }
            }
        }
        Err("Input revision changed during read. Refresh writer discovery")
    }

    pub fn revision(&self, path: &str) -> Result<String> {
        self.snapshot(path).map(|(s, _)| content_revision(&s))
    }

    pub(crate) fn check_property(&self, key: &str) -> Result<()> {
        let name = match key {
            "tag" => "tags",
            "alias" => "aliases",
            "cssclass" => "cssclasses",
            name => name,
        };
        if self.allowed_properties.contains(name) {
            Ok(())
        } else {
            Err(PROPERTY_DENIED)
        }
    }

    pub(crate) fn check_edit_permission(&self, edit: &Edit) -> Result<()> {
        use Edit::*;
        match edit {
            SetProperty { key, .. }
            | RemoveProperty { key, .. }
            | AddPropertyValue { key, .. }
            | RemovePropertyValue { key, .. } => self.check_property(key),
            RenameProperty { key, new_key, .. } => {
                self.check_property(key)?;
                self.check_property(new_key)
            }
            AddTag { .. } | RemoveTag { .. } | RenameTag { .. } => self.check_property("tags"),
            AddAlias { .. } | RemoveAlias { .. } | RenameAlias { .. } => {
                self.check_property("aliases")
            }
            Patch { .. } if !self.allow_patches => Err(PATCH_DISABLED),
            _ => Ok(()),
        }
    }

    pub fn plan(&self, batch: &Batch) -> Result<Plan> {
        batch.validate()?;
        let inputs = self.capture(&batch.destination, &batch.sources)?;
        self.plan_captured(batch, inputs)
    }

    pub(crate) fn capture(
        &self,
        destination: &Note,
        sources: &BTreeMap<String, Note>,
    ) -> Result<Inputs> {
        self.check_workspace()?;
        let (before, identity) = self.snapshot(&destination.path)?;
        let mut inputs = BTreeMap::<String, String>::new();
        let mut identities = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for (alias, note) in sources {
            if let Some(first) = aliases.insert(&note.path, alias) {
                inputs.insert(alias.clone(), inputs[first].clone());
                continue;
            }
            let (source, id) = self.snapshot(&note.path)?;
            if id == identity {
                return Err("Source must be separate from destination");
            }
            inputs.insert(alias.clone(), source);
            identities.insert(note.path.clone(), id);
        }
        identities.insert(destination.path.clone(), identity);
        Ok(Inputs {
            before,
            sources: Arc::new(inputs),
            identities,
        })
    }

    pub(crate) fn plan_captured(&self, batch: &Batch, inputs: Inputs) -> Result<Plan> {
        batch.validate()?;
        for op in &batch.operations {
            if let Operation::Metadata { action, .. } = op {
                for key in action.keys() {
                    self.check_property(key)?;
                }
            }
        }
        if !self.allow_patches
            && batch
                .operations
                .iter()
                .any(|op| matches!(op, Operation::Patch { .. }))
        {
            return Err(PATCH_DISABLED);
        }
        let path = &batch.destination.path;
        if batch.vault != self.vault || !self.access(path)?.destination {
            return Err("Destination outside operator policy");
        }
        let Inputs {
            before,
            sources,
            identities,
        } = inputs;
        let mut images = crate::images::Verifier::default();
        let writer_frontmatter =
            self.owns_frontmatter(path, &identities[path], &batch.destination.revision);
        let plan = batch.plan_for_writer(
            &before,
            &sources,
            &self.heading_levels,
            writer_frontmatter,
            |target| images.check(self, path, target),
        )?;
        Ok(Plan {
            writer_frontmatter: plan.writer_frontmatter,
            before,
            after: plan.after,
            identities,
            image_digests: images.digests,
            review: images.review,
            unreviewed: images.unreviewed,
            preview: plan.preview,
        })
    }

    // Only reachable from terminal review. Open without creating or truncating.
    pub fn locked_destination(&self, path: &str, identity: &Identity) -> Result<File> {
        if !(self.allow_offline_writes || self.headless) || !self.access(path)?.destination {
            return Err("Offline writes disabled");
        }
        let dir = Self::parent(&self.root, path)?;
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
