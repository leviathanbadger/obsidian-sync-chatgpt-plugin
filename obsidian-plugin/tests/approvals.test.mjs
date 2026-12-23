import { test } from "node:test";
import assert from "node:assert/strict";
import { load } from "./load.mjs";

const { Author, visible } = await load("approval-client");
const { ApprovalAlerts } = await load("approval-alerts");
const { revision } = await load("selection");
const { reviewDiff, localContext } = await load("approval-diff");
const vault = "Test $1";
const containers = "author-12\tTest $$1\nplanner-0\tOther\n";
const version = {
  proposal_id: "a".repeat(64) + "." + "b".repeat(36),
  preview_version: 3,
  status: "awaiting_approval",
};
const row = { ...version, path: "Draft.md", media_warning: false };
const wrap = (result) => JSON.stringify({ vault, result });

test("Approval requests only use the selected author and send decisions over stdin", async () => {
  const sent = [];
  const author = new Author(vault, async (args, stdin) => {
    if (args[0] === "get") return containers;
    assert.deepEqual(args, [
      "exec",
      "-i",
      "deployment/obsidian-writer-mcp",
      "-c",
      "author-12",
      "--",
      "obsidian-writer-mcp",
      "desktop-review",
      "/etc/obsidian-mcp/config.yaml",
    ]);
    const message = JSON.parse(stdin);
    assert.equal(message.vault, vault);
    sent.push(message.action);
    if (message.action.kind === "list") return wrap({ pending: [row] });
    return wrap({ status: "saved_locally", transfer: { state: "published" } });
  });
  assert.deepEqual(await author.list(), [row]);
  assert.match(
    await author.decide(row, "approve"),
    /verification is still pending/,
  );
  assert.deepEqual(sent, [
    { kind: "list" },
    { ...version, kind: "decide", decision: "approve" },
  ]);
  await assert.rejects(
    author.decide({ ...version, status: "conflicted" }, "approve"),
  );
  author.close();
  await assert.rejects(author.decide(version, "deny"));
  assert.equal(sent.length, 2);
});

test("Fail closed on ambiguous, unsafe and stale bindings", async () => {
  for (const rows of [
    "author-0\tOther",
    containers + containers,
    "author-0 -- bash\tTest $$1",
  ]) {
    const author = new Author(vault, async (args) => {
      assert.equal(args[0], "get");
      return rows;
    });
    await assert.rejects(author.list(), /unavailable/);
  }
  for (const reply of [
    JSON.stringify({ vault: "Other", result: { pending: [] } }),
    wrap({ pending: [{ ...row, status: "approved" }] }),
  ]) {
    const author = new Author(vault, async (args) =>
      args[0] === "get" ? containers : reply,
    );
    await assert.rejects(author.list());
  }
  const stale = new Author(vault, async (args) =>
    args[0] === "get"
      ? containers
      : JSON.stringify({ vault, error: "Proposal changed" }),
  );
  await assert.rejects(stale.decide(version, "deny"), /Proposal changed/);
  assert.equal(visible("a\u202Eb\u001b"), "a\\u{202e}b\\u{1b}");
});

test("An interrupted decision is never retried, status can be checked separately", async () => {
  const actions = [];
  const author = new Author(vault, async (args, stdin) => {
    if (args[0] === "get") return containers;
    const { action } = JSON.parse(stdin);
    actions.push(action.kind);
    if (action.kind === "decide") throw new Error("private");
    return wrap({
      receipt: {
        ...version,
        status: "saved_locally",
        transfer: { state: "verified" },
      },
    });
  });
  await assert.rejects(author.decide(version, "approve"), /outcome unknown/);
  assert.match(await author.status(version.proposal_id), /verified/);
  assert.deepEqual(actions, ["decide", "inspect"]);
});

test("Taskbar tracks pending count, alerts once per version and clears on focus and unload", () => {
  const badges = [],
    flashes = [];
  const alerts = new ApprovalAlerts(() => {}, {
    badge: (n) => badges.push(n),
    flash: (b) => flashes.push(b),
  });
  alerts.update([row], false);
  alerts.update([row], false);
  alerts.focus();
  alerts.update([{ ...row, preview_version: 4 }], false);
  alerts.update([row, { ...row, proposal_id: "other" }], true);
  alerts.update([], false);
  alerts.update([row], false);
  alerts.close();
  assert.deepEqual(badges, [1, 2, 0, 1, 0]);
  assert.deepEqual(flashes, [true, false, true, false, true, false]);
});

