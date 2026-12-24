import { execFileSync, spawn } from "node:child_process";
import { readFileSync, writeFileSync as write, unlinkSync } from "node:fs";
import assert from "node:assert/strict";

const read = path => readFileSync(path,"utf8");
const policy="/etc/obsidian-mcp/config.yaml";
const run=(command,...args)=>execFileSync("obsidian-writer-mcp",[command,policy,...args], {encoding:"utf8",stdio:["ignore","pipe","pipe"]}).trim();
const queue=(name,value,path="Plan.md")=>execFileSync("obsidian-writer-mcp",["queue",policy],{
  env:{...process.env,OBSIDIAN_WRITER_ROLE:"planner"},
  encoding:"utf8",stdio:["pipe","pipe","pipe"],input:JSON.stringify({
    vault:"Fixture",idempotency_key:name,destination:{path,revision:run("revision",path)},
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
  write("/tmp/pulled-second",read("/tmp/second"));
}
write(policy,"vaults: [Fixture]\nheadless: [Fixture]\nwrites:\n  Fixture:\n    enabled: true\n    verificationWaitSeconds: 0\n    allowedProperties: [state, approved]\n    destinations: ['**/*.md']\n");
write("/tmp/remote","## Tasks\n");
write("/tmp/second","## Separate\n");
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
// submitted automatic proposals may share the next pull and upload.
const manual=queue("keep-manual","pending");
run("refresh");
const manualPolicy=read(policy);
write(policy,manualPolicy+"    approval: {mode: automatic, refreshIntervalSeconds: 0}\n");
const automatic=queue("automatic","auto");
const second=queue("independent","separate","Second.md");
const priorCalls=read("/tmp/calls");
const worker=spawn("obsidian-writer-mcp",["worker",policy],{stdio:"ignore"});
try {
  for(let i=0;i<100 && !read("/tmp/remote").includes("state: auto");i++){
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  assert.match(read("/tmp/remote"),/state: auto/);
  assert.match(read("/tmp/second"),/state: separate/);
  observe();
  const transfers=()=>[automatic,second].map(id=>{
    const record="/private/journal/request-"+id.split(".")[0]+".json";
    return JSON.parse(read(record)).receipt.transfer?.state;
  });
  for(let i=0;i<150 && transfers().some(state=>state!=="verified");i++){
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  assert.deepEqual(transfers(),["verified","verified"]);
  assert.equal(read("/tmp/calls").slice(priorCalls.length),"mirror-remote\nbidirectional\n");
  console.log("Two independent approvals used one pull, one upload and two reader proofs");
  assert.equal(read("/tmp/calls").split("bidirectional").length,3);
} finally {
  worker.kill("SIGTERM");
  await new Promise(resolve=>worker.once("close",resolve));
}
// Verification is journaled before the worker releases the vault lock.
assert.deepEqual(JSON.parse(run("pending")).pending.map(entry=>entry.proposal_id),[manual]);
write(policy,manualPolicy);
assert.match(approve(manual,"DENY"),/Denied/);
// One proposal must wait for both independent reader observations.
const group=execFileSync("obsidian-writer-mcp",["queue",policy],{
  env:{...process.env,OBSIDIAN_WRITER_ROLE:"planner"},
  encoding:"utf8",stdio:["pipe","pipe","pipe"],input:JSON.stringify({
    vault:"Fixture",idempotency_key:"paired",
    operations:["Plan.md","Second.md"].map((path,i)=>({
      op:"set_property",key:"approved",value:false,id:"change"+i,path,revision:run("revision",path),
    })),
  }),
}).trim();
const beforeGroup=read("/tmp/calls");
const review=approve(group);
assert.match(review,/Second\.md/);
assert.match(review,/Published/);
assert.equal(read("/tmp/calls").slice(beforeGroup.length),"mirror-remote\nbidirectional\n");
for (const path of ["/tmp/remote","/tmp/second"]) assert.match(read(path),/approved: false/);
observe();
write("/tmp/pulled-second","not yet synchronized");
assert.throws(()=>run("verify-sync",group));
observe();
assert.match(run("verify-sync",group),/Verified/);
console.log("One two-note approval verified only after both reader proofs");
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
