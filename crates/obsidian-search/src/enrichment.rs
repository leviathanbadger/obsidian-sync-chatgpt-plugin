//! Index-facing adapters. Resolve references locally. Only media inputs
//! and the configured public profile ID cross the service boundary.
use media_client::{Client, Input, Operation, Priority, Report};
use obsidian_images::{Activity, ImageMetadata, Source};
use obsidian_markdown::VideoId;
use obsidian_videos::{Attempt, Batch, Metadata, Settings};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

pub struct Images {
    pub client: Client,
    pub limits: BTreeMap<String, usize>,
    pub private_hosts: BTreeSet<String>,
}

impl Images {
    pub fn describe(
        &self,
        name: &str,
        vault: &obsidian_vaults::Vault,
        source: &Source,
        activity: &mut Activity,
    ) -> (Result<String, String>, Option<ImageMetadata>) {
        if !source.can_analyze(&self.private_hosts) {
            return (Err("private_image".into()), None);
        }
        let (input, metadata) = match source {
            Source::Remote(url) => (Input::Url { url: url.clone() }, None),
            _ => {
                let Some(pic) = source.picture(vault) else {
                    return (Err("invalid_image".into()), None);
                };
                let Ok(meta) = pic.metadata() else {
                    return (Err("invalid_image".into()), None);
                };
                (
                    Input::Image {
                        mime: pic.mime.into(),
                        base64: pic.base64(),
                    },
                    Some(meta),
                )
            }
        };
        let r = self
            .client
            .run(name, Operation::Image, input, Priority::Background, false);
        activity.provider_attempts = u64::from(r.requested);
        activity.cache_hits = r.cache_hits;
        activity.provider_errors = u64::from(r.requested && r.reason.is_some());
        (description(r).map_err(String::from), metadata)
    }
}

pub struct Videos {
    pub client: Client,
    pub vaults: BTreeSet<String>,
    pub analyzer: Option<VideoAnalysis>,
}
pub struct VideoAnalysis {
    pub client: Client,
    pub settings: BTreeMap<String, Settings>,
}

// Never put network error messages, provider payloads or URLs into an MCP reason.
fn code(s: &str) -> &'static str {
    const CODES: &[&str] = &[
        "authorization_or_quota",
        "cache_unavailable",
        "daily_limit",
        "daily_duration_limit",
        "exceeds_daily_duration",
        "provider_paused",
        "transient_network_error",
        "permission_denied",
        "provider_error",
        "transport_error",
        "invalid_request",
        "incomplete_or_refused",
        "submission_uncertain",
        "invalid_response",
        "invalid_video",
        "no_analysis",
        "truncated",
        "key_unavailable",
        "invalid_cache",
        "metadata_unavailable",
        "missing_key",
        "http_429",
        "http_400",
        "http_413",
        "http_415",
        "http_422",
        "http_500",
        "http_502",
        "http_503",
        "http_504",
        "invalid_cached_caption",
        "timeout",
        "transport",
        "connect",
        "tls",
        "dns",
        "http_401",
        "http_403",
        "insufficient_quota",
        "credit_balance_exhausted",
        "rate_limit_exceeded",
        "invalid_image",
        "cache_unavailable_or_busy",
        "cache_publish_failed",
        "interrupted",
        "service_unavailable",
        "queue_full",
        "disabled",
    ];
    CODES
        .iter()
        .copied()
        .find(|v| *v == s)
        .unwrap_or("analysis_failed")
}
fn description(r: Report) -> Result<String, &'static str> {
    if let Some(reason) = r.reason {
        return Err(code(&reason));
    }
    r.description
        .filter(|s| !s.trim().is_empty() && s.len() <= 16384 && !s.contains('\0'))
        .ok_or("invalid_response")
}

impl Videos {
    pub fn fetch_batch(&self, name: &str, ids: Vec<VideoId>, cached: bool) -> Batch {
        let ids: Vec<_> = ids.into_iter().take(50).collect();
        let input = Input::Youtube {
            ids: ids.iter().map(|v| v.id().into()).collect(),
        };
        let mut r = self.client.run(
            name,
            if cached {
                Operation::CachedMetadata
            } else {
                Operation::Metadata
            },
            input,
            Priority::Background,
            false,
        );
        let results = ids
            .into_iter()
            .filter_map(|id| {
                if cached && !r.videos.contains_key(id.id()) {
                    return None;
                }
                let result = match r.videos.remove(id.id()) {
                    Some(None) => Ok(None),
                    Some(Some(v)) => serde_json::from_value::<Metadata>(v)
                        .ok()
                        .filter(Metadata::valid)
                        .map(Some)
                        .ok_or("invalid_response"),
                    None => Err(r.reason.as_deref().map(code).unwrap_or("invalid_response")),
                };
                Some((id, result))
            })
            .collect();
        Batch {
            results,
            requested: r.requested,
            cache_hits: r.cache_hits,
        }
    }
}

impl VideoAnalysis {
    pub fn analyze(
        &self,
        name: &str,
        id: &VideoId,
        seconds: u32,
        activity: &mut Attempt,
    ) -> Result<String, &'static str> {
        let r = self.client.run(
            name,
            Operation::Video,
            Input::Youtube {
                ids: vec![id.id().into()],
            },
            Priority::Background,
            false,
        );
        activity.requested = r.requested;
        activity.cache_hit = r.cache_hits > 0;
        activity.tokens = r.tokens;
        activity.retry_after = Some(Duration::from_secs(
            r.retry_after.unwrap_or(60).clamp(1, 86400),
        ));
        if r.seconds.is_some_and(|v| v != seconds) {
            return Err("invalid_video");
        }
        description(r)
    }
}

// Provider files are rotated on the service. Periodically wake only jobs
// blocked before submission. Never rearm permanent video failures.
pub(crate) fn retry_credentials(last: &mut Instant) -> bool {
    if last.elapsed() < Duration::from_secs(60) {
        return false;
    }
    *last = Instant::now();
    true
}

#[test]
fn preserves_client_dispositions_without_disclosing_provider_details() {
    for value in [
        "exceeds_daily_duration",
        "daily_duration_limit",
        "key_unavailable",
        "permission_denied",
        "service_unavailable",
    ] {
        assert_eq!(code(value), value);
    }
    assert_eq!(code("provider body goes here"), "analysis_failed");
}
