use serde::{
    Deserialize, Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use std::fmt;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Frontmatter {
    pub title: Option<String>,
    #[serde(alias = "alias", deserialize_with = "aliases")]
    pub aliases: Vec<String>,
    #[serde(skip)]
    pub warning: Option<&'static str>,
}

// Deserialize only the two known fields. Ignored YAML values are skipped as
// events, without building recursive structures or expanding their aliases.
fn aliases<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    struct Names;
    impl<'de> Visitor<'de> for Names {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a string or list of strings")
        }

        fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
            Ok(vec![value.to_owned()])
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            let mut bytes = 0;
            while let Some(value) = seq.next_element::<String>()? {
                bytes += value.len();
                if values.len() >= 32 || bytes > 4096 {
                    return Err(A::Error::custom("alias limit exceeded"));
                }
                values.push(value);
            }
            Ok(values)
        }
    }
    de.deserialize_any(Names)
}

impl Frontmatter {
    pub(crate) fn parse(text: &str) -> Self {
        let Some((first, rest)) = text.split_once('\n') else {
            return Self::default();
        };
        if first.trim_end() != "---" {
            return Self::default();
        }
        let invalid = || Self {
            warning: Some("Invalid or oversized YAML frontmatter. Title and aliases ignored."),
            ..Self::default()
        };
        let mut end = 0;
        for line in rest.split_inclusive('\n') {
            if matches!(line.trim_end(), "---" | "...") {
                let yaml = &rest[..end];
                if yaml.trim().is_empty() {
                    return Self::default();
                }
                let Ok(mut fields) = yaml_serde::from_str::<Self>(yaml) else {
                    return invalid();
                };
                if fields
                    .title
                    .iter()
                    .chain(&fields.aliases)
                    .any(|s| s.len() > 512)
                {
                    return invalid();
                }
                fields.title = fields
                    .title
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                fields.aliases = fields
                    .aliases
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                return fields;
            }
            end += line.len();
            if end > 16 * 1024 {
                break;
            }
        }
        invalid()
    }
}

#[cfg(test)]
mod tests {
    use super::Frontmatter;

    #[test]
    fn parses_only_leading_properties_and_preserves_quoted_names() {
        let meta = Frontmatter::parse(
            "---\r\ntitle: 'Résumé'\r\naliases:\r\n - First\r\n - \"Last, First\"\r\n---\r\n",
        );
        assert_eq!(meta.title.as_deref(), Some("Résumé"));
        assert_eq!(meta.aliases, ["First", "Last, First"]);
        assert_eq!(
            Frontmatter::parse("---\nalias: Desk\n---").aliases,
            ["Desk"]
        );
        assert!(
            Frontmatter::parse("\u{60}\u{60}\u{60}yaml\n---\naliases: Foo\n---\n")
                .aliases
                .is_empty()
        );
    }

    #[test]
    fn invalid_or_excessive_metadata_is_bounded_and_warns() {
        for yaml in [
            "aliases: [bad".into(),
            "aliases: [[nested]]".into(),
            format!("aliases: [{}]", "alias, ".repeat(33)),
            format!("aliases: [&a {}, {}]", "x".repeat(512), "*a, ".repeat(10)),
            format!("unrelated: {}", "x".repeat(16384)),
        ] {
            let meta = Frontmatter::parse(&format!("---\n{yaml}\n---\nbody"));
            assert!(meta.warning.is_some());
            assert!(meta.aliases.is_empty());
        }
    }
}
