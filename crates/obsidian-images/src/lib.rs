//! Vault image references and optional cached descriptions.
pub const MAX_CAPTION_BYTES: usize = 16 * 1024;

mod openai;
mod preview;
mod remote;
mod source;
pub use obsidian_raster::ImageMetadata;
pub use openai::{Analyzer, Moderator, Settings};
pub use preview::Preview;
pub use remote::{RemoteImages, RemoteOrigin, ReviewFetcher, fetch_attachment};
pub use source::{Catalog, Picture, Source};

/// Cumulative work for one vault, separate from the current set of embeds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Activity {
    pub cache_hits: u64,
    pub provider_attempts: u64,
    pub provider_errors: u64,
}
