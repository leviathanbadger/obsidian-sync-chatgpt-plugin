import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { stripVTControlCharacters } from "node:util";
import { atomic, exportNotes } from "./export.mjs";

const replica = "/private/replica";
const vault = process.env.VAULT;
if (!vault || /^[.]|[/:\\]/.test(vault)) throw new Error("Invalid alias");
const status = "/status/" + vault + ".json";
const configured = "/private/configured";
let lastSuccess = null;
let loginAttempt;

function report(state) {
  const observed = new Date().toISOString();
  if (state === "synced") lastSuccess = observed;
  atomic(status, JSON.stringify({
    version: 1, vault, source: "headless", state, observed_at: observed,
    last_success_at: lastSuccess,
  }));
}

function client(token) {
  const env = token ? { ...process.env, OBSIDIAN_AUTH_TOKEN: token } : process.env;
  return (command, ...args) => execFileSync(command, args, {
    env,
    cwd: replica, encoding: "utf8", timeout: 90_000, killSignal: "SIGKILL",
    stdio: ["ignore", "pipe", "pipe"], maxBuffer: 8 * 1024 * 1024,
  });
}

function verify(run, id) {
  const config = JSON.parse(run("ob", "sync-status", "--json"));
  if (config.vaultId !== id || config.vaultPath !== replica ||
      config.deviceName !== "mcp-" + vault || config.syncMode !== "pull-only") {
    throw new Error("Unexpected replica configuration");
  }
}

function pull() {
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
      run("node", "/opt/bootstrap.mjs", "login");
      writeFileSync("/private/authenticated", "");
    }
    if (!existsSync("/private/linked")) {
      run("node", "/opt/bootstrap.mjs", "sync-setup");
      writeFileSync("/private/linked", "");
    }
    run("ob", "sync-config", "--mode", "pull-only", "--configs", "", "--file-types", "");
    verify(run, id);
    writeFileSync(configured, "");
  }
  verify(run, id);
  const output = stripVTControlCharacters(run("ob", "sync", "--path", replica));
  if (!output.split(/\r?\n/).some(line => line.trim() === "Fully synced")) {
    throw new Error("No sync confirmation");
  }
  exportNotes(replica, "/export");
}

let delay = 30;
function tick() {
  try {
    report("syncing");
    pull();
    report("synced");
    writeFileSync("/export/.ready", "");
    delay = 30;
  } catch {
    // Raw CLI errors can contain filenames, remote IDs or account details.
    report("error");
    console.error("Headless pull failed. Check setup, direction and connectivity.");
    delay = Math.min(90, delay * 2);
  }
  setTimeout(tick, delay * 1000);
}
// The reader loads the layout once at startup. Never copy the replica's
// settings, plugins or templates into the shared volume.
mkdirSync("/export/.obsidian", { recursive: true });
if (process.env.DAILY_NOTES) {
  const { folder, format } = JSON.parse(process.env.DAILY_NOTES);
  atomic("/export/.obsidian/daily-notes.json", JSON.stringify({ folder, format }));
}
tick();
