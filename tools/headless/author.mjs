import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
// Fixed commands for an isolated author PVC. Never invoked by an MCP tool.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, writeFileSync, lstatSync } from "node:fs";
import { join } from "node:path";
import { stripVTControlCharacters } from "node:util";
import { ensureDirectory, visibleName } from "./export.mjs";

const root = "/private/replica";
const vault = process.env.VAULT;
const read = path => readFileSync(path, "utf8");
function requireState(ok) {
  if (!ok) throw new Error("Author precondition failed");
}

// Keep partial replicas, client profiles and backups out of one another.
function initialize(id) {
  const marker = "/private/author-v1";
  const binding = JSON.stringify([vault, id]);
  if (!existsSync(marker)) {
    requireState(readdirSync("/private").every(n => n === "lost+found"));
    writeFileSync(marker, binding, { flag: "wx", mode: 0o600 });
  }
  requireState(read(marker) === binding);
  ensureDirectory(root);
  ensureDirectory("/private/journal");
  if (!existsSync("/private/binding")) writeFileSync("/private/binding", id, { flag: "wx" });
  requireState(read("/private/binding") === id);
}

function clean(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    const stat = lstatSync(path);
    if (stat.isDirectory()) {
      if (!clean(path)) return false;
    } else if (!stat.isFile() || stat.nlink !== 1 || / \(conflicted copy(?: |\))/i.test(name)) {
      return false;
    }
  }
  return true;
}

async function run(action) {
  requireState(process.env.OBSIDIAN_WRITER_ROLE === "author" && visibleName(vault));
  const id = read("/credentials/remoteVaultId");
  requireState(id && id !== "REPLACE_ME" && !/[\s\0]/.test(id));
  if (action === "init") {
    const token = read("/credentials/authToken").trim();
    requireState(token && token !== "REPLACE_ME" && !/[\s\0]/.test(token));
    return initialize(id);
  }
  requireState(read("/private/author-v1") === JSON.stringify([vault, id]) &&
    read("/private/binding") === id && lstatSync(root).isDirectory());
  if (action === "verify") {
    const { path, revision } = JSON.parse(read(0));
    const key = read("/run/verify/verification");
    requireState(key.length === 64 && clean(root));
    const body = JSON.stringify({ vault, path, revision, since: Number(process.argv[3]),
      nonce: randomBytes(32).toString("hex") });
    const sign = prefix => createHmac("sha256", key).update(prefix).update(body).digest("base64");
    const response = await fetch(process.env.VERIFY_URL, {
      method: "POST", body, redirect: "error", signal: AbortSignal.timeout(5000),
      headers: { "Content-Type": "application/json", "X-Verification": sign("request:") },
    });
    requireState(response.status === 200 && response.headers.get("content-length") === "44" &&
      timingSafeEqual(Buffer.from(await response.text()), Buffer.from(sign("confirmed:"))));
    return;
  }
  requireState(action === "pull" || action === "publish");
  const token = read("/credentials/authToken").trim();
  requireState(token && token !== "REPLACE_ME" && !/[\s\0]/.test(token));
  const invoke = (command, ...args) => execFileSync(command, args, {
    cwd: root, env: { ...process.env, OBSIDIAN_AUTH_TOKEN: token },
    timeout: 90000, killSignal: "SIGKILL", encoding: "utf8", maxBuffer: 8388608,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const ob = (...args) => invoke("ob", ...args);
  if (!existsSync("/private/linked")) {
    requireState(action === "pull" && readdirSync(root).length === 0);
    invoke("node", "/opt/bootstrap.mjs", "sync-setup");
    writeFileSync("/private/linked", "", { flag: "wx" });
  }
  // Settings are inputs to the path policy only. Never publish settings.
  const configs = action === "pull" && process.env.EXCLUDE_TEMPLATES !== "0"
    ? ["core-plugin-data", "community-plugin-data"] : [];
  const verify = mode => {
    const s = JSON.parse(ob("sync-status", "--json"));
    requireState(s.vaultId === id && s.vaultPath === root && s.deviceName === "mcp-author-" + vault);
    if (mode) requireState(s.syncMode === mode && s.conflictStrategy === "conflict" &&
      s.configs.length === configs.length && configs.every(key => s.configs.includes(key)) &&
      s.excludedFolders.length === 0);
  };
  verify();
  requireState(clean(root));
  const mode = action === "pull" ? "mirror-remote" : "bidirectional";
  ob("sync-config", "--mode", mode, "--conflict-strategy", "conflict",
    "--file-types", "image", "--configs", configs.join(","));
  verify(mode);
  const output = stripVTControlCharacters(ob("sync", "--path", root));
  requireState(output.split(/\r?\n/).some(line => line.trim() === "Fully synced"));
  requireState(!/conflicted copy|renaming conflicted file/i.test(output) && clean(root));
}

try {
  await run(process.argv[2]);
} catch {
  // Child errors can contain sensitive file names and command output.
  process.exitCode = 1;
}
