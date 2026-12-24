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

## Review queued edits on Windows

Vault Companion 0.6.0 includes an optional approval inbox. Upgrade the
[Headless author](../docs/headless-writer.md#configure-one-vault) first.
Use a trusted vault, plugin installation, Windows account and Docker Desktop
cluster. This feature runs Docker Desktop's bundled `kubectl.exe` from
`%ProgramFiles%` with your normal user kubeconfig. It needs permission to get
the `obsidian-writer-mcp` Deployment and exec into its author in `docker-desktop`,
namespace `mcp`. Keep that privilege away from MCP clients. Desktop review connects directly to the author. Enabling writes also makes
the planner available to the private tunnel when deployed.

1. Save the correct **Server vault name**. Enable **Review edits on this
   computer** in Vault Companion settings. This choice defaults off and is
   stored in local storage for this vault and server name. It is independent
   of the reader's connection test. Enabling it starts background checks
   and updates the status bar without opening the review window.
2. Click **Edits** in the status bar or run **Vault Companion: Review pending
   edits**. The count covers requests awaiting a person and conflicts.
   Automatic submissions that already have approval are excluded. Media
   warnings still require a decision in automatic mode.

   Refresh keeps the current list visible at half opacity. If the refresh
   fails, those rows stay disabled until the next successful refresh.
   With multiple requests, deciding one returns you to the list immediately.
   You can open another review while the first decision finishes. **Approving**,
   **Denying** and **Queued** rows cannot be submitted again.

   **Approve all** publishes the number of eligible requests shown on the
   button, even in approval simulation mode. Hover continuously for three
   seconds, then click. Moving away, losing window focus or refreshing
   resets the timer. Warnings and conflicts still require individual review.
   New requests aren't included. The plugin checks the listed version, paths,
   warnings and local revisions before each approval. Each request publishes
   separately. If a check fails or a decision is uncertain, the remaining
   decisions stay unsent. Earlier saves remain in effect.
3. A single new request opens directly. For multiple requests choose
   **Review**. Check each destination, the version and warnings. **Approval policy**
   shows one reason for manual review. Expand it for all matching rules,
   earlier assessments, moderation counts and operation results. Warnings
   and skipped operations stay visible. The preview shows line numbers before and
   after the change, with up to five unchanged lines on each side. Use
   **Show more context** to expand a gap. Links, images, Markdown and plugin
   code stay inert. Expand the proposal details for exact escaped text,
   byte offset and both revisions.

   A multi-note request shows a separate diff for each destination. One
   approval or denial covers all notes. Upgrade to 0.5.0 before reviewing
   these requests. Earlier clients cannot confirm all destinations.

   The plugin reads every destination in the open vault and verifies the
   SHA-256 revisions of both the original and the reconstructed result.
   If verification fails, the raw edit stays visible but publishing is
   unavailable. Check the vault and Sync, then choose **Reload preview**.
   You can still deny the proposal or dismiss a conflict.

   The author can publish independent approvals together. While the reader
   verifies an earlier save, you can review or deny another proposal.
   The plugin checks again on focus and every 30 seconds. When verification
   clears, it reloads the preview and checks every local note before offering
   publication. Choose **Reload preview** to check sooner. If the earlier
   save needs operator recovery, follow the recovery instructions below.
   If another publication starts just before you click, the plugin tells
   you the approval was blocked and returns to review. It never retries
   a decision automatically.

4. **Approve and publish** immediately authorizes publication to Obsidian
   Sync. If screening is incomplete or raises a warning, inspect the content
   before choosing **Accept warning and publish**. Both buttons authorize
   a real edit even when conditional approval rules are in simulation.
   The author may relocate operations after an independent change. Set `writes.approval.reapproveAfterRebase`
   to `true` to require the latest preview. **Deny** and **Dismiss conflict**
   act immediately and require the current version. The inbox closes after
   the last decision when the author confirms the queue is empty. Errors
   and uncertain outcomes keep it open for follow-up.
   Choose **All requests** or close the window to leave an edit pending.
   Closing the window leaves clicked decisions running, including the
   remaining requests in an approved batch.
5. If the author reports a change, inspect the latest preview. If a decision
   times out, use **Check last decision** during the current session or
   check `get_edit_status` with the proposal ID. Never resubmit to resolve
   an uncertain upload. [Verify or recover](../docs/headless-writer.md#verify-and-recover)
   before proceeding. A published upload can still await independent verification.

The plugin checks on startup, on focus and every 30 seconds while Obsidian
is running. Background timers can be delayed. On Windows it requests a
numbered taskbar overlay and flashes the window button for new or revised
requests while unfocused. Focusing stops the flash. The count clears when
the queue empties or you disable the feature. Availability depends on
Obsidian's Electron integration and Windows taskbar settings. When flashing
is unavailable, the plugin attempts a desktop notification with the count,
without vault names, paths or note text. Windows notification settings can
suppress it. Click the notification to open the queue.

The plugin opens a private author process with a fixed command and sends
the vault and request over stdin. The author verifies the vault and the
displayed proposal version, then uses the same preflight and publication
checks as terminal review. Neither the HTTP reader nor the remote tunnel
accepts approval decisions. The plugin never writes the local Markdown file
directly. Sync delivers the approved edit to the desktop.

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
The plugin hashes the local note on this device. Review lookups never
upload note bodies, load external embeds or edit the note.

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
