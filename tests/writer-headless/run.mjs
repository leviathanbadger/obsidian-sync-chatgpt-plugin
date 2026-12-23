import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync as write, unlinkSync } from "node:fs";
import assert from "node:assert/strict";

const read = path => readFileSync(path,"utf8");
const policy="/etc/obsidian-mcp/config.yaml";
const run=(command,...args)=>execFileSync("obsidian-writer",[command,policy,...args], {encoding:"utf8",stdio:["ignore","pipe","pipe"]}).trim();
const queue=(name,value)=>execFileSync("obsidian-writer",["queue",policy],{
  env:{...process.env,OBSIDIAN_WRITER_ROLE:"planner"},
  encoding:"utf8",stdio:["pipe","pipe","pipe"],input:JSON.stringify({
    vault:"Fixture",idempotency_key:name,destination:{path:"Plan.md",revision:run("revision","Plan.md")},
    operations:[{op:"set_property",key:"state",value,id:"change"},
      {op:"set_property",key:"approved",value:true,id:"second"}],
  }),
}).trim();
function approve(id,answer="APPROVE") {
  assert.match(id,/^[a-f0-9]{64}\.[-a-f0-9]{36}$/);
  return execFileSync("script",["-qec","obsidian-writer review "+policy+" "+id,"/dev/null"],
    {encoding:"utf8",input:answer+"\n",stdio:["pipe","pipe","pipe"]});
}
function observe() {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,1050);
  write("/observed/Plan.md",read("/tmp/remote"));
  write("/sync-status/Fixture.json",JSON.stringify({version:1,source:"headless",vault:"Fixture",state:"synced",
    export_revision:"a".repeat(64),last_success_at:new Date().toISOString()}));
}
write(policy,"vaults: [Fixture]\nheadless: [Fixture]\nwrites:\n  Fixture:\n    enabled: true\n    verificationWaitSeconds: 0\n    destinations: ['**/*.md']\n");
write("/tmp/remote","## Tasks\n");
write("/credentials/authToken","session1");
write("/credentials/remoteVaultId","fake-id");
write("/credentials/encryptionPassword","fake-encryption");
execFileSync("node",["/opt/author.mjs","init"]);
run("refresh");
assert.equal(read("/private/replica/Plan.md"),"## Tasks\n");
const stale=queue("stale","one");
write("/tmp/remote","## New\n");
assert.throws(()=>approve(stale));
assert.match(approve(stale,"DENY"),/Denied/);
const id=queue("live","two");
write("/tmp/protect","");
assert.throws(()=>approve(id));
assert.throws(()=>run("revision","Plan.md"));
assert.equal(read("/tmp/remote"),"## New\n");
unlinkSync("/tmp/protect");
write("/credentials/authToken","rotated");
write("/tmp/bad","");
assert.throws(()=>approve(id));
unlinkSync("/tmp/bad");
assert.match(approve(id),/Published/);
assert.equal(read("/tmp/calls"),"mirror-remote\nmirror-remote\nmirror-remote\nmirror-remote\nbidirectional\n");
assert.equal(read("/tmp/remote"),"---\nstate: two\napproved: true\n---\n## New\n");
assert.throws(()=>run("refresh"));
assert.throws(()=>run("verify-sync",id));
observe();
assert.match(run("verify-sync",id),/Verified/);
const last=queue("failed","three");
write("/tmp/fail","");
assert.match(approve(last),/Uncertain/);
const calls=read("/tmp/calls");
assert.match(approve(last),/Uncertain/);
assert.throws(()=>run("refresh"));
observe();
assert.throws(()=>run("verify-sync",last));
assert.equal(read("/tmp/calls"),calls);
assert.match(read("/tmp/remote"),/state: two/);
console.log("Headless writer fixture passed");
