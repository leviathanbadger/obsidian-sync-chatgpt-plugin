//! Shared configuration only. The reader never opens a writable vault.
use crate::{is_markdown, visible_path};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod pattern;
mod rules;
pub use pattern::{matches_any, valid_pattern};
pub use rules::*;

pub fn default_properties() -> BTreeSet<String> {
    [
        "aliases",
        "tags",
        "cssclasses",
        "title",
        "description",
        "author",
        "authors",
        "date",
        "created",
        "updated",
        "modified",
        "due",
        "status",
        "priority",
        "category",
        "categories",
        "project",
        "rating",
        "type",
        "summary",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn valid_properties(keys: &BTreeSet<String>) -> bool {
    keys.len() <= 256
        && keys.iter().all(|key| {
            !key.is_empty()
                && key.len() <= 256
                && key.trim() == key
                && !key.chars().any(char::is_control)
                && !key.contains(['*', '?', '[', ']'])
                && !matches!(
                    key.as_str(),
                    "alias" | "tag" | "cssclass" | "__proto__" | "constructor" | "prototype" | "<<"
                )
        })
}

pub fn default_exclude_templates() -> bool {
    true
}

#[derive(Default, Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    #[default]
    Manual,
    Automatic,
    Conditional,
}

impl ApprovalMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Automatic => "automatic",
            Self::Conditional => "conditional",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    pub mode: ApprovalMode,
    pub conditional: Option<Conditional>,
    pub simulate: bool,
    pub reapprove_after_rebase: bool,
    pub expiration_hours: u32,
    pub max_pending: usize,
    pub history_retention_days: u32,
    pub refresh_interval_seconds: u32,
}

impl Default for Approval {
    fn default() -> Self {
        Self {
            mode: ApprovalMode::Manual,
            conditional: None,
            simulate: false,
            reapprove_after_rebase: false,
            expiration_hours: 168,
            max_pending: 100,
            history_retention_days: 30,
            refresh_interval_seconds: 300,
        }
    }
}

impl Approval {
    pub fn valid(&self, moderation: &Moderation) -> bool {
        (self.mode != ApprovalMode::Conditional || self.conditional.is_some())
            && self
                .conditional
                .as_ref()
                .is_none_or(|c| c.valid(moderation))
            && self.expiration_hours <= 87600
            && (1..=1000).contains(&self.max_pending)
            && (1..=3650).contains(&self.history_retention_days)
            && (self.refresh_interval_seconds == 0
                || (30..=86400).contains(&self.refresh_interval_seconds))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WritePolicy {
    pub enabled: bool,
    /// Opt in to planner calls from the private tunnel.
    #[serde(default)]
    pub tunnel: bool,
    #[serde(default)]
    pub media_review: MediaReview,
    #[serde(default)]
    pub moderation: Moderation,
    #[serde(default)]
    pub approval: Approval,
    #[serde(default)]
    pub destinations: BTreeSet<String>,
    #[serde(default)]
    pub sources: BTreeSet<String>,
    #[serde(default)]
    pub exclusions: BTreeSet<String>,
    #[serde(default = "default_exclude_templates")]
    pub exclude_templates: bool,
    #[serde(default)]
    pub allow_patches: bool,
    #[serde(default = "default_properties")]
    pub allowed_properties: BTreeSet<String>,
    #[serde(default)]
    pub verification_wait_seconds: Option<u8>,
    #[serde(default)]
    pub heading_levels: Vec<u8>,
}

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaReview {
    #[serde(rename = "allowRemoteImages")]
    pub allow_remote_images: bool,
    pub images: bool,
    pub videos: bool,
}

impl MediaReview {
    pub fn disabled(&self) -> bool {
        !self.images && !self.videos
    }
}

pub fn approved_path(path: &str) -> bool {
    visible_path(path) && is_markdown(path) && !reserved(path)
}

pub fn approved_image(path: &str) -> bool {
    visible_path(path) && crate::image_type(path).is_some() && !reserved(path)
}

fn reserved(path: &str) -> bool {
    path.split('/').any(|part| {
        matches!(
            part.to_ascii_lowercase().as_str(),
            "templates" | "templater" | "scripts" | "plugins"
        )
    })
}

pub fn validate(
    writes: &BTreeMap<String, WritePolicy>,
    vaults: &[String],
    headless: &BTreeSet<String>,
) -> Result<(), &'static str> {
    for (vault, policy) in writes {
        if !vaults.contains(vault)
            || !headless.contains(vault)
            || !visible_path(vault)
            || vault.contains('/')
        {
            return Err("Write policies require a configured Headless vault");
        }
        if policy.tunnel && !policy.enabled {
            return Err("Tunnel proposals require an enabled writer");
        }
        if !valid_properties(&policy.allowed_properties) {
            return Err("Use exact allowedProperties keys and plural built-in names");
        }
        if policy.media_review.allow_remote_images && !policy.media_review.images {
            return Err("allowRemoteImages requires image review");
        }
        if !policy.moderation.valid(policy.media_review) {
            return Err(
                "Invalid moderation settings. Video descriptions require mediaReview.videos",
            );
        }
        if !policy.approval.valid(&policy.moderation) {
            return Err("Invalid approval queue settings");
        }
        if policy.enabled && policy.destinations.is_empty()
            || policy.verification_wait_seconds.is_some_and(|s| s > 120)
            || !policy
                .destinations
                .iter()
                .chain(&policy.sources)
                .all(|p| valid_pattern(p, false))
            || !policy.exclusions.iter().all(|p| valid_pattern(p, true))
            || policy.heading_levels.iter().any(|v| !(1..=6).contains(v))
            || policy.heading_levels.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("Expected safe Markdown path patterns and increasing heading levels");
        }
    }
    Ok(())
}

