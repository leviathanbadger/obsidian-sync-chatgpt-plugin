//! Source locations for Markdown notes. No filesystem or network access.
mod parse;
mod spans;

pub use spans::{Block, Heading, Image, Lines, Structure, line_starts};
