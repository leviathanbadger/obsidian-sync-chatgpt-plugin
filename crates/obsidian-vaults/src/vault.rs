use std::{io::Read, time::SystemTime};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};

use crate::{NoteInfo, VaultError, content_revision, daily::DailyNotes};

const MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug)]
pub struct Vault {
    root: Dir,
    daily: Result<DailyNotes, VaultError>,
}

#[derive(Debug)]
pub struct Entry {
    pub path: String,
    pub is_directory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    modified: Option<SystemTime>,
    size: u64,
}

fn visible(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['\\', ':', '\0', '/'])
}

impl Vault {
    pub(crate) fn open(parent: &Dir, name: &str) -> Result<Self, VaultError> {
        let root = parent.open_dir_nofollow(name)?;
        let settings = root.open_dir_nofollow(".obsidian")?;
        // Bad plugin settings should only disable date-based reads.
        let daily = DailyNotes::load(&settings).map_err(|_| VaultError::DailySettings);
        Ok(Self { root, daily })
    }

    // Walk one component per handle so no intermediate symlink can redirect a read.
    fn directory(&self, path: &str) -> Result<Dir, VaultError> {
        if path.len() > 4096 {
            return Err(VaultError::InvalidPath);
        }
        let mut dir = self.root.try_clone()?;
        if !path.is_empty() {
            for part in path.split('/') {
                if !visible(part) {
                    return Err(VaultError::InvalidPath);
                }
                dir = dir.open_dir_nofollow(part)?;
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
            if !visible(&name) {
                continue;
            }
            let kind = entry.file_type()?;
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
        self.children(path, |entry, _| entries.push(entry))?;
        entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    /// Include only accessible, size-eligible files. During a rename a directory
    /// may disappear mid-walk; the next poll will revisit its replacement.
    pub fn snapshot(&self) -> Vec<(String, FileStamp)> {
        let mut folders = vec![String::new()];
        let mut files = Vec::new();
        while let Some(folder) = folders.pop() {
            let _ = self.children(&folder, |entry, handle| {
                if entry.is_directory {
                    folders.push(entry.path);
                } else if let Ok(meta) = handle.metadata()
                    && meta.is_file()
                    && meta.len() <= MAX_BYTES
                {
                    files.push((
                        entry.path,
                        FileStamp {
                            modified: meta.modified().ok().map(|time| time.into_std()),
                            size: meta.len(),
                        },
                    ));
                }
            });
        }
        files
    }

    fn read_with_metadata(
        &self,
        path: &str,
    ) -> Result<(String, cap_std::fs::Metadata), VaultError> {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if path.starts_with('/') || !visible(name) {
            return Err(VaultError::InvalidPath);
        }
        read_text(&self.directory(parent)?, name)
    }

    pub fn read_file(&self, path: &str) -> Result<String, VaultError> {
        self.read_with_metadata(path).map(|(text, _)| text)
    }

    pub fn note_info(&self, path: &str) -> Result<NoteInfo, VaultError> {
        let (text, metadata) = self.read_with_metadata(path)?;
        Ok(NoteInfo {
            size_bytes: text.len(),
            modified_at: metadata.modified()?.into_std(),
            revision: content_revision(&text),
        })
    }

    pub fn read_daily_note(&self, date: &str) -> Result<(String, String), VaultError> {
        let path = self.daily.as_ref().map_err(|e| *e)?.path(date)?;
        let content = self.read_file(&path)?;
        Ok((path, content))
    }
}

/// The caller supplies a single filename within an already-open directory.
pub(super) fn read_text(
    dir: &Dir,
    name: &str,
) -> Result<(String, cap_std::fs::Metadata), VaultError> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(name, &options)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(VaultError::NotText);
    }
    if metadata.len() > MAX_BYTES {
        return Err(VaultError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(VaultError::TooLarge);
    }
    if bytes.contains(&0) {
        return Err(VaultError::NotText);
    }
    let text = String::from_utf8(bytes).map_err(|_| VaultError::NotText)?;
    Ok((text, metadata))
}
