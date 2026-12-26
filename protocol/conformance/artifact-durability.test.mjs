// Confirmed artifact changes must retain their record and copies.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {createHash} from "node:crypto";
import {test} from "node:test";
import {holdArtifacts, seedArtifacts} from "./artifacts-db.mjs";
import {write, request} from "./adapter.mjs";
import {bench} from "./bench.mjs";

const sha=data=>createHash("sha256").update(data).digest("hex");
const headers={"x-kuvo-from":"app"};
const opts={timeout:45000};
async function fixture(t,name) {
  const {computer}=await bench(t);
  const here=await computer(name);
  const project=path.dirname(here.home), doc=path.join(project,"notes.md"), v1="The first version.\n",v2="The second version, longer.\n";
  const root=path.join(here.home,"artifacts"), id="art_"+sha(doc).slice(0,24);
  write(doc,v2);
  const a={id,path:doc,name:"notes.md",kind:"document",type:"text/markdown",
    where:{bots:[],project,sessions:["ses_code"],groups:[]},pinned:null,gone:null,updated:"2026-10-26T10:01:00.000Z"};
  const version=(n,text,at)=>({n,at,by:{kind:"agent",session:"ses_code",agent:"engine"},turn:{session:"ses_code",message:"m"+n},via:["write"],
    status:n===1?"added":"modified",edits:1,lines:{added:1,removed:n-1},size:Buffer.byteLength(text),hash:"sha256:"+sha(text),kept:true});
  const copy=text=>path.join(root,"copies",sha(text).slice(0,2),sha(text));
  seedArtifacts(here.home,[{a,v:version(1,v1,"2026-10-26T10:00:00.000Z")},{a,v:version(2,v2,"2026-10-26T10:01:00.000Z")}],
    [v1,v2].map(text=>[sha(text),text]));
  const child=here.start(), record=await child.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers);
  assert.equal((await ask("GET","kuvo/artifacts/storage")).status,200);
  return {here,child,ask,doc,v1,v2,copy,id,root};
}

test("clearing a version that cannot be saved does not reclaim its confirmed copy",opts,async t=>{
  const {here,ask,v1,copy}=await fixture(t,"artifact-clear");
  const held=holdArtifacts(here.home);
  const response=await ask("POST","kuvo/artifacts/storage/clear",{});
  held.letGo();
  assert.notEqual(response.status,200,response.text);
  assert.equal(fs.readFileSync(copy(v1),"utf8"),v1);
});

test("pin is not confirmed until it is saved",opts,async t=>{
  const {here,ask,id}=await fixture(t,"artifact-pin");
  const held=holdArtifacts(here.home);
  const response=await ask("POST",`kuvo/artifacts/${id}/pin`,{pinned:true});
  held.letGo();
  assert.notEqual(response.status,200,response.text);
  assert.equal((await ask("GET",`kuvo/artifacts/${id}`)).json.pinned,null);
});

test("restore does not replace the file if its new preimage cannot be saved",opts,async t=>{
  const {here,ask,id,doc}=await fixture(t,"artifact-restore");
  const preimage="A newer edit that must remain undoable.";
  write(doc,preimage);
  const held=holdArtifacts(here.home);
  const response=await ask("POST",`kuvo/artifacts/${id}/restore`,{version:1});
  held.letGo();
  assert.notEqual(response.status,200,response.text);
  assert.equal(fs.readFileSync(doc,"utf8"),preimage);
});

test("a restore interrupted after replacing the file records its exact receipt on restart",opts,async t=>{
  const {here,child,doc,v1,v2,copy,root,id}=await fixture(t,"artifact-replay");
  await child.stop();
  write(path.join(root,"restore-intent.json"),JSON.stringify({id,source:1,beforeN:2,beforeHash:"sha256:"+sha(v2),hash:"sha256:"+sha(v1),size:Buffer.byteLength(v1),at:new Date().toISOString()}));
  write(doc,v1);
  const restarted=here.start(), record=await restarted.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers);
  const read=await ask("GET",`kuvo/artifacts/${id}`);
  assert.equal(read.status,200,read.text);
  assert.equal(read.json.versions.at(-1).restored,1);
  assert.equal(read.json.versions.at(-1).n,3);
  assert.equal(fs.readFileSync(copy(v2),"utf8"),v2);
  assert.equal(fs.readFileSync(doc,"utf8"),v1);
  assert.ok(!fs.existsSync(path.join(root,"restore-intent.json")));
  await restarted.stop();
  const again=await here.start().ready();
  const loaded=await request(again,"GET",`kuvo/artifacts/${id}`,undefined,headers);
  assert.equal(loaded.json.versions.length,3);
});

test("a missing file can be restored after its absence is listed",opts,async t=>{
  const {ask,id,doc,v1}=await fixture(t,"artifact-missing");
  fs.unlinkSync(doc);
  assert.ok((await ask("GET",`kuvo/artifacts/${id}`)).json.gone);
  const restored=await ask("POST",`kuvo/artifacts/${id}/restore`,{version:1});
  assert.equal(restored.status,200,restored.text);
  assert.equal(restored.json.versions.at(-1).restored,1);
  assert.equal(fs.readFileSync(doc,"utf8"),v1);
});
