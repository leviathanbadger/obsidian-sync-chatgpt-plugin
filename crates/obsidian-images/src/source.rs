use std::collections::BTreeMap;

use base64::prelude::*;
use obsidian_markdown::Image;
use obsidian_vaults::{FileStamp, LinkPath, MAX_IMAGE_BYTES, Vault, VaultError, image_type};
use percent_encoding::{percent_decode, percent_decode_str};
use url::Url;

pub struct Picture {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Picture {
    pub fn metadata(&self) -> Result<crate::ImageMetadata, &'static str> {
        crate::ImageMetadata::inspect(self.mime, &self.bytes)
    }

    pub fn read(vault: &Vault, path: &str) -> Option<Self> {
        Self::checked(image_type(path)?, vault.read_image_bytes(path).ok()?)
    }

    pub fn validated(declared: &str, bytes: Vec<u8>) -> Option<Self> {
        let picture = Self::checked(declared, bytes)?;
        obsidian_raster::decode(picture.mime, &picture.bytes).ok()?;
        Some(picture)
    }

    pub(crate) fn checked(declared: &str, bytes: Vec<u8>) -> Option<Self> {
        let picture = Self::from_bytes(bytes)?;
        declared
            .eq_ignore_ascii_case(picture.mime)
            .then_some(picture)
    }

    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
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
        Some(Self { mime, bytes })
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

    /// A live read must not rely on a stale attachment catalogue. Try the
    /// explicit paths first. Only a missing short name requires a vault walk.
    pub fn read_embed(
        vault: &Vault,
        note: &str,
        image: &Image,
        fetch: impl FnOnce(&str) -> Result<Picture, String>,
    ) -> Result<Option<Self>, String> {
        match Reference::parse(image) {
            Some(Reference::Remote(url)) => fetch(&url).map(Some),
            Some(Reference::Data(data)) => Ok(data
                .split_once(':')
                .and_then(|(_, body)| Self::inline(body))),
            Some(Reference::Local(path)) => {
                let Some(path) = LinkPath::resolve(Some(note), &path) else {
                    return Ok(None);
                };
                for candidate in path.candidates() {
                    let Some(mime) = image_type(candidate) else {
                        return Ok(None);
                    };
                    match vault.read_image_bytes(candidate) {
                        Ok(bytes) => return Ok(Self::checked(mime, bytes)),
                        Err(VaultError::Missing) => (),
                        Err(_) => return Ok(None),
                    }
                }
                let Some(short) = path.fallback else {
                    return Ok(None);
                };
                let files = vault.snapshot().images;
                Ok(unique_suffix(short, files.keys().map(String::as_str))
                    .ok()
                    .and_then(|p| Self::read(vault, p)))
            }
            None => Ok(None),
        }
    }

