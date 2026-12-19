use super::page::Page;
use obsidian_search::{Inventory, WatchedIndex};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMetadata {
    pub vault: String,
    /// Number of distinct names per page, default 50.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
    /// Pass next_cursor from the same tool and vault.
    cursor: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Tags {
    vault: String,
    tags: Vec<Tag>,
    next_cursor: Option<String>,
}
#[derive(Serialize, schemars::JsonSchema)]
struct Tag {
    tag: String,
    /// Notes with this exact tag. Descendant tags are counted separately.
    count: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Properties {
    vault: String,
    properties: Vec<Property>,
    next_cursor: Option<String>,
}
#[derive(Serialize, schemars::JsonSchema)]
struct Property {
    name: String,
    /// Notes containing this top-level property, including nulls.
    count: usize,
    /// Number of notes for each JSON value type.
    types: BTreeMap<&'static str, usize>,
}

impl ListMetadata {
    fn read(
        &self,
        index: &WatchedIndex,
        what: Inventory,
    ) -> Result<(Vec<obsidian_search::Count>, Option<String>), String> {
        let page = Page::start(index, &self.vault, what, self.cursor.as_deref())?;
        let (rows, more) =
            index.inventory(&self.vault, what, page.offset, self.limit.unwrap_or(50))?;
        let next = page.finish(rows.len(), more)?;
        Ok((rows, next))
    }
    pub fn tags(self, index: &WatchedIndex) -> Result<Tags, String> {
        let (rows, next_cursor) = self.read(index, Inventory::Tags)?;
        let tags = rows
            .into_iter()
            .map(|row| Tag {
                tag: row.name,
                count: row.count,
            })
            .collect();
        Ok(Tags {
            vault: self.vault,
            tags,
            next_cursor,
        })
    }
    pub fn properties(self, index: &WatchedIndex) -> Result<Properties, String> {
        let (rows, next_cursor) = self.read(index, Inventory::Properties)?;
        let properties = rows
            .into_iter()
            .map(|row| Property {
                name: row.name,
                count: row.count,
                types: row.types,
            })
            .collect();
        Ok(Properties {
            vault: self.vault,
            properties,
            next_cursor,
        })
    }
}
