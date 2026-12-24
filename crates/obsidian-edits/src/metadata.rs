//! Metadata operations are semantic changes to a single top-level field.
//! The renderer edits only its source span. Reparse with the reader's parser
//! and verify the complete expected map and the original Markdown body.
mod yaml;
use crate::{
    Result,
    document::{MAX_NOTE, inert},
    edit::Input,
};
use obsidian_markdown::{Structure, normalize_tag};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

type Properties = Map<String, Value>;

#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Change {
    Add(String),
    Remove(String),
    Rename(String, String),
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Action {
    Set {
        key: String,
        value: Value,
    },
    Remove {
        key: String,
    },
    Rename {
        key: String,
        new_key: String,
    },
    List {
        key: String,
        value: Value,
        add: bool,
    },
    Names {
        tags: bool,
        edit: Change,
    },
}

fn group(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "tag" | "tags" => Some(("tags", "tag")),
        "alias" | "aliases" => Some(("aliases", "alias")),
        _ => None,
    }
}
fn unsafe_character(c: char) -> bool {
    matches!(c,'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}
fn validate_key(key: &str) -> Result<()> {
    if key.trim() != key
        || key.is_empty()
        || key.len() > 256
        || key.chars().any(|c| c.is_control() || unsafe_character(c))
        || matches!(key, "<<" | "__proto__" | "constructor" | "prototype")
    {
        return Err("Invalid YAML property key");
    }
    inert(key)
}

fn validate_value(value: &Value, depth: u8) -> Result<()> {
    if depth > 8 {
        return Err("Property nesting exceeds limit");
    }
    match value {
        Value::Array(items) => {
            for v in items {
                validate_value(v, depth + 1)?
            }
        }
        Value::Object(map) => {
            for (key, v) in map {
                validate_key(key)?;
                validate_value(v, depth + 1)?
            }
        }
        Value::String(s) => {
            if s.len() > 4096
                || s.chars()
                    .any(|c| unsafe_character(c) || (c.is_control() && !matches!(c, '\n' | '\t')))
            {
                return Err("Invalid or oversized property text");
            }
            inert(s)?;
        }
        _ => {}
    }
    Ok(())
}

fn name(s: &str, tags: bool) -> Result<String> {
    if tags {
        normalize_tag(s).ok_or("Invalid tag")
    } else if s.trim().is_empty() || s.len() > 512 || s.chars().any(char::is_control) {
        Err("Invalid alias")
    } else {
        Ok(s.trim().into())
    }
}
fn names(value: &Value, tags: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let items = match value {
        Value::Null => return Ok(out),
        Value::Array(items) => items.as_slice(),
        _ => std::slice::from_ref(value),
    };
    for item in items {
        let raw = item
            .as_str()
            .ok_or("Expected a string or list of strings for tags or aliases")?;
        if tags {
            for part in raw
                .split([',', ' ', '\r', '\n', '\t'])
                .filter(|s| !s.is_empty())
            {
                name(part, true)?;
                out.push(part.into())
            }
        } else {
            name(raw, false)?;
            out.push(raw.into())
        }
    }
    Ok(out)
}

fn edit_names(old: Option<&Value>, tags: bool, edit: &Change) -> Result<Option<Value>> {
    let mut items = names(old.unwrap_or(&Value::Null), tags)?;
    let raw = match edit {
        Change::Add(s) | Change::Remove(s) | Change::Rename(s, _) => s,
    };
    let key = name(raw, tags)?;
    let matches = |s: &String| name(s, tags).is_ok_and(|n| n == key);
    let present = items.iter().any(matches);
    let spelling = |s: &str| {
        if tags {
            s.strip_prefix('#').unwrap_or(s).to_owned()
        } else {
            s.trim().to_owned()
        }
    };
    match edit {
        Change::Add(_) if !present => items.push(spelling(raw)),
        Change::Remove(_) if present => items.retain(|s| !matches(s)),
        Change::Rename(_, to) => {
            let next = name(to, tags)?;
            if !present {
                return Err("Tag or alias to rename was not found");
            }
            let mut keep =
                next != key && items.iter().any(|s| name(s, tags).is_ok_and(|n| n == next));
            items.retain_mut(|s| {
                if !matches(s) {
                    return true;
                }
                if keep {
                    return false;
                }
                *s = spelling(to);
                keep = true;
                true
            });
        }
        _ => return Ok(old.cloned()),
    }
    Ok(Some(Value::Array(
        items.into_iter().map(Value::String).collect(),
    )))
}

impl Action {
    pub fn keys(&self) -> Vec<&str> {
        let mut keys = match self {
            Self::Set { key, .. } | Self::Remove { key } | Self::List { key, .. } => {
                vec![key.as_str()]
            }
            Self::Rename { key, new_key } => vec![key.as_str(), new_key.as_str()],
            Self::Names { tags, .. } => vec![if *tags { "tags" } else { "aliases" }],
        };
        for key in keys.clone() {
            if let Some((plural, single)) = group(key) {
                keys.extend([plural, single])
            }
        }
        keys
    }

    fn change<'a>(&'a self, map: &mut Properties) -> Result<(&'a str, &'a str)> {
        let key = match self {
            Self::Set { key, .. }
            | Self::Remove { key }
            | Self::Rename { key, .. }
            | Self::List { key, .. } => key.as_str(),
            Self::Names { tags, .. } => {
                let (plural, single) = if *tags {
                    ("tags", "tag")
                } else {
                    ("aliases", "alias")
                };
                if map.contains_key(single) {
                    single
                } else {
                    plural
                }
            }
        };
        validate_key(key)?;
        let old = map.get(key);
        let value = match self {
            Self::Set { value, .. } => Some(value.clone()),
            Self::Remove { .. } => None,
            Self::Rename { new_key, .. } => {
                validate_key(new_key)?;
                if new_key != key && map.contains_key(new_key) {
                    return Err("Destination property already exists");
                }
                Some(old.ok_or("Property to rename was not found")?.clone())
            }
            Self::List { value, add, .. } => {
                if group(key).is_some() {
                    return Err("Use the dedicated tag or alias operations");
                }
                let mut items = match old {
                    None if !*add => return Ok((key, key)),
                    None | Some(Value::Null) if *add => vec![],
                    Some(Value::Array(a)) => a.clone(),
                    _ => return Err("Expected a list property"),
                };
                if *add {
                    if !items.contains(value) {
                        items.push(value.clone())
                    }
                } else {
                    items.retain(|v| v != value);
                }
                Some(Value::Array(items))
            }
            Self::Names { tags, edit } => {
                let (a, b) = group(key).unwrap();
                if map.contains_key(a) && map.contains_key(b) {
                    return Err("Ambiguous singular and plural metadata fields");
                }
                edit_names(old, *tags, edit)?
            }
        };
        let dest = if let Self::Rename { new_key, .. } = self {
            new_key.as_str()
        } else {
            key
        };
        map.remove(key);
        if let Some(v) = value {
            validate_value(&v, 1)?;
            if let Some((plural, single)) = group(dest) {
                if map.contains_key(plural) || map.contains_key(single) {
                    return Err("Use only one spelling of tags or aliases");
                }
                let tags = plural == "tags";
                let values = names(&v, tags)?;
                if tags && values.len() > 256
                    || !tags
                        && (values.len() > 32
                            || values.iter().map(String::len).sum::<usize>() > 4096)
                {
                    return Err("Too many tags or oversized aliases");
                }
            }
            if matches!(dest, "cssclasses" | "cssclass") && !v.is_null() {
                let classes = v.as_array().map_or(std::slice::from_ref(&v), Vec::as_slice);
                if classes.len() > 64
                    || classes.iter().any(|value| {
                        value.as_str().is_none_or(|s| {
                            s.is_empty()
                                || s.len() > 128
                                || !s
                                    .chars()
                                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                        })
                    })
                {
                    return Err("Expected up to 64 simple CSS class names");
                }
            }
            if dest == "title" && !v.is_null() && v.as_str().is_none_or(|s| s.len() > 512) {
                return Err("Expected a title of at most 512 bytes");
            }
            map.insert(dest.into(), v);
        }
        Ok((key, dest))
    }
}

// A legacy backup can contain a value that the current writer would
// refuse to insert. Apply the same typed constraints to restored fields,
// without validating or reformatting unrelated user properties.
pub(crate) fn validate_restore(
    before: &Properties,
    after: &Properties,
    allow: impl Fn(&str) -> Result<()>,
) -> Result<()> {
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        allow(key)?;
    }
    let mut restored = after.clone();
    for (key, value) in after {
        if before.get(key) != Some(value) {
            allow(key)?;
            Action::Set {
                key: key.clone(),
                value: value.clone(),
            }
            .change(&mut restored)?;
        }
    }
    Ok(())
}

