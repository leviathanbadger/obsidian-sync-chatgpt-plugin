//! Source locations for Markdown notes. No filesystem or network access.
pub mod catalog;
mod frontmatter;
mod parse;
mod properties;
mod sections;
mod tags;
mod tasks;
mod video;
pub use tags::normalize_tag;
pub use tasks::{Task, TaskDates, deletes_on_completion};
pub use video::{Video, VideoId};
mod spans;

pub use frontmatter::Frontmatter;
pub use spans::{Block, Heading, Image, Lines, Link, Structure, line_starts};
