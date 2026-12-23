// Real Rust residents, scratch homes, a local relay, and a scripted coding agent.
// The agent's MCP calls go through the same authenticated relay as an installed agent.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { callKuvoTool, listKuvoTools, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const opts = { timeout: 120000 };
const app = {"x-kuvo-from":"app"};
const route = "kuvo/marketplace/skill-editor";
const nameRoute = "kuvo/marketplace/skill-name";
const checked = async promise => {
  const r = await promise;
  assert.equal(r.status,200,r.text);
  return r.json;
};

test("a held skill survives a resident restart and file edits save together against the read revision", opts, async t => {
  const {computer} = await bench(t);
  const here = await computer("Studio");
  write(path.join(here.home,"box/opencode.json"),"{}");
  let resident = here.start();
  let call = here.connect(await resident.ready());
  const read = skill => checked(call("GET",route + (skill ? "?skill="+skill : ""),undefined,app));
  const edit = (d,action,extra={}) => call("POST",route,{version:d.version,action,...extra},app);
  let d = await read();
  assert.equal(d.held,false);
  assert.equal("revision" in d,false);
  assert.equal(d.words.description,"Use it when");
  d = await checked(edit(d,"update",{name:"release-checklist",description:"Prepare a release",instructions:"    code block\n\n# Steps"}));
  d = await checked(edit(d,"add-file",{path:"scripts/check.sh",text:"echo ready\n"}));
  d = await checked(edit(d,"add-file",{path:"logo.bin",data:Buffer.from([0,255,1]).toString("base64")}));
  assert.equal("text" in d.files.find(f=>f.path==="logo.bin"),false);
  assert.equal((await edit(d,"add-file",{path:"../outside",text:"no"})).status,400);
  assert.equal((await edit(d,"add-file",{path:"SCRIPTS/CHECK.SH",text:"no"})).status,422);
  assert.deepEqual(d.limits,{bytes:20*1024*1024,files:2000});
  d = await checked(edit(d,"add-file",{path:"big",text:"x".repeat(65536)}));
  assert.equal(d.files.find(f=>f.path==="big").text.length,65536);
  d = await checked(edit(d,"delete-file",{path:"big"}));
  d = await checked(edit(d,"add-file",{path:"café.txt",text:"One"}));
  assert.equal((await edit(d,"add-file",{path:"cafe\u0301.txt",text:"Two"})).status,422);
  d = await checked(edit(d,"delete-file",{path:"café.txt"}));
  assert.equal((await edit(d,"update",{instructions:"bad\u0000text"})).status,400);
  assert.equal((await edit(d,"edit-file",{path:"logo.bin",text:"no"})).status,422);
  assert.equal((await edit(d,"rename-file",{path:"logo.bin",to:"../outside"})).status,400);
  assert.equal((await edit(d,"delete-file",{path:"SKILL.md"})).status,400);
  d = await checked(edit(d,"rename-file",{path:"scripts/check.sh",to:"scripts/check-version.sh"}));
  d = await checked(edit(d,"edit-file",{path:"scripts/check-version.sh",text:"echo checked\n"}));
  d = await checked(edit(d,"add-file",{path:"remove.txt",text:"do not keep"}));
  d = await checked(edit(d,"delete-file",{path:"remove.txt"}));
  const draftVersion = d.version;
  const folder = path.join(here.home,"config/opencode/skills/release-checklist");
  assert.equal(fs.existsSync(folder),false,"Drafting installed a skill");
  await resident.stop();
  resident = here.start();
  call = here.connect(await resident.ready());
  d = await read();
  assert.equal(d.version,draftVersion);
  assert.equal(d.held,true);
  assert.deepEqual(d.files.map(f=>f.path),["SKILL.md","logo.bin","scripts/check-version.sh"]);
  d = await checked(edit(d,"save"));
  assert.equal(d.held,false);
  assert.equal(typeof d.revision,"string");
  assert.equal(fs.readFileSync(path.join(folder,"SKILL.md"),"utf8"),'---\nname: "release-checklist"\ndescription: "Prepare a release"\n---\n\n    code block\n\n# Steps\n');
  assert.equal(fs.readFileSync(path.join(folder,"scripts/check-version.sh"),"utf8"),"echo checked\n");
  assert.deepEqual(fs.readFileSync(path.join(folder,"logo.bin")),Buffer.from([0,255,1]));
  assert.equal((await read()).held,false);
  let existing = await read("release-checklist");
  assert.equal(existing.revision,d.revision);
  assert.equal(existing.instructions,d.instructions);
  assert.equal(existing.description,d.description);
  assert.equal(existing.files.find(f=>f.path==="scripts/check-version.sh").text,"echo checked\n");
  existing = await checked(edit(existing,"update",{skill:"release-checklist",instructions:"My unsaved changes"}));
  const changed = await call("PATCH","kuvo/marketplace/skills/release-checklist",{was:existing.revision,description:"Changed elsewhere",instructions:"Others' text"},app);
  assert.equal(changed.status,200,changed.text);
  const conflict = await edit(existing,"save",{skill:"release-checklist"});
  assert.equal(conflict.status,409,conflict.text);
  assert.match(conflict.json.message,/changed elsewhere/i);
  assert.equal((await read("release-checklist")).instructions,"My unsaved changes");
  assert.equal((await checked(edit(existing,"discard",{skill:"release-checklist"}))).description,"Changed elsewhere");
});

