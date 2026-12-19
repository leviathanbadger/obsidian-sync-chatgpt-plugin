//! Shared path rules for the reader's mounted directories.
//! Only deployment-controlled roots use ambient authority. All subsequent
//! lookups take a single component relative to an open directory handle.
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use std::{io, path::Path};

pub const MAX_PATH_BYTES: usize = 4096;

pub fn visible_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES && path.split('/').all(visible_name)
}

/// Use the same portable names in a Linux container and on a Windows host.
/// Direct paths are literal. Link parsers decode URLs once before validation.
pub fn visible_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    // Windows treats device names specially even with an extension.
    let stem = name.split('.').next().unwrap().trim_end_matches(' ');
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return false;
    }
    if let Some((prefix, number)) = stem.split_at_checked(3)
        && (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && matches!(
            number,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    {
        return false;
    }
    // Short names can alias dot-prefixed files on Windows-backed mounts.
    !(stem.len() <= 8
        && stem.rsplit_once('~').is_some_and(|(prefix, digits)| {
            !prefix.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        }))
}

pub fn open_root(path: &Path) -> io::Result<Dir> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
    checked_dir(dir.open_dir_nofollow(name)?)
}

fn check_name(dir: &Dir, name: &str) -> io::Result<()> {
    if !visible_name(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Windows also permits custom short names. Require the enumerated long
    // name, including its spelling, rather than accepting filesystem aliases.
    #[cfg(windows)]
    {
        for entry in dir.entries()? {
            if entry?.file_name() == name {
                return Ok(());
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Ok(())
    }
}

pub fn open_child(dir: &Dir, name: &str) -> io::Result<Dir> {
    check_name(dir, name)?;
    checked_dir(dir.open_dir_nofollow(name)?)
}

/// The sole hidden directory used for the fixed daily settings lookup.
pub fn open_settings(dir: &Dir) -> io::Result<Dir> {
    checked_dir(dir.open_dir_nofollow(".obsidian")?)
}

fn checked_dir(dir: Dir) -> io::Result<Dir> {
    #[cfg(windows)]
    if reparse_point(&dir.dir_metadata()?) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(dir)
}

pub fn reparse_point(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Requires metadata from an open handle or DirEntryExt::full_metadata.
pub fn regular_file(meta: &Metadata) -> bool {
    meta.is_file() && !reparse_point(meta) && meta.nlink() == 1
}

pub fn open_file(dir: &Dir, name: &str) -> io::Result<(File, Metadata)> {
    check_name(dir, name)?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(name, &options)?;
    let metadata = file.metadata()?;
    if !regular_file(&metadata) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, metadata))
}
