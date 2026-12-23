use obsidian_images::{Analyzer, RemoteImages, RemoteOrigin, Settings};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    path::PathBuf,
};

use obsidian_vaults::Vaults;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metrics {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    metrics: Metrics,
    #[serde(default)]
    comments: obsidian_mcp_server::CommentOptions,
    vaults: Vec<String>,
    #[serde(default)]
    headless: BTreeSet<String>,
    #[serde(default)]
    writes: BTreeMap<String, obsidian_vaults::write_policy::WritePolicy>,
    #[serde(default, rename = "imageAnalysis")]
    images: BTreeMap<String, Settings>,
    #[serde(default, rename = "remoteImages")]
    remote: BTreeMap<String, Vec<RemoteOrigin>>,
    #[serde(
        default = "default_invalidation",
        rename = "invalidateImageCacheOnSettingsChange"
    )]
    invalidate_on_change: bool,
    #[serde(default, rename = "videoMetadata")]
    videos: BTreeMap<String, Vec<String>>,
    #[serde(default, rename = "videoAnalysis")]
    video_analysis: BTreeMap<String, obsidian_videos::Settings>,
    #[serde(rename = "geminiApiKeyFile")]
    gemini_key: Option<PathBuf>,
    #[serde(rename = "youtubeApiKeyFile")]
    youtube_key: Option<PathBuf>,
    #[serde(rename = "openaiApiKeyFile")]
    key: Option<PathBuf>,
}

fn default_invalidation() -> bool {
    true
}

pub(super) struct Providers {
    pub moderator: Option<obsidian_images::Moderator>,
    pub screening: obsidian_vaults::write_policy::Moderation,
    pub review_fetcher: Option<obsidian_images::ReviewFetcher>,
    pub comments: obsidian_mcp_server::CommentOptions,
    pub images: Option<Analyzer>,
    pub videos: Option<obsidian_videos::Fetcher>,
}

pub(super) struct Parsed {
    pub metrics: bool,
    pub vaults: Vaults,
    pub headless: BTreeSet<String>,
    pub providers: Providers,
    pub remote: Option<RemoteImages>,
}
pub(super) fn parse(yaml: &str) -> Result<Parsed, Box<dyn Error>> {
    build(yaml, None)
}

/// The isolated reviewer mounts only the credentials for enabled media.
pub(super) fn review(yaml: &str, vault: &str) -> Result<Providers, Box<dyn Error>> {
    Ok(build(yaml, Some(vault))?.providers)
}

