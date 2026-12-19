use super::note::Note;
use obsidian_images::{Picture, Source};
use obsidian_search::{FileId, WatchedIndex};
use obsidian_vaults::Vault;
use rmcp::{model::ContentBlock, schemars};
use serde::Deserialize;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadImage {
    pub vault: String,
    /// Vault-relative image file, or Markdown note when image_index is given.
    path: String,
    /// Zero-based embed from get_outline or search_notes.
    image_index: Option<usize>,
    /// Optional note revision with image_index.
    revision: Option<String>,
}

impl ReadImage {
    pub fn run(self, vault: &Vault, search: &WatchedIndex) -> Result<ContentBlock, String> {
        let picture = if let Some(i) = self.image_index {
            let file = FileId {
                vault: self.vault,
                path: self.path.clone(),
            };
            let note = Note::read(vault, search, file, self.revision)?;
            let image = note.structure.images.get(i).ok_or("Unknown image index")?;
            let source = Source::resolve(&self.path, image, &vault.snapshot().images);
            if matches!(source, Some(Source::Remote(_))) {
                return Err("Remote URLs cannot be fetched by read_image.".into());
            }
            source.and_then(|s| s.picture(vault))
        } else {
            if self.revision.is_some() {
                return Err("Use a note revision only with image_index.".into());
            }
            Picture::read(vault, &self.path)
        }
        .ok_or(
            "Expected an accessible PNG, JPEG, WebP or GIF up to 8 MiB. \
             Use an exact path for ambiguous names.",
        )?;
        Ok(ContentBlock::image(picture.base64(), picture.mime))
    }
}
