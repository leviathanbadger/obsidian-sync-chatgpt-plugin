use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::PathBuf,
    time::{Duration, Instant},
};

/// A worker reopens the mounted path for every request. After a credential
/// failure it also checks for a replacement while the queue is idle. No raw
/// credential is retained between requests or sent to the result cache.
pub struct ApiKeyFile {
    path: PathBuf,
    limit: usize,
    fingerprint: Option<[u8; 32]>,
    check_at: Option<Instant>,
    changed_on_read: bool,
}

impl ApiKeyFile {
    pub fn new(path: PathBuf, limit: usize) -> Self {
        Self {
            path,
            limit,
            fingerprint: None,
            check_at: None,
            changed_on_read: false,
        }
    }

    fn load(&self) -> Option<String> {
        let mut raw = String::new();
        File::open(&self.path)
            .ok()?
            .take(self.limit as u64 + 3)
            .read_to_string(&mut raw)
            .ok()?;
        let key = raw.trim();
        (raw.len() <= self.limit + 2
            && key.len() <= self.limit
            && !key.is_empty()
            && key != "REPLACE_ME"
            && key.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| key.to_owned())
    }

    pub fn read(&mut self) -> Option<String> {
        let key = self.load();
        let current = key.as_ref().map(|s| Sha256::digest(s).into());
        // A normal request can see a new projection before the next idle poll.
        self.changed_on_read =
            self.check_at.is_some() && current.is_some() && current != self.fingerprint;
        self.fingerprint = current;
        if key.is_none() {
            self.watch();
        }
        key
    }

    /// Arm after an authentication or quota error using the key that was
    /// actually sent, even if Kubernetes replaced it during the request.
    pub fn watch(&mut self) {
        // If that new key itself failed, keep its cooldown intact.
        self.changed_on_read = false;
        self.check_at.get_or_insert_with(Instant::now);
    }

    pub fn rotated(&mut self) -> bool {
        if std::mem::take(&mut self.changed_on_read) {
            self.check_at = None;
            return true;
        }
        let now = Instant::now();
        if self.check_at.is_none_or(|when| when > now) {
            return false;
        }
        self.check_at = Some(now + Duration::from_secs(5));
        let Some(key) = self.load() else { return false };
        if self.fingerprint == Some(Sha256::digest(key).into()) {
            return false;
        }
        self.check_at = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn failed_replacement_does_not_bypass_its_own_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let mut file = ApiKeyFile::new(path.clone(), 16);
        assert!(file.read().is_none());
        fs::write(&path, "rejected").unwrap();
        assert!(file.read().is_some());
        file.watch();
        assert!(!file.rotated());
        fs::write(&path, "replacement").unwrap();
        assert!(file.read().is_some());
        assert!(file.rotated());
        assert!(!file.rotated());
    }

    #[test]
    fn rotation_requires_distinct_usable_contents_and_handles_replacement_during_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let mut file = ApiKeyFile::new(path.clone(), 16);
        fs::write(&path, "first").unwrap();
        assert_eq!(file.read().as_deref(), Some("first"));
        fs::write(&path, "second").unwrap();
        file.watch();
        assert!(file.rotated());
        assert!(!file.rotated());
        assert_eq!(file.read().as_deref(), Some("second"));
        file.watch();
        for value in [
            "second\r\n",
            "REPLACE_ME",
            "",
            "invalid key",
            &"x".repeat(17),
        ] {
            fs::write(&path, value).unwrap();
            file.check_at = Some(Instant::now());
            assert!(!file.rotated());
        }
        fs::remove_file(&path).unwrap();
        assert!(file.read().is_none());
        fs::write(&path, "third").unwrap();
        file.check_at = Some(Instant::now());
        assert!(file.rotated());
    }
}
