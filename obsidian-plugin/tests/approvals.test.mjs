import { test } from "node:test";
import assert from "node:assert/strict";
import { load } from "./load.mjs";

const { Author, visible } = await load("approval-client");
const { ApprovalAlerts } = await load("approval-alerts");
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

test("Review renders inert text, cancel is a no-op, and approval requires a second explicit action", async (t) => {
  const buttons = new Map(),
    text = [];
  const el = {
    empty() {
      buttons.clear();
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
    preview: {
      offset: 4,
      removed: "old",
      inserted: "<img src=remote>",
      outcomes: [],
      before_revision: "abc",
    },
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
  const owner = new Approvals({}, author, el);
  const tick = () => new Promise((resolve) => setImmediate(resolve));
  owner.open();
  await tick();
  await buttons.get("Review")();
  await tick();
  assert.ok(text.includes("<img src=remote>"));
  for (const msg of [
    "Content requires inspection",
    "Earlier assessments",
    "conditional (simulation)",
    "Rule 2 sensitive",
    "Moderation incomplete",
    "Flagged: custom",
  ])
    assert.ok(
      text.some((v) => v?.includes(msg)),
      msg,
    );
  buttons.get("Approve\u2026")();
  buttons.get("Cancel")();
  await tick();
  assert.deepEqual(decisions, []);
  buttons.get("Review")();
  await tick();
  buttons.get("Approve\u2026")();
  const confirm = buttons.get("Approve and publish");
  confirm();
  confirm();
  await tick();
  assert.deepEqual(decisions, [[receipt, "approve"]]);
  owner.close();
});
