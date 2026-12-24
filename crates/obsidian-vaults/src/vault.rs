use std::{io::Read, time::SystemTime};

use cap_fs_ext::DirEntryExt;
use cap_std::fs::Dir;
use obsidian_fs::{MAX_PATH_BYTES, regular_file, visible_name, visible_path};

use crate::{NoteInfo, VaultError, content_revision, daily::DailyNotes};

const MAX_BYTES: u64 = 256 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

pub fn is_markdown(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"))
}

pub fn image_type(path: &str) -> Option<&'static str> {
    match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

#[derive(Debug)]
pub struct Vault {
    root: Dir,
}

#[derive(Debug)]
pub struct Entry {
    pub path: String,
    pub is_directory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub modified: SystemTime,
    size: u64,
    // Headless publishes a new inode by atomic rename and restores the
    // replica timestamp. A replacement can keep both size and mtime.
    #[cfg(unix)]
    identity: (u64, u64),
}

impl FileStamp {
    fn new(meta: &cap_std::fs::Metadata, modified: SystemTime) -> Self {
        Self {
            modified,
            size: meta.len(),
            #[cfg(unix)]
            identity: {
                use cap_std::fs::MetadataExt;
                (meta.dev(), meta.ino())
            },
        }
    }
    pub fn size_bytes(self) -> u64 {
        self.size
    }
    fn matches(&self, meta: &cap_std::fs::Metadata) -> bool {
        regular_file(meta)
            && meta
                .modified()
                .is_ok_and(|t| *self == Self::new(meta, t.into_std()))
    }
}

/// Bound per-file I/O even for sparse files on desktop mounts.
pub const MAX_ATTACHMENT_BYTES: u64 = 64 * 1024 * 1024;
pub struct AttachmentDigest {
    pub sha256: String,
    /// Requested only for raster metadata. Never serialized to MCP.
    pub image: Option<Vec<u8>>,
}

/// Visible, size-eligible candidates plus any incomplete directory walks or stats.
#[derive(Default)]
pub struct Snapshot {
    pub files: Vec<(String, FileStamp)>,
    pub images: std::collections::BTreeMap<String, FileStamp>,
    /// Metadata only. Link resolution never opens attachment contents.
    pub attachments: std::collections::BTreeMap<String, FileStamp>,
    pub failures: usize,
}

impl Vault {
    /// Reject conflicted copies and irregular exports, even outside the note being verified.
    pub fn export_clean(&self) -> bool {
        use cap_fs_ext::DirExt;
        fn check(dir: &Dir, depth: usize) -> std::io::Result<bool> {
            if depth > 256 {
                return Ok(false);
            }
            for entry in dir.entries()? {
                let name = entry?.file_name();
                let meta = dir.symlink_metadata(&name)?;
                if meta.is_dir() {
                    if !check(&dir.open_dir_nofollow(name)?, depth + 1)? {
                        return Ok(false);
                    }
                } else if !regular_file(&meta)
                    || name
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(" (conflicted copy")
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        check(&self.root, 0).unwrap_or(false)
    }

    pub(crate) fn open(parent: &Dir, name: &str) -> Result<Self, VaultError> {
        let root = obsidian_fs::open_child(parent, name)?;
        obsidian_fs::open_settings(&root)?;
        Ok(Self { root })
    }

    // Walk one component per handle so no intermediate symlink can redirect a read.
    fn directory(&self, path: &str) -> Result<Dir, VaultError> {
        if !path.is_empty() && !visible_path(path) {
            return Err(VaultError::InvalidPath);
        }
        let mut dir = self.root.try_clone()?;
        if !path.is_empty() {
            for part in path.split('/') {
                dir = obsidian_fs::open_child(&dir, part)?;
            }
        }
        Ok(dir)
    }

    /// Walk the same visible children for both listings and indexing.
    fn children(
        &self,
        path: &str,
        mut visit: impl FnMut(Entry, cap_std::fs::DirEntry),
    ) -> Result<(), VaultError> {
        for entry in self.directory(path)?.entries()? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !visible_name(&name)
                || path.len() + usize::from(!path.is_empty()) + name.len() > MAX_PATH_BYTES
            {
                continue;
            }
            let kind = entry.file_type()?;
            #[cfg(windows)]
            if kind.is_dir() && obsidian_fs::reparse_point(&entry.metadata()?) {
                continue;
            }
            if kind.is_dir() || kind.is_file() {
                visit(
                    Entry {
                        path: if path.is_empty() {
                            name
                        } else {
                            format!("{path}/{name}")
                        },
                        is_directory: kind.is_dir(),
                    },
                    entry,
                );
            }
        }
        Ok(())
    }

    pub fn list_directory(&self, path: &str) -> Result<Vec<Entry>, VaultError> {
        let mut entries = Vec::new();
        let mut error = None;
        self.children(path, |entry, handle| {
            if entry.is_directory {
                entries.push(entry);
                return;
            }
            match handle.full_metadata() {
                Ok(meta) if regular_file(&meta) => entries.push(entry),
                Ok(_) => (),
                Err(e) => error = Some(e),
            }
        })?;
        if let Some(e) = error {
            return Err(e.into());
        }
        entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    /// An incomplete traversal must not look like a successful empty scan.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_from(String::new())
    }

    fn snapshot_from(&self, root: String) -> Snapshot {
        let mut folders = vec![root];
        let mut snapshot = Snapshot::default();
        while let Some(folder) = folders.pop() {
            let walk = self.children(&folder, |entry, handle| {
                if entry.is_directory {
                    folders.push(entry.path);
                    return;
                }
                let Ok(meta) = handle.full_metadata() else {
                    snapshot.failures += 1;
                    return;
                };
                let image = image_type(&entry.path).is_some();
                if !regular_file(&meta) {
                    return;
                }
                let Ok(modified) = meta.modified() else {
                    snapshot.failures += 1;
                    return;
                };
                let stamp = FileStamp::new(&meta, modified.into_std());
                if !is_markdown(&entry.path) {
                    snapshot.attachments.insert(entry.path.clone(), stamp);
                }
                if meta.len() > if image { MAX_IMAGE_BYTES } else { MAX_BYTES } {
                    return;
                }
                if image {
                    snapshot.images.insert(entry.path, stamp);
                } else {
                    snapshot.files.push((entry.path, stamp));
                }
            });
            if walk.is_err() {
                snapshot.failures += 1;
            }
        }
        snapshot
    }

    /// Only hash the exact visible non-note observed by the index. Open each
    /// component without following links, then check the handle again after I/O.
    pub fn attachment_digest(
        &self,
        path: &str,
        stamp: FileStamp,
        inspect_image: bool,
    ) -> Result<AttachmentDigest, VaultError> {
        use sha2::{Digest, Sha256};
        if !visible_path(path) || is_markdown(path) || stamp.size > MAX_ATTACHMENT_BYTES {
            return Err(VaultError::InvalidPath);
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = self.directory(parent)?;
        let (mut file, meta) = obsidian_fs::open_file(&dir, name)?;
        if !stamp.matches(&meta) {
            return Err(VaultError::Inaccessible);
        }
        let mut hash = Sha256::new();
        let mut image =
            (inspect_image && stamp.size <= MAX_IMAGE_BYTES && image_type(path).is_some())
                .then(|| Vec::with_capacity(stamp.size as usize));
        let mut remaining = stamp.size;
        let mut buffer = vec![0; 64 * 1024];
        while remaining > 0 {
            let len = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..len])?;
            hash.update(&buffer[..len]);
            if let Some(bytes) = &mut image {
                bytes.extend_from_slice(&buffer[..len]);
            }
            remaining -= len as u64;
        }
        if !stamp.matches(&file.metadata()?) || !stamp.matches(&dir.symlink_metadata(name)?) {
            return Err(VaultError::Inaccessible);
        }
        Ok(AttachmentDigest {
            sha256: hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
            image,
        })
    }

