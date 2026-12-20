//! Recognize video destinations without retaining raw URLs as provider keys.
use crate::Lines;

const MAX_URL: usize = 4096;

#[derive(Debug)]
pub struct Video {
    pub id: VideoId,
    pub lines: Lines,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VideoId {
    Youtube(String),
}

impl VideoId {
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Youtube(_) => "youtube",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Youtube(id) => id,
        }
    }

    pub(crate) fn parse(target: &str) -> Option<Self> {
        if target.len() > MAX_URL
            || !target.contains("://")
            || target.contains(['\\', '\r', '\n', '\t'])
        {
            return None;
        }
        let url = url::Url::parse(target).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        Self::youtube(&url)
    }

    fn youtube(url: &url::Url) -> Option<Self> {
        let host = url.host_str()?;
        let path = url.path().trim_end_matches('/');
        let id = match host {
            "youtu.be" => path.strip_prefix('/')?.to_owned(),
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
                if path == "/watch" =>
            {
                let mut ids = url.query_pairs().filter(|(k, _)| k == "v");
                let id = ids.next()?.1.into_owned();
                if ids.next().is_some() {
                    return None;
                }
                id
            }
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
                ["/embed/", "/shorts/", "/live/"]
                    .iter()
                    .find_map(|prefix| path.strip_prefix(prefix))?
                    .to_owned()
            }
            "youtube-nocookie.com" | "www.youtube-nocookie.com" => {
                path.strip_prefix("/embed/")?.to_owned()
            }
            _ => return None,
        };
        (id.len() == 11
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
        .then_some(Self::Youtube(id))
    }
}

/// Only look for a scheme in visible prose. Read the destination from the
/// source because Markdown can split a single ID into text events at '_'.
pub(super) fn bare<'a>(
    text: &'a str,
    offset: usize,
    segment: &'a str,
) -> impl Iterator<Item = VideoId> + 'a {
    segment.match_indices("://").filter_map(move |(colon, _)| {
        let prefix = &segment[..colon];
        let scheme = if prefix.ends_with(['s', 'S']) {
            "https"
        } else {
            "http"
        };
        let at = colon.checked_sub(scheme.len())?;
        if !prefix.get(at..)?.eq_ignore_ascii_case(scheme) {
            return None;
        }
        let start = offset + at;
        let before = text.get(..start)?;
        if before
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace() && !"([{\"'“‘>*~|\u{feff}".contains(c))
        {
            return None;
        }
        let rest = &text[start..];
        // One extra UTF-8 character distinguishes long URLs from complete ones.
        let window = &rest[..rest.floor_char_boundary(MAX_URL + 4)];
        let target = window
            .split(|c: char| c.is_whitespace() || "<>\"'“”‘’()[]{}*~|".contains(c))
            .next()?
            .split("%%")
            .next()?;
        if target.len() > MAX_URL {
            return None;
        }
        VideoId::parse(target.trim_end_matches(['.', ',', ';', ':', '!', '?']))
    })
}

pub(super) fn opening_tag<'a>(html: &'a str, tag: &str) -> Option<&'a str> {
    let html = html.trim_start();
    if !html.get(..tag.len())?.eq_ignore_ascii_case(tag) {
        return None;
    }
    let rest = &html[tag.len()..];
    (rest.starts_with(char::is_whitespace) || rest.starts_with('>')).then_some(rest)
}

