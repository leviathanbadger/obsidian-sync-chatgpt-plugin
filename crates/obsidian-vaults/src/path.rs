use crate::visible_path;

/// A decoded local link. Explicit root and relative paths never fall back to
/// an unrelated file elsewhere in the vault. This is not permission to open
/// anything: callers still use the vault's no-follow reads.
pub struct LinkPath<'a> {
    pub local: String,
    pub fallback: Option<&'a str>,
}

impl<'a> LinkPath<'a> {
    /// Obsidian checks a vault-root match first for both link syntaxes.
    /// Explicit relative steps and a leading slash have a single destination.
    pub fn candidates(&self) -> impl Iterator<Item = &str> {
        self.fallback
            .filter(|p| *p != self.local)
            .into_iter()
            .chain([self.local.as_str()])
    }

    pub fn resolve(source: Option<&str>, path: &'a str) -> Option<Self> {
        if path.len() > obsidian_fs::MAX_PATH_BYTES || source.is_some_and(|s| !visible_path(s)) {
            return None;
        }
        let rooted = path.starts_with('/');
        let path = path.strip_prefix('/').unwrap_or(path);
        if matches!(path.rsplit('/').next(), Some("." | "..")) {
            return None;
        }
        let mut explicit = rooted;
        let mut parts = Vec::new();
        if !rooted && let Some((parent, _)) = source.and_then(|s| s.rsplit_once('/')) {
            parts.extend(parent.split('/'));
        }
        for part in path.split('/') {
            match part {
                "." => explicit = true,
                ".." => {
                    parts.pop()?;
                    explicit = true;
                }
                _ if !obsidian_fs::visible_name(part) => return None,
                _ => parts.push(part),
            }
        }
        let local = parts.join("/");
        visible_path(&local).then_some(Self {
            local,
            fallback: (!explicit).then_some(path),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_links_allow_suffix_lookup() {
        let resolve = |p| LinkPath::resolve(Some("Notes/A.md"), p);
        assert_eq!(resolve("Sub/B").unwrap().local, "Notes/Sub/B");
        assert_eq!(resolve("Sub/B").unwrap().fallback, Some("Sub/B"));
        for path in ["../B", "/B", "./B", "Sub/../B"] {
            assert!(resolve(path).unwrap().fallback.is_none());
        }
        for path in [
            "../../B",
            "//B",
            ".hidden/B",
            "Sub/..",
            "A//B",
            "/../A",
            "C:/B",
        ] {
            assert!(resolve(path).is_none());
        }
    }
}
