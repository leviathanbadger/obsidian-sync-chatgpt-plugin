//! Vault image references and optional cached descriptions.
pub const MAX_CAPTION_BYTES: usize = 16 * 1024;

mod openai;
mod source;
pub use openai::{Activity, Analyzer, Settings};
pub use source::{Catalog, Picture, Source};
