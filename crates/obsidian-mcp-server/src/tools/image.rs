use super::note::Note;
use obsidian_images::{Picture, RemoteImages};
use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileId, Vault};
use rmcp::{
    model::{CallToolResult, ContentBlock},
    schemars,
};
use serde::Deserialize;

// Allow space for Base64 expansion and MCP framing on constrained transports.
const AUTO_BYTES: usize = 5 * 1024 * 1024;

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Auto,
    Original,
    Preview,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetImageMetadata {
    pub vault: String,
    /// Vault-relative image file, or Markdown note when image_index is given.
    path: String,
    /// Zero-based embed from get_outline or search_notes.
    image_index: Option<usize>,
    /// Optional note revision with image_index.
    revision: Option<String>,
}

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
    /// auto (default) previews images over 5 MiB. preview requests a static PNG
    /// up to 1024 px. original requests the exact bytes and can exceed client limits.
    #[serde(default)]
    mode: Mode,
}

impl ReadImage {
    pub fn run(
        self,
        vault: &Vault,
        search: &WatchedIndex,
        remote: Option<&RemoteImages>,
    ) -> Result<CallToolResult, String> {
        let target = GetImageMetadata {
            vault: self.vault,
            path: self.path,
            image_index: self.image_index,
            revision: self.revision,
        };
        self.mode.response(target.load(vault, search, remote)?)
    }
}

impl GetImageMetadata {
    pub fn load(
        self,
        vault: &Vault,
        search: &WatchedIndex,
        remote: Option<&RemoteImages>,
    ) -> Result<Picture, String> {
        if let Some((scheme, _)) = self.path.trim_start().split_once("://")
            && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        {
            return Err(
                "Direct URLs are not supported. Remote images must be embedded in a Markdown \
                 note and come from a vault-approved origin. Use get_outline on the note, then \
                 call read_image with the note's path and the image_index."
                    .into(),
            );
        }
        let picture = if let Some(i) = self.image_index {
            let file = FileId {
                vault: self.vault.clone(),
                path: self.path.clone(),
            };
            let note = Note::read(vault, search, file, self.revision)?;
            let image = note.structure.images.get(i).ok_or("Unknown image index")?;
            Picture::read_embed(vault, &self.path, image, |url| {
                if !obsidian_vaults::is_markdown(&self.path) {
                    return Err("Remote images require a Markdown note.".into());
                }
                remote
                    .ok_or("Remote image reads are disabled.")?
                    .fetch(&self.vault, url)
            })?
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
        Ok(picture)
    }
}

impl Mode {
    fn response(self, picture: Picture) -> Result<CallToolResult, String> {
        let preview = match self {
            Self::Auto => picture.bytes.len() > AUTO_BYTES,
            Self::Original => false,
            Self::Preview => true,
        };
        if !preview {
            return Ok(CallToolResult::success(vec![ContentBlock::image(
                picture.base64(),
                picture.mime,
            )]));
        }
        let view = picture.preview()?;
        if view.picture.bytes.len() > AUTO_BYTES {
            return Err("Preview exceeds the response budget.".into());
        }
        let label = format!(
            "Static PNG preview ({} x {}). Original {} ({} x {}, {} bytes). \
             Use mode=original only if the client accepts the full response.",
            view.width,
            view.height,
            picture.mime,
            view.source_width,
            view.source_height,
            picture.bytes.len()
        );
        Ok(CallToolResult::success(vec![
            ContentBlock::image(view.picture.base64(), view.picture.mime),
            ContentBlock::text(label),
        ]))
    }
}
