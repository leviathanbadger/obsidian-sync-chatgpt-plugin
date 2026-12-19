import { readFileSync } from "node:fs";
import { visibleName } from "./export.mjs";

function fresh(timestamp, limit) {
  const age = Date.now() - timestamp;
  return age >= 0 && age < limit;
}

function check(mode) {
  if (mode === "live") {
    // Longer than a bounded CLI call (90s plus cleanup) or the longest retry.
    return fresh(Number(readFileSync("/tmp/worker-progress", "utf8")), 150_000);
  }
  if (mode !== "ready") return false;
  const vault = process.env.VAULT;
  if (!visibleName(vault)) return false;
  const status = JSON.parse(readFileSync("/status/" + vault + ".json", "utf8"));
  const observed = Date.parse(status.observed_at);
  const success = Date.parse(status.last_success_at);
  return status.version === 1 && status.vault === vault && status.source === "headless" &&
    ["synced", "syncing"].includes(status.state) && /^[a-f0-9]{64}$/.test(status.export_revision) &&
    success <= observed && fresh(observed, 120_000) && fresh(success, 120_000);
}

// Never send paths or raw reports to Kubernetes events.
process.exitCode = 1;
try {
  if (check(process.argv[2])) process.exitCode = 0;
} catch { /* missing or malformed progress */ }
