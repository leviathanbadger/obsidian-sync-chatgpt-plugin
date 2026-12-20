use std::{collections::BTreeMap, time::SystemTime};

use crate::index::Document;
use obsidian_markdown::normalize_tag;
use serde_json::Value;

#[derive(Default)]
pub struct Filters {
    pub source: Option<crate::Origin>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub include_subtags: Option<bool>,
    pub properties: BTreeMap<String, Value>,
    pub has_properties: Vec<String>,
    pub since: Option<SystemTime>,
    pub before: Option<SystemTime>,
    pub phrase: Option<String>,
    pub exclude: Vec<String>,
    pub exclude_tags: Vec<String>,
    pub exclude_folders: Vec<String>,
}

pub(crate) fn in_folder(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

// JSON clients can serialize a YAML number like 2.0 as 2. Compare integral
// floats in integer space so distinct large identifiers never round together.
fn same_value(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            let (float, integer) = if a.is_f64() { (a, b) } else { (b, a) };
            float
                .as_f64()
                .is_some_and(|f| f.fract() == 0.0 && integer.as_i128() == Some(f as i128))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_value(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| same_value(x, y)))
        }
        _ => actual == expected,
    }
}

fn validate_text(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() || text.chars().count() > 512 {
        return Err("Use a nonblank literal of at most 512 characters");
    }
    Ok(())
}

// Each caption or video record is a separate passage. Never match across
// a skipped data URL. Virtual caption offsets use the same layout as ranking.
fn literal(doc: &Document, text: &str, source: Option<crate::Origin>) -> Option<usize> {
    doc.metadata
        .body_parts(&doc.text)
        .chain(doc.metadata.passages(doc.text.len()))
        .filter(|(base, _)| doc.allows(*base, source))
        .find_map(|(start, part)| part.find(text).map(|i| start + i))
}

impl Filters {
    pub(crate) fn active(&self) -> bool {
        self.folder.is_some()
            || self.since.is_some()
            || self.before.is_some()
            || self.phrase.is_some()
            || !self.tags.is_empty()
            || !self.properties.is_empty()
            || !self.has_properties.is_empty()
            || !self.exclude.is_empty()
            || !self.exclude_tags.is_empty()
            || !self.exclude_folders.is_empty()
    }

    pub(crate) fn validate(&mut self) -> Result<(), &'static str> {
        if [
            self.tags.len(),
            self.exclude.len(),
            self.properties.len(),
            self.has_properties.len(),
            self.exclude_tags.len(),
            self.exclude_folders.len(),
        ]
        .into_iter()
        .any(|len| len > 16)
        {
            return Err("Use at most 16 entries per search filter");
        }
        for folder in self.folder.iter_mut().chain(&mut self.exclude_folders) {
            if folder.ends_with('/') {
                folder.pop();
            }
            if !obsidian_vaults::visible_path(folder)
                || folder.split('/').any(|p| p.trim().is_empty())
            {
                return Err("Use a visible vault-relative folder path");
            }
        }
        for tag in self.tags.iter_mut().chain(&mut self.exclude_tags) {
            *tag = normalize_tag(tag).ok_or("Invalid tag name")?;
        }
        for name in self.has_properties.iter().chain(self.properties.keys()) {
            if name.trim().is_empty() || name.len() > 256 {
                return Err("Invalid property name");
            }
        }
        if !self.properties.is_empty()
            && serde_json::to_vec(&self.properties)
                .map_err(|_| "Invalid properties")?
                .len()
                > 32768
        {
            return Err("Property filters exceed 32 KiB");
        }
        if self.since.zip(self.before).is_some_and(|(a, b)| a >= b) {
            return Err("since must precede before");
        }
        for entry in self.phrase.iter().chain(&self.exclude) {
            validate_text(entry)?
        }
        Ok(())
    }

    pub(crate) fn matches(&self, path: &str, doc: &Document) -> bool {
        if self.folder.as_ref().is_some_and(|f| !in_folder(path, f))
            || self.exclude_folders.iter().any(|f| in_folder(path, f))
        {
            return false;
        }
        let meta = &doc.metadata;
        if self
            .since
            .is_some_and(|t| meta.modified.is_none_or(|m| m < t))
            || self
                .before
                .is_some_and(|t| meta.modified.is_none_or(|m| m >= t))
        {
            return false;
        }
        let has_tag = |tag: &String| {
            meta.structure.as_ref().is_some_and(|s| {
                s.tags.contains(tag)
                    || (self.include_subtags.unwrap_or(true)
                        && s.tags.iter().any(|actual| in_folder(actual, tag)))
            })
        };
        if !self.tags.iter().all(has_tag) || self.exclude_tags.iter().any(has_tag) {
            return false;
        }
        if !self.properties.is_empty() || !self.has_properties.is_empty() {
            let Some(note) = &meta.structure else {
                return false;
            };
            let props = &note.frontmatter.properties;
            if !self.has_properties.iter().all(|k| props.contains_key(k))
                || !self
                    .properties
                    .iter()
                    .all(|(k, v)| props.get(k).is_some_and(|p| same_value(p, v)))
            {
                return false;
            }
        }
        !self
            .exclude
            .iter()
            .any(|term| literal(doc, term, self.source).is_some())
    }

    pub(crate) fn phrase_offset(&self, doc: &Document) -> Option<usize> {
        self.phrase
            .as_ref()
            .and_then(|phrase| literal(doc, phrase, self.source))
    }
}
