use super::status::timestamp;
use obsidian_search::WatchedIndex;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PropertyFilter {
    /// Exact case-sensitive top-level YAML key, up to 256 UTF-8 bytes.
    property: String,
    /// Optional exact previous value. Explicit null matches YAML null, never an absent key.
    #[serde(default, deserialize_with = "present_value")]
    #[schemars(with = "Option<Value>")]
    from: Option<Value>,
    /// Optional exact new value. Omit either side to leave it unrestricted.
    #[serde(default, deserialize_with = "present_value")]
    #[schemars(with = "Option<Value>")]
    to: Option<Value>,
}

fn present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTaskChanges {
    pub vault: String,
    /// Omit for a baseline. Keep the heading selection unchanged across pages.
    pub cursor: Option<String>,
    /// One exact heading anywhere or a root-to-section path. Matches either side of moves.
    pub heading_path: Option<Vec<String>>,
    /// Include descendant sections (default true). Requires heading_path.
    pub include_subheadings: Option<bool>,
    /// Task transitions per call, default 20.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMediaChanges {
    pub vault: String,
    /// Omit to establish a baseline. Save next_cursor for later.
    pub cursor: Option<String>,
    /// Events per call, default 20.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListChanges {
    pub vault: String,
    /// Omit to establish a baseline at the latest complete scan. Save next_cursor for later.
    pub cursor: Option<String>,
    /// Return only notes where this property changed. Results omit values.
    property_filter: Option<PropertyFilter>,
    /// Journal entries examined per call before filtering, default 20.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Observation {
    /// Present only for property_filter matches. The outer kind still describes the note.
    #[serde(skip_serializing_if = "Option::is_none")]
    property_change: Option<obsidian_search::PropertyChange>,
    /// Net changes in structural counts for edits. Zero can still mean content changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    delta: Option<obsidian_search::NoteDelta>,
    /// Current path, or the former path for a removal.
    path: String,
    /// Original path for an inferred rename.
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_path: Option<String>,
    /// Exact revision match ("exact") or similar note bodies ("similar").
    #[serde(skip_serializing_if = "Option::is_none")]
    rename_basis: Option<&'static str>,
    /// Content overlap for an inferred rename. A score of 1 can still hide formatting changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0.0, max = 1.0))]
    similarity: Option<f64>,
    /// created, modified, removed or renamed in the visible Markdown index.
    kind: &'static str,
    /// UTC scan time, independent of file modification time.
    observed_at: String,
    previous_revision: Option<String>,
    revision: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Changes {
    vault: String,
    /// True when this call established a new starting point without replaying history.
    baseline: bool,
    last_scan_at: String,
    changes: Vec<Observation>,
    /// True if more events are already available. Otherwise save the cursor for later.
    has_more: bool,
    next_cursor: String,
}

impl ListChanges {
    pub fn run(self, index: &WatchedIndex) -> Result<Changes, String> {
        if let Some(filter) = &self.property_filter {
            if filter.property.trim().is_empty() || filter.property.len() > 256 {
                return Err("Invalid property name".into());
            }
            for value in filter.from.iter().chain(&filter.to) {
                if serde_json::to_vec(value)
                    .map_err(|_| "Invalid property value")?
                    .len()
                    > 32768
                {
                    return Err("Property filter value exceeds 32 KiB".into());
                }
            }
        }
        let page = index.changes(
            &self.vault,
            self.cursor.as_deref(),
            self.limit.unwrap_or(20),
        )?;
        let mut changes = Vec::with_capacity(page.changes.len());
        for item in page.changes {
            let property_change = if let Some(filter) = &self.property_filter {
                let Some(change) = item.property_change(
                    &filter.property,
                    filter.from.as_ref(),
                    filter.to.as_ref(),
                ) else {
                    continue;
                };
                Some(change)
            } else {
                None
            };
            changes.push(Observation {
                property_change,
                delta: item.delta,
                path: item.path,
                previous_path: item.previous_path,
                rename_basis: item.rename_basis,
                similarity: item.similarity,
                kind: item.kind,
                observed_at: timestamp(item.observed_at)?,
                previous_revision: item.previous_revision,
                revision: item.revision,
            });
        }
        Ok(Changes {
            vault: self.vault,
            baseline: self.cursor.is_none(),
            last_scan_at: timestamp(page.last_scan_at)?,
            changes,
            has_more: page.has_more,
            next_cursor: page.next_cursor,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_markdown_changes_accept_property_filters() {
        let args =
            serde_json::json!({"vault": "Example", "property_filter": {"property": "state"}});
        assert!(serde_json::from_value::<ListChanges>(args.clone()).is_ok());
        assert!(serde_json::from_value::<ListMediaChanges>(args).is_err());
    }

    #[test]
    fn filter_distinguishes_absent_from_yaml_null() {
        let filter: PropertyFilter =
            serde_json::from_value(serde_json::json!({"property": "state", "to": null})).unwrap();
        assert_eq!(filter.from, None);
        assert_eq!(filter.to, Some(Value::Null));
    }
}
