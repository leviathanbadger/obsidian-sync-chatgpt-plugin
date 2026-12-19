//! Reader-only emptyDir. A file contains a type byte and either the exact
//! validated image or a small error code. No URLs, headers or error bodies.
use super::{Failure, Picture};
use cap_std::fs::{Dir, OpenOptions};
use obsidian_vaults::MAX_IMAGE_BYTES;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io::{self, Read, Write},
    net::IpAddr,
    path::Path,
    sync::Mutex,
    time::Duration,
};

const MAX_ENTRIES: usize = 512;
const MAX_BYTES: u64 = 96 * 1024 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(300);
type Fetch = Result<Picture, Failure>;

pub(super) fn key(vault: &str, url: &str, pin: Option<IpAddr>) -> String {
    let mut hash = Sha256::new();
    for part in [
        "remote-image-v1",
        vault,
        url,
        &pin.map(|ip| ip.to_string()).unwrap_or_default(),
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    let mut name = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(name, "{byte:02x}").unwrap();
    }
    name
}

const PENDING: &str = ".pending";

fn cache_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn staging_file(dir: &Dir) -> io::Result<cap_std::fs::File> {
    dir.open_with(PENDING, OpenOptions::new().write(true).create_new(true))
}

pub(super) struct Cache {
    dir: Dir,
    // Only cold requests compete for a slot. Refuse overload rather than
    // tying up the server's blocking threads waiting for remote hosts.
    loading: [Mutex<()>; 4],
    writer: Mutex<()>,
}

impl Cache {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let dir = obsidian_fs::open_root(dir)?;
        match dir.remove_file(PENDING) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
        staging_file(&dir)?;
        dir.remove_file(PENDING)?;
        Ok(Self {
            dir,
            loading: Default::default(),
            writer: Mutex::new(()),
        })
    }

    pub fn get(&self, name: &str, fetch: impl FnOnce() -> Fetch) -> Fetch {
        if !cache_name(name) {
            return Err(Failure::Cache);
        }
        if let Some(result) = read(&self.dir, name).map_err(|_| Failure::Cache)? {
            return result;
        }
        let slot = usize::from(name.as_bytes()[0]) % self.loading.len();
        let _loader = self.loading[slot].try_lock().map_err(|_| Failure::Busy)?;
        if let Some(result) = read(&self.dir, name).map_err(|_| Failure::Cache)? {
            return result;
        }
        let result = fetch();
        if !matches!(result, Err(Failure::Busy | Failure::Cache)) {
            let _lock = self.writer.lock().map_err(|_| Failure::Cache)?;
            self.store(name, &result).map_err(|_| Failure::Cache)?;
        }
        result
    }

    fn store(&self, name: &str, result: &Fetch) -> io::Result<()> {
        let error;
        let (tag, body) = match result {
            Ok(picture) => (1, picture.bytes.as_slice()),
            Err(reason) => {
                error = serde_json::to_vec(reason)?;
                (0, error.as_slice())
            }
        };
        self.evict(body.len() as u64 + 1)?;
        let mut file = staging_file(&self.dir)?;
        let saved = (|| {
            file.write_all(&[tag])?;
            file.write_all(body)?;
            drop(file);
            self.dir.rename(PENDING, &self.dir, name)
        })();
        if saved.is_err() {
            let _ = self.dir.remove_file(PENDING);
        }
        saved
    }

    fn evict(&self, incoming: u64) -> io::Result<()> {
        let mut entries = Vec::new();
        let mut total = incoming;
        for entry in self.dir.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if !name.to_str().is_some_and(cache_name) {
                continue;
            }
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            total += meta.len();
            entries.push((meta.modified()?, name, meta.len()));
        }
        let mut count = entries.len();
        if total <= MAX_BYTES && count < MAX_ENTRIES {
            return Ok(());
        }
        entries.sort_unstable();
        for (_, path, size) in entries {
            self.dir.remove_file(path)?;
            total -= size;
            count -= 1;
            if total <= MAX_BYTES && count < MAX_ENTRIES {
                break;
            }
        }
        Ok(())
    }
}

fn read(dir: &Dir, name: &str) -> io::Result<Option<Fetch>> {
    let (file, meta) = match obsidian_fs::open_file(dir, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES + 1 {
        return Ok(None);
    }
    let mut file = file.take(MAX_IMAGE_BYTES + 2);
    let mut tag = [0];
    file.read_exact(&mut tag)?;
    let mut body = Vec::with_capacity(meta.len() as usize - 1);
    file.read_to_end(&mut body)?;
    Ok(match tag[0] {
        1 => Picture::from_bytes(body).map(Ok),
        0 if body.len() <= 128
            && meta
                .modified()?
                .into_std()
                .elapsed()
                .is_ok_and(|age| age < RETRY_AFTER) =>
        {
            serde_json::from_slice::<Failure>(&body).ok().map(Err)
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cache_only_opens_single_link_files_with_digest_names() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let name = key("Example", "https://example.org/a", None);
        let other = dir.path().join("outside");
        fs::write(&other, b"\x00\"Network\"").unwrap();
        fs::hard_link(&other, dir.path().join(&name)).unwrap();
        for invalid in [
            &name[..],
            "../outside",
            "outside",
            ".pending",
            &"x".repeat(64),
        ] {
            assert_eq!(cache.get(invalid, || panic!()).err(), Some(Failure::Cache));
        }
        #[cfg(unix)]
        {
            fs::remove_file(dir.path().join(&name)).unwrap();
            std::os::unix::fs::symlink(&other, dir.path().join(&name)).unwrap();
            assert_eq!(cache.get(&name, || panic!()).err(), Some(Failure::Cache));
        }
    }

    #[test]
    fn cache_is_scoped_and_negative_results_expire_across_reader_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let url = "https://img.example.org/file?q=one";
        let name = key("A", url, None);
        assert_eq!(name.len(), 64);
        assert_ne!(name, key("B", url, None));
        assert_ne!(name, key("A", &url.replace("one", "two"), None));
        assert_ne!(name, key("A", url, Some("10.1.1.1".parse().unwrap())));
        let failed = || Err(Failure::Status(404));
        assert_eq!(cache.get(&name, failed).err(), Some(Failure::Status(404)));
        drop(cache);
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(
            cache.get(&name, || panic!("unexpected retry")).err(),
            Some(Failure::Status(404))
        );
        let path = dir.path().join(&name);
        assert!(!fs::read_to_string(&path).unwrap().contains("example"));
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        let fresh = cache
            .get(&name, || Ok(Picture::from_bytes(png.clone()).unwrap()))
            .unwrap();
        assert_eq!(fresh.bytes, png);
        assert_eq!(cache.get(&name, || panic!()).unwrap().bytes, png);
    }

    #[test]
    fn evicts_old_entries_and_never_caches_busy() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        for i in 0..MAX_ENTRIES {
            fs::write(dir.path().join(format!("{i:064x}")), b"x").unwrap();
        }
        let first = dir.path().join(format!("{:064x}", 0));
        fs::File::options()
            .write(true)
            .open(&first)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let name = key("A", "https://example.org/", None);
        assert_eq!(
            cache.get(&name, || Err(Failure::Busy)).err(),
            Some(Failure::Busy)
        );
        assert!(!dir.path().join(&name).exists());
        assert_eq!(
            cache.get(&name, || Err(Failure::Network)).err(),
            Some(Failure::Network)
        );
        assert!(!first.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), MAX_ENTRIES);
    }
}
