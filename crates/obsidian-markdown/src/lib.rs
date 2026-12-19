//! Source locations for Markdown notes. No filesystem or network access.
mod frontmatter;
mod parse;
mod spans;

pub use frontmatter::Frontmatter;
pub use spans::{Block, Heading, Image, Lines, Structure, line_starts};
