//! Review only a freshly verified plan. Nothing on the wire can choose
//! another vault, provider, prompt or filesystem path.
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
    /// A remote URL may change after review. Private network targets always require human approval.
    RemoteImage {
        url: String,
        private_network: bool,
        route_hash: String,
    },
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
    report.iter().all(|r| {
        r.analysis.valid()
            && (!matches!(r.subject, Subject::RemoteImage { .. })
                || r.analysis.metadata().is_some())
    })
}

pub fn warned(report: &[Review]) -> bool {
    report.iter().any(|r| {
        matches!(r.analysis, Outcome::Warning { .. })
            || matches!(
                r.subject,
                Subject::RemoteImage {
                    private_network: true,
                    ..
                }
            )
    })
}

// Count resolved subjects across destinations, including local images when
// provider review is disabled. A link and embed of one video share a slot.
#[derive(Default)]
pub struct Limits {
    images: std::collections::BTreeSet<Subject>,
    videos: std::collections::BTreeSet<String>,
}

impl Limits {
    pub fn include(&mut self, plan: &crate::workspace::Plan) -> Result<()> {
        for subject in plan.review.keys().chain(&plan.unreviewed) {
            match subject {
                Subject::Youtube { video_id, .. } => {
                    self.videos.insert(video_id.clone());
                }
                _ => {
                    self.images.insert(subject.clone());
                }
            }
        }
        if self.images.len() > obsidian_review::LIMIT {
            return Err("At most eight distinct new images per batch");
        }
        if self.videos.len() > obsidian_review::LIMIT {
            return Err("At most eight distinct reviewed videos per batch");
        }
        Ok(())
    }
}

// Resolve relative paths using a note that actually contains the embed.
// The whole proposal shares one image allowance and one video request.
pub fn run<'a>(
    cfg: &Config,
    files: impl Iterator<Item = (&'a str, &'a Manifest)>,
    mut send: impl FnMut(Request) -> io::Result<Vec<Outcome>>,
) -> Result<BTreeMap<Subject, Outcome>> {
    let mut manifest = Manifest::new();
    let mut notes = BTreeMap::new();
    for (note, items) in files {
        for (subject, target) in items {
            notes.insert(subject, note);
            manifest.insert(subject.clone(), target.clone());
        }
    }
    let mut report = pending(&manifest);
    let mut remaining = cfg.review_image_limit.unwrap_or(obsidian_review::LIMIT);
    let mut videos = BTreeMap::<String, Vec<usize>>::new();
    for (index, (subject, target)) in manifest.iter().enumerate() {
        if let Subject::Youtube { video_id, .. } = subject {
            videos.entry(video_id.clone()).or_default().push(index);
            continue;
        }
        if let Subject::RemoteImage {
            url, route_hash, ..
        } = subject
        {
            // A failed download is not an analysis failure. Never publish an
            // unverified URL, even through the manual approval path.
            if remaining == 0 {
                return Err(
                    "Image review limit reached. Split remote images across smaller batches",
                );
            }
            remaining -= 1;
            let outcome = checked(
                send(Request::RemoteImage {
                    url: url.clone(),
                    route_hash: route_hash.clone(),
                }),
                1,
            )
            .remove(0);
            if outcome.metadata().is_none() {
                return Err(
                    "Remote image could not be downloaded and validated. Check the origin, image and reviewer availability",
                );
            }
            report[index].analysis = outcome;
            continue;
        }
        if remaining == 0 {
            report[index].analysis = Outcome::warning("image_review_limit");
            continue;
        }
        remaining -= 1;
        let raster = Raster::load(
            cfg,
            notes[subject],
            target.as_deref().ok_or("Missing image target")?,
        )?;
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
    Ok(report
        .into_iter()
        .map(|r| (r.subject, r.analysis))
        .collect())
}

pub(crate) fn checked(results: io::Result<Vec<Outcome>>, count: usize) -> Vec<Outcome> {
    match results {
        Ok(entries) if entries.len() == count && entries.iter().all(Outcome::valid) => entries,
        Ok(_) => vec![Outcome::warning("invalid_reviewer_response"); count],
        Err(_) => vec![Outcome::warning("reviewer_unavailable"); count],
    }
}

/// Resolve private origins on this side of the boundary. Only verified bytes
/// leave the planner. Never trust a service response to attest a download.
pub fn send(cfg: &Config, request: Request) -> io::Result<Vec<Outcome>> {
    use media_client::{Client, Input, Operation, Priority};
    let client = cfg.media_service.clone().and_then(|s| Client::new(s).ok());
    let run = |op, input, moderate, metadata: Option<obsidian_raster::ImageMetadata>| {
        let warn = |reason: &str| Outcome::Warning {
            reason: reason.into(),
            metadata: metadata.clone(),
        };
        let Some(client) = &client else {
            return warn("reviewer_unavailable");
        };
        let report = client.run(&cfg.vault, op, input, Priority::Interactive, moderate);
        if let Some(reason) = report.reason {
            let warning = warn(&reason);
            return if warning.valid() {
                warning
            } else {
                warn("analysis_unavailable")
            };
        }
        if moderate
            && (report.categories.is_none()
                || report.screening.as_deref() != Some(cfg.moderation.fingerprint().as_str()))
        {
            return warn("moderation_unavailable");
        }
        let description = if op == Operation::Moderate {
            "Moderation complete".into()
        } else if let Some(value) = report.description {
            value
        } else {
            return warn("analysis_unavailable");
        };
        Outcome::Ready {
            description,
            metadata,
            moderation: report.categories,
        }
    };
    Ok(match request {
        Request::Text { text } => vec![run(Operation::Moderate, Input::Text { text }, true, None)],
        Request::Youtube { ids } => {
            if ids.len() > 1
                && let Some(c) = &client
            {
                c.run(
                    &cfg.vault,
                    Operation::Metadata,
                    Input::Youtube { ids: ids.clone() },
                    Priority::Interactive,
                    false,
                );
            }
            ids.into_iter()
                .map(|id| {
                    run(
                        Operation::Video,
                        Input::Youtube { ids: vec![id] },
                        cfg.moderation.enabled && cfg.moderation.video_descriptions,
                        None,
                    )
                })
                .collect()
        }
        image => {
            let picture = match image {
                Request::RemoteImage { url, route_hash }
                    if cfg.media_review.allow_remote_images =>
                {
                    obsidian_images::ReviewFetcher::new(&cfg.vault, cfg.remote_images.clone())
                        .ok()
                        .and_then(|f| f.fetch(&url, &route_hash))
                }
                Request::Image { mime, base64 } => BASE64_STANDARD
                    .decode(base64)
                    .ok()
                    .and_then(|bytes| obsidian_images::Picture::validated(&mime, bytes)),
                _ => None,
            }
            .ok_or(io::ErrorKind::InvalidData)?;
            let op = if cfg.media_review.images {
                Operation::Image
            } else {
                Operation::Moderate
            };
            vec![run(
                op,
                Input::Image {
                    mime: picture.mime.into(),
                    base64: picture.base64(),
                },
                cfg.moderation.enabled && cfg.moderation.images,
                picture.metadata().ok(),
            )]
        }
    })
}
