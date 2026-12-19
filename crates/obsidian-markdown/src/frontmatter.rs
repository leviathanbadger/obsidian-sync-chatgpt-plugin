use serde_json::{Map, Value};

#[derive(Debug, Default)]
pub struct Frontmatter {
    pub title: Option<String>,
    pub aliases: Vec<String>,
    pub properties: Map<String, Value>,
    pub warning: Option<&'static str>,
}

pub(crate) fn names(value: Option<&Value>) -> Option<Vec<&str>> {
    match value {
        None | Some(Value::Null) => Some(vec![]),
        Some(Value::String(s)) => Some(vec![s]),
        Some(Value::Array(items)) => items.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

impl Frontmatter {
    fn from_yaml(yaml: &str) -> Option<Self> {
        let properties = crate::properties::parse(yaml)?;
        let title = properties
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let aliases = names(
            properties
                .get("aliases")
                .or_else(|| properties.get("alias")),
        )?;
        if aliases.len() > 32
            || aliases.iter().map(|s| s.len()).sum::<usize>() > 4096
            || aliases.iter().chain(title.iter()).any(|s| s.len() > 512)
        {
            return None;
        }
        Some(Self {
            title: title.map(str::to_owned),
            aliases: aliases
                .into_iter()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            properties,
            warning: None,
        })
    }

    pub(crate) fn parse(text: &str) -> Self {
        let Some((first, rest)) = text.split_once('\n') else {
            return Self::default();
        };
        if first.trim_end() != "---" {
            return Self::default();
        }
        let invalid = || Self {
            warning: Some("Invalid or oversized YAML frontmatter. Properties ignored."),
            ..Self::default()
        };
        let mut end = 0;
        for line in rest.split_inclusive('\n') {
            if matches!(line.trim_end(), "---" | "...") {
                let yaml = &rest[..end];
                if yaml.trim().is_empty() {
                    return Self::default();
                }
                return Self::from_yaml(yaml).unwrap_or_else(invalid);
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
    fn preserves_json_types_and_quoted_scalars() {
        let meta = Frontmatter::parse(
            "---\namount: 3.5\ndate: 2026-01-01\npublished: false\nempty:\nids: [42, '42']\nreview:\n  passed: true\n---",
        );
        assert_eq!(
            serde_json::Value::Object(meta.properties),
            serde_json::json!({
                "amount":3.5,"date":"2026-01-01","published":false,"empty":null,
                "ids":[42,"42"],"review":{"passed":true}
            })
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
            "bad: .inf".into(),
            "repeated: 1\nrepeated: 2".into(),
            "bad: &bad [*bad]".into(),
            format!("many: [{}]", "1,".repeat(512)),
            format!("large: [&x {}, *x, *x, *x]", "x".repeat(9000)),
            format!("nested: {}1{}", "[".repeat(10), "]".repeat(10)),
        ] {
            let meta = Frontmatter::parse(&format!("---\n{yaml}\n---\nbody"));
            assert!(meta.warning.is_some());
            assert!(meta.aliases.is_empty());
        }
    }
}
