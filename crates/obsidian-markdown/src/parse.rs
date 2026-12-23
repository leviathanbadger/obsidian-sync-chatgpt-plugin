use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::{Block, Heading, Image, Lines, Link, Structure};
use std::{collections::HashSet, ops::Range, sync::Arc};

fn dataview(event: &Event<'_>) -> bool {
    match event {
        Event::Code(code) => {
            let code = code.trim_start();
            code.starts_with('=') || code.starts_with("$=")
        }
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
            info.split_whitespace().next().is_some_and(|lang| {
                lang.eq_ignore_ascii_case("dataview") || lang.eq_ignore_ascii_case("dataviewjs")
            })
        }
        _ => false,
    }
}

fn data_url(text: &str, span: Range<usize>, target: &str) -> Option<Range<usize>> {
    if !target.get(..5)?.eq_ignore_ascii_case("data:") {
        return None;
    }
    // Keep the alt text and title. Fall back to hiding the markup if
    // Markdown unescaping changed the destination's source spelling.
    Some(match text[span.clone()].find(target) {
        Some(i) => span.start + i..span.start + i + target.len(),
        None => span,
    })
}

fn wiki_image(target: &str) -> bool {
    if let Some((scheme, _)) = target.split_once(':')
        && ["http", "https", "data"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return true;
    }
    let path = target.split(['?', '#']).next().unwrap_or_default();
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "bmp"
                | "svg"
                | "avif"
                | "heic"
                | "tif"
                | "tiff"
        )
    })
}

fn marker(text: &str) -> Option<&str> {
    let id = text.trim_end().rsplit_once('^')?.1;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(id)
}

