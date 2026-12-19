use std::{collections::BTreeSet, error::Error};

use obsidian_vaults::Vaults;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    vaults: Vec<String>,
    #[serde(default)]
    headless: BTreeSet<String>,
}

pub(super) fn parse(yaml: &str) -> Result<(Vaults, BTreeSet<String>), Box<dyn Error>> {
    // Keep private YAML values out of startup errors.
    let config: Config = yaml_serde::from_str(yaml).map_err(|_| "Invalid config.yaml")?;
    if !config
        .headless
        .iter()
        .all(|name| config.vaults.contains(name))
    {
        return Err("Unknown Headless vault in config.yaml".into());
    }
    Ok((Vaults::new(config.vaults)?, config.headless))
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
            "vaults: [a]\ndiscover: true",
            "vaults: [../a]",
            "vaults: [a, a]",
            "vaults: [a]\nheadless: [b]",
        ] {
            assert!(parse(yaml).is_err(), "{yaml}");
        }
    }
}
