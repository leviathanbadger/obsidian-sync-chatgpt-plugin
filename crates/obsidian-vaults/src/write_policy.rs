//! Shared configuration only. The reader never opens a writable vault.
use crate::{is_markdown, visible_path};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
mod pattern;
pub use pattern::{matches_any, valid_pattern};

pub fn default_exclude_templates() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WritePolicy {
    pub enabled: bool,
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
    #[serde(default)]
    pub verification_wait_seconds: Option<u8>,
    #[serde(default)]
    pub heading_levels: Vec<u8>,
}

pub fn approved_path(path: &str) -> bool {
    visible_path(path) && is_markdown(path) && !reserved(path)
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
