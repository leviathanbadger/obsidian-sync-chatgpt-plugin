//! Task queries over the existing note structures, in path and source order.
use crate::{Filters, Index, filters::in_folder, index::Document};
use jiff::civil::Date;
use obsidian_markdown::{Lines, Structure, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    Completed,
    Custom,
}

pub(crate) fn status(marker: char) -> Status {
    match marker {
        ' ' => Status::Open,
        'x' | 'X' => Status::Completed,
        _ => Status::Custom,
    }
}

#[derive(Clone, Copy, Default, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DateField {
    #[default]
    Due,
    Scheduled,
    Start,
    Created,
    Done,
    Cancelled,
}

#[derive(Default, Hash)]
pub struct Query {
    pub list_ref: Option<String>,
    pub status: Option<Status>,
    pub marker: Option<char>,
    pub path: Option<String>,
    pub folder: Option<String>,
    pub revision: Option<String>,
    pub heading_path: Option<Vec<String>>,
    pub heading_line: Option<usize>,
    pub include_subheadings: Option<bool>,
    pub parent_line: Option<usize>,
    pub include_descendants: bool,
    pub depth: Option<usize>,
    pub tags: Vec<String>,
    pub include_subtags: bool,
    pub date_field: Option<DateField>,
    pub start_date: Option<Date>,
    pub end_date: Option<Date>,
}

