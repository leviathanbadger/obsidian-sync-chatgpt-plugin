use std::collections::BTreeMap;

use base64::prelude::*;
use obsidian_markdown::Image;
use obsidian_vaults::{FileStamp, MAX_IMAGE_BYTES, Vault, image_type};
use percent_encoding::{percent_decode, percent_decode_str};
use url::Url;

pub struct Picture {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Picture {
    pub fn read(vault: &Vault, path: &str) -> Option<Self> {
        Self::checked(image_type(path)?, vault.read_image_bytes(path).ok()?)
    }

    fn checked(declared: &str, bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return None;
        }
        let mime = match bytes.as_slice() {
            [137, 80, 78, 71, 13, 10, 26, 10, ..] => "image/png",
            [255, 216, 255, ..] => "image/jpeg",
            [71, 73, 70, 56, 55 | 57, 97, ..] => "image/gif",
            [82, 73, 70, 70, _, _, _, _, 87, 69, 66, 80, ..] => "image/webp",
            _ => return None,
        };
        declared
            .eq_ignore_ascii_case(mime)
            .then_some(Self { mime, bytes })
    }

    fn inline(data: &str) -> Option<Self> {
        let (header, body) = data.split_once(',')?;
        let mut fields = header.split(';');
        let mime = fields.next()?;
        let raw = percent_decode(body.as_bytes()).collect::<Vec<_>>();
        let bytes = if fields.any(|s| s.eq_ignore_ascii_case("base64")) {
            BASE64_STANDARD
                .decode(&raw)
                .or_else(|_| BASE64_STANDARD_NO_PAD.decode(&raw))
                .ok()?
        } else {
            raw
        };
        Self::checked(mime, bytes)
    }

    pub fn base64(&self) -> String {
        BASE64_STANDARD.encode(&self.bytes)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Source {
    Local(String, FileStamp),
    Data(std::sync::Arc<str>),
    Remote(String),
}

impl Source {
    pub fn resolve(note: &str, image: &Image, files: &BTreeMap<String, FileStamp>) -> Option<Self> {
        let target = image.target.as_ref();
        if let Some((scheme, rest)) = target.split_once(':') {
            if scheme.eq_ignore_ascii_case("data") {
                return Some(Self::Data(image.target.clone()));
            }
            // Pass the URL through as image_url. Never issue an HTTP request to it here.
            if !rest.starts_with("//") || target.len() > 8192 {
                return None;
            }
            let mut url = Url::parse(target).ok()?;
            if !matches!(url.scheme(), "https" | "http")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            url.set_fragment(None);
            return Some(Self::Remote(url.into()));
        }
        let path = percent_decode_str(target.split(['?', '#']).next()?)
            .decode_utf8()
            .ok()?;
        if path.starts_with("//") || path.contains(['\\', ':', '\0']) {
            return None;
        }
        let mut parts = Vec::new();
        if !path.starts_with('/')
            && let Some((parent, _)) = note.rsplit_once('/')
        {
            parts.extend(parent.split('/'));
        }
        for part in path.trim_start_matches('/').split('/') {
            match part {
                "." => (),
                ".." => {
                    parts.pop()?;
                }
                "" => return None,
                name if name.starts_with('.') => return None,
                name => parts.push(name),
            }
        }
        let local = parts.join("/");
        if !obsidian_vaults::visible_path(&local) {
            return None;
        }
        let exact = |s: &str| files.get(s).map(|&stamp| Self::Local(s.into(), stamp));
        if let Some(found) = exact(&local) {
            return Some(found);
        }
        if path.starts_with(['.', '/']) {
            return None;
        }
        if let Some(found) = exact(&path) {
            return Some(found);
        }
        // Obsidian shortest-path links can omit the attachment folder.
        let suffix = format!("/{path}");
        let mut candidates = files.iter().filter(|(p, _)| p.ends_with(&suffix));
        let (name, stamp) = candidates.next()?;
        candidates
            .next()
            .is_none()
            .then(|| Self::Local(name.clone(), *stamp))
    }

    pub fn picture(&self, vault: &Vault) -> Option<Picture> {
        match self {
            Self::Local(path, _) => Picture::read(vault, path),
            Self::Data(url) => Picture::inline(url.split_once(':')?.1),
            Self::Remote(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_markdown::Structure;
    use obsidian_vaults::Vaults;
    use std::fs;

    #[test]
    fn references_are_confined_and_ambiguous_short_links_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("A");
        for path in [".obsidian", "Art", "Other"] {
            fs::create_dir_all(root.join(path)).unwrap()
        }
        for path in [
            "Art/a b.PNG",
            "Art/a.png",
            "Other/a.png",
            ".obsidian/x.png",
            "fake.png",
        ] {
            fs::write(
                root.join(path),
                if path == "fake.png" {
                    b"text".as_slice()
                } else {
                    b"\x89PNG\r\n\x1a\n"
                },
            )
            .unwrap();
        }
        let vaults = Vaults::new(vec!["A".into()])
            .unwrap()
            .mount(tmp.path())
            .unwrap();
        let v = &vaults["A"];
        let files = v.snapshot().images;
        let resolve = |target: &str| {
            let structure = Structure::parse(&format!("![]({target})"));
            Source::resolve("Folder/Test.md", &structure.images[0], &files)
        };
        for good in [
            "../Art/a%20b.PNG",
            "/Art/a.png",
            "a%20b.PNG",
            "data:image/png;base64,iVBORw0KGgo=",
            "data:image/png,%89PNG%0D%0A%1A%0A",
        ] {
            assert_eq!(resolve(good).unwrap().picture(v).unwrap().mime, "image/png");
        }
        for bad in [
            "../../Art/a.png",
            "%2e%2e/../Art/a.png",
            "a.png",
            "../.obsidian/x.png",
            "file:///Art/a.png",
            "fake.png",
            "data:image/jpeg;base64,iVBORw0KGgo=",
            "https://user:secret@example.org/a",
        ] {
            assert!(resolve(bad).and_then(|s| s.picture(v)).is_none());
        }
        for url in ["http://example.org/image", "https://example.org/image?q=1"] {
            assert!(matches!(resolve(url),Some(Source::Remote(s)) if s==url));
        }
        assert!(Picture::read(v, ".obsidian/x.png").is_none());
        assert!(Picture::read(v, "../Art/a.png").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("Art/a.png"), root.join("link.png")).unwrap();
            assert!(Picture::read(v, "link.png").is_none());
        }
    }
}
