import { test } from "node:test";
import assert from "node:assert/strict";
import { load } from "./load.mjs";

const { Author, visible, outcome, reviewFiles } = await load("approval-client");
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
  const result = await author.decide(row, "approve");
  assert.match(result.message, /verification is still pending/);
  assert.equal(result.completed, true);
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

test("One decision acknowledges every displayed destination in order", async () => {
  const file = (path) => ({
    path,
    resolution: { rebased: false },
    media_review: [],
    conflicts: [],
    preview: { removed: "", inserted: path, outcomes: [] },
  });
  const receipt = {
    ...version,
    ...file("First.md"),
    additional_files: [file("Second.md")],
  };
  const sent = [];
  const author = new Author(vault, async (args, stdin) => {
    if (args[0] === "get") return containers;
    const { action } = JSON.parse(stdin);
    if (action.kind === "inspect")
      return wrap({ path: "First.md", media_warning: false, receipt });
    sent.push(action);
    return wrap({ status: "saved_locally", transfer: { state: "verified" } });
  });
  const files = reviewFiles(await author.inspect(version.proposal_id));
  assert.deepEqual(
    files.map((f) => f.receipt.preview.inserted),
    ["First.md", "Second.md"],
  );
  await author.decide(
    receipt,
    "approve",
    files.map((f) => f.path),
  );
  assert.deepEqual(sent[0].reviewed_paths, ["First.md", "Second.md"]);
  receipt.additional_files = [file("First.md")];
  await assert.rejects(author.inspect(version.proposal_id));
  author.close();
});

test("An active publication calls for polling and an uncertain one for inspection", () => {
  assert.match(outcome("saving", "publishing"), /Check progress/);
  assert.match(outcome("saved_locally", "publishing"), /Do not resubmit/);
  assert.match(outcome("saved_locally", "uncertain"), /Check the author/);
});

test("Desktop replies distinguish a blocked approval from an unknown decision", async () => {
  const calls = [];
  const author = new Author(vault, async (args, input) => {
    if (args[0] === "get") return containers;
    const { action } = JSON.parse(input);
    calls.push(action.kind);
    if (action.kind === "list")
      return wrap({ pending: [row], publication_blocker: "sync_pending" });
    return JSON.stringify({
      vault,
      error: "Resolve pending Headless Sync first",
      error_code: "sync_pending",
    });
  });
  assert.equal((await author.list())[0].publication_blocker, "sync_pending");
  const result = await author.decide(row, "approve");
  assert.equal(result.blocked, true);
  assert.equal(result.completed, false);
  assert.match(result.message, /not recorded/);
  assert.deepEqual(calls, ["list", "decide"]);
});

