# Vault Companion

Review the local MCP reader’s annotations in Obsidian Desktop 1.15.1 or later.
The plugin has no model credentials and makes no direct calls to media providers.

## Installation

1. Use the three files from `dist/` or extract `vault-companion.zip` into
   `<vault>/.obsidian/plugins/vault-companion/`. The folder should contain
   `main.js`, `manifest.json` and `styles.css` directly. For an upgrade, replace
   those three files and keep your existing `data.json`.
2. In **Settings → Community plugins**, enable **Vault Companion**. Reload
   Obsidian if the new plugin isn't listed. Repeat for each desktop vault.
3. In **Settings → Vault Companion**, use **Save and test**. The default
   server vault name is the open vault’s folder name. Enter the exact configured
   name if the reader uses an alias. Use the corresponding vault to avoid
   reviewing or deleting comments on a different note with the same path.

The plugin talks directly to `http://127.0.0.1:8765/mcp`. The port can be
changed. Only use a trusted local reader. The connection has no HTTP authentication.
The [Windows tunnel service](../README.md#secure-mcp-tunnel-with-docker-mcp-toolkit)
maintains the forward, so deployments can keep `--no-forward` while it is running.
For a standalone forward, run `python tools/forward.py start` from the repository
root. Docker MCP Toolkit and the outbound tunnel are outside the plugin’s request path.

## Review a note

- Click the notebook icon in the note header or run **Vault Companion: View
  note details** in the command palette. A pair of speech bubbles indicates
  attached comments. The tooltip gives the count. Opening a file, refreshing
  details and a minute timer update the indicator.
- **Comments** renders Markdown bodies beneath plain titles, self-reported
  sources and timestamps. Relative links, wikilinks and image embeds use the
  attached note as their source. Follow a link to open an existing vault file.
  Missing targets stay inactive. Local raster images display inline. External
  media appear as links you can choose to open. HTML and code blocks stay
  inert and community plugin processors do not run on comments.
  **Check attached media** loads descriptions for media in that comment.
  The trash button asks for confirmation. Deletion affects every client of the
  server. A changed version requires a refresh. There are no create, edit or
  reattach controls. Comment storage requires the server’s Redis comments feature.
- **Images** and **Videos** show indexed descriptions or processing status.
  Video cards separate the AI description from the publisher’s metadata.
  Use the refresh icon to check pending work. The plugin retrieves ten entries
  at a time with at most three concurrent media requests per panel.
- In **Live Preview**, hover over an image and click the eye beside **Edit
  this block**. The plugin checks the editor text, local file revision and source
  line. If the embed is ambiguous or sync is behind, it shows the reader’s
  image list with a warning. Source mode has no rendered image toolbar.

The reader receives vault names, note paths and identifiers for these lookups.
The plugin hashes the local note on this device. It never uploads note bodies,
loads external embeds from returned text or writes to Markdown files.

## Search

Open the core **Search** pane, expand **Search settings** and enable **Search MCP
notes and media**. The switch is off by default and also appears in the plugin
settings. When enabled, the plugin sends the current search text to the reader
after a short typing delay. It shows up to 20 ranked matches above Obsidian’s
own results. Select a match to open the local note and, for a comment, image or
video hit, its details. Results can include regular note text because the reader
uses one index. Use plain language for MCP matches. Obsidian’s operators, case
settings and sorting apply only to its own results.

The Search controls and image toolbar depend on Obsidian’s desktop UI structure.
If a theme or update changes those controls, use the command palette for details.

On updated readers, each result distinguishes agent comments, publisher metadata
and generated media text. Selecting a comment media match jumps to its exact
description with a version check. A warning replaces that shortcut if the
comment changed. A refresh restarts any invalidated comment listing.

The plugin highlights matches in the filename and snippet, including the
actual spelling of synonyms, inflections and corrected typos. With an older
reader, highlighting is limited to the word forms in `matched_terms`.

## Build and test

From the repository root with Node.js 22 and npm installed, run

```bash
cd obsidian-plugin
npm ci
npm test
npm run build
```

The build type-checks the plugin and writes the three installation files to
`dist/`. Tests use a disposable loopback server and synthetic data. They require
no vault, API key or running MCP server.

For desktop regression checks, use a disposable vault with a matching test
reader. Open two notes, one with agent comments and one without. Check both
header icons. Embed the same image twice on separate lines and verify that
each shortcut opens its own line. Check the video’s publisher and AI text,
toggle Search on and off, and follow a media hit. Cancel a deletion before
confirming a second attempt on a disposable comment. Check that the badge
updates and that disabling the plugin removes the controls.
