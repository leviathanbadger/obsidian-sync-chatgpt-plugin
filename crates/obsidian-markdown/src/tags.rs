use crate::{Structure, frontmatter::names};
use std::ops::Range;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

fn tag_char(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c) || matches!(c, '_' | '-' | '/')
}

/// The same spelling rules apply to frontmatter, inline tags and filters.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let name = raw.strip_prefix('#').unwrap_or(raw);
    if name.len() > 256
        || name.split('/').any(str::is_empty)
        || !name.chars().all(tag_char)
        || name.chars().all(char::is_numeric)
    {
        return None;
    }
    let folded: String = name.chars().flat_map(char::to_lowercase).nfc().collect();
    (folded.len() <= 256).then_some(folded)
}

impl Structure {
    fn add_tag(&mut self, tag: String) {
        if self.tags.len() < 256 {
            self.tags.insert(tag);
        } else if !self.tags.contains(&tag) {
            self.frontmatter
                .warning
                .get_or_insert("Only the first 256 distinct tags were indexed.");
        }
    }

    pub(crate) fn collect_property_tags(&mut self) {
        let props = &self.frontmatter.properties;
        let values = names(
            props.get("tags").or_else(|| props.get("tag")),
            &mut self.frontmatter.warning,
        );
        let tags: Vec<_> = values
            .into_iter()
            .flat_map(|s| s.split([',', ' ', '\t', '\n', '\r']))
            .filter(|s| !s.is_empty())
            .map(normalize_tag)
            .collect();
        for tag in tags {
            if let Some(tag) = tag {
                self.add_tag(tag);
            } else {
                self.frontmatter
                    .warning
                    .get_or_insert("Invalid frontmatter tags were ignored.");
            }
        }
    }

    pub(crate) fn collect_inline_tags(
        &mut self,
        text: &str,
        span: Range<usize>,
        mut comment: bool,
    ) {
        let source = &text[span.clone()];
        if !source.contains('#') {
            return;
        }
        // Work from raw offsets to distinguish escaped hashes and URL fragments.
        let mut offset = span.start;
        for (part, segment) in source.split("%%").enumerate() {
            if part > 0 {
                comment = !comment;
                offset += 2;
            }
            if !comment {
                for (i, _) in segment.match_indices('#') {
                    let start = offset + i;
                    if text[..start].chars().next_back().is_some_and(|c| {
                        !c.is_whitespace()
                            && !matches!(
                                c,
                                '(' | '['
                                    | '{'
                                    | '>'
                                    | '"'
                                    | '\''
                                    | '*'
                                    | '~'
                                    | ','
                                    | ';'
                                    | '\u{feff}'
                            )
                    }) {
                        continue;
                    }
                    let tail = &text[start + 1..];
                    let end = tail.find(|c| !tag_char(c)).unwrap_or(tail.len());
                    if let Some(tag) = normalize_tag(&tail[..end]) {
                        if let Some(task) = self.tasks.last_mut()
                            && task.body.contains(&start)
                        {
                            task.tags.insert(tag.clone());
                        }
                        self.add_tag(tag);
                    }
                }
            }
            offset += segment.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_distinct_tags_and_skips_non_prose() {
        let text = concat!(
            "\u{feff}---\r\ntags: ['#Project/Rust', Café, Project]\r\n",
            "other: '#not-a-tag'\r\n---\r\n",
            "# Header #PROJECT/rust #Cafe\u{301} #文書/一 #123 #v2 #tag_name #two-words\n",
            "%% #secret %% (#week) \\#escaped https://example.org/#fragment ",
            "[#link](#target) ![#alt](file.png)\n",
            "~~~\n#example\n~~~\n",
            "\x60#code\x60 $x #math$ <!-- #comment --> [[#heading]]\n",
            "%% hidden\n#still-hidden\n%% #visible"
        );
        let doc = Structure::parse(text);
        let names: Vec<_> = doc.tags.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "café",
                "project",
                "project/rust",
                "tag_name",
                "two-words",
                "v2",
                "visible",
                "week",
                "文書/一"
            ]
        );
    }
    #[test]
    fn tag_limits_and_malformed_yaml_keep_visible_tags() {
        let note = Structure::parse("---\ntags: [bad\n---\n#visible");
        assert!(note.frontmatter.warning.is_some());
        assert!(note.tags.contains("visible"));
        assert!(normalize_tag("foo//bar").is_none());
        let note = Structure::parse(&(0..300).map(|n| format!("#item{n} ")).collect::<String>());
        assert_eq!(note.tags.len(), 256);
        assert!(note.frontmatter.warning.is_some());
    }
}