test("a name is checked on the other computer, not just on the one writing the skill", opts, async t => {
  const {computer,leases} = await bench(t,{presenceEvents:true});
  const a = await computer("Studio"), b = await computer("Desk");
  for (const c of [a,b]) write(path.join(c.home,"box/opencode.json"),"{}");
  write(path.join(b.home,"config/opencode/skills/remote-only/SKILL.md"),"---  \nname : remote-only\ndescription : Only on Desk\n---  \nInstructions.\n");
  const call = a.connect(await a.start().ready());
  const setup = (await call("GET","kuvo/setup")).json;
  const invite = await call("POST","kuvo/computers/add/code",{},app);
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.setup),"Main never got a lease");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const remote = b.start();
  const desk = b.connect(await remote.ready());
  await until(async()=>{
    const r = await checked(call("GET","kuvo/marketplace",undefined,app));
    return r.computers?.length===2 && r.computers.every(c=>c.available);
  },"Computers did not hear each other");
  const check = n => checked(call("GET",nameRoute+"?name="+n,undefined,app));
  const name = await check("remote-only");
  assert.equal(name.available,false);
  assert.deepEqual(name.takenOn,["Desk"]);
  assert.deepEqual(name.unchecked,[]);
  assert.equal((await check("brand-new-skill")).available,true);
  assert.equal((await check("Bad%20name")).valid,false);
  assert.equal((await check("con")).valid,false);
  const d = await checked(call("GET",route,undefined,app));
  const denied = await call("POST",route,{version:d.version,action:"save",name:"remote-only",description:"Do things",instructions:"Do this."},app);
  assert.equal(denied.status,409,denied.text);
  assert.match(denied.json.message,/Desk/);
  const legacy = path.join(b.home,"config/opencode/skills/remote-only");
  write(path.join(legacy,"support.txt"),"Keep this file.");
  const migrated = await checked(desk("GET",route+"?skill=remote-only",undefined,app));
  assert.equal(migrated.description,"Only on Desk");
  assert.equal(migrated.files.find(f=>f.path==="support.txt").text,"Keep this file.");
  assert.ok(fs.existsSync(path.join(legacy,".kuvo-marketplace.json")));
  assert.equal(fs.readFileSync(path.join(legacy,"support.txt"),"utf8"),"Keep this file.");
  const shared = await until(async()=>{
    const r = await call("GET",route+"?skill=remote-only",undefined,app);
    return r.status===200 && r.json;
  },"The legacy skill did not join the shared library");
  assert.equal(shared.revision,migrated.revision);
  assert.equal(shared.files.find(f=>f.path==="support.txt").text,"Keep this file.");
  const edited = await checked(desk("POST",route,{action:"save",skill:"remote-only",version:migrated.version,description:"Updated description"},app));
  assert.equal(edited.description,"Updated description");
  assert.equal(fs.readFileSync(path.join(legacy,"SKILL.md"),"utf8").match(/description\s*:/g).length,1);
  // A differently named external folder is neither listed nor imported.
  const other = path.join(b.env.HOME,".claude/skills/other-tool/SKILL.md");
  write(other,"---\nname: other-tool\ndescription: Not Kuvo’s\n---\nLeave it alone.\n");
  assert.equal((await desk("GET",route+"?skill=other-tool",undefined,app)).status,404);
  assert.equal((await check("other-tool")).available,true);
  assert.equal(fs.readFileSync(other,"utf8").endsWith("Leave it alone.\n"),true);
  for (const [c,text] of [[a,"First"],[b,"Second"]]) {
    write(path.join(c.home,"config/opencode/skills/conflicting/SKILL.md"),"---\nname: conflicting\ndescription: Conflict\n---\n"+text+"\n");
  }
  const conflict = await desk("GET",route+"?skill=conflicting",undefined,app);
  assert.equal(conflict.status,409,conflict.text);
  for (const [c,text] of [[a,"First"],[b,"Second"]]) {
    const folder = path.join(c.home,"config/opencode/skills/conflicting");
    assert.equal(fs.readFileSync(path.join(folder,"SKILL.md"),"utf8").endsWith(text+"\n"),true);
    assert.equal(fs.existsSync(path.join(folder,".kuvo-marketplace.json")),false);
  }
  const hidden = path.join(b.home,"config/opencode/skills/hidden-legacy");
  write(path.join(hidden,"SKILL.md"),"---\nname: hidden-legacy\ndescription: Hidden\n---\nKeep all files.\n");
  write(path.join(hidden,".extra"),"Preserve me.");
  assert.equal((await desk("GET",route+"?skill=hidden-legacy",undefined,app)).status,422);
  assert.equal(fs.readFileSync(path.join(hidden,".extra"),"utf8"),"Preserve me.");
  assert.equal(fs.existsSync(path.join(hidden,".kuvo-marketplace.json")),false);
});

