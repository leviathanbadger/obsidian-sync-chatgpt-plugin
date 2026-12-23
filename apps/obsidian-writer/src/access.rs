//! One path decision for writer discovery, planning, approval and recovery.
mod templates;
use crate::workspace::Config;
use obsidian_edits::Result;
use obsidian_vaults::write_policy::{approved_path, matches_any};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use templates::Templates;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyQuery {
    pub vault: String,
    /// Concrete vault-relative Markdown path. Omit for general capabilities.
    pub path: Option<String>,
}

#[derive(Serialize, JsonSchema, Debug, Default)]
pub struct Access {
    /// Can use as a writer input, including copying tasks out.
    pub source: bool,
    /// Can propose edits to this existing note. Also grants source access.
    pub destination: bool,
    pub restriction: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
pub struct PolicyReport {
    pub vault: String,
    pub path: Option<String>,
    /// Policy only. Does not check existence, revision, size or document structure.
    pub access: Option<Access>,
    /// Configured globally for this writer. Still requires destination access.
    pub allow_patches: bool,
    /// Apply sends new and replaced raster bytes for analysis before approval.
    pub review_images: bool,
    /// Allowlisted raster URLs only. Pinned private hosts always require human review.
    pub allow_remote_images: bool,
    /// Distinct images sent per edit batch. Excess items require human inspection.
    pub review_image_limit: usize,
    /// Apply analyzes new YouTube IDs. Only this opt-in permits canonical player embeds.
    pub review_videos: bool,
    /// Exact writable top-level keys. Both sides of a rename must be allowed.
    pub allowed_properties: std::collections::BTreeSet<String>,
    pub heading_levels: Vec<u8>,
    pub exclude_templates: bool,
    /// Settings available in the last pull. Missing settings cannot protect custom paths.
    pub template_settings_found: Vec<&'static str>,
    pub can_queue: bool,
    pub requires_operator_approval: bool,
    pub approval_mode: &'static str,
    pub expiration_hours: u32,
    pub max_pending: usize,
    pub history_retention_days: u32,
    pub refresh_interval_seconds: u32,
    pub restrictions: Vec<&'static str>,
}

impl Config {
    fn templates(&self) -> Result<Templates> {
        if self.exclude_templates {
            Templates::load(&self.root)
        } else {
            Ok(Templates::default())
        }
    }

    fn decide(&self, path: &str, templates: &Templates) -> Access {
        let denied = |reason| Access {
            restriction: Some(reason),
            ..Access::default()
        };
        if !approved_path(path) {
            return denied("Invalid or reserved Markdown path");
        }
        if matches_any(&self.exclusions, path, true) || templates.excludes(path) {
            return denied("Excluded by writer policy or template settings");
        }
        let destination = matches_any(&self.destinations, path, false);
        let source = destination || matches_any(&self.sources, path, false);
        Access {
            source,
            destination,
            restriction: if destination {
                None
            } else if source {
                Some("Source only")
            } else {
                Some("Outside writer grants")
            },
        }
    }

    pub(crate) fn image_allowed(&self, path: &str) -> Result<bool> {
        Ok(obsidian_vaults::write_policy::approved_image(path)
            && !matches_any(&self.exclusions, path, true)
            && !self.templates()?.excludes(path))
    }

    pub fn access(&self, path: &str) -> Result<Access> {
        Ok(self.decide(path, &self.templates()?))
    }

    pub fn edit_policy(&self, query: PolicyQuery) -> Result<PolicyReport> {
        if query.vault != self.vault {
            return Err("Wrong vault");
        }
        self.check_workspace()?;
        let _lock = self.lock()?;
        let templates = self.templates()?;
        Ok(PolicyReport {
            vault: query.vault,
            access: query
                .path
                .as_deref()
                .map(|path| self.decide(path, &templates)),
            path: query.path,
            allow_patches: self.allow_patches,
            review_images: self.media_review.images,
            allow_remote_images: self.media_review.allow_remote_images,
            review_image_limit: if self.media_review.images {
                self.review_image_limit
                    .unwrap_or(obsidian_review::LIMIT)
                    .min(obsidian_review::LIMIT)
            } else {
                0
            },
            review_videos: self.media_review.videos,
            allowed_properties: self.allowed_properties.clone(),
            heading_levels: self.heading_levels.clone(),
            exclude_templates: self.exclude_templates,
            template_settings_found: [
                (templates.core, "templates"),
                (templates.daily, "daily-notes"),
                (templates.templater, "templater-obsidian"),
            ]
            .into_iter()
            .filter_map(|(found, name)| found.then_some(name))
            .collect(),
            can_queue: self.headless || self.allow_offline_writes,
            requires_operator_approval: !self.automatic(),
            approval_mode: if self.automatic() {
                "automatic"
            } else {
                "manual"
            },
            expiration_hours: self.approval.expiration_hours,
            max_pending: self.approval.max_pending,
            history_retention_days: self.approval.history_retention_days,
            refresh_interval_seconds: self.approval.refresh_interval_seconds,
            restrictions: vec![
                "One existing Markdown destination per batch. No file creation, rename or deletion.",
                "Use preview_edits for task, section, block, list and frontmatter operations. Only frontmatter tags are editable.",
                "Protected regions, code, templates, HTML and remote image embeds are off limits. Patch requires exact original lines.",
                "Insert up to eight distinct existing vault PNG, JPEG, GIF or WebP files by exact root or note-relative path, or base64 image data URIs up to 16 KiB. Use ![[path.png]] or ![alt](path.png).",
                "With review_videos, use ![](https://www.youtube.com/watch?v=VIDEO_ID) or ![](https://youtu.be/VIDEO_ID) without extra parameters. No HTML.",
                "Review runs only on submission. Provider failures and budget limits require explicit human approval even in automatic mode.",
                "Access is rechecked before saving. In automatic mode apply_edits authorizes publication without a human prompt.",
            ],
        })
    }
}
