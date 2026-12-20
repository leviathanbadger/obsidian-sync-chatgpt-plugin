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
const rotated = name === "Second" && process.env.OBSIDIAN_AUTH_TOKEN === "rotated-Second";
assert.ok(rotated || process.env.OBSIDIAN_AUTH_TOKEN === "session-" + name);
switch (args[0]) {
  case "sync-setup":
    assert.equal(arg("--vault"), id);
    if (fs.existsSync("/credentials/encryptionPassword")) {
      assert.equal(arg("--password"), "key-" + name);
    } else {
      assert.ok(!args.includes("--password"));
    }
    assert.equal(arg("--device-name"), "mcp-" + name);
    assert.equal(arg("--path"), process.cwd());
    break;
  case "sync-config":
    assert.equal(arg("--mode"), "pull-only");
    assert.equal(arg("--file-types"), "image");
    assert.equal(arg("--configs"), "core-plugin-data");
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
    if (fs.existsSync("/credentials/holdInitial")) {
      while (!fs.existsSync("/tmp/continue")) {
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
      }
    }
    // Simulate a zero exit with no confirmation during a network outage.
    if (fs.existsSync("/tmp/offline")) break;
    if (process.env.TEST_SHUTDOWN) {
      const pending = setInterval(() => {}, 60_000);
      process.on("SIGTERM", () => {
        fs.writeFileSync("/status/received", "");
        if (process.env.TEST_SHUTDOWN === "stuck") return;
        setTimeout(() => {
          // Even a zero exit after cancellation must not publish a successful pull.
          fs.writeFileSync("/status/cleaned", "");
          console.log("Fully synced");
          clearInterval(pending);
        }, 150);
      });
      fs.writeFileSync("/status/active", "");
      break;
    }
    fs.mkdirSync("Notes", { recursive: true });
    fs.writeFileSync("Notes/Test.png", Buffer.from("89504e470d0a1a0a00", "hex"));
    fs.writeFileSync("Notes/Example.md", "Synthetic " + name);
    const images = ["ok", "missing", "redirect", "fake", "wrong", "big", "stream"];
    fs.writeFileSync("Notes/Images.md", images
      .map(path => "![](http://images.test:8080/" + path + "?fixture=true)").join("\n"));
    fs.writeFileSync("credentials.json", "hidden");
    fs.mkdirSync(".obsidian", { recursive: true });
    fs.writeFileSync(".obsidian/Hidden.md", "hidden");
    fs.writeFileSync("2024-02-29.md", "Root " + name);
    if (name === "Second") {
      fs.writeFileSync(".obsidian/daily-notes.json", JSON.stringify({
        folder: "Daily Notes", format: "YYYY/MM/YYYY-MM-DD", template: "Private",
      }));
      fs.mkdirSync("Daily Notes/2024/02", { recursive: true });
      fs.writeFileSync("Daily Notes/2024/02/2024-02-29.md", "Nested Second");
    }
    if (!fs.existsSync("link.md")) fs.symlinkSync("/credentials/authToken", "link.md");
    if (rotated) fs.writeFileSync("/tmp/rotated", "");
    console.log("Fully synced");
    break;
  default:
    throw new Error("Unexpected action");
}
