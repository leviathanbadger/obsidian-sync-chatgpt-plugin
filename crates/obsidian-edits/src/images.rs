//! Only literal, single-line inline and wiki image references can be added.
//! The planner has no filesystem. Its caller must verify the actual bytes.
use crate::{Result, document::inert, edit::Input};
use obsidian_vaults::image_type;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::collections::BTreeMap;

const MAX_DATA: usize = 16 * 1024;
const INVALID: &str = "Use an existing vault raster image or a base64 image data URI up to 16 KiB";

pub fn literal(raw: &str, target: &str) -> bool {
    if target.is_empty()
        || target.trim() != target
        || raw.contains(['\r', '\n', '\\', '&', '<', '>'])
    {
        return false;
    }
    let wiki = raw.starts_with("![[");
    let Some(label) = (if wiki {
        raw.strip_prefix("![[")
            .and_then(|s| s.strip_suffix("]]"))
            .and_then(|s| s.strip_prefix(target))
            .and_then(|s| {
                if s.is_empty() {
                    Some("")
                } else {
                    s.strip_prefix('|')
                }
            })
    } else {
        raw.strip_prefix("![")
            .and_then(|s| s.strip_suffix(')'))
            .and_then(|s| s.strip_suffix(target))
            .and_then(|s| s.strip_suffix("]("))
    }) else {
        return false;
    };
    if label.contains(['[', ']', '|']) || inert(label).is_err() {
        return false;
    }
    if let Some(data) = target.strip_prefix("data:") {
        return !wiki
            && target.len() <= MAX_DATA
            && data.split_once(";base64,").is_some_and(|(mime, encoded)| {
                matches!(
                    mime,
                    "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                ) && !encoded.is_empty()
                    && encoded
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            });
    }
    // Permit encoded spaces. Reject all other escapes, entities, fragments,
    // schemes, absolute paths and query strings before path resolution.
    !target.starts_with('/')
        && !target.contains(['#', '?', ':', '[', ']', '|'])
        && !target.replace("%20", " ").contains('%')
        && inert(target).is_ok()
        && image_type(target).is_some()
}

/// Preserve the ordinary 4 KiB text budget, excluding bounded data payloads.
pub fn body_text(text: &str) -> Result<usize> {
    if !text.contains("![") {
        inert(text)?;
        return Ok(text.len());
    }
    let mut size = text.len();
    let text = text.trim_start_matches([' ', '\t']);
    let mut at = 0;
    for (event, span) in Parser::new_ext(text, Options::ENABLE_WIKILINKS).into_offset_iter() {
        if let Event::Start(Tag::Image { dest_url, .. }) = event {
            if span.start < at || !literal(&text[span.clone()], &dest_url) {
                return Err(INVALID);
            }
            inert(&text[at..span.start])?;
            if dest_url.starts_with("data:") {
                size -= dest_url.len();
            }
            at = span.end;
        }
    }
    inert(&text[at..])?;
    Ok(size)
}

#[derive(Default)]
pub struct Images(BTreeMap<(usize, String), usize>);

impl Images {
    pub fn capture(input: &Input, stable_ids: bool) -> Self {
        let mut images = Self::default();
        for image in &input.note.images {
            let id = if stable_ids {
                input.doc.id(image.lines.start)
            } else {
                0
            };
            *images.0.entry((id, image.target.to_string())).or_default() += 1;
        }
        images
    }

    pub fn verify(&self, after: Self, mut validate: impl FnMut(&str) -> Result<()>) -> Result<()> {
        for (key, count) in after.0 {
            if count > self.0.get(&key).copied().unwrap_or(0) {
                validate(&key.1)?;
            }
        }
        Ok(())
    }
}