test("Native fallback keeps paths private, opens only on click and expires with the request", (t) => {
  const toasts = [];
  t.after(() => {
    delete globalThis.Notification;
    delete globalThis.window;
  });
  globalThis.Notification = class {
    constructor(title, options) {
      this.text = title + options.body;
      toasts.push(this);
    }
    close() {
      this.closed = true;
    }
  };
  globalThis.window = { focus() {} };
  let opens = 0;
  const alerts = new ApprovalAlerts(() => opens++, null);
  alerts.update([row], false);
  alerts.update([row], false);
  assert.equal(toasts.length, 1);
  assert.ok(!toasts[0].text.includes(row.path));
  assert.equal(opens, 0);
  toasts[0].onclick();
  assert.equal(opens, 1);
  alerts.update([], false);
  assert.ok(toasts[0].closed);
  toasts[0].onclick();
  assert.equal(opens, 1);
});

function preview(prefix, removed, inserted, suffix = "") {
  return {
    offset: Buffer.byteLength(prefix),
    removed,
    inserted,
    outcomes: [],
    before_revision: revision(prefix + removed + suffix),
    after_revision: revision(prefix + inserted + suffix),
  };
}

test("Context preserves UTF-8 byte offsets, repeated tasks, CRLF and missing final newlines", () => {
  const prefix = "## 📋 Café\r\n- [ ] Repeat\r\n";
  const line = "- [ ] Repeat\r\n";
  for (const [start, removed, inserted, end] of [
    [prefix, "", line, line],
    [prefix, line, "", line],
    ["", "", "New top line\n", prefix],
    [prefix, "End", "New end", ""],
    [prefix, line, line.replace("\r", ""), ""],
    ["", "", "First line", ""],
    [prefix, "Old\nKeep\nOld\n", "New\nKeep\nNew\n", "Last"],
    ["", "Old\n".repeat(1025), "New\n".repeat(1025), ""],
  ]) {
    const before = start + removed + end;
    const runs = reviewDiff(before, preview(start, removed, inserted, end));
    const reconstruct = (omit) =>
      runs
        .filter((r) => r.sign !== omit)
        .flatMap((r) => r.lines)
        .join("");
    assert.equal(reconstruct("+"), before);
    assert.equal(reconstruct("-"), start + inserted + end);
  }
  const runs = reviewDiff(prefix + line, preview(prefix, "", line, line));
  assert.equal(runs[1].newLine, 3);
  assert.equal(runs[2].oldLine, 3);
  assert.equal(runs[2].newLine, 4);
  const batch = reviewDiff("a\nb\nc\n", preview("", "a\nb\nc\n", "x\nb\ny\n"));
  assert.deepEqual(
    batch.map((r) => r.sign),
    ["-", "+", " ", "-", "+"],
  );
});

test("Context requires exact local bytes, valid boundaries, both revisions and a stable file", async () => {
  const text = "😀\nold";
  const p = preview("😀\n", "old", "new");
  for (const changes of [
    { offset: 3 },
    { offset: -1 },
    { offset: 1.5 },
    { offset: NaN },
    { removed: "Old" },
    { inserted: "changed" },
    { before_revision: revision("other") },
    { after_revision: undefined },
    preview("😀\no", "ld", "new"),
  ])
    assert.equal(reviewDiff(text, { ...p, ...changes }), undefined);
  const detail = { path: row.path, receipt: { preview: p } };
  const file = { path: row.path, extension: "md", stat: { size: 9 } };
  const app = {
    vault: {
      getFileByPath: () => file,
      read: async () => {
        file.path = "Moved.md";
        return text;
      },
    },
    metadataCache: { getFileCache: () => null },
  };
  assert.equal(await localContext(app, detail), undefined);
  app.vault.getFileByPath = () => null;
  assert.equal(await localContext(app, detail), undefined);
});

