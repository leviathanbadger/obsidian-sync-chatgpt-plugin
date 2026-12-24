pub(crate) mod analysis;
pub(crate) mod attachments;
pub(crate) mod changes;
pub(crate) mod comments;
pub(crate) mod daily;
pub(crate) mod directory;
pub(crate) mod discovery;
mod excerpt;
pub(crate) mod files;
pub(crate) mod image;
pub(crate) mod image_description;
pub(crate) mod inventory;
pub(crate) mod links;
pub(crate) mod note;
pub(crate) mod outline;
mod page;
pub(crate) mod search;
pub(crate) mod section;
pub(crate) mod status;
pub(crate) mod sync;
pub(crate) mod tasks;
pub(crate) mod vaults;
pub(crate) mod video;

pub(crate) trait MediaResponse {
    fn version(&self) -> &str;
    fn pending_path(&self) -> Option<&str>;
}
