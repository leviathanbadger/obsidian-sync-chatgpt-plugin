# obsidian-sync-chatgpt-plugin

ChatGPT plugin for reading (and eventually writing to) Obsidian vaults.
Not for general/public use, although people are free to host their own versions for ChatGPT to access their own vaults.
Vaults are hardcoded, configured via environment files not included in the repository. Changes are not supported without
restarting the app, and discovery is not an intended feature (now or in the future.)

Written in rust. MCP server via rmcp. Auth via some kind of oauth.
