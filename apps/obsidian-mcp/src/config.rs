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
    vaults: Vec<String>,
    #[serde(default)]
    headless: BTreeSet<String>,
    #[serde(default, rename = "imageAnalysis")]
    images: BTreeMap<String, Settings>,
    #[serde(default, rename = "remoteImages")]
    remote: BTreeMap<String, Vec<RemoteOrigin>>,
    #[serde(
        default = "default_invalidation",
        rename = "invalidateImageCacheOnSettingsChange"
    )]
    invalidate_on_change: bool,
    #[serde(rename = "openaiApiKeyFile")]
    key: Option<PathBuf>,
}

fn default_invalidation() -> bool {
    true
}

pub(super) struct Parsed {
    pub metrics: bool,
    pub vaults: Vaults,
    pub headless: BTreeSet<String>,
    pub analyzer: Option<Analyzer>,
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
    if !config
        .images
        .keys()
        .all(|name| config.vaults.contains(name))
    {
        return Err("Unknown image analysis vault in config.yaml".into());
    }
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
        analyzer,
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
