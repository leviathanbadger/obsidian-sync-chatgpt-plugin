use obsidian_images::{Analyzer, Settings};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    path::PathBuf,
};

use obsidian_vaults::Vaults;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    vaults: Vec<String>,
    #[serde(default)]
    headless: BTreeSet<String>,
    #[serde(default, rename = "imageAnalysis")]
    images: BTreeMap<String, Settings>,
    #[serde(rename = "openaiApiKeyFile")]
    key: Option<PathBuf>,
}

pub(super) struct Parsed {
    pub vaults: Vaults,
    pub headless: BTreeSet<String>,
    pub analyzer: Option<Analyzer>,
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
    let analyzer = if config.images.is_empty() {
        None
    } else {
        let key = config
            .key
            .ok_or("Configure openaiApiKeyFile for image analysis")?;
        if !key.is_absolute() {
            return Err("Expected absolute OpenAI key file path".into());
        }
        Some(Analyzer::new(config.images, key)?)
    };
    Ok(Parsed {
        vaults: Vaults::new(config.vaults)?,
        headless: config.headless,
        analyzer,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn accepts_the_example_configuration() {
        parse(include_str!("../../../config.example.yaml")).unwrap();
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
