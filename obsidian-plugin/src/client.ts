import { request } from "node:http";
import type { Analysis, Comment, ToolResults } from "./types";

export function validPort(port: unknown): port is number {
  return (
    typeof port === "number" &&
    Number.isInteger(port) &&
    port > 0 &&
    port <= 65535
  );
}

export function errorText(error: unknown) {
  return error instanceof Error
    ? error.message
    : "Unable to read the response.";
}

// Bound the whole traversal too. Increasing offsets alone do not guarantee
// termination, and each page can hold several megabytes of media metadata.
class Pages {
  private remaining = 32 * 1024 * 1024;
  private count = 0;
  consume(bytes: number) {
    this.remaining -= bytes;
    if (++this.count > 512 || this.remaining < 0)
      throw new Error("Reader pagination limit exceeded. Narrow the request.");
  }
}

function nextOffset(offset: number, next?: number | null, length?: number) {
  if (next == null) return null;
  if (
    !Number.isSafeInteger(next) ||
    next <= offset ||
    (length !== undefined && (length === 0 || next !== offset + length))
  )
    throw new Error("Invalid page from reader.");
  return next;
}

// This reader speaks stateless JSON over loopback. Never follow redirects or
// send note paths to a remote host, even if a synced setting was changed.
export class Reader {
  private counter = 0;
  private supportsVersions = false;
  private lifetime = new AbortController();
  constructor(
    readonly port: number,
    readonly vault: string,
  ) {
    if (!validPort(port)) throw new Error("Invalid local port.");
  }
  close() {
    this.lifetime.abort();
  }

  private async call<K extends keyof ToolResults>(
    name: K,
    args: Record<string, unknown>,
    signal?: AbortSignal,
    pages?: Pages,
  ): Promise<ToolResults[K]> {
    const id = ++this.counter;
    const body = JSON.stringify({
      jsonrpc: "2.0",
      id,
      method: "tools/call",
      params: {
        name,
        arguments: name === "list_vaults" ? {} : { vault: this.vault, ...args },
      },
    });
    const data = await new Promise<string>((resolve, reject) => {
      const cancel = AbortSignal.any([
        this.lifetime.signal,
        AbortSignal.timeout(15000),
        ...(signal ? [signal] : []),
      ]);
      const req = request(
        {
          host: "127.0.0.1",
          port: this.port,
          path: "/mcp",
          method: "POST",
          signal: cancel,
          headers: {
            "Content-Type": "application/json",
            Accept: "application/json, text/event-stream",
            "MCP-Protocol-Version": "2025-11-25",
            "Content-Length": Buffer.byteLength(body),
          },
        },
        (res) => {
          if (res.statusCode !== 200) {
            res.destroy();
            reject(
              new Error("Local reader returned HTTP " + res.statusCode + "."),
            );
            return;
          }
          const chunks: Buffer[] = [];
          let bytes = 0;
          res.on("data", (chunk: Buffer) => {
            bytes += chunk.length;
            if (bytes > 4 * 1024 * 1024) {
              reject(new Error("Reader response too large."));
              res.destroy();
            } else chunks.push(chunk);
          });
          res.on("error", () => reject(new Error("Reader disconnected.")));
          res.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
        },
      );
      req.on("error", () =>
        reject(
          new Error(
            "Cannot reach the local MCP reader. Check the port and forward.",
          ),
        ),
      );
      req.end(body);
    });
    pages?.consume(Buffer.byteLength(data));
    let reply;
    try {
      reply = JSON.parse(data);
    } catch {
      throw new Error("Expected JSON from the local MCP reader.");
    }
    if (reply?.id !== id || reply.jsonrpc !== "2.0")
      throw new Error("Unexpected MCP response.");
    const result = reply.result;
    if (result?.isError || !result?.structuredContent)
      throw new Error(
        String(
          result?.structuredContent?.error?.message ||
            result?.content?.[0]?.text ||
            reply.error?.message ||
            "Missing tool result.",
        ).slice(0, 240),
      );
    return result.structuredContent;
  }

  async check() {
    const { vaults } = await this.call("list_vaults", {});
    if (!vaults.includes(this.vault))
      throw new Error("Reader connected. Set the exact server vault name.");
  }

  async outline(path: string, signal: AbortSignal) {
    const pages = new Pages();
    const doc = await this.call(
      "get_outline",
      { path, limit: 200 },
      signal,
      pages,
    );
    let offset = nextOffset(0, doc.next_offset);
    while (offset !== null) {
      const page = await this.call(
        "get_outline",
        { path, revision: doc.revision, offset, limit: 200 },
        signal,
        pages,
      );
      if (page.revision !== doc.revision)
        throw new Error("Note changed. Refresh to try again.");
      doc.images.push(...page.images);
      doc.videos.push(...page.videos);
      offset = nextOffset(offset, page.next_offset);
    }
    return doc;
  }
  image(
    path: string,
    revision: string,
    image_index: number,
    signal: AbortSignal,
  ) {
    return this.call(
      "get_image_description",
      { path, revision, image_index },
      signal,
    );
  }
  video(
    path: string,
    revision: string,
    video_index: number,
    signal: AbortSignal,
  ) {
    return this.call(
      "get_video_metadata",
      { path, revision, video_index },
      signal,
    );
  }
  async count(path: string, signal: AbortSignal) {
    return (await this.call("list_comments", { path, limit: 1 }, signal)).total;
  }
  async comments(path: string, signal: AbortSignal) {
    const items: Comment[] = [];
    let snapshot: string | undefined;
    const pages = new Pages();
    let offset: number | null = 0;
    while (offset !== null) {
      const page = await this.call(
        "list_comments",
        { path, offset, limit: 16, snapshot },
        signal,
        pages,
      );
      if (snapshot && page.snapshot !== snapshot)
        throw new Error("Comments changed. Refresh to try again.");
      snapshot = page.snapshot;
      this.supportsVersions = !!snapshot;
      if (offset + page.comments.length > 64)
        throw new Error("Invalid page from reader.");
      items.push(...page.comments.filter((c) => c.path === path));
      offset = nextOffset(offset, page.next_offset, page.comments.length);
    }
    return items;
  }
  async commentMedia(item: Comment, signal: AbortSignal, matchOffset?: number) {
    const items: Analysis[] = [];
    const pages = new Pages();
    let offset: number | null = matchOffset ?? 0;
    while (offset !== null) {
      const result = await this.call(
        "get_comment",
        {
          comment_id: item.id,
          expected_version: this.supportsVersions ? item.version : undefined,
          include_analysis: true,
          analysis_offset: offset,
        },
        signal,
        pages,
      );
      if (
        result.comment.id !== item.id ||
        result.comment.version !== item.version
      )
        throw new Error("Comment changed. Refresh to try again.");
      if (matchOffset !== undefined)
        return result.media.analysis?.slice(0, 1) ?? [];
      items.push(...(result.media.analysis ?? []));
      offset = nextOffset(
        offset,
        result.media.next_analysis_offset,
        result.media.analysis?.length ?? 0,
      );
    }
    return items;
  }
  async deleteComment(item: Comment) {
    if (!item.version || !item.id) throw new Error("Missing comment version.");
    const result = await this.call("delete_comment", {
      comment_id: item.id,
      expected_version: item.version,
    });
    if (!result.deleted || result.comment.id !== item.id)
      throw new Error("Deletion unconfirmed. Refresh before retrying.");
  }
  async search(query: string, signal: AbortSignal) {
    return (
      await this.call(
        "search_notes",
        { query, limit: 20, excerpt_length: 240 },
        signal,
      )
    ).results;
  }
}
