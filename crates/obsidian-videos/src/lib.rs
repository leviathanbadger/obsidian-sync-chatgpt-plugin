//! Provider-independent metadata and expiring, vault-scoped cache.
mod analysis;
mod gemini;
mod youtube;
pub use analysis::{Analyzer, Attempt, MAX_ANALYSIS_BYTES, ReferenceMode, Settings};
use obsidian_http::ApiKeyFile;
use reqwest::header::HeaderValue;

use obsidian_cache::{CacheKey, Entry, Reservation, ResultCache};
use obsidian_markdown::VideoId;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, num::NonZeroU64, path::PathBuf, time::Duration};

pub const TTL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct Metadata {
    /// Only explicitly public, non-live videos are eligible for Gemini.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_recording: Option<bool>,
    pub title: String,
    pub description: String,
    pub channel: String,
    pub channel_id: String,
    pub published_at: String,
    /// ISO 8601 duration, if known.
    pub duration: Option<String>,
    pub tags: Vec<String>,
}

impl Metadata {
    pub fn searchable_text(&self) -> String {
        [
            self.title.as_str(),
            &self.channel,
            &self.description,
            &self.tags.join(" "),
        ]
        .join("\n")
    }

    fn valid(&self) -> bool {
        !self.title.trim().is_empty()
            && self.tags.len() <= 512
            && self.searchable_text().len() <= 16 * 1024
            && self.channel_id.len() <= 256
            && self.published_at.len() <= 64
            && self.duration.as_ref().is_none_or(|d| d.len() <= 64)
    }
}

pub type Lookup = Result<Option<Metadata>, &'static str>;

#[derive(Default)]
pub struct Batch {
    pub requested: bool,
    pub cache_hits: u64,
    pub results: Vec<(VideoId, Lookup)>,
}

fn key(vault: &str, video: &VideoId) -> CacheKey {
    CacheKey::new(
        vault,
        "video-metadata:v1",
        video.provider(),
        video.id().as_bytes(),
    )
}

fn decode_cached(value: &str) -> Lookup {
    let data: Option<Metadata> = serde_json::from_str(value).map_err(|_| "invalid_cache")?;
    if data.as_ref().is_some_and(|m| !m.valid()) {
        return Err("invalid_cache");
    }
    Ok(data)
}

fn publish(lease: Reservation, result: Lookup) -> Lookup {
    let result = match result {
        Ok(Some(ref data)) if !data.valid() => Err("invalid_response"),
        other => other,
    };
    // Cache unavailable videos as null. Release the lease on provider errors.
    let value = result
        .as_ref()
        .ok()
        .and_then(|data| serde_json::to_string(data).ok());
    let stored = lease.finish(value, NonZeroU64::new(TTL.as_secs()));
    let data = result?;
    stored.map_err(|_| "cache_unavailable")?;
    Ok(data)
}

pub struct Fetcher {
    pub meter: Option<obsidian_cache::budget::Meter>,
    pub vaults: BTreeSet<String>,
    pub analyzer: Option<Analyzer>,
    cache: ResultCache,
    youtube: youtube::Client,
}

impl Fetcher {
    pub fn key_rotated(&mut self) -> bool {
        self.youtube.key_rotated()
    }

    pub fn new(vaults: BTreeSet<String>, key: PathBuf) -> Result<Self, &'static str> {
        if !key.is_absolute() {
            return Err("Expected absolute YouTube key file path");
        }
        Ok(Self {
            vaults,
            analyzer: None,
            meter: None,
            cache: ResultCache::configured().map_err(|_| "Video metadata requires Redis")?,
            youtube: youtube::Client::new(key)?,
        })
    }

    /// None means a cache miss. A cached unavailable video is Some(Ok(None)).
    pub fn cached(&self, vault: &str, video: &VideoId) -> Option<Lookup> {
        match self.cache.get(&key(vault, video)) {
            Ok(value) => value.map(|s| decode_cached(&s)),
            Err(_) => Some(Err("cache_unavailable")),
        }
    }

    /// Process one request from a vault/provider window. The scheduler keeps
    /// unprocessed IDs due until all of the window's batches have drained.
    pub fn fetch_batch(&mut self, vault: &str, videos: Vec<VideoId>) -> Batch {
        let mut batch = Batch::default();
        let pending = take_batch(videos, |video| {
            let result = match self.cache.reserve(&key(vault, &video)) {
                Ok(Entry::Reserved(lease)) => return Some((video, lease)),
                Ok(Entry::Cached(value)) => {
                    let result = decode_cached(&value);
                    batch.cache_hits += u64::from(result.is_ok());
                    result
                }
                Err(_) => Err("cache_unavailable"),
            };
            batch.results.push((video, result));
            None
        });
        if let Some((first, _)) = pending.first() {
            let ids: Vec<_> = pending.iter().map(|(video, _)| video.id()).collect();
            let mut response = match first {
                VideoId::Youtube(_) => {
                    self.youtube
                        .fetch(&ids, &mut batch.requested, self.meter.as_ref())
                }
            };
            for (video, lease) in pending {
                let result = match &mut response {
                    Ok(data) => Ok(data.remove(video.id())),
                    Err(code) => Err(*code),
                };
                batch.results.push((video, publish(lease, result)));
            }
        }
        batch
    }
}

// Recheck the cache before applying the provider limit. Results published
// during the window free up slots for the next misses in that same window.
fn take_batch<T>(videos: Vec<VideoId>, reserve: impl FnMut(VideoId) -> Option<T>) -> Vec<T> {
    let Some(first) = videos.first() else {
        return vec![];
    };
    let provider = first.provider();
    let limit = match first {
        VideoId::Youtube(_) => youtube::MAX_IDS,
    };
    videos
        .into_iter()
        .take_while(|video| video.provider() == provider)
        .filter_map(reserve)
        .take(limit)
        .collect()
}

fn read_key(file: &mut ApiKeyFile) -> Result<HeaderValue, &'static str> {
    let key = file.read().ok_or("key_unavailable")?;
    let mut secret = HeaderValue::from_str(&key).map_err(|_| "key_unavailable")?;
    secret.set_sensitive(true);
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_only_remaining_misses_and_stops_reserving_at_capacity() {
        let mut queued: Vec<_> = (0..103)
            .map(|n| VideoId::Youtube(format!("{n:011}")))
            .collect();
        let mut sizes = Vec::new();
        while !queued.is_empty() {
            let mut checked = 0;
            let request = take_batch(queued.clone(), |id| {
                checked += 1;
                // A positive and a negative result appeared during the window.
                (!matches!(id.id(), "00000000000" | "00000000004")).then_some(id)
            });
            sizes.push(request.len());
            queued.drain(..checked);
        }
        assert_eq!(sizes, [50, 50, 1]);
        assert!(decode_cached("null").unwrap().is_none());
        assert!(decode_cached("{}").is_err());
    }
}
