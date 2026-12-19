//! Read-only access to explicitly configured Obsidian vaults.

mod daily;
mod error;
mod note;
mod vault;
mod vaults;

pub use daily::parse_date;
pub use error::VaultError;
pub use note::{NoteInfo, content_revision};
pub use vault::{Entry, FileStamp, MAX_IMAGE_BYTES, Snapshot, Vault, image_type, visible_path};
pub use vaults::{MountedVaults, Vaults};
