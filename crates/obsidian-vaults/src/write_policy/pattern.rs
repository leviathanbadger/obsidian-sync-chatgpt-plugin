//! Match only against a validated, concrete note path. Never expand a glob
//! on disk. Keep brackets and braces literal for existing note names.
use super::{BTreeSet, is_markdown, reserved, visible_path};

pub fn valid_pattern(pattern: &str, exclusion: bool) -> bool {
    if pattern.len() > obsidian_fs::MAX_PATH_BYTES
        || pattern.split('/').any(|p| p.contains("**") && p != "**")
    {
        return false;
    }
    let sample = pattern.replace(['*', '?'], "_");
    if !pattern
        .rsplit('/')
        .next()
        .is_some_and(|p| p.contains(['*', '?']))
        && !is_markdown(pattern)
        && !(exclusion && crate::image_type(pattern).is_some())
    {
        return false;
    }
    visible_path(&sample) && (exclusion || !reserved(&sample))
}

// Track the last star only. Once the prefix has matched, later stars can
// consume any extra input. No recursion or exponential backtracking.
fn wildcard<T: Copy + PartialEq>(
    pattern: &[T],
    input: &[T],
    star: T,
    matches: impl Fn(T, T) -> bool,
) -> bool {
    let (mut p, mut i) = (0, 0);
    let mut retry = None;
    while i < input.len() {
        if pattern.get(p) == Some(&star) {
            p += 1;
            retry = Some((p, i));
        } else if p < pattern.len() && matches(pattern[p], input[i]) {
            i += 1;
            p += 1;
        } else if let Some((next, start)) = retry {
            p = next;
            i = start + 1;
            retry = Some((p, i));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|item| *item == star)
}

fn matches_path(pattern: &str, path: &str) -> bool {
    if !pattern.contains(['*', '?']) {
        return path == pattern;
    }
    wildcard(
        &pattern.split('/').collect::<Vec<_>>(),
        &path.split('/').collect::<Vec<_>>(),
        "**",
        |part, name| {
            if !part.contains(['*', '?']) {
                return part == name;
            }
            wildcard(
                &part.chars().collect::<Vec<_>>(),
                &name.chars().collect::<Vec<_>>(),
                '*',
                |p, c| p == '?' || p == c,
            )
        },
    )
}

pub fn matches_any(patterns: &BTreeSet<String>, path: &str, exclusion: bool) -> bool {
    if exclusion {
        let folded = path.to_lowercase();
        patterns
            .iter()
            .any(|p| matches_path(&p.to_lowercase(), &folded))
    } else {
        patterns.iter().any(|p| matches_path(p, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_root_and_nested_without_crossing_separators() {
        for (pattern, path, expected) in [
            ("**/*.md", "Root.md", true),
            ("**/*.md", "a/b/c.md", true),
            ("Daily/*.md", "Daily/Holiday/A.md", false),
            ("Daily/??.md", "Daily/本日.md", true),
            ("Daily/**/A*.md", "Daily/AA.md", true),
            ("Daily/**/A*.md", "Daily/Other/A/A1.md", true),
            ("[X].md", "X.md", false),
            ("Folder/**", "Folder2/A.md", false),
            ("Folder/**", "Folder/A.md", true),
        ] {
            assert!(valid_pattern(pattern, false));
            assert_eq!(matches_path(pattern, path), expected);
        }
    }

    #[test]
    fn exact_images_can_only_be_excluded() {
        for p in [
            "Art/Panel.png",
            "Art/Photo.JPG",
            "Art/**/Photo.jpeg",
            "Test.gif",
            "Test.webp",
        ] {
            assert!(valid_pattern(p, true));
            assert!(!valid_pattern(p, false));
        }
        assert!(matches_any(
            &BTreeSet::from(["Art/Panel.png".into()]),
            "ART/panel.PNG",
            true
        ));
        assert!(!valid_pattern("../Art/panel.png", true));
    }

    #[test]
    fn reject_unsafe_and_ambiguous_patterns() {
        for p in [
            "../*.md",
            "**/.hidden/*.md",
            "/**",
            "a//*.md",
            "a**b.md",
            "***",
            "C:/*.md",
            "CON/*.md",
            "file.txt",
        ] {
            assert!(!valid_pattern(p, false), "{p}");
            assert!(!valid_pattern(p, true), "{p}");
        }
        assert!(!valid_pattern("Templates/**", false));
        assert!(valid_pattern("Templates/**", true));
    }
}
