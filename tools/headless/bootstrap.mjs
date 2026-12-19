// Inject CLI options inside the pinned Node process. The OS command line,
// environment, pod spec and logs never include passwords.
import { readFileSync } from "node:fs";

const cli = "/usr/local/lib/node_modules/obsidian-headless/cli.js";
function field(key, required = false) {
  const value = readFileSync("/credentials/" + key, "utf8");
  if ((required && !value) || value === "REPLACE_ME") throw new Error("Incomplete setup");
  return value;
}

const action = process.argv[2];
const args = [process.execPath, cli, action];
if (action === "login") {
  args.push("--email", field("email", true), "--password", field("password", true));
  const code = field("mfa");
  if (code) args.push("--mfa", code);
} else if (action === "sync-setup") {
  args.push("--vault", field("remoteVaultId", true), "--path", process.cwd(),
            "--device-name", "mcp-" + process.env.VAULT, "--json");
  const key = field("encryptionPassword");
  if (key) args.push("--password", key);
} else {
  throw new Error("Unsupported operation");
}
process.argv = args;
await import(cli);
