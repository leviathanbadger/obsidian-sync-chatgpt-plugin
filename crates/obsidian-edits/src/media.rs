//! Only literal raster references and canonical YouTube players may be embedded.
//! The planner has no filesystem. Its caller must verify the actual bytes.
use crate::{Result, document::inert, edit::Input};
use obsidian_vaults::image_type;
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::collections::BTreeMap;

const MAX_DATA: usize = 16 * 1024;
const INVALID: &str = "Use an existing vault raster, base64 image data URI up to 16 KiB, or a permitted remote raster or YouTube embed with review enabled";

pub(crate) fn youtube(target: &str) -> Option<&str> {
    let id = target
        .strip_prefix("https://www.youtube.com/watch?v=")
        .or_else(|| target.strip_prefix("https://youtu.be/"))?;
    (id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(id)
}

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
    if !wiki
        && (youtube(target).is_some()
            || obsidian_vaults::write_policy::remote_image_origin(target).is_some())
    {
        return true;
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

/// Provider-neutral edit detection. Never pass arbitrary video URLs to a provider.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Media {
    /// Policy probe only. Unapproved existing rows must remain protected.
    ExistingRemoteOrigin(String),
    Image(String),
    Youtube {
        id: String,
        embedded: bool,
    },
}

#[derive(Default)]
pub struct Changes(BTreeMap<(usize, Media, String), usize>);

impl Changes {
    pub fn capture(input: &Input, stable_ids: bool) -> Self {
        let mut changes = Self::default();
        let row = |line| if stable_ids { input.doc.id(line) } else { 0 };
        let mut embeds = BTreeMap::new();
        // An updated caption or size is still an edit to the embed, even
        // when both revisions point to the same underlying asset. Ignore
        // unrelated changes to the surrounding line.
        let text = std::cell::OnceCell::new();
        for link in input.note.links.iter().filter(|link| link.embed) {
            let key = if link.image_index.is_some() {
                Media::Image(link.target.to_string())
            } else if let Some(id) = youtube(&link.target) {
                *embeds.entry((link.lines.start, id)).or_insert(0usize) += 1;
                Media::Youtube {
                    id: id.into(),
                    embedded: true,
                }
            } else {
                continue;
            };
            let markup = &text.get_or_init(|| input.doc.render())[link.source.clone()];
            *changes
                .0
                .entry((row(link.lines.start), key, markup.into()))
                .or_default() += 1;
        }
        for video in &input.note.videos {
            let id = video.id.id();
            if let Some(n) = embeds.get_mut(&(video.lines.start, id))
                && *n > 0
            {
                *n -= 1;
                continue;
            }
            let key = Media::Youtube {
                id: id.into(),
                embedded: false,
            };
            *changes
                .0
                .entry((row(video.lines.start), key, String::new()))
                .or_default() += 1;
        }
        changes
    }

    pub fn verify(
        &self,
        after: Self,
        mut validate: impl FnMut(&Media) -> Result<()>,
    ) -> Result<()> {
        for (key, count) in after.0 {
            if count > self.0.get(&key).copied().unwrap_or(0) {
                validate(&key.1)?;
            }
        }
        Ok(())
    }
}