/// The reader accepts broader URLs. New Markdown embeds use an unambiguous
/// canonical spelling and a raster filename, without any query or fragment.
pub fn remote_image_origin(raw: &str) -> Option<String> {
    if raw.len() > 2048 || raw.contains(['?', '#', '@', '\\']) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.as_str() != raw
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().strip_prefix('/')?.split('/').all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.replace("%20", "")
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        })
    {
        return None;
    }
    crate::image_type(url.path())?;
    Some(url.origin().ascii_serialization())
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RemoteOrigin {
    pub origin: String,
    #[serde(default)]
    pub private_address: Option<std::net::IpAddr>,
}

impl RemoteOrigin {
    /// Bind review to the configured route without exposing an internal IP in a receipt.
    pub fn fingerprint(&self) -> String {
        crate::content_revision(&format!("{}|{:?}", self.origin, self.private_address))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Moderation {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    pub categories: BTreeSet<String>,
    pub images: bool,
    pub video_descriptions: bool,
    pub inserted_text: bool,
    pub classifier: Option<Classifier>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Classifier {
    pub model: String,
    pub prompt: String,
}

impl Default for Moderation {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "openai".into(),
            model: "omni-moderation-latest".into(),
            categories: Default::default(),
            images: false,
            video_descriptions: false,
            inserted_text: false,
            classifier: None,
        }
    }
}

pub const CATEGORIES: &[&str] = &[
    "sexual",
    "sexual/minors",
    "harassment",
    "harassment/threatening",
    "hate",
    "hate/threatening",
    "illicit",
    "illicit/violent",
    "self-harm",
    "self-harm/intent",
    "self-harm/instructions",
    "violence",
    "violence/graphic",
];

impl Moderation {
    pub fn valid(&self, review: MediaReview) -> bool {
        self.provider == "openai"
            && self.model == "omni-moderation-latest"
            && self
                .categories
                .iter()
                .all(|s| CATEGORIES.contains(&s.as_str()))
            && self.classifier.as_ref().is_none_or(|c| {
                !c.model.trim().is_empty()
                    && c.model.len() <= 256
                    && !c.prompt.trim().is_empty()
                    && c.prompt.len() <= 8192
            })
            && (!self.enabled
                || (self.images || self.inserted_text || self.video_descriptions)
                    && (!self.video_descriptions || review.videos))
    }
    pub fn fingerprint(&self) -> String {
        if !self.enabled {
            return String::new();
        }
        crate::content_revision(&serde_json::to_string(self).expect("static moderation fields"))
    }
}
