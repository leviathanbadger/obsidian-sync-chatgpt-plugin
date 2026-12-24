import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { load } from "./load.mjs";
import { once } from "node:events";

const { Reader, validPort } = await load("client");
const { highlight } = await load("highlight");

function marks(match, field = "snippet") {
  const pieces = [],
    marked = [];
  highlight(
    {
      append: (text) => pieces.push(text),
      createEl(tag, { text }) {
        assert.equal(tag, "mark");
        marked.push(text);
        pieces.push(text);
      },
    },
    match,
    field,
  );
  assert.equal(pieces.join(""), match[field]);
  return marked;
}

test("mark repeated server matches by code point and preserve literal markup", () => {
  const match = {
    path: "👓 Child/Children.md",
    path_ranges: [[8, 16]],
    snippet: "🌎 ran <b>run</b> ran.",
    snippet_ranges: [
      [2, 5],
      [9, 12],
      [17, 20],
    ],
    matched_terms: ["ran"],
  };
  assert.deepEqual(marks(match), ["ran", "run", "ran"]);
  assert.deepEqual(marks(match, "path"), ["Children"]);
});

test("skip invalid ranges without cutting text or overriding empty ranges", () => {
  const hit = {
    snippet: "🌊 Blue sea",
    matched_terms: ["blue"],
    snippet_ranges: [],
  };
  assert.deepEqual(marks(hit), []);
  hit.snippet_ranges = [
    null,
    [-1, 1],
    [2, 6],
    [4, 8],
    [7, 11],
    [1.5, 2],
    ["7", 10],
    [7, 10],
  ];
  assert.deepEqual(marks(hit), ["Blue", "sea"]);
});

test("older readers highlight actual indexed terms with accent folding and whole words", () => {
  const hit = {
    snippet: "🧭 Children bought Café cafe\u0301 cafeteria",
    path: "Children/Children.md",
    matched_terms: ["children", "bought", "cafe", "md"],
  };
  assert.deepEqual(marks(hit), ["Children", "bought", "Café", "cafe\u0301"]);
  assert.deepEqual(marks(hit, "path"), ["Children"]);
});
const { matchFocus, findImage, revision } = await load("selection");

async function setup(t, respond) {
  const calls = [];
  const server = createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) body += chunk;
    const {
      id,
      method,
      params: { name, arguments: args },
    } = JSON.parse(body);
    calls.push({ url: req.url, method, name, args });
    const result = respond(name, args, calls.length);
    if (result.redirect) {
      res.writeHead(302, { Location: "/redirect" });
      res.end();
      return;
    }
    res.end(
      JSON.stringify({
        id,
        jsonrpc: "2.0",
        result: result.isError ? result : { structuredContent: result },
      }),
    );
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const reader = new Reader(server.address().port, "Sample");
  t.after(() => {
    reader.close();
    server.close();
  });
  return { reader, calls, signal: new AbortController().signal };
}

test("search is vault scoped and preserves index zero and comment provenance", async (t) => {
  const { reader, calls, signal } = await setup(t, () => ({
    results: [{ image_index: 0, revision: "v" }],
  }));
  const [hit] = await reader.search("tide", signal);
  assert.deepEqual(calls, [
    {
      url: "/mcp",
      method: "tools/call",
      name: "search_notes",
      args: { query: "tide", vault: "Sample", limit: 20, excerpt_length: 240 },
    },
  ]);
  assert.deepEqual(matchFocus(hit), { tab: "Images", id: 0, revision: "v" });
  assert.equal(matchFocus({ video_index: 0 }).tab, "Videos");
  assert.equal(matchFocus({ video_index: 1, comment_id: "a" }).tab, "Comments");
  assert.equal(matchFocus({ image_index: null, video_index: null }), undefined);
});

test("follow outline pages and pin image and video requests to the revision", async (t) => {
  const { reader, calls, signal } = await setup(t, (name, args) =>
    name !== "get_outline"
      ? { status: "pending" }
      : args.offset
        ? {
            images: [{ image_index: 1 }],
            videos: [{ video_index: 0 }],
            revision: "rev",
          }
        : {
            images: [{ image_index: 0 }],
            videos: [],
            revision: "rev",
            next_offset: 6,
          },
  );
  const doc = await reader.outline("Test.md", signal);
  assert.equal(doc.images.length, 2);
  assert.equal(doc.videos.length, 1);
  await reader.image("Test.md", doc.revision, 1, signal);
  await reader.video("Test.md", doc.revision, 0, signal);
  assert.equal(calls[1].args.offset, 6);
  for (const c of calls.slice(1)) assert.equal(c.args.revision, "rev");
  assert.deepEqual(
    calls.slice(-2).map((c) => c.name),
    ["get_image_description", "get_video_metadata"],
  );
});

