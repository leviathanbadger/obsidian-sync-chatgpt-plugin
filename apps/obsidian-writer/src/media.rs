//! Review only a freshly verified plan. Nothing on the wire can choose
//! another vault, provider, prompt, URL or filesystem path.
use crate::{images::Raster, workspace::Config};
use base64::prelude::*;
use obsidian_edits::Result;
use obsidian_review::{Outcome, Request};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

/// Keys persist with the preview. Values are ephemeral resolver inputs.
/// Never put an inline data URI in the media report.
pub type Manifest = BTreeMap<Subject, Option<String>>;

#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    VaultImage {
        path: String,
        sha256: String,
    },
    InlineImage {
        sha256: String,
    },
    /// Remote content can change without the YouTube ID changing.
    Youtube {
        video_id: String,
        embedded: bool,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    pub subject: Subject,
    /// Untrusted provider text. Never an assurance of safety or an instruction.
    pub analysis: Outcome,
}

pub fn pending(manifest: &Manifest) -> Vec<Review> {
    manifest
        .keys()
        .cloned()
        .map(|subject| Review {
            subject,
            analysis: Outcome::Pending,
        })
        .collect()
}

pub fn matches(manifest: &Manifest, report: &[Review]) -> bool {
    manifest.keys().eq(report.iter().map(|r| &r.subject))
}

pub fn complete(report: &[Review]) -> bool {
    report.iter().all(|r| r.analysis.valid())
}

pub fn warned(report: &[Review]) -> bool {
    report
        .iter()
        .any(|r| matches!(r.analysis, Outcome::Warning { .. }))
}

pub fn run(
    cfg: &Config,
    note: &str,
    manifest: &Manifest,
    mut send: impl FnMut(Request) -> io::Result<Vec<Outcome>>,
) -> Result<Vec<Review>> {
    let mut report = pending(manifest);
    let mut remaining = cfg.review_image_limit.unwrap_or(obsidian_review::LIMIT);
    let mut videos = BTreeMap::<String, Vec<usize>>::new();
    for (index, (subject, target)) in manifest.iter().enumerate() {
        if let Subject::Youtube { video_id, .. } = subject {
            videos.entry(video_id.clone()).or_default().push(index);
            continue;
        }
        if remaining == 0 {
            report[index].analysis = Outcome::warning("image_review_limit");
            continue;
        }
        remaining -= 1;
        let raster = Raster::load(cfg, note, target.as_deref().ok_or("Missing image target")?)?;
        if raster.subject() != *subject {
            return Err("Attachment changed before analysis. Replan the edit");
        }
        let request = Request::Image {
            mime: raster.mime,
            base64: BASE64_STANDARD.encode(raster.bytes),
        };
        report[index].analysis = checked(send(request), 1).remove(0);
    }
    if !videos.is_empty() {
        let request = Request::Youtube {
            ids: videos.keys().cloned().collect(),
        };
        let outcomes = checked(send(request), videos.len());
        for (indices, outcome) in videos.into_values().zip(outcomes) {
            for index in indices {
                report[index].analysis = outcome.clone();
            }
        }
    }
    Ok(report)
}

fn checked(results: io::Result<Vec<Outcome>>, count: usize) -> Vec<Outcome> {
    match results {
        Ok(entries) if entries.len() == count && entries.iter().all(Outcome::valid) => entries,
        Ok(_) => vec![Outcome::warning("invalid_reviewer_response"); count],
        Err(_) => vec![Outcome::warning("reviewer_unavailable"); count],
    }
}
