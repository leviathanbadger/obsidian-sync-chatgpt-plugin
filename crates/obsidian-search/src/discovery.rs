use crate::Index;
use crate::language::fold;
use std::{cmp::Reverse, time::SystemTime};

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

fn score(value: &str, query: &str) -> Option<u8> {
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
            let title = note.title().unwrap_or(stem);
            let rank = if let Some(query) = &query {
                let names = doc.metadata.names.get_or_init(|| {
                    [stem, title, &file.path]
                        .into_iter()
                        .chain(fields.aliases.iter().map(String::as_str))
                        .map(fold)
                        .collect()
                });
                let Some(best) = names.iter().filter_map(|s| score(s, query)).min() else {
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
        if offset >= matches.len() {
            return Ok((Vec::new(), false));
        }
        // Partition first so deep pages only sort the requested window.
        if offset > 0 {
            matches.select_nth_unstable_by_key(offset, |row| row.0);
        }
        let page = &mut matches[offset..];
        let more = page.len() > limit;
        let page = if more {
            page.select_nth_unstable_by_key(limit, |row| row.0);
            &mut page[..limit]
        } else {
            page
        };
        page.sort_unstable_by_key(|row| row.0);
        let notes = page
            .iter()
            .copied()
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
