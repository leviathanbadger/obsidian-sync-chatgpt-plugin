//! Read-only access to explicitly configured Obsidian vaults.

mod daily;
mod error;
mod vault;
mod vaults;

pub use error::VaultError;
pub use vault::{Entry, Vault};
pub use vaults::{MountedVaults, Vaults};