test("Only settled decisions permit the inbox to close", async () => {
  for (const [status, state, completed] of [
    ["denied", undefined, true],
    ["unchanged", undefined, true],
    ["saved_locally", "verified", true],
    ["saved_locally", "publishing", false],
    ["saved_locally", "uncertain", false],
    ["saved_locally", undefined, false],
    ["recovery_required", undefined, false],
    ["conflicted", undefined, false],
  ]) {
    const author = new Author(vault, async (args) =>
      args[0] === "get" ? containers : wrap({ status, transfer: { state } }),
    );
    const result = await author.decide(
      row,
      status === "denied" ? "deny" : "approve",
    );
    assert.equal(result.completed, completed, status);
  }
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

async function reviewFixture(t) {
  const buttons = new Map(),
    text = [],
    elements = [];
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
      Object.assign(child, {
        parent: this,
        tag,
        cls: options.cls,
        text: options.text,
      });
      elements.push(child);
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
    owner.close();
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
      return {
        message: d === "approve" ? "Published" : "Denied",
        completed: true,
      };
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
  return {
    owner,
    author,
    receipt,
    tick,
    buttons,
    text,
    elements,
    decisions,
    setLocal: (value) => {
      local = value;
    },
    original: local,
  };
}

test("The collapsed policy shows one current manual rule and keeps warnings outside", async (t) => {
  const { owner, receipt, tick, elements } = await reviewFixture(t);
  receipt.approval_history[0].reasons = ["Rule 1 earlier (Manual)"];
  receipt.approval_history[1].reasons = [
    "Rule 1 general (Automatic)",
    "Rule 2 patch (Manual)",
    "Rule 3 deletion (Manual)",
  ];
  receipt.preview.outcomes = [
    { id: "first", status: "planned", line: 10 },
    { id: "second", status: "skipped", reason: "Conflict" },
  ];
  owner.open();
  await tick();
  const panel = elements.find((e) => e.cls === "vc-policy");
  assert.equal(panel.tag, "details");
  assert.ok(!panel.open);
  const summary = elements.filter(
    (e) => e.parent === panel && e.tag === "summary",
  );
  assert.deepEqual(
    summary.map((e) => e.text),
    ["Approval policy · Rule 2 patch (Manual)"],
  );
  const body = elements.filter((e) => e.parent === panel).map((e) => e.text);
  for (const rule of receipt.approval_history[1].reasons)
    assert.ok(body.includes(rule));
  assert.ok(body.includes("Moderation checks completed: 1"));
  assert.ok(body.includes("first · planned · line 10"));
  for (const message of [
    "Flagged: custom",
    "Moderation incomplete",
    "second · skipped",
  ])
    assert.ok(
      elements.some(
        (e) => e.parent === panel.parent && e.text?.startsWith(message),
      ),
    );
});

test("Policy summaries distinguish manual defaults, screening and simulation", async (t) => {
  const { owner, receipt, tick, elements, buttons } = await reviewFixture(t);
  const latest = receipt.approval_history.at(-1);
  for (const [reason, auto, expected] of [
    ["copy copy_task default Manual", false, "copy copy_task default Manual"],
    ["Moderation flagged content", false, "Moderation flagged content"],
    ["Rule 4 edit (Automatic)", true, "Simulation requires review"],
    ["File 2 - Rule 3 patch (Manual)", false, "File 2 - Rule 3 patch (Manual)"],
  ]) {
    latest.reasons = [
      "Rule 1 general (Automatic)",
      "File 2 - Vault mode automatic",
      reason,
    ];
    latest.would_auto_approve = auto;
    if (!owner.dialog) owner.open();
    else {
      buttons.get("← All requests")();
      await tick();
      buttons.get("Review")();
    }
    await tick();
    assert.equal(
      elements.findLast(
        (e) => e.tag === "summary" && e.parent.cls === "vc-policy",
      ).text,
      "Approval policy · " + expected,
    );
  }
});

test("A single review opens directly, shows inert context, and publishes only once from the reviewed version", async (t) => {
  const {
    owner,
    author,
    receipt,
    tick,
    buttons,
    text,
    decisions,
    setLocal,
    original,
  } = await reviewFixture(t);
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
  buttons.get("← All requests")();
  await tick();
  stale();
  assert.deepEqual(decisions, []);
  setLocal("Updated elsewhere");
  buttons.get("Review")();
  await tick();
  assert.ok(!buttons.has("Accept warning and publish"));
  assert.ok(!buttons.has("Approve and publish"));
  assert.ok(text.some((s) => s?.includes("Cannot verify")));
  setLocal(original);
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
  author.list = async () => [];
  buttons.get("Approve and publish")();
  await tick();
  assert.deepEqual(decisions, [
    [receipt, "approve"],
    [clean, "approve"],
  ]);
  assert.equal(buttons.size, 0);
  assert.ok(!text.includes("No edits need your attention."));
});

test("Deny and dismiss act once and the last review closes only after a fresh empty queue", async (t) => {
  const { owner, author, receipt, tick, buttons, text, decisions } =
    await reviewFixture(t);
  owner.open();
  await tick();
  const deny = buttons.get("Deny");
  const conflict = { ...receipt, status: "conflicted", proposal_id: "other" };
  author.list = async () => [{ ...row, ...conflict }];
  author.inspect = async () => ({
    path: row.path,
    receipt: conflict,
    media_warning: false,
  });
  deny();
  deny();
  await tick();
  assert.deepEqual(decisions, [[receipt, "deny"]]);
  assert.ok(buttons.has("Review"));
  buttons.get("Review")();
  await tick();
  let finish;
  author.list = () =>
    new Promise((resolve) => {
      finish = resolve;
    });
  buttons.get("Dismiss conflict")();
  await tick();
  assert.deepEqual(decisions, [
    [receipt, "deny"],
    [conflict, "deny"],
  ]);
  assert.ok(owner.dialog);
  finish([]);
  await tick();
  assert.equal(owner.dialog, undefined);
  assert.ok(!text.includes("No edits need your attention."));
  author.list = async () => [];
  owner.open();
  await tick();
  assert.ok(buttons.has("Check last decision"));
  assert.ok(text.includes("No edits need your attention."));
});

test("A failed refresh or an uncertain decision keeps the inbox open", async (t) => {
  const { owner, author, tick, buttons, text } = await reviewFixture(t);
  owner.open();
  await tick();
  author.list = async () => {
    throw new Error("Offline");
  };
  buttons.get("Deny")();
  await tick();
  assert.ok(text.includes("Offline"));
  assert.ok(buttons.has("Check last decision"));
  author.list = async () => [row];
  buttons.get("Refresh")();
  await tick();
  buttons.get("Review")();
  await tick();
  author.list = async () => [];
  author.decide = async () => {
    throw new Error("Unknown outcome");
  };
  buttons.get("Deny")();
  await tick();
  assert.ok(text.includes("Unknown outcome"));
  assert.ok(buttons.has("Check last decision"));
});

test("Verification gates publication until a fresh preview matches the desktop", async (t) => {
  const { owner, author, tick, buttons, text, decisions, setLocal, original } =
    await reviewFixture(t);
  let blocker = "sync_pending";
  const inspect = author.inspect;
  author.list = async () => [{ ...row, publication_blocker: blocker }];
  author.inspect = async () => ({
    ...(await inspect()),
    publication_blocker: blocker,
  });
  owner.open();
  await tick();
  assert.ok(text.some((s) => s?.includes("verify an earlier save")));
  assert.ok(buttons.has("Deny"));
  assert.ok(!buttons.has("Accept warning and publish"));
  setLocal("Changed while verifying");
  blocker = undefined;
  await owner.poll();
  await tick();
  assert.ok(!buttons.has("Accept warning and publish"));
  assert.ok(text.some((s) => s?.includes("Cannot verify")));
  setLocal(original);
  buttons.get("Reload preview")();
  await tick();
  const stale = buttons.get("Accept warning and publish");
  assert.ok(stale);
  blocker = "recovery_required";
  await owner.poll();
  await tick();
  assert.ok(text.some((s) => s?.includes("operator recovery")));
  assert.ok(!buttons.has("Accept warning and publish"));
  stale();
  assert.deepEqual(decisions, []);
  blocker = undefined;
  await owner.poll();
  await tick();
  assert.ok(buttons.has("Accept warning and publish"));
  assert.deepEqual(decisions, []);
});

test("A publication racing the click returns to review and never retries approval", async (t) => {
  const { owner, author, tick, buttons } = await reviewFixture(t);
  let calls = 0;
  author.decide = async () => {
    calls++;
    return { message: "Blocked", completed: false, blocked: true };
  };
  owner.open();
  await tick();
  buttons.get("Accept warning and publish")();
  await tick();
  assert.equal(calls, 1);
  assert.equal(owner.last, undefined);
  assert.ok(!buttons.has("Check last decision"));
  assert.ok(buttons.has("Accept warning and publish"));
  await owner.poll();
  assert.equal(calls, 1);
});
