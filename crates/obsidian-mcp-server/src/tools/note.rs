use std::sync::Arc;

use obsidian_markdown::Structure;
use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileId, Vault, content_revision};

pub(super) struct Note {
    pub text: String,
    pub revision: String,
    pub structure: Arc<Structure>,
}

impl Note {
    pub fn read(
        vault: &Vault,
        search: &WatchedIndex,
        file: FileId,
        expected: Option<String>,
    ) -> Result<Self, String> {
        // Reopen through the vault even on a cache hit. Never serve stale
        // indexed content after a rename, deletion or permission change.
        let text = vault.read_file(&file.path).map_err(|e| e.to_string())?;
        let (revision, cached) = match search.cached_note(&file, &text) {
            Some((revision, structure)) => (revision, Some(structure)),
            None => (content_revision(&text), None),
        };
        if expected.is_some_and(|value| value != revision) {
            return Err(
                "Revision mismatch. Refresh get_outline or search_notes before retrying.".into(),
            );
        }
        let structure = cached.unwrap_or_else(|| Arc::new(Structure::parse(&text)));
        Ok(Self {
            text,
            revision,
            structure,
        })
    }
}
