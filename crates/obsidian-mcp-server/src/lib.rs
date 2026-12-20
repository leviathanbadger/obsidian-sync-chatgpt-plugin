//! MCP tool registration and handlers, independent of the HTTP transport.

mod server;
mod tools;

pub use obsidian_search::comments::Options as CommentOptions;
pub use server::Server;
