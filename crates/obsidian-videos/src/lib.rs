//! Provider-independent metadata and expiring, vault-scoped cache.
mod youtube;

use obsidian_cache::{CacheKey, ResultCache};
use obsidian_markdown::VideoId;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, num::NonZeroU64, path::PathBuf, time::Duration};

pub const TTL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct Metadata {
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

#[derive(Default)]
pub struct Activity {
    pub requested: bool,
    pub cache_hit: bool,
}

pub struct Fetcher {
    pub vaults: BTreeSet<String>,
    cache: ResultCache,
    youtube: youtube::Client,
}

impl Fetcher {
    pub fn new(vaults: BTreeSet<String>, key: PathBuf) -> Result<Self, &'static str> {
        if !key.is_absolute() {
            return Err("Expected absolute YouTube key file path");
        }
        Ok(Self {
            vaults,
            cache: ResultCache::configured().map_err(|_| "Video metadata requires Redis")?,
            youtube: youtube::Client::new(key)?,
        })
    }

    /// Only the background worker calls this. Cache an absent video, never API errors.
    pub fn fetch(
        &mut self,
        vault: &str,
        video: &VideoId,
        activity: &mut Activity,
    ) -> Result<Option<Metadata>, &'static str> {
        let key = CacheKey::new(
            vault,
            "video-metadata:v1",
            video.provider(),
            video.id().as_bytes(),
        );
        let mut failure = "cache_unavailable";
        let value = self
            .cache
            .get_or_compute_with_ttl(&key, NonZeroU64::new(TTL.as_secs()), || {
                let result = match video {
                    VideoId::Youtube(id) => self.youtube.fetch(id, activity),
                };
                match result {
                    Ok(data) if data.as_ref().is_none_or(Metadata::valid) => {
                        serde_json::to_string(&data).ok()
                    }
                    Ok(_) => {
                        failure = "invalid_response";
                        None
                    }
                    Err(code) => {
                        failure = code;
                        None
                    }
                }
            })
            .map_err(|_| failure)?;
        activity.cache_hit = !activity.requested;
        let data: Option<Metadata> = serde_json::from_str(&value).map_err(|_| "invalid_cache")?;
        if data.as_ref().is_some_and(|m| !m.valid()) {
            return Err("invalid_cache");
        }
        Ok(data)
    }
}
