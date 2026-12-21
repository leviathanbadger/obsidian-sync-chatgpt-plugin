use crate::Index;
use serde_json::Value;
use std::{collections::BTreeMap, sync::OnceLock};

#[derive(Clone, Copy, Hash)]
pub enum Inventory {
    Tags,
    Properties,
}

/// Shared across pages until this vault gains, loses or replaces a note.
#[derive(Default)]
pub(crate) struct Inventories {
    tags: OnceLock<Vec<Count>>,
    properties: OnceLock<Vec<Count>>,
}

#[derive(Clone)]
pub struct Count {
    pub name: String,
    pub count: usize,
    pub types: BTreeMap<&'static str, usize>,
}

pub(crate) fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

impl Index {
    pub(crate) fn inventory(
        &self,
        vault: &str,
        what: Inventory,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Count>, bool), &'static str> {
        if !(1..=100).contains(&limit) {
            return Err("Use a limit between 1 and 100");
        }
        let Some(corpus) = self.corpora.get(vault) else {
            return Ok((Vec::new(), false));
        };
        let inventory = match what {
            Inventory::Tags => &corpus.inventory.tags,
            Inventory::Properties => &corpus.inventory.properties,
        }
        .get_or_init(|| self.count(vault, what));
        let end = inventory.len().min(offset.saturating_add(limit));
        Ok((
            inventory[offset.min(end)..end].to_vec(),
            end < inventory.len(),
        ))
    }

    fn count(&self, vault: &str, what: Inventory) -> Vec<Count> {
        // Each note holds a set of tags and a map of unique property keys.
        // Aggregate the current revision only; no second mutable index to reconcile.
        let mut counts = BTreeMap::<&str, (usize, BTreeMap<&'static str, usize>)>::new();
        for (file, doc) in &self.docs {
            if file.vault != vault {
                continue;
            }
            let Some(note) = &doc.metadata.structure else {
                continue;
            };
            match what {
                Inventory::Tags => {
                    for tag in &note.tags {
                        counts.entry(tag).or_default().0 += 1;
                    }
                }
                Inventory::Properties => {
                    for (key, value) in &note.frontmatter.properties {
                        let (total, types) = counts.entry(key).or_default();
                        *total += 1;
                        *types.entry(kind(value)).or_default() += 1;
                    }
                }
            }
        }
        counts
            .into_iter()
            .map(|(name, (count, types))| Count {
                name: name.into(),
                count,
                types,
            })
            .collect()
    }
}