impl Query {
    fn validate(&mut self) -> Result<(), &'static str> {
        if self
            .path
            .as_deref()
            .is_some_and(|p| !obsidian_vaults::visible_path(p) || !obsidian_vaults::is_markdown(p))
        {
            return Err("Use a visible vault-relative Markdown path");
        }
        if self
            .marker
            .is_some_and(|c| c.is_control() || self.status.is_some_and(|s| status(c) != s))
        {
            return Err("Use a single checkbox marker consistent with status");
        }
        if self
            .start_date
            .zip(self.end_date)
            .is_some_and(|(a, b)| a > b)
        {
            return Err("start_date must be on or before end_date");
        }
        if self.heading_path.is_some() && self.heading_line.is_some() {
            return Err("Choose heading_path or heading_line");
        }
        if self.heading_path.as_ref().is_some_and(|path| {
            !(1..=6).contains(&path.len()) || path.iter().any(|title| title.trim().is_empty())
        }) {
            return Err("Use one to six nonblank titles from get_outline");
        }
        if self.include_subheadings.is_some()
            && self.heading_path.is_none()
            && self.heading_line.is_none()
        {
            return Err("include_subheadings requires heading_path or heading_line");
        }
        if self.list_ref.is_some() && self.revision.is_none() {
            return Err("list_ref requires path and revision");
        }
        if self.revision.is_some() && self.path.is_none() {
            return Err("revision requires an exact note path");
        }
        if (self.heading_line.is_some() || self.parent_line.is_some()) && self.revision.is_none() {
            return Err("Line selectors require path and revision from get_outline or list_tasks");
        }
        if self.include_descendants && self.parent_line.is_none() {
            return Err("include_descendants requires parent_line");
        }
        let mut filters = Filters {
            folder: self.folder.take(),
            tags: std::mem::take(&mut self.tags),
            ..Default::default()
        };
        filters.validate()?;
        if let Some((path, folder)) = self.path.as_deref().zip(filters.folder.as_deref())
            && !in_folder(path, folder)
        {
            return Err("The note path must be within the selected folder");
        }
        self.folder = filters.folder;
        self.tags = filters.tags;
        Ok(())
    }

    fn selected<'a>(
        &'a self,
        note: &'a Structure,
    ) -> Result<impl Iterator<Item = &'a Task>, &'static str> {
        let parent = self
            .parent_line
            .map(|line| {
                note.tasks
                    .binary_search_by_key(&line, |t| t.line)
                    .map(|i| &note.tasks[i])
                    .map_err(|_| "parent_line must identify a checkbox in this revision")
            })
            .transpose()?;
        if let Some((parent, depth)) = parent.zip(self.depth)
            && (depth <= parent.depth || (!self.include_descendants && depth != parent.depth + 1))
        {
            return Err("depth is incompatible with this parent_line");
        }
        let heading = self
            .heading_line
            .map(|line| {
                note.headings
                    .binary_search_by_key(&line, |h| h.lines.start)
                    .map(|i| note.headings[i].lines)
                    .map_err(|_| "heading_line must identify a heading in this revision")
            })
            .transpose()?;
        let whole = (heading.is_none() && self.heading_path.is_none()).then_some(Lines {
            start: 1,
            end: note.line_count(),
        });
        let ranges = self
            .heading_path
            .iter()
            .flat_map(|path| note.sections(path))
            .chain(heading)
            .chain(whole);

        // A repeated title may be nested under another match. Visit each source
        // line once, without duplicating tasks or constructing a second tree.
        let mut covered = 0;
        Ok(ranges
            .filter_map(move |lines| {
                let lines = if self.include_subheadings == Some(false) {
                    note.direct_section(note.heading_index(lines.start)?)
                } else {
                    lines
                };
                if lines.start <= covered {
                    return None;
                }
                covered = lines.end;
                Some(note.tasks_in(lines))
            })
            .flatten()
            .filter(move |task| {
                parent.is_none_or(|p| {
                    if self.include_descendants {
                        task.line > p.line && task.line <= p.end_line
                    } else {
                        task.parent_line == Some(p.line)
                    }
                })
            }))
    }

    fn matches(&self, task: &Task, note: &Structure) -> bool {
        if self.depth.is_some_and(|depth| depth != task.depth) {
            return false;
        }
        if self.status.is_some_and(|s| status(task.marker) != s)
            || self.marker.is_some_and(|m| m != task.marker)
        {
            return false;
        }
        if self.date_field.is_some() || self.start_date.is_some() || self.end_date.is_some() {
            let dates = &task.dates;
            let value = match self.date_field.unwrap_or_default() {
                DateField::Due => dates.due,
                DateField::Scheduled => dates.scheduled,
                DateField::Start => dates.start,
                DateField::Created => dates.created,
                DateField::Done => dates.done,
                DateField::Cancelled => dates.cancelled,
            };
            if value.is_none_or(|date| {
                self.start_date.is_some_and(|start| date < start)
                    || self.end_date.is_some_and(|end| date > end)
            }) {
                return false;
            }
        }
        self.tags.iter().all(|tag| {
            task.tags
                .iter()
                .chain(&note.property_tags)
                .any(|name| name == tag || (self.include_subtags && in_folder(name, tag)))
        })
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Item {
    pub block_ref: String,
    pub block_id: Option<String>,
    pub content_hash: String,
    /// Immediate list containing this task.
    pub list_ref: String,
    pub list_line: usize,
    pub list_end_line: usize,
    pub path: String,
    pub revision: String,
    /// One-based checkbox line. Identify a task by vault, path, revision and line.
    pub line: usize,
    /// Inclusive end of the list item including continuations and the entire subtree.
    pub end_line: usize,
    /// Nearest parent checkbox in this revision, even outside this page. Null for roots.
    pub parent_line: Option<usize>,
    /// Number of ancestor checkboxes, independent of filtering.
    pub depth: usize,
    /// Direct child checkboxes before filtering or pagination.
    pub child_count: usize,
    /// Completing with x or X removes this task. Requires its content_hash and no subtasks.
    pub delete_on_completion: bool,
    /// Innermost heading's start_line from get_outline. Null before the first heading.
    pub heading_line: Option<usize>,
    pub heading_path: Vec<String>,
    pub marker: char,
    pub status: Status,
    /// First source line after the marker. Follow up with read_section for details.
    pub text: String,
    /// Inline tags on this task. Frontmatter tags also participate in filtering.
    pub tags: Vec<String>,
    pub due: Option<String>,
    pub scheduled: Option<String>,
    pub start: Option<String>,
    pub created: Option<String>,
    pub done: Option<String>,
    pub cancelled: Option<String>,
    /// Text, tags or heading titles were shortened or inline image data omitted.
    pub truncated: bool,
}

impl Item {
    fn new(
        path: &str,
        doc: &Document,
        note: &Structure,
        task: &Task,
        catalog: &obsidian_markdown::catalog::Catalog<'_>,
    ) -> Self {
        use obsidian_markdown::catalog::Kind;
        let span = catalog.get(Kind::Task, task.line).unwrap();
        let list_line = span.parent.unwrap().1;
        let dates = &task.dates;
        let mut truncated = task.tags.len() > 16;
        let mut end = task.body.end;
        if let Some(url) = note
            .data_urls
            .iter()
            .find(|r| r.end > task.body.start && r.start < end)
        {
            end = url.start.max(task.body.start);
            truncated = true;
        }
        let mut clip = |s: &str, max| {
            if s.len() <= max {
                s.to_owned()
            } else {
                truncated = true;
                s[..s.floor_char_boundary(max)].to_owned()
            }
        };
        Self {
            block_ref: catalog.reference(Kind::Task, task.line),
            block_id: catalog.native(span).map(str::to_owned),
            content_hash: catalog.hash(span),
            list_ref: catalog.reference(Kind::List, list_line),
            list_line,
            list_end_line: catalog.get(Kind::List, list_line).unwrap().lines.end,
            path: path.into(),
            revision: doc.metadata.revision.clone(),
            line: task.line,
            end_line: task.end_line,
            parent_line: task.parent_line,
            depth: task.depth,
            child_count: task.child_count,
            delete_on_completion: task.delete_on_completion,
            heading_line: note
                .heading_index(task.line)
                .map(|i| note.headings[i].lines.start),
            heading_path: note
                .heading_path(task.line)
                .into_iter()
                .map(|s| clip(s, 512))
                .collect(),
            marker: task.marker,
            status: status(task.marker),
            text: clip(&doc.text[task.body.start..end], 2048),
            tags: task.tags.iter().take(16).cloned().collect(),
            due: dates.due.map(|d| d.to_string()),
            scheduled: dates.scheduled.map(|d| d.to_string()),
            start: dates.start.map(|d| d.to_string()),
            created: dates.created.map(|d| d.to_string()),
            done: dates.done.map(|d| d.to_string()),
            cancelled: dates.cancelled.map(|d| d.to_string()),
            truncated,
        }
    }
}

impl Index {
    pub(crate) fn tasks(
        &self,
        vault: &str,
        mut query: Query,
        mut offset: usize,
        limit: usize,
    ) -> Result<(Vec<Item>, bool), &'static str> {
        if !(1..=50).contains(&limit) {
            return Err("Use a limit between 1 and 50");
        }
        query.validate()?;
        let mut items = Vec::new();
        let mut budget = 256 * 1024;
        // Resolve an exact path even for notes with no checkboxes. A stale
        // anchor must never look like an existing empty section.
        let target = query.path.as_ref().and_then(|path| {
            self.docs.get_key_value(&crate::FileId {
                vault: vault.into(),
                path: path.clone(),
            })
        });
        if let Some(expected) = &query.revision
            && target.is_none_or(|(_, doc)| doc.metadata.revision != *expected)
        {
            return Err("Revision mismatch or note missing. Refresh get_outline or list_tasks.");
        }
        let all = self
            .corpora
            .get(vault)
            .filter(|_| query.path.is_none())
            .into_iter()
            .flat_map(|c| &c.task_files)
            .map(|id| (id, &self.docs[id]));
        for (id, doc) in target.into_iter().chain(all) {
            if query
                .folder
                .as_ref()
                .is_some_and(|f| !in_folder(&id.path, f))
            {
                continue;
            }
            let note = doc.metadata.structure.as_ref().unwrap();
            let build = || note.catalog(&doc.text, vault, &id.path, &doc.metadata.revision);
            let mut catalog = None;
            let list = if let Some(reference) = &query.list_ref {
                use obsidian_markdown::catalog::Kind;
                let c = catalog.get_or_insert_with(build);
                let span = c
                    .find(reference)
                    .filter(|s| s.kind == Kind::List)
                    .ok_or("Unknown or stale list_ref")?;
                Some((Kind::List, span.lines.start))
            } else {
                None
            };
            for task in query.selected(note)? {
                if let Some(parent) = list
                    && catalog
                        .as_ref()
                        .unwrap()
                        .get(obsidian_markdown::catalog::Kind::Task, task.line)
                        .unwrap()
                        .parent
                        != Some(parent)
                {
                    continue;
                }
                if !query.matches(task, note) {
                    continue;
                }
                if offset > 0 {
                    offset -= 1;
                    continue;
                }
                if items.len() == limit {
                    return Ok((items, true));
                }
                let item = Item::new(&id.path, doc, note, task, catalog.get_or_insert_with(build));
                let size = serde_json::to_vec(&item).map_err(|_| "Invalid task")?.len() + 1;
                if size > budget {
                    return Ok((items, true));
                }
                budget -= size;
                items.push(item);
            }
        }
        Ok((items, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileId;

    #[test]
    fn filters_combine_before_paging_and_custom_markers_stay_distinct() {
        let mut index = Index::default();
        for (vault, path) in [
            ("B", "Work/A.md"),
            ("A", "Work/A.md"),
            ("A", "Workshop/B.md"),
            ("A", "Work/C.txt"),
        ] {
            index.insert(FileId{vault:vault.into(),path:path.into()},
                "---\ntags: [Plan]\n---\n# Overview\n- [/] draft #workshop\n- [ ] do #work/code 📅 2024-01-01\n- [X] done #work ✅ 2024-01-02\n- [ ] unknown".into());
        }
        let query = || Query {
            folder: Some("Work/".into()),
            tags: vec!["#PLAN".into(), "Work".into()],
            include_subtags: true,
            ..Default::default()
        };
        let (page, more) = index.tasks("A", query(), 0, 1).unwrap();
        assert!(more);
        assert_eq!(page[0].line, 6);
        assert_eq!(page[0].heading_path, ["Overview"]);
        assert_eq!(page[0].status, Status::Open);
        let (page, more) = index.tasks("A", query(), 1, 1).unwrap();
        assert!(!more);
        assert_eq!(page[0].marker, 'X');
        assert_eq!(page[0].status, Status::Completed);
        let date = Some("2024-01-01".parse().unwrap());
        let dated = Query {
            start_date: date,
            end_date: date,
            ..query()
        };
        assert_eq!(index.tasks("A", dated, 0, 5).unwrap().0.len(), 1);
        let custom = Query {
            marker: Some('/'),
            status: Some(Status::Custom),
            tags: vec![],
            ..query()
        };
        assert_eq!(index.tasks("A", custom, 0, 5).unwrap().0[0].line, 5);
        index.remove(&FileId {
            vault: "A".into(),
            path: "Work/A.md".into(),
        });
        assert!(index.tasks("A", query(), 0, 5).unwrap().0.is_empty());
    }

    #[test]
    fn headings_match_at_any_level_or_by_full_path_and_preserve_tree_links() {
        let mut index = Index::default();
        let text = concat!(
            "- [ ] Before\n## Tasks\n### Home\n- [x] Dinner\n\t- [ ] Dessert\n",
            "\t\t- [ ] Buy fruit\n\t- [ ] Plates\n#### Home\n- [ ] Errands\n",
            "### Work\n- [ ] Email\n## Other\n### Home\n- [ ] Visit\n## Empty\n",
        );
        index.insert(
            FileId {
                vault: "A".into(),
                path: "Plan.md".into(),
            },
            text.into(),
        );
        let lines = |q| {
            index
                .tasks("A", q, 0, 50)
                .unwrap()
                .0
                .iter()
                .map(|t| t.line)
                .collect::<Vec<_>>()
        };
        let heading = |titles: &[&str]| Query {
            heading_path: Some(titles.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        };
        assert_eq!(lines(heading(&["Home"])), [4, 5, 6, 7, 9, 14]);
        assert_eq!(lines(heading(&["Tasks", "Home"])), [4, 5, 6, 7, 9]);
        assert!(lines(heading(&["Tasks", "home"])).is_empty());
        assert_eq!(
            lines(Query {
                include_subheadings: Some(false),
                ..heading(&["Tasks", "Home"])
            }),
            [4, 5, 6, 7]
        );
        assert_eq!(
            lines(Query {
                depth: Some(0),
                ..Default::default()
            }),
            [1, 4, 9, 11, 14]
        );
        let (page, more) = index
            .tasks(
                "A",
                Query {
                    status: Some(Status::Open),
                    ..heading(&["Home"])
                },
                0,
                1,
            )
            .unwrap();
        assert!(more);
        let child = &page[0];
        assert_eq!(
            (child.line, child.end_line, child.depth, child.child_count),
            (5, 6, 1, 1)
        );
        assert_eq!((child.heading_line, child.parent_line), (Some(3), Some(4)));
        let pinned = || Query {
            path: Some(child.path.clone()),
            revision: Some(child.revision.clone()),
            ..Default::default()
        };
        assert_eq!(
            lines(Query {
                heading_line: Some(13),
                ..pinned()
            }),
            [14]
        );
        assert!(
            lines(Query {
                heading_line: Some(15),
                ..pinned()
            })
            .is_empty()
        );
        assert_eq!(
            lines(Query {
                parent_line: Some(4),
                ..pinned()
            }),
            [5, 7]
        );
        assert_eq!(
            lines(Query {
                parent_line: Some(4),
                include_descendants: true,
                ..pinned()
            }),
            [5, 6, 7]
        );
        assert_eq!(
            lines(Query {
                parent_line: Some(4),
                include_descendants: true,
                depth: Some(2),
                ..pinned()
            }),
            [6]
        );
        for invalid in [
            Query {
                heading_line: Some(4),
                ..pinned()
            },
            Query {
                parent_line: Some(3),
                ..pinned()
            },
            Query {
                parent_line: Some(4),
                depth: Some(0),
                ..pinned()
            },
            Query {
                heading_line: Some(3),
                heading_path: Some(vec!["Home".into()]),
                ..pinned()
            },
            Query {
                heading_line: Some(3),
                revision: None,
                ..pinned()
            },
            Query {
                parent_line: Some(4),
                path: None,
                ..pinned()
            },
            Query {
                include_descendants: true,
                ..pinned()
            },
            Query {
                include_subheadings: Some(false),
                ..pinned()
            },
            heading(&[]),
            heading(&[" "]),
            heading(&["Home"; 7]),
        ] {
            assert!(index.tasks("A", invalid, 0, 50).is_err());
        }
    }

    #[test]
    fn pinned_anchors_distinguish_missing_or_stale_notes_from_empty_sections() {
        let mut index = Index::default();
        let file = FileId {
            vault: "A".into(),
            path: "Empty.md".into(),
        };
        let anchor = || Query {
            path: Some(file.path.clone()),
            revision: Some(obsidian_vaults::content_revision("# Empty")),
            heading_line: Some(1),
            ..Default::default()
        };
        assert!(index.tasks("A", anchor(), 0, 50).is_err());
        index.insert(file.clone(), "# Empty".into());
        assert!(index.tasks("A", anchor(), 0, 50).unwrap().0.is_empty());
        index.insert(file.clone(), "# New\n- [ ] Another".into());
        assert!(index.tasks("A", anchor(), 0, 50).is_err());
    }

    #[test]
    fn large_task_pages_stop_before_the_byte_budget() {
        let mut index = Index::default();
        let text = format!(
            "{}{}",
            (1..=6)
                .map(|level| format!("{} {}\n", "#".repeat(level), "é".repeat(500)))
                .collect::<String>(),
            format!("- [ ] {}\n", "\"".repeat(3080)).repeat(60)
        );
        index.insert(
            FileId {
                vault: "A".into(),
                path: "Plan.md".into(),
            },
            text,
        );
        let (page, more) = index.tasks("A", Query::default(), 0, 50).unwrap();
        assert!(more && !page.is_empty() && page.len() < 50);
        assert!(page.iter().all(|t| t.truncated));
        assert!(serde_json::to_vec(&page).unwrap().len() <= 256 * 1024);
    }
}