/// Skip whole quoted values so a title or data-src cannot supply a URL.
pub(super) fn attribute(mut rest: &str, key: &str) -> Option<VideoId> {
    let mut video = None;
    loop {
        if rest.starts_with('>') || rest.starts_with("/>") {
            return video;
        }
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        rest = rest.trim_start();
        let end =
            rest.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | ':'))?;
        if end == 0 {
            return rest.starts_with('>').then_some(video).flatten();
        }
        let name = &rest[..end];
        rest = &rest[end..];
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, tail) = value[1..].split_once(quote)?;
        if name.eq_ignore_ascii_case(key) {
            if video.is_some() {
                return None;
            }
            video = Some(VideoId::parse(&value.replace("&amp;", "&"))?);
        }
        rest = tail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Structure;

    #[test]
    fn recognizes_links_and_embeds_and_keeps_video_slots_out_of_image_analysis() {
        let note = Structure::parse(concat!(
            "![](https://youtu.be/aBc_1234-XY?t=7)\n",
            "![[https://www.youtube.com/watch?list=ignore&v=aBc_1234-XY|400]]\n",
            "[ordinary](https://youtu.be/aBc_1234-XY) ![](x.png)\n",
            "~~~\n![](https://youtu.be/aBc_1234-XY)\n~~~\n",
            "%%\n![](https://youtu.be/aBc_1234-XY)\n%%\n\n",
            "<iframe width=\"500\" src='https://www.youtube-nocookie.com/embed/aBc_1234-XY?start=25' allowfullscreen></iframe>\n"
        ));
        assert_eq!(note.images.len(), 1);
        assert_eq!(
            note.videos
                .iter()
                .map(|v| v.lines.start)
                .collect::<Vec<_>>(),
            [1, 2, 3, 11]
        );
        assert!(note.videos.iter().all(|v| v.id.id() == "aBc_1234-XY"));
    }

    #[test]
    fn recognizes_video_links_in_source_order_without_counting_display_text() {
        let note = Structure::parse(concat!(
            "[watch](https://youtube.com/watch?v=aBc_1234-XY&t=3)\n",
            "<https://youtu.be/aBc_1234-XY> [[https://youtu.be/aBc_1234-XY|alias]]\n",
            "See (https://youtu.be/aBc_1234-XY), then **HTTPS://YOUTU.BE/aBc_1234-XY**.\n",
            "[https://youtu.be/bad_1234-XY][tutorial]\n",
            "<a href='https://www.youtube.com/watch?list=test&amp;v=aBc_1234-XY'>https://youtu.be/bad_1234-XY</a>\n",
            "%% hidden %% https://youtu.be/aBc_1234-XY.\n\n",
            "[tutorial]: https://youtube.com/shorts/aBc_1234-XY\n"
        ));
        assert_eq!(
            note.videos
                .iter()
                .map(|v| v.lines.start)
                .collect::<Vec<_>>(),
            [1, 2, 2, 3, 3, 4, 5, 6]
        );
        assert!(note.videos.iter().all(|v| v.id.id() == "aBc_1234-XY"));
        assert!(note.images.is_empty());
        assert_eq!(note.links[0].label.as_deref(), Some("watch"));
        assert!(note.links.iter().all(|link| !link.embed));
    }

    #[test]
    fn ignores_inert_text_misleading_labels_and_nested_urls() {
        for source in [
            "---\nurl: https://youtu.be/aBc_1234-XY\n---\n",
            "~~~\nhttps://youtu.be/aBc_1234-XY\n~~~",
            "`https://youtu.be/aBc_1234-XY`",
            "%% https://youtu.be/aBc_1234-XY %%",
            "<!-- https://youtu.be/aBc_1234-XY -->",
            "[https://youtu.be/aBc_1234-XY](https://example.org)",
            "![https://youtu.be/aBc_1234-XY](poster.png)",
            "<a data-href='https://youtu.be/aBc_1234-XY'>https://youtu.be/aBc_1234-XY</a>",
            "[unused]: https://youtu.be/aBc_1234-XY",
            "https://example.org/?next=https://youtu.be/aBc_1234-XY",
            "abchttps://youtu.be/aBc_1234-XY",
            "https://youtu.be/aBc_1234-XY_longer",
            "https://youtube.com/watch?v=aBc_1234-XY&v=bad_1234-XY",
        ] {
            assert!(Structure::parse(source).videos.is_empty(), "{source}");
        }
    }

    #[test]
    fn ignores_iframes_inside_raw_comments_and_script_blocks() {
        for (open, close) in [
            ("<!--", "-->"),
            ("<script>", "</script>"),
            ("<pre>", "</pre>"),
        ] {
            let note = Structure::parse(&format!(
                "{open}\n<iframe src='https://youtu.be/aBc_1234-XY'></iframe>\n{close}"
            ));
            assert!(note.videos.is_empty(), "{open}");
        }
    }

    #[test]
    fn requires_exact_hosts_and_one_well_formed_identifier() {
        for path in ["shorts", "live", "embed"] {
            assert!(VideoId::parse(&format!("https://m.youtube.com/{path}/aBc_1234-XY")).is_some());
        }
        for url in [
            "https://www.youtube.com.evil.test/embed/aBc_1234-XY",
            "https://youtu.be/abc",
            "https://user@youtu.be/aBc_1234-XY",
            "https://youtu.be/aBc_1234-XY/other",
            "https://youtube.com/watch?v=aBc_1234-XY&v=aBc_1234-XY",
            "file://youtu.be/aBc_1234-XY",
            "https://youtu.be/aBc_1234-XY%26id=abc",
            "https://youtube.com/playlist?list=aBc_1234-XY",
        ] {
            assert!(VideoId::parse(url).is_none());
        }
        assert!(attribute(" data-src='https://youtu.be/aBc_1234-XY'>", "src").is_none());
    }
}
