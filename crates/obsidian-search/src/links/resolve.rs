use super::{Graph, Path};
use obsidian_vaults::visible_path;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeSet, HashMap};
use unicode_normalization::UnicodeNormalization;

pub(super) fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).nfc().collect()
}

type Bucket = BTreeSet<Path>;

#[derive(Default)]
pub(super) struct Names {
    paths: HashMap<String, Bucket>,
    short: HashMap<String, Bucket>,
    aliases: HashMap<String, Bucket>,
}

impl Names {
    pub fn add(&mut self, path: &Path, note: Option<&obsidian_markdown::Structure>) {
        let key = fold(path);
        let name = key.rsplit('/').next().unwrap();
        self.short
            .entry(name.to_owned())
            .or_default()
            .insert(path.clone());
        if let Some(note) = note {
            if let Some(stem) = name.strip_suffix(".md") {
                self.short
                    .entry(stem.into())
                    .or_default()
                    .insert(path.clone());
            }
            for alias in &note.frontmatter.aliases {
                self.aliases
                    .entry(fold(alias))
                    .or_default()
                    .insert(path.clone());
            }
        }
        self.paths.entry(key).or_default().insert(path.clone());
    }

    fn exact(&self, path: &str) -> Option<Choice> {
        let key = fold(path);
        for (lookup, literal) in [
            (&key, path.to_owned()),
            (&format!("{key}.md"), format!("{path}.md")),
        ] {
            if let Some(items) = self.paths.get(lookup) {
                return Some(if let Some(path) = items.get(literal.as_str()) {
                    Choice::One(path.clone())
                } else {
                    Choice::from_paths(items.iter())
                });
            }
        }
        None
    }

    fn find(&self, source: Option<&str>, path: &str, wiki: bool) -> Option<Choice> {
        if path.is_empty() {
            return source.and_then(|s| self.exact(s));
        }
        if path.starts_with("//") || path.ends_with('/') || path.contains([':', '\\']) {
            return None;
        }
        let rooted = path.starts_with('/');
        let path = path.strip_prefix('/').unwrap_or(path);
        let relative = path.split('/').any(|part| matches!(part, "." | ".."));
        let parent = source.and_then(|p| p.rsplit_once('/')).map(|(p, _)| p);
        let mut parts: Vec<_> = parent
            .filter(|_| !rooted)
            .into_iter()
            .flat_map(|p| p.split('/'))
            .collect();
        for part in path.split('/') {
            match part {
                "." => (),
                ".." => {
                    parts.pop()?;
                }
                _ if !visible_path(part) => return None,
                _ => parts.push(part),
            }
        }
        let local = parts.join("/");
        if !visible_path(&local) || matches!(path.rsplit('/').next(), Some("." | "..")) {
            return None;
        }
        if rooted || relative {
            return Some(self.exact(&local).unwrap_or(Choice::Missing));
        }
        // Folder-qualified Wikilinks are root-first. Markdown destinations
        // and bare filenames prefer the source directory.
        let (first, second) = if wiki && path.contains('/') {
            (path, local.as_str())
        } else {
            (local.as_str(), path)
        };
        if let Some(found) = self.exact(first).or_else(|| self.exact(second)) {
            return Some(found);
        }
        let key = fold(path);
        if let Some(items) = self.short.get(key.rsplit('/').next().unwrap()) {
            let found = if key.contains('/') {
                let suffix = format!("/{key}");
                let md = format!("{suffix}.md");
                Choice::from_paths(items.iter().filter(|p| {
                    let p = fold(p);
                    p.ends_with(&suffix) || p.ends_with(&md)
                }))
            } else {
                Choice::from_paths(items.iter())
            };
            if !matches!(found, Choice::Missing) {
                return Some(found);
            }
        }
        Some(
            self.aliases
                .get(&key)
                .map_or(Choice::Missing, |items| Choice::from_paths(items.iter())),
        )
    }
}

pub(super) enum Choice {
    One(Path),
    Many(Vec<Path>),
    Missing,
    External,
    Inline,
}

pub(super) const MAX_CHOICES: usize = 16;
impl Choice {
    fn from_paths<'a>(items: impl Iterator<Item = &'a Path>) -> Self {
        let mut paths: Vec<_> = items.take(MAX_CHOICES + 1).cloned().collect();
        match paths.len() {
            0 => Self::Missing,
            1 => Self::One(paths.pop().unwrap()),
            _ => Self::Many(paths),
        }
    }
}

pub(super) struct Destination {
    pub choice: Choice,
    pub fragment: Option<String>,
    pub target: String,
}

impl Graph {
    pub(super) fn destination(
        &self,
        source: Option<&str>,
        raw: &str,
        wiki: bool,
    ) -> Option<Destination> {
        let raw = raw.trim();
        if raw
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            return Some(Destination {
                choice: Choice::Inline,
                fragment: None,
                target: "data:[omitted]".into(),
            });
        }
        if raw.is_empty() || raw.len() > 8192 || raw.chars().any(char::is_control) {
            return None;
        }
        if raw.split(['#', '?']).next()?.contains(':') {
            let mut url = url::Url::parse(raw).ok()?;
            if !matches!(url.scheme(), "https" | "http")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            url.set_query(None);
            url.set_fragment(None);
            return Some(Destination {
                choice: Choice::External,
                fragment: None,
                target: url.into(),
            });
        }
        let (file, anchor) = raw.split_once('#').unwrap_or((raw, ""));
        let file = file.split('?').next()?;
        if file.is_empty() && anchor.is_empty() {
            return None;
        }
        let path = percent_decode_str(file).decode_utf8().ok()?;
        let anchor = percent_decode_str(anchor).decode_utf8().ok()?;
        if anchor.chars().any(char::is_control) || anchor.len() > 4096 {
            return None;
        }
        let choice = self.names.find(source, &path, wiki)?;
        Some(Destination {
            choice,
            fragment: (!anchor.is_empty()).then(|| anchor.to_string()),
            target: if anchor.is_empty() {
                file.to_owned()
            } else {
                format!("{file}#{}", raw.split_once('#')?.1)
            },
        })
    }
}
