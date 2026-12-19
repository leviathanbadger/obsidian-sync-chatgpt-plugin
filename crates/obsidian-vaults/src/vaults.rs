use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{Vault, VaultError};

pub type MountedVaults = BTreeMap<String, Vault>;

/// A nonempty set of unique, single-component directory names.
#[derive(Debug)]
pub struct Vaults {
    names: BTreeSet<String>,
}

impl Vaults {
    pub fn new(names: Vec<String>) -> Result<Self, VaultError> {
        if names.is_empty() {
            return Err(VaultError::Empty);
        }
        let mut unique = BTreeSet::new();
        for name in names {
            if name.trim().is_empty()
                || name.starts_with('.')
                || name.contains(['/', '\\', ':'])
                || name.chars().any(|c| c < ' ')
                || !unique.insert(name)
            {
                return Err(VaultError::InvalidName);
            }
        }
        Ok(Self { names: unique })
    }

    /// Open only the explicitly named directories. No parent path is retained.
    pub fn mount(self, root: &Path) -> Result<MountedVaults, VaultError> {
        let root = Dir::open_ambient_dir(root, ambient_authority())
            .map_err(|_| VaultError::MissingMount)?;
        self.names
            .into_iter()
            .map(|name| {
                let vault = Vault::open(&root, &name).map_err(|_| VaultError::MissingMount)?;
                Ok((name, vault))
            })
            .collect()
    }
}
