use obsidian_images::{RemoteImages, RemoteOrigin, Settings};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
};

use obsidian_search::enrichment::{Images, VideoAnalysis, Videos};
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
    #[serde(default, rename = "videoMetadata")]
    videos: BTreeMap<String, Vec<String>>,
    #[serde(default, rename = "videoAnalysis")]
    video_analysis: BTreeMap<String, obsidian_videos::Settings>,
    #[serde(rename = "mediaService")]
    service: Option<media_client::Service>,
}

pub(super) struct Providers {
    pub comments: obsidian_mcp_server::CommentOptions,
    pub images: Option<Images>,
    pub videos: Option<Videos>,
}

pub(super) struct Parsed {
    pub metrics: bool,
    pub vaults: Vaults,
    pub headless: BTreeSet<String>,
    pub providers: Providers,
    pub remote: Option<RemoteImages>,
}
pub(super) fn parse(yaml: &str) -> Result<Parsed, Box<dyn Error>> {
    // Keep private YAML values out of startup errors.
    let config: Config = yaml_serde::from_str(yaml).map_err(|_| "Invalid config.yaml")?;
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
    for (vault, providers) in &config.videos {
        if !config.vaults.contains(vault) || providers != &["youtube"] {
            return Err("Expected videoMetadata with a configured vault and [youtube]".into());
        }
    }
    if !config
        .video_analysis
        .values()
        .all(|settings| settings.valid())
    {
        return Err("Invalid video analysis settings".into());
    }
    let mut required = config.images.keys().chain(config.videos.keys()).chain(
        config
            .writes
            .iter()
            .filter(|(_, p)| p.enabled && p.moderation.enabled)
            .map(|(name, _)| name),
    );
    let client = if let Some(service) = config.service {
        if !service.profiles.keys().all(|n| config.vaults.contains(n))
            || !required.all(|n| service.profiles.get(n).is_some_and(|id| !id.is_empty()))
        {
            return Err("Invalid media service profile mapping".into());
        }
        Some(media_client::Client::new(service)?)
    } else if required.next().is_some() {
        return Err("Configure mediaService for analysis".into());
    } else {
        None
    };
    let videos = if config.videos.is_empty() {
        None
    } else {
        let client = client.clone().ok_or("Missing media service")?;
        let analyzer = (!config.video_analysis.is_empty()).then(|| VideoAnalysis {
            client: client.clone(),
            settings: config.video_analysis,
        });
        Some(Videos {
            client,
            vaults: config.videos.into_keys().collect(),
            analyzer,
        })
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
        let mut limits = BTreeMap::new();
        for (name, Settings::OpenAi(settings)) in config.images {
            limits.insert(name, settings.scheduling_limit()?);
        }
        Some(Images {
            client: client.ok_or("Missing media service")?,
            limits,
            private_hosts: remote
                .as_ref()
                .map(|r| r.private_hosts().clone())
                .unwrap_or_default(),
        })
    };
    Ok(Parsed {
        metrics: config.metrics.enabled,
        vaults: Vaults::new(config.vaults)?,
        headless: config.headless,
        providers: Providers {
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

    #[tokio::test]
    async fn media_profiles_must_cover_enabled_consumers() {
        let base = "vaults: [a,b]\nvideoMetadata: {a: [youtube]}\nmediaService: {endpoint: 'http://media:8080', profiles: ";
        assert!(parse(&format!("{base}{{a: demo}}}}")).is_ok());
        assert!(parse(&format!("{base}{{b: demo}}}}")).is_err());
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