    pub fn base64(&self) -> String {
        BASE64_STANDARD.encode(&self.bytes)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Source {
    Local(String, FileStamp),
    Data(std::sync::Arc<str>),
    Remote(String),
}

enum Reference<'a> {
    Local(std::borrow::Cow<'a, str>),
    Data(&'a std::sync::Arc<str>),
    Remote(String),
}

impl<'a> Reference<'a> {
    fn parse(image: &'a Image) -> Option<Self> {
        let target = image.target.as_ref();
        if let Some((scheme, rest)) = target.split_once(':') {
            if scheme.eq_ignore_ascii_case("data") {
                return Some(Self::Data(&image.target));
            }
            // Parsing and indexing must never initiate a network request.
            let authority = rest.strip_prefix("//")?.split(['/', '?', '#']).next()?;
            if authority.is_empty()
                || authority.contains(['@', '%'])
                || target.len() > 8192
                || target.contains('\\')
                || target.chars().any(char::is_control)
            {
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
        Some(Self::Local(path))
    }
}

fn unique_suffix<'a>(
    short: &str,
    names: impl Iterator<Item = &'a str>,
) -> Result<&'a str, &'static str> {
    let mut candidates = names.filter(|name| {
        name.strip_suffix(short)
            .is_some_and(|dir| dir.ends_with('/'))
    });
    let first = candidates.next().ok_or("image_not_found_or_inaccessible")?;
    if candidates.next().is_some() {
        Err("ambiguous_image_path")
    } else {
        Ok(first)
    }
}

/// Shared by all embeds in one indexing pass. Build the filename buckets
/// only if a short reference actually needs a suffix lookup.
pub struct Catalog<'a> {
    files: &'a BTreeMap<String, FileStamp>,
    names: std::cell::OnceCell<std::collections::HashMap<&'a str, Vec<&'a str>>>,
}
impl<'a> Catalog<'a> {
    pub fn new(files: &'a BTreeMap<String, FileStamp>) -> Self {
        Self {
            files,
            names: Default::default(),
        }
    }
    pub fn resolve(&self, note: &str, image: &Image) -> Option<Source> {
        self.resolve_checked(note, image).ok()
    }
    /// Safe diagnostic codes only. No paths or provider URLs leave the resolver.
    pub fn resolve_checked(&self, note: &str, image: &Image) -> Result<Source, &'static str> {
        let path = match Reference::parse(image).ok_or("unsupported_image_reference")? {
            Reference::Remote(url) => return Ok(Source::Remote(url)),
            Reference::Data(data) => return Ok(Source::Data(data.clone())),
            Reference::Local(path) => path,
        };
        if image_type(&path).is_none() {
            return Err("unsupported_image_type");
        }
        let path = LinkPath::resolve(Some(note), &path).ok_or("invalid_image_path")?;
        for candidate in path.candidates() {
            if let Some(&stamp) = self.files.get(candidate) {
                return Ok(Source::Local(candidate.into(), stamp));
            }
        }
        let short = path.fallback.ok_or("image_not_found_or_inaccessible")?;
        let names = self.names.get_or_init(|| {
            let mut names = std::collections::HashMap::<_, Vec<_>>::new();
            for name in self.files.keys() {
                names
                    .entry(name.rsplit('/').next().unwrap())
                    .or_default()
                    .push(name.as_str());
            }
            names
        });
        let bucket = names
            .get(short.rsplit('/').next().unwrap())
            .ok_or("image_not_found_or_inaccessible")?;
        let name = unique_suffix(short, bucket.iter().copied())?;
        Ok(Source::Local(name.into(), self.files[name]))
    }
}

impl Source {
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
        for path in [".obsidian", "Art", "Other", "Folder"] {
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
        fs::write(root.join("map.png"), b"\x89PNG\r\n\x1a\nroot").unwrap();
        fs::write(root.join("Folder/map.png"), b"\x89PNG\r\n\x1a\nlocal").unwrap();
        let vaults = Vaults::new(vec!["A".into()])
            .unwrap()
            .mount(tmp.path())
            .unwrap();
        let v = &vaults["A"];
        let files = v.snapshot().images;
        let catalog = Catalog::new(&files);
        for (target, reason) in [
            ("a.png", "ambiguous_image_path"),
            ("missing.png", "image_not_found_or_inaccessible"),
            ("art.svg", "unsupported_image_type"),
        ] {
            let doc = Structure::parse(&format!("![]({target})"));
            assert_eq!(
                catalog
                    .resolve_checked("Folder/Test.md", &doc.images[0])
                    .err(),
                Some(reason)
            );
        }
        let resolve = |target: &str| {
            let structure = Structure::parse(&format!("![]({target})"));
            let image = &structure.images[0];
            let source = catalog.resolve("Folder/Test.md", image);
            let live = Picture::read_embed(v, "Folder/Test.md", image, |_| Err("remote".into()));
            assert_eq!(live.is_err(), matches!(&source, Some(Source::Remote(_))));
            assert_eq!(
                live.ok().flatten().map(|p| p.bytes),
                source.as_ref().and_then(|s| s.picture(v)).map(|p| p.bytes)
            );
            source
        };
        for (target, suffix) in [
            ("map.png", "root"),
            ("./map.png", "local"),
            ("/map.png", "root"),
        ] {
            assert!(
                resolve(target)
                    .unwrap()
                    .picture(v)
                    .unwrap()
                    .bytes
                    .ends_with(suffix.as_bytes())
            );
        }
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
            "./a%20b.PNG",
            "../.obsidian/x.png",
            "file:///Art/a.png",
            "fake.png",
            "data:image/jpeg;base64,iVBORw0KGgo=",
            "https://user:secret@example.org/a",
        ] {
            assert!(resolve(bad).and_then(|s| s.picture(v)).is_none());
        }
        for bad in [
            "%2e%2e%2f%2e%2e%2fArt/a.png",
            "..%2f%2eobsidian/x.png",
            "%2f%2fserver/share/a.png",
            "C%3a%5cArt%5ca.png",
            "file%3a///Art/a.png",
            "Art/a.png%3astream.png",
            "NUL.png",
            "OBSIDI~1/x.png",
            "https:////example.org/image",
            "https://@example.org/image",
            "https://%65xample.org/image",
        ] {
            assert!(resolve(bad).is_none(), "{bad}");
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