test("the agent streams a draft, Stop revokes its tool, Undo restores the editor and a follow-up edits it", opts, async t => {
  const {computer} = await bench(t,{agents:true});
  const here = await computer("DraftComputer");
  write(path.join(here.home,"box/opencode.json"),"{}");
  const {agents} = here;
  agents.script("Draft the release skill",["hang"]);
  agents.script("Make it shorter",[{until:"finish-followup"}]);
  const call = here.connect(await here.start().ready());
  const read = after => checked(call("GET",route+(after?"?after="+after:""),undefined,app,30000));
  const edit = (d,action,extra={}) => checked(call("POST",route,{version:d.version,action,...extra},app));
  let d = await read();
  d = await edit(d,"update",{name:"release",description:"Old description",instructions:"Original body"});
  const model = {providerID:"antigravity",id:"acp-test"};
  let running = await edit(d,"draft",{agent:"antigravity",model,request:"Draft the release skill"});
  assert.equal(running.draftState,"drafting");
  assert.equal(running.ready,false);
  const agentTool = async phrase => {
    const prompt = await until(()=>agents.prompts().find(p=>p.includes(phrase)),"The agent never received its drafting brief");
    const token = prompt.match(/token ([a-f0-9-]{36})/)[1];
    const server = agents.sent("session/new").at(-1).params.mcpServers.find(s=>s.name==="kuvo");
    const pairs = values => Array.isArray(values)?Object.fromEntries(values.map(h=>[h.name,h.value])):values??{};
    const configured = server.url ? {url:server.url,headers:pairs(server.headers??server.http_headers)}
      : {command:server.command,args:server.args??[],env:{...here.env,...pairs(server.env)}};

    assert.deepEqual((await listKuvoTools(configured)).map(t=>t.name),["skill_draft"]);
    assert.equal((await callKuvoTool(configured,"list_wake_ups")).isError,true);
    return args=>callKuvoTool(configured,"skill_draft",{token,...args});
  };
  const tool = await agentTool("Draft the release skill");
  const waiting = read(running.version);
  assert.equal((await tool({name:"release",description:"Prepare changes"})).isError,false);
  let streamed = await waiting;
  assert.equal(streamed.description,"Prepare changes");
  assert.equal(streamed.draftState,"drafting");
  assert.equal((await tool({files:Array.from({length:2000},(_,i)=>({path:"f"+i,text:"x"}))})).isError,true);
  assert.equal((await tool({instructions:"Longer drafted instructions",files:[{path:"guide.txt",text:"Read this."}]})).isError,false);
  streamed = await read(streamed.version);
  assert.equal(streamed.instructions,"Longer drafted instructions");
  assert.equal(streamed.files.find(f=>f.path==="guide.txt").text,"Read this.");
  assert.equal(fs.existsSync(path.join(here.home,"config/opencode/skills/release")),false);
  d = await edit(running,"stop",{runId:running.runId});
  assert.equal(d.draftState,"stopped");
  assert.equal(d.instructions,"Longer drafted instructions");
  // The holder may already be gone; otherwise the old capability is refused.
  const late = await tool({instructions:"Late write"}).catch(error=>{assert.match(error.message,/401|403/); return {isError:true};});
  assert.equal(late.isError,true);
  d = await edit(d,"undo");
  assert.equal(d.instructions,"Original body");
  assert.equal(d.description,"Old description");
  assert.deepEqual(d.files.map(f=>f.path),["SKILL.md"]);
  const stoppedRun = running;
  running = await edit(d,"draft",{request:"Make it shorter"});
  assert.equal((await call("POST",route,{action:"stop",version:stoppedRun.version,runId:stoppedRun.runId},app)).status,409);
  const followup = await agentTool("Make it shorter");
  assert.equal((await followup({instructions:"Short."})).isError,false);
  d = await read(running.version);
  assert.equal(d.instructions,"Short.");
  agents.go("finish-followup");
  d = await until(async()=>{
    const r = await read();
    return r.draftState==="drafted" && r;
  },"The agent did not finish");
  assert.equal(d.ready,true);
  assert.equal(d.canUndo,true);
  assert.equal((await edit(d,"save")).held,false);
  assert.equal(fs.readFileSync(path.join(here.home,"config/opencode/skills/release/SKILL.md"),"utf8").endsWith("Short.\n"),true);
});

