use std::fmt::Write;

use sha2::{Digest, Sha256};

/// Keys describe the inputs to a computation, independent of note paths and
/// positions. Only an opaque digest leaves the process.
#[derive(PartialEq, Eq)]
pub struct CacheKey(pub(crate) String);

impl CacheKey {
    pub fn new(vault: &str, operation: &str, version: &str, input: &[u8]) -> Self {
        KeyPrefix::new(&[
            b"compute",
            vault.as_bytes(),
            operation.as_bytes(),
            version.as_bytes(),
        ])
        .key(input)
    }
}

/// Precompute the stable, domain-specific part of a family of keys.
/// Every field, including the final input, is length-prefixed.
pub struct KeyPrefix(Sha256);

impl KeyPrefix {
    pub fn new(parts: &[&[u8]]) -> Self {
        let mut hash = Sha256::new();
        for part in parts {
            Self::field(&mut hash, part);
        }
        Self(hash)
    }

    fn field(hash: &mut Sha256, bytes: &[u8]) {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }

    pub fn key(&self, input: &[u8]) -> CacheKey {
        let mut hash = self.0.clone();
        Self::field(&mut hash, input);
        let mut key = String::from("obsidian:result:v1:");
        for byte in hash.finalize() {
            write!(key, "{byte:02x}").expect("writing to a String cannot fail");
        }
        CacheKey(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_and_versioned_even_for_ambiguous_concatenations() {
        let key = CacheKey::new("Example", "model", "v1", b"abc").0;
        assert_eq!(key, CacheKey::new("Example", "model", "v1", b"abc").0);
        assert_eq!(
            key,
            "obsidian:result:v1:22b676836470b4dc2ac3880da7ce89f86e77ed56b1933c56de87dacf7a0f86ed"
        );
        for other in [
            CacheKey::new("Other", "model", "v1", b"abc"),
            CacheKey::new("Example", "other", "v1", b"abc"),
            CacheKey::new("Example", "model", "v2", b"abc"),
            CacheKey::new("Example", "model", "v1", b"xyz"),
            CacheKey::new("Example", "modelv", "1", b"abc"),
            KeyPrefix::new(&[b"other", b"Example", b"model", b"v1"]).key(b"abc"),
        ] {
            assert_ne!(key, other.0);
        }
    }
}
