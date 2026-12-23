use crate::Structure;
use jiff::civil::Date;
use std::{collections::BTreeSet, ops::Range};

#[derive(Debug)]
pub struct Task {
    pub marker: char,
    pub line: usize,
    /// Inclusive last line of this list item, including continuations and subtasks.
    pub end_line: usize,
    /// Nearest enclosing checkbox, independent of any filtering.
    pub parent_line: Option<usize>,
    pub depth: usize,
    pub child_count: usize,
    /// A trailing Obsidian Tasks delete action on the checkbox line.
    pub delete_on_completion: bool,
    /// The first line after the checkbox, excluding line endings.
    pub body: Range<usize>,
    pub tags: BTreeSet<String>,
    pub dates: TaskDates,
}

/// Only recognize an action in the trailing Tasks fields. A description
/// discussing an action, an inline example or a link must not cause deletion.
pub fn deletes_on_completion(body: &str) -> bool {
    if !body.contains('🏁') && !body.contains("onCompletion::") {
        return false;
    }
    let mut rest = body.trim_end();
    while !rest.is_empty() {
        let (prefix, token) = rest.rsplit_once(char::is_whitespace).unwrap_or(("", rest));
        let prefix = prefix.trim_end();
        if token.starts_with(['#', '^']) && token.len() > 1
            || matches!(token, "🔺" | "⏫" | "🔼" | "🔽" | "⏬")
        {
            rest = prefix;
            continue;
        }
        if let Some(inner) = rest.strip_suffix([']', ')']) {
            let open = if rest.ends_with(']') { '[' } else { '(' };
            let Some((before, field)) = inner.rsplit_once(open) else {
                return false;
            };
            if !before.is_empty() && !before.ends_with(char::is_whitespace) {
                return false;
            }
            let Some((name, value)) = field.trim().split_once("::") else {
                return false;
            };
            match name {
                "onCompletion" => return value.trim().eq_ignore_ascii_case("delete"),
                "due" | "scheduled" | "start" | "created" | "completion" | "cancelled"
                | "priority" | "repeat" | "id" | "dependsOn"
                    if !value.contains(['[', ']', '(', ')']) =>
                {
                    rest = before.trim_end();
                    continue;
                }
                _ => return false,
            }
        }
        let Some((at, symbol)) = rest
            .rmatch_indices(['🏁', '📅', '⏳', '🛫', '➕', '✅', '❌', '🔁', '🆔', '⛔'])
            .next()
        else {
            return false;
        };
        let before = &rest[..at];
        if !before.is_empty() && !before.ends_with(char::is_whitespace) {
            return false;
        }
        let value = rest[at + symbol.len()..]
            .trim_start_matches('\u{fe0f}')
            .trim_start();
        let trailing_field = match symbol {
            "🏁" => return value.eq_ignore_ascii_case("delete"),
            "🔁" => value.starts_with("every "),
            "🆔" | "⛔" => value.split(',').all(|id| {
                let id = id.trim();
                !id.is_empty()
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
            }),
            _ => value.len() == 10 && date(value).is_some(),
        };
        if !trailing_field {
            return false;
        }
        rest = before.trim_end();
    }
    false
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
    /// Tasks starting within an inclusive source range, in document order.
    pub fn tasks_in(&self, lines: crate::Lines) -> &[Task] {
        let first = self.tasks.partition_point(|t| t.line < lines.start);
        let last = self.tasks.partition_point(|t| t.line <= lines.end);
        &self.tasks[first..last.max(first)]
    }

    /// Inspect genuine Markdown list items so that code examples, escaped
    /// bullets and ordinary bracketed prose cannot become tasks. The GFM
    /// checkbox option alone would lose Obsidian's custom markers.
    pub(crate) fn collect_task(
        &mut self,
        text: &str,
        span: Range<usize>,
        line: usize,
        parent: Option<usize>,
    ) -> Option<usize> {
        let start = span.start;
        let end = self.starts.get(line).copied().unwrap_or(text.len());
        let item = text[start..end].trim_end_matches(['\n', '\r']);
        let rest = item
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix(['-', '*', '+', '.', ')'])?;
        let boxed = rest.trim_start_matches([' ', '\t']).strip_prefix('[')?;
        let marker = boxed.chars().next().filter(|c| !c.is_control())?;
        let body = boxed[marker.len_utf8()..].strip_prefix(']')?;
        if !body.is_empty() && !body.starts_with([' ', '\t']) {
            return None;
        }
        let end = start + item.len();
        let last = start + text[span].trim_end_matches([' ', '\t', '\r', '\n']).len();
        let end_line = self.line_at(last.saturating_sub(1)).max(line);
        let (parent_line, depth) = match parent {
            Some(index) => {
                let parent = &mut self.tasks[index];
                parent.child_count += 1;
                (Some(parent.line), parent.depth + 1)
            }
            None => (None, 0),
        };
        self.tasks.push(Task {
            marker,
            line,
            end_line,
            parent_line,
            depth,
            child_count: 0,
            delete_on_completion: deletes_on_completion(body),
            body: end - body.trim_start_matches([' ', '\t']).len()..end,
            tags: BTreeSet::new(),
            dates: TaskDates::default(),
        });
        Some(self.tasks.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_action_is_a_trailing_field_on_the_task_itself() {
        for field in [
            "🏁 delete",
            "🏁 DELETE #home ^one",
            "🏁delete 📅 2025-01-01 ⏫",
            "[onCompletion:: delete] [due:: 2025-01-01]",
            "(onCompletion:: Delete)",
        ] {
            let note = Structure::parse(&format!("- [ ] Parent\n\t- [ ] Child {field}\r\n"));
            assert!(!note.tasks[0].delete_on_completion);
            assert!(note.tasks[1].delete_on_completion, "{field}");
        }
        for body in [
            "🏁 keep",
            "🏁 deleted",
            "🏁 delete this",
            "Explain `🏁 delete`",
            "[onCompletion:: delete](https://example.org)",
            "[[onCompletion:: delete]]",
            "\\[onCompletion:: delete]",
            "![onCompletion:: delete]",
            "🏁 delete 🏁 keep",
        ] {
            assert!(!deletes_on_completion(body), "{body}");
        }
    }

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
            assert_eq!(
                tasks
                    .iter()
                    .map(|t| (t.parent_line, t.depth, t.child_count, t.end_line))
                    .collect::<Vec<_>>(),
                [
                    (None, 0, 4, 7),
                    (Some(2), 1, 0, 3),
                    (Some(2), 1, 1, 5),
                    (Some(4), 2, 0, 5),
                    (Some(2), 1, 0, 6),
                    (Some(2), 1, 0, 7),
                    (None, 0, 0, 9)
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
    fn subtree_includes_continuations_and_crosses_plain_items_but_not_siblings() {
        let text = "- [ ] Dinner\n  details\n  - Menu\n    1. [ ] Dessert\n       recipe\n\n  More details\n\n- [ ] Later\n# Next\n- [ ] Independent";
        let note = Structure::parse(text);
        assert_eq!(
            note.tasks
                .iter()
                .map(|t| (t.line, t.end_line, t.parent_line))
                .collect::<Vec<_>>(),
            [(1, 7, None), (4, 5, Some(1)), (9, 9, None), (11, 11, None)]
        );
        let start = note.tasks[0].line;
        let end = note.tasks[0].end_line;
        let bytes = note.bytes(crate::Lines { start, end }, text.len()).unwrap();
        assert_eq!(
            &text[bytes],
            &text[..text.find("\n\n- [ ] Later").unwrap() + 1]
        );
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
