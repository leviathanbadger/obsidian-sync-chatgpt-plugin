//! Source locations for Markdown notes. No filesystem or network access.
mod frontmatter;
mod parse;
mod properties;
mod sections;
mod tags;
pub use tags::normalize_tag;
mod spans;

pub use frontmatter::Frontmatter;
pub use spans::{Block, Heading, Image, Lines, Link, Structure, line_starts};
