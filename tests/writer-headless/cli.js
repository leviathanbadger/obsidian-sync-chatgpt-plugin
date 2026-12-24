#!/usr/bin/env node
// Headless stand-in for a single isolated, network-disabled container.
const fs = require("node:fs");
const assert = require("node:assert/strict");
const args = process.argv.slice(2);
const arg = key => args[args.indexOf(key) + 1];
const read = path => fs.readFileSync(path,"utf8");
const write = fs.writeFileSync;
assert.equal(process.cwd(), "/private/replica");
assert.equal(process.env.OBSIDIAN_AUTH_TOKEN,read("/credentials/authToken"));
const helm = process.env.VAULT === "First";
const id = helm ? "remote-First" : "fake-id";
const device = helm ? "mcp-author-First" : "mcp-author-Fixture";
switch (args[0]) {
  case "sync-setup":
    assert.equal(arg("--vault"), id);
    assert.equal(arg("--device-name"), device);
    assert.equal(arg("--password"), helm ? "key-First" : "fake-encryption");
    write("/private/mode","bidirectional");
    break;
  case "sync-config":
    assert.equal(arg("--conflict-strategy"), "conflict");
    assert.equal(arg("--configs"), arg("--mode")==="mirror-remote" && process.env.EXCLUDE_TEMPLATES!=="0"
      ? "core-plugin-data,community-plugin-data" : "");
    write("/private/configs",arg("--configs"));
    write("/private/mode",arg("--mode"));
    break;
  case "sync-status":
    console.log(JSON.stringify({
      vaultId:id, deviceName:device, vaultPath:process.cwd(),
      syncMode:read("/private/mode"), conflictStrategy:fs.existsSync("/tmp/bad")?"merge":"conflict",
      configs:fs.existsSync("/private/configs")?read("/private/configs").split(",").filter(Boolean):[],excludedFolders:[],
    }));
    break;
  case "sync": {
    const mode=read("/private/mode");
    fs.appendFileSync("/tmp/calls",mode+"\n");
    if (mode==="mirror-remote") {
      write("Plan.md",read("/tmp/remote"));
      if (!helm) write("Second.md",read("/tmp/second"));
      if (read("/private/configs")) {
        fs.mkdirSync(".obsidian/plugins/templater-obsidian",{recursive:true});
        write(".obsidian/plugins/templater-obsidian/data.json",JSON.stringify({
          templates_folder:"Custom Forms",startup_templates:fs.existsSync("/tmp/protect")?["Plan.md"]:[]
        }));
      }
    } else {
      assert.equal(mode,"bidirectional");
      if (fs.existsSync("/tmp/fail")) process.exit(1);
      write("/tmp/remote",read("Plan.md"));
      if (!helm) write("/tmp/second",read("Second.md"));
    }
    console.log("Fully synced");
    break;
  }
  default: throw new Error("Unexpected command");
}
