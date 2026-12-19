//! Read-only access to explicitly configured Obsidian vaults.

mod daily;
mod error;
mod note;
mod vault;
mod vaults;

pub use error::VaultError;
pub use note::{NoteInfo, content_revision};
pub use vault::{Entry, FileStamp, Snapshot, Vault};
pub use vaults::{MountedVaults, Vaults};
