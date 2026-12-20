import { test } from "node:test";
import assert from "node:assert/strict";
import { load } from "./load.mjs";

const { renderComment } = await load("comment");

function fixture(body) {
  const nodes = [],
    lookedUp = [],
    opened = [];
  const source = { path: "Trips/Day.md" };
  const app = {
    metadataCache: {
      getFirstLinkpathDest(path, from) {
        lookedUp.push([path, from]);
        if (path === "Missing") return null;
        return { path, extension: path.split(".").pop() };
      },
    },
    vault: { getResourcePath: (file) => "vault:" + file.path },
  };
  // Record only the DOM operations used by the renderer. No HTML parsing.
  function createEl(tag, { text = "", attr = {} } = {}) {
    const node = {
      tag,
      attr,
      text,
      ownerDocument: { createElement: createEl },
      createEl,
      createSpan: (opts) => createEl("span", opts),
      createDiv: (opts) => createEl("div", opts),
      append(value) {
        if (typeof value === "string") this.text += value;
      },
    };
    nodes.push(node);
    return node;
  }
  renderComment(createEl("section"), body, app, source, (file, anchor, tab) =>
    opened.push([file.path, anchor, tab]),
  );
  return {
    all: (tag) => nodes.filter((node) => node.tag === tag),
    lookedUp,
    opened,
  };
}

test("comment links and image embeds use the attached note as source", () => {
  const { all, lookedUp, opened } = fixture(
    [
      "## **Plans**",
      "- [Trail](../Trail%20map.md#Stop%202)",
      "- [[Neighbour#^block|Near]] and [Here](#Today) and [[Missing]]",
      "![map](./map.png) ![[Photo.jpg|100]]",
    ].join("\n"),
  );
  assert.equal(all("h2").length, 1);
  assert.equal(all("strong")[0].text, "Plans");
  assert.equal(all("li").length, 2);
  assert.deepEqual(
    lookedUp,
    ["../Trail map.md", "Neighbour", "Missing", "./map.png", "Photo.jpg"].map(
      (path) => [path, "Trips/Day.md"],
    ),
  );
  assert.deepEqual(
    all("img").map((img) => img.attr.src),
    ["vault:./map.png", "vault:Photo.jpg"],
  );
  assert.equal(all("img")[1].width, 100);
  assert.deepEqual(
    all("a").map((a) => a.text),
    ["Trail", "Near", "Here"],
  );
  for (const a of all("a"))
    a.onclick({ preventDefault() {}, stopPropagation() {}, ctrlKey: true });
  assert.deepEqual(opened, [
    ["../Trail map.md", "#Stop 2", true],
    ["Neighbour", "#^block", true],
    ["Trips/Day.md", "#Today", true],
  ]);
});

test("comments never load remote embeds or execute code and unsafe links", () => {
  const { all, lookedUp } = fixture(
    [
      '<img src=x onerror="alert(1)"> <iframe src="file:///x">',
      "![photo](https://example.invalid/photo.png) https://youtu.be/aBc_1234-XY",
      "[run](obsidian://command) [[file:///secret]] [network](//host/file)",
      "[bad](javascript:alert(1)) [bad](%6Fbsidian%3A//command)",
      "Index.md and `[[code]]`",
      "~~~dataviewjs",
      "![[no.png]]",
      "~~~",
    ].join("\n"),
  );
  assert.deepEqual(lookedUp, []);
  assert.equal(all("img").length + all("iframe").length, 0);
  assert.deepEqual(
    all("code").map((c) => c.text.trim()),
    ["[[code]]", "![[no.png]]"],
  );
  assert.deepEqual(
    all("a").map((a) => a.attr.href),
    ["https://example.invalid/photo.png", "https://youtu.be/aBc_1234-XY"],
  );
});
