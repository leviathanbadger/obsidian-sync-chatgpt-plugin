import { execFileSync, spawn } from "node:child_process";
import { readFileSync, writeFileSync as write, unlinkSync } from "node:fs";
import assert from "node:assert/strict";

const read = path => readFileSync(path,"utf8");
const policy="/etc/obsidian-mcp/config.yaml";
const run=(command,...args)=>execFileSync("obsidian-writer-mcp",[command,policy,...args], {encoding:"utf8",stdio:["ignore","pipe","pipe"]}).trim();
const queue=(name,value)=>execFileSync("obsidian-writer-mcp",["queue",policy],{
  env:{...process.env,OBSIDIAN_WRITER_ROLE:"planner"},
  encoding:"utf8",stdio:["pipe","pipe","pipe"],input:JSON.stringify({
    vault:"Fixture",idempotency_key:name,destination:{path:"Plan.md",revision:run("revision","Plan.md")},
    operations:[{op:"set_property",key:"state",value,id:"change"},
      {op:"set_property",key:"approved",value:true,id:"second"}],
  }),
}).trim();
function approve(id,answer="APPROVE") {
  assert.match(id,/^[a-f0-9]{64}\.[-a-f0-9]{36}$/);
  return execFileSync("script",["-qec","obsidian-writer-mcp review "+policy+" "+id,"/dev/null"],
    {encoding:"utf8",input:answer+"\n",stdio:["pipe","pipe","pipe"]});
}
// A separate process can answer while execFileSync waits for verification.
write("/run/verify/verification","b".repeat(64));
process.env.VERIFY_URL = "http://127.0.0.1:9092/v1/verify";
const verifier = spawn("node", ["/opt/mock-reader.mjs"], {stdio: "inherit"});
verifier.unref();
process.on("exit", () => verifier.kill());
function observe() {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,1050);
  write("/tmp/pulled",read("/tmp/remote"));
}
write(policy,"vaults: [Fixture]\nheadless: [Fixture]\nwrites:\n  Fixture:\n    enabled: true\n    verificationWaitSeconds: 0\n    allowedProperties: [state, approved]\n    destinations: ['**/*.md']\n");
write("/tmp/remote","## Tasks\n");
write("/credentials/authToken","session1");
write("/credentials/remoteVaultId","fake-id");
write("/credentials/encryptionPassword","fake-encryption");
execFileSync("node",["/opt/author.mjs","init"]);
run("refresh");
assert.equal(read("/private/replica/Plan.md"),"## Tasks\n");
const baseline=read(policy);
write(policy,baseline+"    approval: {reapproveAfterRebase: true}\n");
const stale=queue("stale","one");
write("/tmp/remote","## New\n");
assert.throws(()=>approve(stale));
assert.match(approve(stale,"DENY"),/Denied/);
write(policy,baseline);
const blocked=queue("blocked","two");
write("/tmp/protect","");
assert.throws(()=>approve(blocked));
assert.equal(JSON.parse(run("pending")).pending[0].status,"conflicted");
assert.match(approve(blocked,"DENY"),/Denied/);
assert.throws(()=>run("revision","Plan.md"));
assert.equal(read("/tmp/remote"),"## New\n");
unlinkSync("/tmp/protect");
run("refresh");
const id=queue("live","two");
write("/credentials/authToken","rotated");
write("/tmp/bad","");
assert.throws(()=>approve(id));
unlinkSync("/tmp/bad");
assert.match(approve(id),/Published/);
assert.equal(read("/tmp/calls"),"mirror-remote\nmirror-remote\nmirror-remote\nmirror-remote\nmirror-remote\nbidirectional\n");
assert.equal(read("/tmp/remote"),"---\nstate: two\napproved: true\n---\n## New\n");
assert.throws(()=>run("refresh"));
assert.throws(()=>run("verify-sync",id));
observe();
assert.match(run("verify-sync",id),/Verified/);
// A normal pending proposal survives the mode switch. Only the separately
// submitted automatic batch may publish. A repeated poll must not upload again.
const manual=queue("keep-manual","pending");
run("refresh");
const manualPolicy=read(policy);
write(policy,manualPolicy+"    approval: {mode: automatic, refreshIntervalSeconds: 0}\n");
const automatic=queue("automatic","auto");
const worker=spawn("obsidian-writer-mcp",["worker",policy],{stdio:"ignore"});
try {
  for(let i=0;i<100 && !read("/tmp/remote").includes("state: auto");i++){
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  assert.match(read("/tmp/remote"),/state: auto/);
  observe();
  const record="/private/journal/request-"+automatic.split(".")[0]+".json";
  for(let i=0;i<100 && JSON.parse(read(record)).receipt.transfer?.state!=="verified";i++){
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  assert.equal(JSON.parse(read(record)).receipt.transfer.state,"verified");
  assert.equal(read("/tmp/calls").split("bidirectional").length,3);
  assert.equal(JSON.parse(run("pending")).pending[0].proposal_id,manual);
} finally {
  worker.kill("SIGTERM");
  await new Promise(resolve=>worker.once("close",resolve));
}
write(policy,manualPolicy);
assert.match(approve(manual,"DENY"),/Denied/);
const last=queue("failed","three");
write("/tmp/fail","");
assert.match(approve(last),/Uncertain/);
const calls=read("/tmp/calls");
assert.match(approve(last),/Uncertain/);
assert.throws(()=>run("refresh"));
observe();
assert.throws(()=>run("verify-sync",last));
assert.equal(read("/tmp/calls"),calls);
assert.match(read("/tmp/remote"),/state: auto/);
console.log("Headless writer fixture passed");
