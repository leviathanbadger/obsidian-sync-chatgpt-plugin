use crate::Index;
use std::{cmp::Reverse, time::SystemTime};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub enum Discovery<'a> {
    Find(&'a str),
    Recent {
        since: Option<SystemTime>,
        before: Option<SystemTime>,
    },
}

pub struct NoteMatch {
    pub path: String,
    pub revision: String,
    pub modified: SystemTime,
    pub title: String,
    pub aliases: Vec<String>,
    pub warning: Option<&'static str>,
}

fn fold(text: &str) -> String {
    text.nfkd()
        .filter(|&c| !is_combining_mark(c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn score(value: &str, query: &str) -> Option<u8> {
    let value = fold(value);
    if value == query {
        Some(0)
    } else if value.starts_with(query) {
        Some(1)
    } else if value.contains(query) {
        Some(2)
    } else {
        None
    }
}

impl Index {
    pub(crate) fn discover(
        &self,
        vault: &str,
        request: Discovery<'_>,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<NoteMatch>, bool), &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        let query = match request {
            Discovery::Find(query) => {
                let query = fold(query.trim());
                if query.is_empty() || query.chars().count() > 512 {
                    return Err("Use a nonblank note name or path up to 512 characters");
                }
                Some(query)
            }
            Discovery::Recent {
                since: Some(since),
                before: Some(before),
            } if since >= before => return Err("since must precede before"),
            _ => None,
        };
        let mut matches = Vec::new();
        for (file, doc) in &self.docs {
            if file.vault != vault {
                continue;
            }
            let Some(note) = &doc.metadata.structure else {
                continue;
            };
            let Some(modified) = doc.metadata.modified else {
                continue;
            };
            let stem = file
                .path
                .rsplit('/')
                .next()
                .unwrap()
                .rsplit_once('.')
                .unwrap()
                .0;
            let fields = &note.frontmatter;
            let heading = note
                .headings
                .iter()
                .find(|h| h.level == 1)
                .map(|h| h.title.as_str())
                .filter(|s| !s.is_empty() && s.len() <= 512);
            let title = fields.title.as_deref().or(heading).unwrap_or(stem);
            let rank = if let Some(query) = &query {
                let Some(best) = [stem, title, &file.path]
                    .into_iter()
                    .chain(fields.aliases.iter().map(String::as_str))
                    .filter_map(|s| score(s, query))
                    .min()
                else {
                    continue;
                };
                (best, None)
            } else {
                if let Discovery::Recent { since, before } = request
                    && (since.is_some_and(|t| modified < t)
                        || before.is_some_and(|t| modified >= t))
                {
                    continue;
                }
                (0, Some(Reverse(modified)))
            };
            matches.push((
                (rank, &file.path),
                title,
                fields,
                modified,
                &doc.metadata.revision,
            ));
        }
        matches.sort_unstable_by_key(|row| row.0);
        let more = matches.len() > offset.saturating_add(limit);
        let notes = matches
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|((_, path), title, fields, modified, revision)| NoteMatch {
                path: path.clone(),
                revision: revision.clone(),
                modified,
                title: title.to_owned(),
                aliases: fields.aliases.clone(),
                warning: fields.warning,
            })
            .collect();
        Ok((notes, more))
    }
}
