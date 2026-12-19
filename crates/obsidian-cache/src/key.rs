use std::fmt::Write;

use sha2::{Digest, Sha256};

/// Keys describe the inputs to a computation, independent of note paths and
/// positions. Only an opaque digest leaves the process.
#[derive(PartialEq, Eq)]
pub struct CacheKey(pub(crate) String);

impl CacheKey {
    pub fn new(vault: &str, operation: &str, version: &str, input: &[u8]) -> Self {
        Self::digest(&[
            b"compute",
            vault.as_bytes(),
            operation.as_bytes(),
            version.as_bytes(),
            input,
        ])
    }

    /// Include all analysis settings that affect the result in the prompt version.
    pub fn image(vault: &str, model: &str, prompt_version: &str, image: &[u8]) -> Self {
        Self::digest(&[
            b"image",
            vault.as_bytes(),
            model.as_bytes(),
            prompt_version.as_bytes(),
            image,
        ])
    }

    /// Separate key space for vaults that reuse captions across analysis settings.
    pub fn image_content(vault: &str, image: &[u8]) -> Self {
        Self::digest(&[b"image-content", vault.as_bytes(), image])
    }

    fn digest(parts: &[&[u8]]) -> Self {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        let mut key = String::from("obsidian:result:v1:");
        for byte in hash.finalize() {
            write!(key, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Self(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_and_versioned_even_for_ambiguous_concatenations() {
        let key = CacheKey::image("Example", "model", "v1", b"abc").0;
        assert_eq!(key, CacheKey::image("Example", "model", "v1", b"abc").0);
        assert!(!key.contains("Example"));
        for other in [
            CacheKey::image("Other", "model", "v1", b"abc"),
            CacheKey::image("Example", "other", "v1", b"abc"),
            CacheKey::image("Example", "model", "v2", b"abc"),
            CacheKey::image("Example", "model", "v1", b"xyz"),
            CacheKey::image("Example", "modelv", "1", b"abc"),
            CacheKey::new("Example", "model", "v1", b"abc"),
        ] {
            assert_ne!(key, other.0);
        }
    }
}
