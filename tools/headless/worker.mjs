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

function run(command, ...args) {
  return execFileSync(command, args, {
    cwd: replica, encoding: "utf8", timeout: 90_000, killSignal: "SIGKILL",
    stdio: ["ignore", "pipe", "pipe"], maxBuffer: 8 * 1024 * 1024,
  });
}

function verify(id) {
  const config = JSON.parse(run("ob", "sync-status", "--json"));
  if (config.vaultId !== id || config.vaultPath !== replica ||
      config.deviceName !== "mcp-" + vault || config.syncMode !== "pull-only") {
    throw new Error("Unexpected replica configuration");
  }
}

function pull() {
  const id = readFileSync("/credentials/remoteVaultId", "utf8");
  if (!id || id === "REPLACE_ME") throw new Error("Missing remote ID");
  mkdirSync(replica, { recursive: true });
  if (!existsSync(configured)) {
    // Never reconfigure an existing client to point at a different remote.
    const binding = "/private/binding";
    if (!existsSync(binding)) writeFileSync(binding, id, { flag: "wx" });
    if (readFileSync(binding, "utf8") !== id) throw new Error("Unexpected remote");
    if (!existsSync("/private/authenticated")) {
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
    verify(id);
    writeFileSync(configured, "");
  }
  verify(id);
  const output = stripVTControlCharacters(run("ob", "sync", "--path", replica));
  if (!output.split(/\r?\n/).some(line => line.trim() === "Fully synced")) {
    throw new Error("No sync confirmation");
  }
  mkdirSync("/export/.obsidian", { recursive: true });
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
tick();