test("line matching handles repeated files and refuses ambiguous embeds", () => {
  const images = [
    { start_line: 2, target: "a" },
    { start_line: 9, target: "a" },
    { start_line: 9, target: "b" },
  ];
  assert.equal(findImage(images, 9, "a"), images[1]);
  assert.equal(findImage(images, 9, "other"), undefined);
  assert.equal(findImage(images, 2, "a"), images[0]);
  assert.equal(findImage([...images, images[0]], 2, "a"), undefined);
  assert.equal(
    revision("abc"),
    "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
  );
  assert.notEqual(revision("a\r\n"), revision("a\n"));
});

test("read all server pages, discard off-note comments and guard media versions", async (t) => {
  const item = { id: "a", version: "v1", path: "Test.md" };
  const { reader, signal } = await setup(t, (name, args) =>
    name === "list_comments"
      ? args.offset
        ? { comments: [{ ...item, id: "b" }] }
        : {
            comments: [item, { ...item, path: "Elsewhere.md" }],
            next_offset: 2,
          }
      : {
          comment: item,
          media: {
            analysis: [{ index: args.analysis_offset }],
            next_analysis_offset: args.analysis_offset ? null : 1,
          },
        },
  );
  assert.deepEqual(
    (await reader.comments(item.path, signal)).map((c) => c.id),
    ["a", "b"],
  );
  assert.deepEqual(await reader.commentMedia(item, signal), [
    { index: 0 },
    { index: 1 },
  ]);
  await assert.rejects(
    reader.commentMedia({ ...item, version: "v2" }, signal),
    /changed/,
  );
});

test("pin comment pages and jump to matched media with one version-checked request", async (t) => {
  const item = { id: "note", path: "Note.md", version: "before" };
  const { reader, calls, signal } = await setup(t, (name, args) =>
    name === "list_comments"
      ? {
          comments: args.offset ? [] : [item],
          snapshot: "fixed",
          next_offset: args.offset ? null : 1,
        }
      : {
          comment: item,
          media: {
            analysis: [
              { kind: "image", index: 4 },
              { kind: "image", index: 5 },
            ],
            next_analysis_offset: 8,
          },
        },
  );
  await reader.comments(item.path, signal);
  assert.equal(calls[1].args.snapshot, "fixed");
  const result = await reader.commentMedia(item, signal, 4);
  assert.deepEqual(result, [{ kind: "image", index: 4 }]);
  assert.equal(calls.length, 3);
  assert.equal(calls[2].args.expected_version, "before");
  assert.equal(calls[2].args.analysis_offset, 4);
});

test("deletion requires version and server acknowledgement, no retry on conflicts", async (t) => {
  const item = { id: "a", version: "v1" };
  const { reader, calls } = await setup(t, (_, args, i) =>
    i === 1
      ? { isError: true, content: [{ text: "Version mismatch" }] }
      : { deleted: i === 3, comment: item },
  );
  await assert.rejects(reader.deleteComment({ id: "a" }), /version/);
  await assert.rejects(reader.deleteComment(item), /Version mismatch/);
  assert.equal(calls.length, 1);
  await assert.rejects(reader.deleteComment(item), /unconfirmed/);
  await reader.deleteComment(item);
  for (const call of calls) {
    assert.equal(call.name, "delete_comment");
    assert.deepEqual(call.args, {
      vault: "Sample",
      comment_id: "a",
      expected_version: "v1",
    });
  }
});

test("reject invalid destinations, redirects, and non-advancing pagination", async (t) => {
  for (const port of [0, 65536, 1.2, "8765", null])
    assert.equal(validPort(port), false);
  const { reader, calls, signal } = await setup(t, (name) =>
    name === "list_vaults"
      ? { redirect: true }
      : { comments: [], next_offset: 0 },
  );
  await assert.rejects(reader.check(), /302/);
  assert.equal(calls.length, 1);
  await assert.rejects(reader.comments("Test.md", signal), /Invalid page/);
});

test("stop when advancing offsets omit comment or media entries", async (t) => {
  const item = { id: "a", version: "1", path: "Test.md" };
  const { reader, calls, signal } = await setup(t, (name) =>
    name === "list_comments"
      ? { comments: [item], next_offset: 2 }
      : { comment: item, media: { analysis: [], next_analysis_offset: 1 } },
  );
  await assert.rejects(reader.comments(item.path, signal), /Invalid page/);
  await assert.rejects(reader.commentMedia(item, signal), /Invalid page/);
  assert.equal(calls.length, 2);
});
