use super::Path;
use obsidian_vaults::LinkPath;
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
        let choose = |items: &Bucket, literal: &str| {
            items.get(literal).map_or_else(
                || Choice::from_paths(items.iter()),
                |p| Choice::One(p.clone()),
            )
        };
        let key = fold(path);
        if let Some(items) = self.paths.get(&key) {
            return Some(choose(items, path));
        }
        self.paths
            .get(&format!("{key}.md"))
            .map(|items| choose(items, &format!("{path}.md")))
    }

    fn find(&self, source: Option<&str>, path: &str, wiki: bool) -> Option<Choice> {
        if path.is_empty() {
            return source.and_then(|s| self.exact(s));
        }
        let LinkPath { local, fallback } = LinkPath::resolve(source, path)?;
        let Some(path) = fallback else {
            return Some(self.exact(&local).unwrap_or(Choice::Missing));
        };
        // Folder-qualified Wikilinks are root-first. Markdown destinations
        // and bare filenames prefer the source directory.
        let (first, second) = if wiki && path.contains('/') {
            (path, local.as_str())
        } else {
            (local.as_str(), path)
        };
        if let Some(found) = self.exact(first) {
            return Some(found);
        }
        if first != second
            && let Some(found) = self.exact(second)
        {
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
        let mut items = items.take(MAX_CHOICES + 1);
        let Some(first) = items.next() else {
            return Self::Missing;
        };
        let Some(second) = items.next() else {
            return Self::One(first.clone());
        };
        Self::Many([first, second].into_iter().chain(items).cloned().collect())
    }
}

pub(super) struct Destination {
    pub choice: Choice,
    pub fragment: Option<String>,
    pub target: String,
}

impl Names {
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
        let choice = self.find(source, &path, wiki)?;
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
