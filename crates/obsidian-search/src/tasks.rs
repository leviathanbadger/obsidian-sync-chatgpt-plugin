//! Task queries over the existing note structures, in path and source order.
use crate::{Filters, Index, filters::in_folder, index::Document};
use jiff::civil::Date;
use obsidian_markdown::{Structure, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    Completed,
    Custom,
}

fn status(marker: char) -> Status {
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
    pub status: Option<Status>,
    pub marker: Option<char>,
    pub path: Option<String>,
    pub folder: Option<String>,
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
        let mut filters = Filters {
            folder: self.folder.take(),
            tags: std::mem::take(&mut self.tags),
            ..Default::default()
        };
        filters.validate()?;
        self.folder = filters.folder;
        self.tags = filters.tags;
        Ok(())
    }

    fn matches(&self, task: &Task, note: &Structure) -> bool {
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
    pub path: String,
    pub revision: String,
    pub line: usize,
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
    fn new(path: &str, doc: &Document, note: &Structure, task: &Task) -> Self {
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
            path: path.into(),
            revision: doc.metadata.revision.clone(),
            line: task.line,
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
        for id in self
            .corpora
            .get(vault)
            .into_iter()
            .flat_map(|c| &c.task_files)
        {
            if query.path.as_ref().is_some_and(|p| p != &id.path)
                || query
                    .folder
                    .as_ref()
                    .is_some_and(|f| !in_folder(&id.path, f))
            {
                continue;
            }
            let doc = &self.docs[id];
            let note = doc.metadata.structure.as_ref().unwrap();
            for task in &note.tasks {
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
                let item = Item::new(&id.path, doc, note, task);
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