    pub fn read_image_bytes(&self, path: &str) -> Result<Vec<u8>, VaultError> {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if !visible_path(path) || image_type(name).is_none() {
            return Err(VaultError::InvalidPath);
        }
        read_bytes(&self.directory(parent)?, name, MAX_IMAGE_BYTES).map(|(bytes, _)| bytes)
    }

    fn read_with_metadata(
        &self,
        path: &str,
    ) -> Result<(String, cap_std::fs::Metadata), VaultError> {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if !visible_path(path) {
            return Err(VaultError::InvalidPath);
        }
        read_text(&self.directory(parent)?, name)
    }

    pub fn read_file(&self, path: &str) -> Result<String, VaultError> {
        self.read_with_metadata(path).map(|(text, _)| text)
    }

    pub fn note_info(&self, path: &str) -> Result<NoteInfo, VaultError> {
        self.read_note_with_info(path).map(|(_, info)| info)
    }

    /// Return bytes and identity from the same no-follow open, even during a rename.
    pub fn read_note_with_info(&self, path: &str) -> Result<(String, NoteInfo), VaultError> {
        let (text, metadata) = self.read_with_metadata(path)?;
        let info = NoteInfo {
            size_bytes: text.len(),
            modified_at: metadata.modified()?.into_std(),
            revision: content_revision(&text),
        };
        Ok((text, info))
    }

    pub fn daily_path(&self, date: &str) -> Result<String, VaultError> {
        self.daily_path_for(crate::parse_date(date)?)
    }

    pub fn daily_path_for(&self, date: jiff::civil::Date) -> Result<String, VaultError> {
        self.daily_notes()?.path(date)
    }

    pub fn daily_notes(&self) -> Result<DailyNotes, VaultError> {
        // Follow atomic updates and re-check the directory on each request.
        obsidian_fs::open_settings(&self.root)
            .map_err(|_| VaultError::DailySettings)
            .and_then(|settings| DailyNotes::load(&settings))
            .map_err(|_| VaultError::DailySettings)
    }

    pub fn read_daily_note(&self, date: &str) -> Result<(String, String), VaultError> {
        let path = self.daily_path(date)?;
        let content = self.read_file(&path)?;
        Ok((path, content))
    }
}

/// The caller supplies a single filename within an already-open directory.
pub(super) fn read_text(
    dir: &Dir,
    name: &str,
) -> Result<(String, cap_std::fs::Metadata), VaultError> {
    let (bytes, metadata) = read_bytes(dir, name, MAX_BYTES)?;
    if bytes.contains(&0) {
        return Err(VaultError::NotText);
    }
    let text = String::from_utf8(bytes).map_err(|_| VaultError::NotText)?;
    Ok((text, metadata))
}

fn read_bytes(
    dir: &Dir,
    name: &str,
    limit: u64,
) -> Result<(Vec<u8>, cap_std::fs::Metadata), VaultError> {
    let (file, metadata) = obsidian_fs::open_file(dir, name).map_err(|err| {
        if err.kind() == std::io::ErrorKind::InvalidData {
            VaultError::NotText
        } else {
            err.into()
        }
    })?;
    if metadata.len() > limit {
        return Err(VaultError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(VaultError::TooLarge);
    }
    Ok((bytes, metadata))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanished_folder_is_a_walk_failure() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Example/.obsidian")).unwrap();
        let parent = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).unwrap();
        let vault = Vault::open(&parent, "Example").unwrap();
        assert_eq!(vault.snapshot().failures, 0);
        assert_eq!(vault.snapshot_from("Gone".into()).failures, 1);
    }
}
