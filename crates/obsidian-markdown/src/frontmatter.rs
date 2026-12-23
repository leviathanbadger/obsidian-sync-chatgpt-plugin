use serde_json::{Map, Value};

#[derive(Debug, Default)]
pub struct Frontmatter {
    pub title: Option<String>,
    pub aliases: Vec<String>,
    pub properties: Map<String, Value>,
    /// Parsing failed. An empty property map is not evidence that fields were removed.
    pub invalid_yaml: bool,
    pub warning: Option<&'static str>,
}

pub(crate) fn names<'a>(
    value: Option<&'a Value>,
    warning: &mut Option<&'static str>,
) -> Vec<&'a str> {
    let items = match value {
        None | Some(Value::Null) => return vec![],
        Some(Value::Array(items)) => items.as_slice(),
        Some(item) => std::slice::from_ref(item),
    };
    let names: Vec<_> = items.iter().filter_map(Value::as_str).collect();
    if names.len() != items.len() {
        warning.get_or_insert("Non-string aliases or tags were ignored.");
    }
    names
}

impl Frontmatter {
    fn from_yaml(yaml: &str) -> Option<Self> {
        let properties = crate::properties::parse(yaml)?;
        // Display fields are projections. A malformed field must not remove
        // unrelated typed values from inventory, filtering or get_note_info.
        let mut warning = None;
        let title = match properties.get("title") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.trim().len() <= 512 => {
                Some(s.trim()).filter(|s| !s.is_empty())
            }
            _ => {
                warning = Some("Invalid or oversized title ignored.");
                None
            }
        };
        let mut aliases = names(
            properties
                .get("aliases")
                .or_else(|| properties.get("alias")),
            &mut warning,
        );
        if aliases.len() > 32
            || aliases.iter().map(|s| s.len()).sum::<usize>() > 4096
            || aliases.iter().any(|s| s.len() > 512)
        {
            aliases.clear();
            warning = Some("Oversized aliases ignored.");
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
            invalid_yaml: false,
            warning,
        })
    }

    #[cfg(test)]
    fn parse(text: &str) -> Self {
        Self::split(text).0
    }

    /// Find the body once for both parsers. Even invalid metadata inside
    /// closed delimiters must not become a heading, tag or image job.
    pub(crate) fn split(text: &str) -> (Self, usize) {
        let mut starts = crate::line_starts(text).skip(1);
        let Some(first) = starts.next() else {
            return (Self::default(), 0);
        };
        if text[..first].trim_end() != "---" {
            return (Self::default(), 0);
        }
        let invalid = || Self {
            invalid_yaml: true,
            warning: Some("Invalid or oversized YAML frontmatter. Properties ignored."),
            ..Self::default()
        };
        let mut start = first;
        for end in starts.chain(std::iter::once(text.len())) {
            if matches!(text[start..end].trim_end(), "---" | "...") {
                let yaml = &text[first..start];
                let fields = if yaml.len() > 16 * 1024 {
                    invalid()
                } else if yaml
                    .lines()
                    .all(|s| s.trim().is_empty() || s.trim_start().starts_with('#'))
                {
                    Self::default()
                } else {
                    Self::from_yaml(yaml).unwrap_or_else(invalid)
                };
                return (fields, end);
            }
            start = end;
        }
        (invalid(), 0)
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
            "---\namount: 3.5\ndate: 2026-01-01\npublished: false\nempty:\n\
             ids: [42, '42']\nreview:\n  passed: true\n---",
        );
        assert_eq!(
            serde_json::Value::Object(meta.properties),
            serde_json::json!({
                "amount": 3.5,
                "date": "2026-01-01",
                "published": false,
                "empty": null,
                "ids": [42, "42"],
                "review": {"passed": true}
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