pub(crate) fn apply(input: &Input, action: &Action) -> Result<(Input, Option<usize>)> {
    let meta = &input.note.frontmatter;
    if meta.invalid_yaml {
        return Err("Invalid or oversized YAML frontmatter. Resolve it before editing properties");
    }
    let mut expected = meta.properties.clone();
    let (key, dest) = action.change(&mut expected)?;
    let mut doc = input.doc.clone();
    let before = doc.render();
    if expected != meta.properties {
        yaml::write(&mut doc, &input.note, key, dest, expected.get(dest))?;
    }
    let text = doc.render();
    if text.len() > MAX_NOTE || doc.rows.len() > 16384 {
        return Err("Edited note exceeds size limit");
    }
    let note = Structure::parse(&text);
    if note.frontmatter.invalid_yaml
        || note.frontmatter.properties != expected
        || before[input.note.body_start..] != text[note.body_start..]
        || note.frontmatter.warning.is_some() && note.frontmatter.warning != meta.warning
    {
        return Err(
            "Metadata edit changed the body, exceeded reader limits or altered other YAML values",
        );
    }
    let owners = doc.owners(&note)?;
    Ok((Input { doc, note, owners }, None))
}

// Never discard comments, extra lines or alternative delimiters. Removing
// the header must not expose a second YAML block or change the body.
pub(crate) fn remove_empty_header(input: &mut Input) -> Result<()> {
    if input.note.body_start <= 3
        || !input.note.frontmatter.properties.is_empty()
        || input.note.frontmatter.invalid_yaml
        || !matches!(input.doc.rows.as_slice(), [a, b, ..] if a.text == "---" && b.text == "---")
    {
        return Ok(());
    }
    let original = input.doc.render();
    for row in input.doc.rows.drain(..2) {
        input.owners.remove(&row.id);
    }
    let text = input.doc.render();
    let note = Structure::parse(&text);
    if note.body_start > 3
        || note.frontmatter.invalid_yaml
        || text[note.body_start..] != original[input.note.body_start..]
    {
        return Err("Removing empty frontmatter would reinterpret the note body");
    }
    input.note = note;
    Ok(())
}
