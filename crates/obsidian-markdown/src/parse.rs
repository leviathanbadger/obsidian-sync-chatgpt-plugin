use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::{Block, Heading, Image, Lines, Structure};

fn wiki_image(target: &str) -> bool {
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
        let mut result = Self::default();
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            result.starts.push(offset);
            offset += line.len();
        }
        let options = Options::ENABLE_WIKILINKS
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
            | Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_MATH;
        let mut stack: Vec<usize> = Vec::new();
        let mut title = None;
        let mut comment = false;
        let mut literal = false;
        let mut blocks = Vec::new();
        let mut previous = None;
        for (event, span) in Parser::new_ext(text, options).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(_)) => {
                    literal = true;
                    if !comment && blocks.is_empty() {
                        previous = Some(result.line_at(span.start));
                    }
                }
                Event::Start(Tag::MetadataBlock(_)) => literal = true,
                Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => literal = false,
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
                    if let Some(i) = title.take() {
                        result.headings[i].title = result.headings[i].title.trim().to_owned();
                    }
                }
                Event::Start(
                    Tag::Paragraph | Tag::Item | Tag::List(_) | Tag::BlockQuote(_) | Tag::Table(_),
                ) => {
                    blocks.push(result.line_at(span.start));
                }
                Event::End(
                    TagEnd::Paragraph
                    | TagEnd::Item
                    | TagEnd::List(_)
                    | TagEnd::BlockQuote(_)
                    | TagEnd::Table,
                ) => {
                    let start = blocks.pop();
                    if blocks.is_empty() && !comment {
                        previous = start;
                    }
                }
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    ..
                }) if !comment => {
                    let wiki = matches!(link_type, LinkType::WikiLink { .. });
                    let target = dest_url.trim();
                    if !target.is_empty() && (!wiki || wiki_image(target)) {
                        result.images.push(Image {
                            target: target.to_owned(),
                            wiki,
                            lines: Lines {
                                start: result.line_at(span.start),
                                end: result.line_at(span.end - 1),
                            },
                            source: span,
                        });
                    }
                }
                Event::Text(value) => {
                    // Inline code, HTML comments, math and fences never enter here.
                    for (part, segment) in value.split("%%").enumerate() {
                        if part > 0 {
                            comment = !comment;
                        }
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
                            if prefix.trim().is_empty() && first == line {
                                first = previous.unwrap_or(line);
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
                Event::Code(value) | Event::InlineMath(value) if !comment => {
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
        result
    }
}
