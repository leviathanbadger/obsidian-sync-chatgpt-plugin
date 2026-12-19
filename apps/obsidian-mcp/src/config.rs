use std::error::Error;

use obsidian_vaults::Vaults;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    vaults: Vec<String>,
}

pub(super) fn parse(yaml: &str) -> Result<Vaults, Box<dyn Error>> {
    // Keep private YAML values out of startup errors.
    let config: Config = yaml_serde::from_str(yaml).map_err(|_| "Invalid config.yaml")?;
    Ok(Vaults::new(config.vaults)?)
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
        ] {
            assert!(parse(yaml).is_err(), "{yaml}");
        }
    }
}
