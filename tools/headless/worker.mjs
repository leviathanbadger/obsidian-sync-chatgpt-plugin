import { execFile } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { promisify, stripVTControlCharacters } from "node:util";
import { atomic, exportNotes } from "./export.mjs";

const replica = "/private/replica";
const vault = process.env.VAULT;
if (!vault || /^[.]|[/:\\]/.test(vault)) throw new Error("Invalid alias");
const status = "/status/" + vault + ".json";
const configured = "/private/configured-images-v1";
let lastSuccess = null;
let revision = null;
function progress() {
  atomic("/tmp/worker-progress", String(Date.now()));
}
let loginAttempt;
const execute = promisify(execFile);
const shutdown = new AbortController();
const { signal } = shutdown;
let nextPull;

function stop() {
  clearTimeout(nextPull);
  shutdown.abort();
  revision = null;
  report("unknown");
}

process.on("SIGTERM", stop);
process.on("SIGINT", stop);

function report(state) {
  const observed = new Date().toISOString();
  if (state === "synced") lastSuccess = observed;
  atomic(status, JSON.stringify({
    version: 1, vault, source: "headless", state, observed_at: observed,
    last_success_at: lastSuccess, export_revision: revision,
  }));
}

function client(token) {
  const env = token ? { ...process.env, OBSIDIAN_AUTH_TOKEN: token } : process.env;
  return async (command, ...args) => {
    signal.throwIfAborted();
    progress();
    const pending = execute(command, args, {
      env, cwd: replica, encoding: "utf8", maxBuffer: 8 * 1024 * 1024,
    });
    const child = pending.child;
    child.stdin?.end();
    // Wait for the actual child exit even when it handles TERM itself.
    // Neither a hung command nor its cleanup can hold up the next sidecar.
    let escalation;
    function terminate() {
      if (!escalation && child.kill("SIGTERM")) {
        escalation = setTimeout(() => child.kill("SIGKILL"), 2_000);
      }
    }
    const deadline = setTimeout(terminate, 90_000);
    signal.addEventListener("abort", terminate, { once: true });
    try {
      const { stdout } = await pending;
      signal.throwIfAborted();
      if (escalation) throw new Error("Headless command timed out");
      return stdout;
    } finally {
      signal.removeEventListener("abort", terminate);
      clearTimeout(deadline);
      clearTimeout(escalation);
    }
  };
}

async function verify(run, id) {
  const config = JSON.parse(await run("ob", "sync-status", "--json"));
  if (config.vaultId !== id || config.vaultPath !== replica ||
      config.deviceName !== "mcp-" + vault || config.syncMode !== "pull-only") {
    throw new Error("Unexpected replica configuration");
  }
}

async function pull() {
  const id = readFileSync("/credentials/remoteVaultId", "utf8");
  if (!id || id === "REPLACE_ME") throw new Error("Missing remote ID");
  // Take a fresh token for every pull so projected Secret updates rotate it.
  // After switching to token mode, never fall back to an older saved login.
  const tokenPath = "/credentials/authToken";
  const tokenMode = "/private/token-mode";
  let token;
  if (existsSync(tokenPath) || existsSync(tokenMode)) {
    token = readFileSync(tokenPath, "utf8").trim();
    if (!token || token === "REPLACE_ME" || /[\s\0]/.test(token)) throw new Error("Invalid session");
    if (!existsSync(tokenMode)) writeFileSync(tokenMode, "");
  }
  const run = client(token);
  mkdirSync(replica, { recursive: true });
  if (!existsSync(configured)) {
    // Never reconfigure an existing client to point at a different remote.
    const binding = "/private/binding";
    if (!existsSync(binding)) writeFileSync(binding, id, { flag: "wx" });
    if (readFileSync(binding, "utf8") !== id) throw new Error("Unexpected remote");
    if (!token && !existsSync("/private/authenticated")) {
      // Try a projected Secret version once per process. Do not repeatedly
      // submit a bad password or reuse the same one-time code on every poll.
      const version = readlinkSync("/credentials/..data");
      if (loginAttempt === version) throw new Error("Waiting for updated credentials");
      loginAttempt = version;
      await run("node", "/opt/bootstrap.mjs", "login");
      writeFileSync("/private/authenticated", "");
    }
    if (!existsSync("/private/linked")) {
      await run("node", "/opt/bootstrap.mjs", "sync-setup");
      writeFileSync("/private/linked", "");
    }
    // Upgrade existing linked replicas locally without relinking or uploading.
    await run("ob", "sync-config", "--mode", "pull-only", "--configs", "", "--file-types", "image");
    await verify(run, id);
    writeFileSync(configured, "");
  }
  await verify(run, id);
  const output = stripVTControlCharacters(await run("ob", "sync", "--path", replica));
  if (!output.split(/\r?\n/).some(line => line.trim() === "Fully synced")) {
    throw new Error("No sync confirmation");
  }
  progress();
  let lastProgress = performance.now();
  revision = await exportNotes(replica, "/export", signal, () => {
    // Withdraw the previous confirmation before the first visible mutation.
    if (revision !== null) {
      revision = null;
      report("syncing");
    }
  }, () => {
    // Only actual traversal progress should keep a long export alive.
    if (performance.now() - lastProgress >= 15_000) {
      progress();
      lastProgress = performance.now();
    }
  });
  signal.throwIfAborted();
}

let delay = 30;
async function tick() {
  try {
    progress();
    report("syncing");
    await pull();
    report("synced");
    delay = 30;
  } catch {
    revision = null;
    if (signal.aborted) return;
    // Raw CLI errors can contain filenames, remote IDs or account details.
    report("error");
    console.error("Headless pull failed. Check setup, direction and connectivity.");
    delay = Math.min(90, delay * 2);
  }
  progress();
  nextPull = setTimeout(tick, delay * 1000);
}
// The reader loads the layout once at startup. Never copy the replica's
// settings, plugins or templates into the shared volume.
mkdirSync("/export/.obsidian", { recursive: true });
if (process.env.DAILY_NOTES) {
  const { folder, format } = JSON.parse(process.env.DAILY_NOTES);
  atomic("/export/.obsidian/daily-notes.json", JSON.stringify({ folder, format }));
}
tick();
