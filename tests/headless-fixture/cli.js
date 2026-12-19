#!/usr/bin/env node
// In-cluster fixture. No network, account, or remote vault.
const fs = require("node:fs");
const assert = require("node:assert/strict");
const args = process.argv.slice(2);
const arg = key => args[args.indexOf(key) + 1];
const name = process.env.VAULT;
const id = "remote-" + name;
assert.ok(["First", "Second"].includes(name));
assert.equal(process.cwd(), "/private/replica");
switch (args[0]) {
  case "login":
    assert.equal(arg("--email"), "test@example.invalid");
    assert.equal(arg("--password"), "test-login");
    assert.equal(arg("--mfa"), "000000");
    break;
  case "sync-setup":
    assert.equal(arg("--vault"), id);
    assert.equal(arg("--password"), "key-" + name);
    assert.equal(arg("--device-name"), "mcp-" + name);
    assert.equal(arg("--path"), process.cwd());
    break;
  case "sync-config":
    assert.equal(arg("--mode"), "pull-only");
    fs.writeFileSync("/private/mode", "pull-only");
    break;
  case "sync-status":
    console.log(JSON.stringify({
      vaultId: id, deviceName: "mcp-" + name, vaultPath: process.cwd(),
      syncMode: fs.readFileSync("/private/mode", "utf8"),
    }));
    break;
  case "sync":
    assert.equal(fs.readFileSync("/private/mode", "utf8"), "pull-only");
    fs.mkdirSync("Notes", { recursive: true });
    fs.writeFileSync("Notes/Example.md", "Synthetic " + name);
    fs.writeFileSync("credentials.json", "hidden");
    fs.mkdirSync(".obsidian", { recursive: true });
    fs.writeFileSync(".obsidian/Hidden.md", "hidden");
    if (!fs.existsSync("link.md")) fs.symlinkSync("/credentials/password", "link.md");
    console.log("Fully synced");
    break;
  default:
    throw new Error("Unexpected action");
}
