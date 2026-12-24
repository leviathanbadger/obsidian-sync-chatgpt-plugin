//! Compare typed values at observation time without retaining historical YAML.
use super::Change;
use super::fingerprint as digest;
use obsidian_markdown::Frontmatter;
use serde_json::Value;
use std::sync::Arc;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Eq, PartialEq)]
pub(in crate::watcher) struct Field {
    hash: u64,
    #[serde(deserialize_with = "super::label")]
    kind: super::Label,
}

impl Field {
    fn of(value: &Value) -> Self {
        Self {
            hash: digest(value),
            kind: crate::inventory::kind(value),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub(in crate::watcher) enum Properties {
    #[default]
    Empty,
    Unknown,
    Known(Arc<[(u64, Field)]>),
}

impl Properties {
    pub(super) fn capture(fields: &Frontmatter) -> Self {
        if fields.invalid_yaml {
            return Self::Unknown;
        }
        if fields.properties.is_empty() {
            return Self::Empty;
        }
        let mut values: Vec<_> = fields
            .properties
            .iter()
            .map(|(name, value)| (digest(name), Field::of(value)))
            .collect();
        values.sort_unstable_by_key(|(key, _)| *key);
        Self::Known(values.into())
    }

    // Missing is a known state distinct from both null and unparseable YAML.
    fn lookup(&self, key: u64) -> Result<Option<Field>, ()> {
        match self {
            Self::Unknown => Err(()),
            Self::Empty => Ok(None),
            Self::Known(fields) => Ok(fields
                .binary_search_by_key(&key, |(k, _)| *k)
                .ok()
                .map(|i| fields[i].1)),
        }
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
pub struct PropertyChange {
    /// Exact top-level frontmatter key.
    pub property: String,
    /// added, updated or removed. Missing fields have no type. YAML null has type "null".
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_type: Option<&'static str>,
}

impl Change {
    pub fn property_change(
        &self,
        property: &str,
        from: Option<&Value>,
        to: Option<&Value>,
    ) -> Option<PropertyChange> {
        let key = digest(property);
        let old = self.before.lookup(key).ok()?;
        let new = self.after.lookup(key).ok()?;
        if old == new
            || from.is_some_and(|v| old != Some(Field::of(v)))
            || to.is_some_and(|v| new != Some(Field::of(v)))
        {
            return None;
        }
        Some(PropertyChange {
            property: property.to_owned(),
            kind: match (old, new) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "updated",
            },
            previous_type: old.map(|field| field.kind),
            current_type: new.map(|field| field.kind),
        })
    }
}
