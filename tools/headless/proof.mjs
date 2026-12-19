// Isolated integration fixture only. No parameters come from the MCP server.
import { execFileSync } from "node:child_process";
import {
  existsSync, lstatSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync,
} from "node:fs";
import { stripVTControlCharacters } from "node:util";

const [vault, action] = process.argv.slice(2);
const author = process.cwd() === "/author";
const first = "Sync proof: hummingbirds\n";
const second = "Sync proof: strawberries\n";
const original = "Proof.md";
const moved = "Moved.md";
const sentinel = "ReaderOnly.md";
const status = "/status/Proof.json";

function check(condition) {
  if (!condition) throw new Error("Proof precondition failed");
}

function ob(...args) {
  return execFileSync("ob", args, {
    timeout: 45_000, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"],
  });
}

function verifyTarget() {
  check(/^MCP-Proof-[a-f0-9]{8}$/.test(vault));
  const config = JSON.parse(ob("sync-status", "--json"));
  check(config.vaultName === vault && config.vaultPath === process.cwd());
  check(config.deviceName === (author ? "mcp-proof-author" : "mcp-proof-reader"));
  check(config.syncMode === (author ? "bidirectional" : "pull-only"));
  check(config.vaultPath === (author ? "/author" : "/replica"));
}

function atomic(path, text) {
  const tmp = path + ".tmp";
  writeFileSync(tmp, text, { mode: 0o644 });
  renameSync(tmp, path);
}

function report(state) {
  const observed_at = new Date().toISOString();
  let last_success_at = null;
  if (existsSync(status)) {
    const old = JSON.parse(readFileSync(status, "utf8"));
    last_success_at = old.last_success_at;
  }
  atomic(status, JSON.stringify({
    version: 1, vault: "Proof", source: "headless", state, observed_at,
    last_success_at: state === "synced" ? observed_at : last_success_at,
  }));
}

function sync() {
  const output = stripVTControlCharacters(ob("sync", "--path", process.cwd()));
  check(output.split(/\r?\n/).some(line => line.trim() === "Fully synced"));
}

function readFixture(path) {
  const stat = lstatSync(path);
  check(stat.isFile() && stat.size < 128);
  const text = readFileSync(path, "utf8");
  check(text === first || text === second);
  return text;
}

// Only export the two known synthetic filenames and exact fixture content.
// The reader never mounts client state or the raw replica.
function pull() {
  check(action === "pull");
  report("syncing");
  sync();
  mkdirSync("/export/.obsidian", { recursive: true });
  for (const file of [original, moved]) {
    const target = "/export/" + file;
    if (existsSync(file)) {
      const text = readFixture(file);
      if (!existsSync(target) || readFixture(target) !== text) atomic(target, text);
    } else if (existsSync(target)) {
      readFixture(target);
      unlinkSync(target);
    }
  }
  report("synced");
}

function publish() {
  check(!existsSync(sentinel));
  switch (action) {
    case "create":
      check(!existsSync(moved));
      writeFileSync(original, first, { flag: "wx" });
      break;
    case "edit":
      check(readFixture(original) === first);
      writeFileSync(original, second);
      break;
    case "rename":
      check(readFixture(original) === second && !existsSync(moved));
      renameSync(original, moved);
      break;
    case "delete":
      check(readFixture(moved) === second);
      unlinkSync(moved);
      break;
    case "check":
      break;
    default:
      throw new Error("Unknown fixture action");
  }
  sync();
  check(!existsSync(sentinel));
}

try {
  verifyTarget();
  if (author) publish();
  else if (action === "sentinel") {
    if (existsSync(sentinel)) check(readFixture(sentinel) === first);
    else writeFileSync(sentinel, first, { flag: "wx" });
  }
  else pull();
  console.log("Fixture operation complete");
} catch {
  if (!author && process.cwd() === "/replica") report("error");
  console.error("Fixture operation failed. Check test client identity, mode and connectivity.");
  process.exitCode = 1;
}
