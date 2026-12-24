//! Read-only access to explicitly configured Obsidian vaults.

mod daily;
mod error;
mod note;
mod path;
mod vault;
mod vaults;
pub mod write_policy;

pub use daily::{DailyNotes, daily_dates, parse_date};
pub use error::VaultError;
pub use note::{FileId, NoteInfo, content_revision};
pub use obsidian_fs::visible_path;
pub use path::LinkPath;
pub use vault::{
    AttachmentDigest, Entry, FileStamp, MAX_ATTACHMENT_BYTES, MAX_IMAGE_BYTES, Snapshot, Vault,
    image_type, is_markdown,
};
pub use vaults::{MountedVaults, Vaults};