impl Structure {
    pub fn parse(text: &str) -> Self {
        let mut result = Self {
            starts: crate::line_starts(text).collect(),
            ..Self::default()
        };
        // Ignore a UTF-8 signature for parsing, but keep all ranges relative
        // to the original bytes returned by read_file and hashed for revisions.
        let markdown = text.strip_prefix('\u{feff}').unwrap_or(text);
        let (frontmatter, body) = crate::Frontmatter::split(markdown);
        result.frontmatter = frontmatter;
        let markdown = &markdown[body..];
        let offset = text.len() - markdown.len();
        result.body_start = offset;
        result.collect_property_tags();
        if !result.tags.is_empty() && markdown.contains('[') {
            result.property_tags.extend(result.tags.iter().cloned());
        }
        let mut link_depth = 0usize;
        let mut hidden_target = None;
        let mut labels = Vec::<Option<usize>>::new();
        // A single large reference definition may be embedded thousands of times.
        let mut destinations = HashSet::<Arc<str>>::new();
        let options = Options::ENABLE_WIKILINKS
            | Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_MATH;
        let mut stack: Vec<usize> = Vec::new();
        let mut title = None;
        let mut comment = false;
        let mut literal = false;
        let mut video_block = false;
        let mut anchor = false;
        let mut blocks = Vec::new();
        // Each open list item remembers the nearest enclosing checkbox, even
        // when a plain list item separates a parent from its subtasks.
        let mut task_stack = Vec::new();
        let mut previous = None;
        let mut visible_block = false;
        let parser = Parser::new_ext(markdown, options);
        for (_, def) in parser.reference_definitions().iter() {
            let span = def.span.start + offset..def.span.end + offset;
            result.reference_definitions.push(span.clone());
            result.data_urls.extend(data_url(text, span, &def.dest));
        }
        for (event, range) in parser.into_offset_iter() {
            let span = range.start + offset..range.end + offset;
            if blocks.is_empty() && !comment && !span.is_empty() {
                use crate::catalog::Kind;
                let kind = match event {
                    Event::Start(Tag::Paragraph) => Some(Kind::Paragraph),
                    Event::Start(Tag::CodeBlock(_)) => Some(Kind::Code),
                    Event::Start(
                        Tag::List(_) | Tag::Table(_) | Tag::HtmlBlock | Tag::BlockQuote(_),
                    )
                    | Event::Rule => Some(Kind::Other),
                    _ => None,
                };
                if let Some(kind) = kind {
                    result.body_blocks.push((
                        kind,
                        Lines {
                            start: result.line_at(span.start),
                            end: result.line_at(span.end - 1),
                        },
                    ));
                }
            }
            if dataview(&event) {
                result.dataview.push(span.clone());
            }
            let embed = matches!(event, Event::Start(Tag::Image { .. }));
            match &event {
                Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                    link_depth += 1;
                    labels.push(None);
                }
                Event::End(TagEnd::Link | TagEnd::Image) => {
                    link_depth -= 1;
                    labels.pop();
                }
                _ => {}
            }
            if let Some(depth) = hidden_target {
                if link_depth < depth {
                    hidden_target = None;
                }
                continue;
            }
            if let Some(&Some(i)) = labels.last() {
                let part = match &event {
                    Event::Text(s) | Event::Code(s) => s.as_ref(),
                    Event::SoftBreak | Event::HardBreak => " ",
                    _ => "",
                };
                if !part.is_empty() {
                    let name = result.links[i].label.get_or_insert_default();
                    name.push_str(&part[..part.floor_char_boundary(512 - name.len().min(512))]);
                }
            }
            match event {
                Event::Start(Tag::CodeBlock(_)) => {
                    literal = true;
                    visible_block |= !comment;
                    if !comment && blocks.is_empty() {
                        previous = Some(result.line_at(span.start));
                    }
                }
                Event::End(TagEnd::CodeBlock) => literal = false,
                _ if literal => {}
                Event::Start(Tag::Heading { level, .. }) if !comment => {
                    previous = None;
                    let level = level as u8;
                    let start = result.line_at(span.start);
                    while let Some(&i) =
                        stack.last().filter(|&&i| result.headings[i].level >= level)
                    {
                        result.headings[i].lines.end = start - 1;
                        stack.pop();
                    }
                    let index = result.headings.len();
                    result.headings.push(Heading {
                        title: String::new(),
                        title_end: result.line_at(span.end - 1),
                        level,
                        lines: Lines {
                            start,
                            end: result.line_count(),
                        },
                        parent: stack.last().copied(),
                    });
                    stack.push(index);
                    title = Some(index);
                }
                Event::End(TagEnd::Heading(_)) => {
                    anchor = false;
                    if let Some(i) = title.take() {
                        result.headings[i].title = result.headings[i].title.trim().to_owned();
                    }
                }
                Event::Start(
                    Tag::Paragraph | Tag::Item | Tag::List(_) | Tag::BlockQuote(_) | Tag::Table(_),
                ) => {
                    if blocks.is_empty() {
                        visible_block = false;
                    }
                    // pulldown-cmark subtracts indentation columns from byte offsets.
                    // With tabs a list span can include a quote prefix or even the
                    // previous newline. Locate the marker before resolving its line.
                    let start = if matches!(event, Event::Start(Tag::List(_) | Tag::Item)) {
                        span.end
                            - text[span.clone()]
                                .trim_start_matches([' ', '\t', '\r', '\n', '>'])
                                .len()
                    } else {
                        span.start
                    };
                    let line = result.line_at(start);
                    if matches!(event, Event::Start(Tag::Item)) {
                        let parent = task_stack.last().copied().flatten();
                        let task = if comment {
                            None
                        } else {
                            result.collect_task(text, start..span.end, line, parent)
                        };
                        task_stack.push(task.or(parent));
                    }
                    blocks.push(line);
                }
                Event::End(
                    TagEnd::Paragraph
                    | TagEnd::Item
                    | TagEnd::List(_)
                    | TagEnd::BlockQuote(_)
                    | TagEnd::Table,
                ) => {
                    anchor = false;
                    if matches!(event, Event::End(TagEnd::Item)) {
                        task_stack.pop();
                    }
                    let start = blocks.pop();
                    if blocks.is_empty() && visible_block {
                        previous = start;
                    }
                }
                Event::Start(
                    Tag::Link {
                        link_type,
                        dest_url,
                        ..
                    }
                    | Tag::Image {
                        link_type,
                        dest_url,
                        ..
                    },
                ) => {
                    let wiki = matches!(link_type, LinkType::WikiLink { .. });
                    // In table cells the separator in ![[map.png\|200]] is
                    // escaped. The parser includes the escape in the target.
                    let target = match link_type {
                        LinkType::WikiLink { has_pothole: true } => {
                            dest_url.strip_suffix('\\').unwrap_or(&dest_url)
                        }
                        _ => &dest_url,
                    }
                    .trim();
                    // Comments suppress analysis, but the raw note still participates
                    // in text search. Redact image payloads there as well.
                    if (wiki || link_type == LinkType::Inline)
                        && let Some(range) = data_url(text, span.clone(), target)
                    {
                        result.data_urls.push(range);
                        if matches!(link_type, LinkType::WikiLink { has_pothole: false }) {
                            // The parser repeats a bare wiki target as its display text.
                            hidden_target = Some(link_depth);
                        }
                    }
                    if comment {
                        continue;
                    }
                    visible_block = true;
                    if !target.is_empty() {
                        let video = if embed || (!anchor && link_depth == 1) {
                            crate::VideoId::parse(target)
                        } else {
                            None
                        };
                        let is_image = embed && video.is_none() && (!wiki || wiki_image(target));
                        let target = if let Some(old) = destinations.get(target) {
                            old.clone()
                        } else {
                            let new = Arc::<str>::from(target);
                            destinations.insert(new.clone());
                            new
                        };
                        let lines = Lines {
                            start: result.line_at(span.start),
                            end: result.line_at(span.end - 1),
                        };
                        if !matches!(
                            link_type,
                            LinkType::WikiLink { has_pothole: false }
                                | LinkType::Autolink
                                | LinkType::Email
                        ) {
                            *labels.last_mut().unwrap() = Some(result.links.len());
                        }
                        if let Some(id) = video {
                            result.videos.push(crate::Video { id, lines });
                        }
                        result.links.push(Link {
                            target: target.clone(),
                            label: None,
                            wiki,
                            embed,
                            lines,
                            source: span.clone(),
                            image_index: is_image.then_some(result.images.len()),
                        });
                        if is_image {
                            result.images.push(Image {
                                target,
                                wiki,
                                lines,
                                source: span,
                            });
                        }
                    }
                }
                // pulldown emits one Html event per line, even inside comments,
                // scripts and preformatted blocks. Only accept standalone video
                // tags from the beginning of a block.
                Event::Start(Tag::HtmlBlock) => video_block = true,
                Event::End(TagEnd::HtmlBlock | TagEnd::TableCell) => anchor = false,
                Event::Html(_) if !video_block => {}
                Event::Html(html) | Event::InlineHtml(html) if !comment => {
                    let id = if let Some(attrs) = crate::video::opening_tag(&html, "<iframe") {
                        crate::video::attribute(attrs, "src")
                    } else if let Some(attrs) = crate::video::opening_tag(&html, "<a") {
                        anchor = true;
                        crate::video::attribute(attrs, "href").filter(|_| link_depth == 0)
                    } else {
                        if html.trim().eq_ignore_ascii_case("</a>") {
                            anchor = false;
                        }
                        None
                    };
                    if let Some(id) = id {
                        let line = result.line_at(span.start);
                        result.videos.push(crate::Video {
                            id,
                            lines: Lines {
                                start: line,
                                end: line,
                            },
                        });
                    } else {
                        video_block = false;
                    }
                }
                Event::Text(value) => {
                    // Inline code, HTML comments, math and fences never enter here.
                    // A backslash escape starts a text event just after the slash.
                    // Keep the escaped percent literal in both views of this event.
                    let escaped = value.starts_with("%%")
                        && text[..span.start]
                            .bytes()
                            .rev()
                            .take_while(|&b| b == b'\\')
                            .count()
                            % 2
                            == 1;
                    let skip = usize::from(escaped);
                    if link_depth == 0 {
                        result.collect_inline_tags(text, span.start + skip..span.end, comment);
                    }
                    if escaped
                        && !comment
                        && let Some(i) = title
                    {
                        result.headings[i].title.push('%');
                    }
                    let mut offset = span.start + skip;
                    for (part, segment) in value[skip..].split("%%").enumerate() {
                        if part > 0 {
                            comment = !comment;
                            offset += 2;
                        }
                        if !comment && !anchor && link_depth == 0 && segment.contains("://") {
                            let line = result.line_at(offset);
                            let lines = Lines {
                                start: line,
                                end: line,
                            };
                            result.videos.extend(
                                crate::video::bare(text, offset, segment)
                                    .map(|id| crate::Video { id, lines }),
                            );
                        }
                        offset += segment.len();
                        if !comment
                            && link_depth == 0
                            && let Some(task) = result.tasks.last_mut()
                            && span.start < task.body.end
                        {
                            task.dates.collect(segment);
                        }
                        visible_block |= !comment && !segment.trim().is_empty();
                        if !comment && let Some(i) = title {
                            result.headings[i].title.push_str(segment);
                        }
                    }
                    if !comment
                        && title.is_none()
                        && let Some(id) = marker(&text[span.clone()])
                    {
                        let line = result.line_at(span.end - 1);
                        let start = result.starts[line - 1];
                        let end = result.starts.get(line).copied().unwrap_or(text.len());
                        // Only the final text event can label this line. Earlier
                        // events may contain the same marker before inline markup.
                        if text[span.end..end].trim().is_empty()
                            && let Some((prefix, _)) = text[start..span.end].rsplit_once('^')
                            && (prefix.is_empty() || prefix.ends_with(char::is_whitespace))
                        {
                            let mut first = blocks.last().copied().unwrap_or(line);
                            if prefix.trim_start_matches('\u{feff}').trim().is_empty()
                                && first == line
                            {
                                first = previous.unwrap_or(line);
                            }
                            // Consecutive labeled lines can share one Markdown
                            // paragraph. Never return the earlier block again.
                            if let Some(last) = result.blocks.last() {
                                first = first.max(last.lines.end + 1).min(line);
                            }
                            result.blocks.push(Block {
                                id: id.to_owned(),
                                lines: Lines {
                                    start: first,
                                    end: line,
                                },
                            });
                        }
                    }
                }
                Event::Code(value) | Event::InlineMath(value) | Event::DisplayMath(value)
                    if !comment =>
                {
                    visible_block = true;
                    if let Some(i) = title {
                        result.headings[i].title.push_str(&value);
                    }
                }
                Event::SoftBreak | Event::HardBreak if !comment => {
                    if let Some(i) = title {
                        result.headings[i].title.push(' ');
                    }
                }
                _ => {}
            }
        }
        result.data_urls.sort_unstable_by_key(|range| range.start);
        result
    }
}