test("A single review opens directly, shows inert context, and publishes only once from the reviewed version", async (t) => {
  const buttons = new Map(),
    text = [];
  const el = {
    empty() {
      if (this === el) buttons.clear();
    },
    addClass() {},
    show() {},
    hide() {},
    toggleClass() {},
    setText(value) {
      text.push(value);
    },
    createDiv(options) {
      return this.createEl("div", options);
    },
    createEl(tag, options = {}) {
      text.push(options.text);
      const child = Object.create(this);
      if (tag === "button") buttons.set(options.text, () => child.onclick());
      return child;
    },
  };
  globalThis.window = {
    setInterval() {},
    clearInterval() {},
    addEventListener() {},
    removeEventListener() {},
  };
  globalThis.document = { hasFocus: () => true };
  globalThis.fixture = { buttons, el };
  t.after(() => {
    delete globalThis.window;
    delete globalThis.document;
    delete globalThis.fixture;
  });
  const { Approvals } = await load("approvals", {
    alias: { obsidian: "./tests/obsidian-stub.mjs" },
  });
  const decisions = [];
  const prefix =
    "## Tasks\n### Family\n" + "Earlier\n".repeat(10) + "- [ ] Dinner\n";
  const suffix = "\t- [ ] Drinks\nNext\n";
  const p = preview(
    prefix,
    "\t- [ ] old\n",
    "\t- [ ] <img src=remote>\n",
    suffix,
  );
  let local = prefix + p.removed + suffix;
  const receipt = {
    ...version,
    conflicts: [],
    resolution: { rebased: false },
    media_review: [],
    screening: { checked: 1, unavailable: true, categories: ["custom"] },
    approval_history: [2, 3].map((preview_version) => ({
      preview_version,
      mode: "conditional",
      simulation: true,
      would_auto_approve: false,
      reasons: ["Rule 2 sensitive"],
    })),
    preview: p,
  };
  const author = {
    vault,
    list: async () => [row],
    inspect: async () => ({ path: row.path, receipt, media_warning: true }),
    decide: async (r, d) => {
      decisions.push([r, d]);
      return "Published";
    },
    close() {},
  };
  const file = {
    path: row.path,
    extension: "md",
    stat: { size: local.length },
  };
  const app = {
    vault: { getFileByPath: () => file, read: async () => local },
    metadataCache: {
      getFileCache: () => ({
        headings: ["Tasks", "Family"].map((heading, line) => ({
          heading,
          level: line + 2,
          position: { start: { line } },
        })),
      }),
    },
  };
  const owner = new Approvals(app, author, el);
  const tick = () => new Promise((resolve) => setImmediate(resolve));
  owner.open();
  await tick();
  assert.ok(!buttons.has("Review"));
  assert.ok(!buttons.has("Approve and publish"));
  assert.ok(buttons.has("Accept warning and publish"));
  for (const msg of [
    "Content requires inspection",
    "Earlier assessments",
    "conditional (simulation)",
    "Rule 2 sensitive",
    "Moderation incomplete",
    "Flagged: custom",
    "Tasks › Family",
    "Dinner",
    "Drinks",
    "+ ⇥   - [ ] <img src=remote>",
    "- ⇥   - [ ] old",
  ])
    assert.ok(
      text.some((v) => v?.includes(msg)),
      msg,
    );
  const more = [...buttons.keys()].find((s) =>
    s.startsWith("Show more context"),
  );
  buttons.get(more)();
  assert.ok(text.some((s) => s?.includes("### Family")));
  const stale = buttons.get("Accept warning and publish");
  buttons.get("Deny")();
  buttons.get("Cancel")();
  await tick();
  stale();
  assert.deepEqual(decisions, []);
  local = "Updated elsewhere";
  buttons.get("Review")();
  await tick();
  assert.ok(!buttons.has("Accept warning and publish"));
  assert.ok(!buttons.has("Approve and publish"));
  assert.ok(text.some((s) => s?.includes("Cannot verify")));
  local = prefix + p.removed + suffix;
  buttons.get("Reload preview")();
  await tick();
  const confirm = buttons.get("Accept warning and publish");
  confirm();
  confirm();
  await tick();
  assert.deepEqual(decisions, [[receipt, "approve"]]);
  assert.ok(buttons.has("Review"));
  assert.ok(!buttons.has("Accept warning and publish"));
  author.inspect = async () => ({
    path: row.path,
    receipt: { ...receipt, status: "conflicted" },
    media_warning: false,
  });
  buttons.get("Review")();
  await tick();
  assert.ok(!buttons.has("Approve and publish"));
  assert.ok(buttons.has("Dismiss conflict"));
  buttons.get("← All requests")();
  await tick();
  const clean = {
    ...receipt,
    screening: { checked: 1, unavailable: false, categories: [] },
  };
  author.inspect = async () => ({
    path: row.path,
    receipt: clean,
    media_warning: false,
  });
  buttons.get("Review")();
  await tick();
  buttons.get("Approve and publish")();
  await tick();
  assert.deepEqual(decisions, [
    [receipt, "approve"],
    [clean, "approve"],
  ]);
  owner.close();
});
