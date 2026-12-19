use crate::Structure;
use jiff::civil::Date;
use std::{collections::BTreeSet, ops::Range};

#[derive(Debug)]
pub struct Task {
    pub marker: char,
    pub line: usize,
    /// The first line after the checkbox, excluding line endings.
    pub body: Range<usize>,
    pub tags: BTreeSet<String>,
    pub dates: TaskDates,
}

#[derive(Debug, Default)]
pub struct TaskDates {
    pub due: Option<Date>,
    pub scheduled: Option<Date>,
    pub start: Option<Date>,
    pub created: Option<Date>,
    pub done: Option<Date>,
    pub cancelled: Option<Date>,
}

impl TaskDates {
    /// Only visible prose events on the checkbox line. Never guess from a
    /// bare date, the filename, a link destination or the note timestamp.
    pub(crate) fn collect(&mut self, text: &str) {
        if !text.contains('-') {
            return;
        }
        for (key, field) in [
            ("📅", &mut self.due),
            ("⏳", &mut self.scheduled),
            ("🛫", &mut self.start),
            ("➕", &mut self.created),
            ("✅", &mut self.done),
            ("❌", &mut self.cancelled),
        ] {
            if field.is_none() {
                *field = text
                    .match_indices(key)
                    .find_map(|(i, _)| date(&text[i + key.len()..]));
            }
        }
        if let Some((name, value)) = text.trim_start().split_once("::") {
            let field = match name.trim() {
                "due" => &mut self.due,
                "scheduled" => &mut self.scheduled,
                "start" => &mut self.start,
                "created" => &mut self.created,
                "completion" | "done" => &mut self.done,
                "cancelled" => &mut self.cancelled,
                _ => return,
            };
            if field.is_none() {
                *field = date(value);
            }
        }
    }
}

fn date(value: &str) -> Option<Date> {
    let value = value.trim_start_matches('\u{fe0f}').trim_start();
    let raw = value.get(..10)?;
    if value[10..].starts_with(char::is_alphanumeric) {
        return None;
    }
    let date = raw.parse::<Date>().ok()?;
    (date.to_string() == raw).then_some(date)
}

impl Structure {
    /// Inspect genuine Markdown list items so that code examples, escaped
    /// bullets and ordinary bracketed prose cannot become tasks. The GFM
    /// checkbox option alone would lose Obsidian's custom markers.
    pub(crate) fn collect_task(&mut self, text: &str, start: usize, line: usize) {
        let end = self.starts.get(line).copied().unwrap_or(text.len());
        let item = text[start..end].trim_end_matches(['\n', '\r']);
        let Some(rest) = item
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix(['-', '*', '+', '.', ')'])
        else {
            return;
        };
        let Some(boxed) = rest.trim_start_matches([' ', '\t']).strip_prefix('[') else {
            return;
        };
        let Some(marker) = boxed.chars().next().filter(|c| !c.is_control()) else {
            return;
        };
        let Some(body) = boxed[marker.len_utf8()..].strip_prefix(']') else {
            return;
        };
        if !body.is_empty() && !body.starts_with([' ', '\t']) {
            return;
        }
        let end = start + item.len();
        self.tasks.push(Task {
            marker,
            line,
            body: end - body.trim_start_matches([' ', '\t']).len()..end,
            tags: BTreeSet::new(),
            dates: TaskDates::default(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_tasks_keep_their_own_lines_bodies_tags_and_dates() {
        for newline in ["\n", "\r\n"] {
            let text = [
                "# Sprint",
                "- [ ] Parent",
                "\t- [/] Child #team",
                "\t- [ ] Another child",
                "\t\t* [x] Résumé [completion:: 2024-04-07]",
                "    - [ ] Four spaces",
                "  - [ ] Two spaces",
                "",
                ">\t1. [X] Quoted",
                "",
                "~~~md",
                "- [ ] Example",
                "\t- [ ] Hidden",
                "~~~",
            ]
            .join(newline);
            let note = Structure::parse(&text);
            let tasks = &note.tasks;
            assert_eq!(
                tasks
                    .iter()
                    .map(|t| (t.line, t.marker, &text[t.body.clone()]))
                    .collect::<Vec<_>>(),
                [
                    (2, ' ', "Parent"),
                    (3, '/', "Child #team"),
                    (4, ' ', "Another child"),
                    (5, 'x', "Résumé [completion:: 2024-04-07]"),
                    (6, ' ', "Four spaces"),
                    (7, ' ', "Two spaces"),
                    (9, 'X', "Quoted"),
                ]
            );
            assert!(tasks[1].tags.contains("team"));
            assert!(tasks[0].tags.is_empty());
            assert!(tasks[2].dates.done.is_none());
            assert_eq!(tasks[3].dates.done.unwrap().to_string(), "2024-04-07");
            assert_eq!(note.heading_path(tasks[3].line), ["Sprint"]);
        }
    }

    #[test]
    fn markers_spans_and_dates_are_only_from_visible_list_items() {
        let text = concat!(
            "\u{feff}---\r\ntags: [Work]\r\n---\r\n# Café\r\n## Sprint\r\n",
            "- [ ] Ship #Team/API 📅 2024-02-29 \x60✅ 2024-01-01\x60 %% #No %%\r\n",
            "  + [/] Check [scheduled:: 2024-02-27]\r\n",
            "> 1. [X] Done ✅ 2024-03-01\r\n",
            "* [⭐] Later 📅 2023-02-29\r\n",
            // Indented code is four spaces relative to its containing block.
            "\r\n      - [ ] list code\r\n\r\nProse\r\n\r\n    - [ ] code\r\n\r\n",
            "~~~md\r\n- [ ] example\r\n~~~\r\n",
            "<!--\n- [ ] hidden\n-->\n\n%%\n- [ ] hidden\n%%\n",
            "\x60- [ ] inline\x60\n- [ok] no\n- [x](url)\n- \\[ ] no\n"
        );
        let note = Structure::parse(text);
        assert_eq!(
            note.tasks.iter().map(|t| t.marker).collect::<String>(),
            " /X⭐"
        );
        let first = &note.tasks[0];
        assert_eq!(first.line, 6);
        assert!(text[first.body.clone()].starts_with("Ship"));
        assert_eq!(note.heading_path(first.line), ["Café", "Sprint"]);
        assert_eq!(note.property_tags, ["work"]);
        assert_eq!(first.tags.iter().collect::<Vec<_>>(), ["team/api"]);
        assert_eq!(first.dates.due.unwrap().to_string(), "2024-02-29");
        assert!(first.dates.done.is_none());
        assert_eq!(
            note.tasks[1].dates.scheduled.unwrap().to_string(),
            "2024-02-27"
        );
        assert_eq!(note.tasks[2].dates.done.unwrap().to_string(), "2024-03-01");
        assert!(note.tasks[3].dates.due.is_none());
    }
}
