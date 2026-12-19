//! Vault image references and optional cached descriptions.
mod openai;
mod source;
pub use openai::{Activity, Analyzer, Settings};
pub use source::{Picture, Source};