test("a large imported skill follows an edit and a removal without opening Marketplace on the other computer", opts, async t => {
  const {computer, leases} = await bench(t,{presenceEvents:true});
  const a = await computer("Studio"), b = await computer("Desk");
  for (const c of [a,b]) write(path.join(c.home,"box/opencode.json"),"{}");
  const source = path.join(a.env.HOME,".cursor/skills/notes");
  write(path.join(source,"SKILL.md"),'---\nname: "notes"\ndescription: "Take notes"\n---\n\nWrite.\n');
  write(path.join(source,"guide.md"),"Before");
  const data = Buffer.alloc(5 * 1024 * 1024, 255);
  fs.writeFileSync(path.join(source,"sample.bin"),data);
  const call = a.connect(await a.start().ready());
  const setup = await checked(call("GET","kuvo/setup"));
  const invite = await call("POST","kuvo/computers/add/code",{},app);
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.setup),"Main never got a lease");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  await b.start().ready();
  await until(async()=>{
    const r = await checked(call("GET","kuvo/marketplace",undefined,app));
    return r.computers?.length===2 && r.computers.every(c=>c.available);
  },"Computers did not hear each other");
  const copied = await checked(call("POST","kuvo/marketplace/skill-import",{picks:[{agent:"cursor",skill:"notes"}]},app));
  assert.equal(copied.copied[0]?.name,"notes",JSON.stringify(copied));
  const folder = path.join(b.home,"config/opencode/skills/notes");
  await until(()=>fs.existsSync(path.join(folder,"sample.bin")),"Skill did not arrive",45000);
  assert.ok(fs.readFileSync(path.join(folder,"sample.bin")).equals(data));
  let d = await checked(call("GET",route+"?skill=notes",undefined,app));
  d = await checked(call("POST",route,{version:d.version,skill:"notes",action:"edit-file",path:"guide.md",text:"After"},app));
  d = await checked(call("POST",route,{version:d.version,skill:"notes",action:"save"},app));
  const guide = path.join(folder,"guide.md");
  await until(()=>fs.existsSync(guide) && fs.readFileSync(guide,"utf8")==="After","Edit did not arrive",25000);
  assert.ok(fs.readFileSync(path.join(folder,"sample.bin")).equals(data));
  await checked(call("DELETE","kuvo/marketplace/skills/notes",{was:d.revision},app));
  await until(()=>!fs.existsSync(folder),"Removal did not arrive",25000);
  assert.equal(fs.readFileSync(path.join(source,"guide.md"),"utf8"),"Before");
});