fn build(yaml: &str, scope: Option<&str>) -> Result<Parsed, Box<dyn Error>> {
    // Keep private YAML values out of startup errors.
    let mut config: Config = yaml_serde::from_str(yaml).map_err(|_| "Invalid config.yaml")?;
    if !config
        .headless
        .iter()
        .all(|name| config.vaults.contains(name))
    {
        return Err("Unknown Headless vault in config.yaml".into());
    }
    obsidian_vaults::write_policy::validate(&config.writes, &config.vaults, &config.headless)?;
    for (name, writes) in &config.writes {
        let review = writes.media_review;
        if writes.enabled
            && (review.allow_remote_images && !config.remote.contains_key(name)
                || review.images && !config.images.contains_key(name)
                || review.videos && !config.video_analysis.contains_key(name))
        {
            return Err(
                "mediaReview requires the corresponding analysis provider and remoteImages for remote writes on the same vault".into(),
            );
        }
    }
    let mut review_fetcher = None;
    let mut moderator = None;
    let mut screening = obsidian_vaults::write_policy::Moderation::default();
    if let Some(vault) = scope {
        let writes = config
            .writes
            .get(vault)
            .filter(|w| w.enabled && (!w.media_review.disabled() || w.moderation.enabled))
            .ok_or("Media review disabled")?;
        let review = writes.media_review;
        if writes.moderation.enabled {
            screening = writes.moderation.clone();
            let key = config
                .key
                .clone()
                .filter(|k| k.is_absolute())
                .ok_or("Configure openaiApiKeyFile for moderation")?;
            moderator = Some(obsidian_images::Moderator::new(
                vault,
                screening.clone(),
                key,
            )?);
        }
        config
            .images
            .retain(|name, _| name == vault && review.images);
        config
            .videos
            .retain(|name, _| name == vault && review.videos);
        config
            .video_analysis
            .retain(|name, _| name == vault && review.videos);
        if review.allow_remote_images {
            let origins = config.remote.remove(vault).ok_or("Missing remoteImages")?;
            review_fetcher = Some(obsidian_images::ReviewFetcher::new(vault, origins)?);
        }
        config.remote.clear();
    }
    if !config
        .images
        .keys()
        .all(|name| config.vaults.contains(name))
    {
        return Err("Unknown image analysis vault in config.yaml".into());
    }
    if !config
        .video_analysis
        .keys()
        .all(|vault| config.videos.contains_key(vault))
    {
        return Err("Video analysis requires videoMetadata on the same vault".into());
    }
    let videos = if config.videos.is_empty() {
        None
    } else {
        for (vault, providers) in &config.videos {
            if !config.vaults.contains(vault) || providers != &["youtube"] {
                return Err("Expected videoMetadata with a configured vault and [youtube]".into());
            }
        }
        let key = config
            .youtube_key
            .ok_or("Configure youtubeApiKeyFile for video metadata")?;
        if config.key.as_ref() == Some(&key) {
            return Err("YouTube requires a separate API key file".into());
        }
        let analyzer = if config.video_analysis.is_empty() {
            None
        } else {
            let gemini = config
                .gemini_key
                .ok_or("Configure geminiApiKeyFile for video analysis")?;
            if gemini == key || config.key.as_ref() == Some(&gemini) {
                return Err("Gemini requires a separate API key file".into());
            }
            Some(obsidian_videos::Analyzer::new(
                config.video_analysis,
                gemini,
            )?)
        };
        let mut fetcher = obsidian_videos::Fetcher::new(config.videos.into_keys().collect(), key)?;
        fetcher.analyzer = analyzer;
        Some(fetcher)
    };
    let remote = if config.remote.is_empty() {
        None
    } else {
        if !config
            .remote
            .keys()
            .all(|name| config.vaults.contains(name))
        {
            return Err("Unknown remoteImages vault in config.yaml".into());
        }
        Some(RemoteImages::new(
            config.remote,
            std::path::Path::new("/run/obsidian-images"),
        )?)
    };
    let analyzer = if config.images.is_empty() {
        None
    } else {
        let key = config
            .key
            .ok_or("Configure openaiApiKeyFile for image analysis")?;
        if !key.is_absolute() {
            return Err("Expected absolute OpenAI key file path".into());
        }
        Some(Analyzer::new(
            config.images,
            key,
            config.invalidate_on_change,
            remote.as_ref(),
        )?)
    };
    Ok(Parsed {
        metrics: config.metrics.enabled,
        vaults: Vaults::new(config.vaults)?,
        headless: config.headless,
        providers: Providers {
            moderator,
            screening,
            review_fetcher,
            comments: config.comments,
            images: analyzer,
            videos,
        },
        remote,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn accepts_the_example_configuration() {
        assert!(
            !parse(include_str!("../../../config.example.yaml"))
                .unwrap()
                .metrics
        );
    }

    #[test]
    fn write_policies_only_accept_scoped_headless_destinations() {
        let base = "vaults: [a]\nheadless: [a]\nwrites:\n  a: ";
        assert!(parse(&format!("{base}{{enabled: true, destinations: [Plan.md]}}")).is_ok());
        for value in [
            "{enabled: true}",
            "{enabled: true, destinations: [../Plan.md]}",
            "{enabled: true, destinations: [Templates/a.md]}",
            "{enabled: false, autoApprove: true}",
            "{enabled: true, destinations: [Plan.md], headingLevels: [3,2]}",
        ] {
            assert!(parse(&format!("{base}{value}")).is_err());
        }
        assert!(
            parse("vaults: [a]\nwrites:\n  a: {enabled: true, destinations: [Plan.md]}").is_err()
        );
    }

    #[test]
    fn metrics_require_explicit_opt_in() {
        assert!(!parse("vaults: [a]").unwrap().metrics);
        assert!(
            parse("vaults: [a]\nmetrics: {enabled: true}")
                .unwrap()
                .metrics
        );
        assert!(parse("vaults: [a]\nmetrics: {enabled: 'true'}").is_err());
        assert!(parse("vaults: [a]\nmetrics: {enabled: true, unknown: true}").is_err());
    }

    #[test]
    fn invalidation_defaults_to_existing_behavior_and_accepts_explicit_false() {
        let read = |yaml| {
            yaml_serde::from_str::<super::Config>(yaml)
                .unwrap()
                .invalidate_on_change
        };
        assert!(read("vaults: [a]"));
        assert!(!read(
            "vaults: [a]\ninvalidateImageCacheOnSettingsChange: false"
        ));
        assert!(parse("vaults: [a]\ninvalidateImageCacheOnSettingsChange: invalid").is_err());
    }

    #[test]
    fn rejects_missing_unknown_or_invalid_settings() {
        for yaml in [
            "{}",
            "vaults: [a]\nvideoMetadata: {a: [youtube]}",
            "vaults: [a]\nvideoMetadata: {b: [youtube]}\nyoutubeApiKeyFile: /key",
            "vaults: [a]\nvideoMetadata: {a: [other]}\nyoutubeApiKeyFile: /key",
            "vaults: [a]\nvideoMetadata: {a: [youtube]}\nyoutubeApiKeyFile: relative",
            "vaults: [a]\nyoutubeApiKey: private",
            "vaults: [a]\nvideoAnalysis: {a: {provider: gemini}}",
            "vaults: [a]\nvideoAnalysis: {a: {provider: other}}",
            "vaults: [a]\nvideoMetadata: {a: [youtube]}\nyoutubeApiKeyFile: /key\nvideoAnalysis: {a: {provider: gemini}}",
            "vaults: [a]\nvideoMetadata: {a: [youtube]}\nyoutubeApiKeyFile: /key\nvideoAnalysis: {a: {provider: gemini}}\ngeminiApiKeyFile: /key",
            "vaults: [a]\ngeminiApiKey: private",
            "vaults: [a]\nimageAnalysis: {b: {provider: openai, model: sample}}",
            "vaults: [a]\nimageAnalysis: {a: {provider: openai, model: sample}}",
            "vaults: [a]\nopenaiApiKey: private",
            "vaults: [a]\ndiscover: true",
            "vaults: [../a]",
            "vaults: [a, a]",
            "vaults: [a]\nheadless: [b]",
        ] {
            assert!(parse(yaml).is_err(), "{yaml}");
        }
    }
}
