// Real Rust routes, real bot/skill/wake/settings stores; coding agent is the scripted fixture.
// All source data is invented and copied into a private account folder.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { bench } from "./bench.mjs";
import { request, write } from "./adapter.mjs";

const fixtures = fileURLToPath(new URL("./fixtures/bot-import/", import.meta.url));
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
const secret = "fixture-only-secret-92";
function options(preview, decision = "import") {
  return { token: preview.token, bots: preview.bots.map(bot => ({ key: bot.key, decision })) };
}
// The bot's conversations (its work, as its page lists it), by title.
async function chats(call, bot) {
  const work = await call("GET", "kuvo/work?bot=" + bot);
  assert.equal(work.status, 200, work.text);
  return work.json.sessions.filter(row => row.title === "Watering plan").map(row => row.session);
}
async function lab(t) {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Import");
  write(path.join(lab.home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(lab.home, "box", "opencode.json"), "{}\n");
  const account = path.join(path.dirname(lab.home), "account");
  const raw = (method, route, body, headers = { "x-kuvo-from": "app" }) => request(ready, method, "kuvo/bot-import/" + route, body, headers);
  const ask = async (method, route, body) => {
    const got = await raw(method, route, body);
    assert.equal(got.status, 200, got.text);
    return got.json;
  };
  const ready = await lab.start().ready();
  return { ...lab, account, ask, raw, call: (method, route, body) => request(ready, method, route, body, { "x-kuvo-from": "app" }), config: (method,body)=>request(ready,method,"kuvo/config",body,{"x-kuvo-from":"app"}) };
}
function noSecret(dir) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, ent.name);
    if (ent.isDirectory()) noSecret(p);
    // (A file the running box let go of meanwhile, a database's journal, was never kept.)
    else if (ent.isFile() && fs.existsSync(p)) {
      let bytes;
      try { bytes = fs.readFileSync(p); } catch (e) { if (e.code === "ENOENT") continue; throw e; }
      assert.ok(!bytes.includes(secret), `Secret reached ${p}`);
    }
  }
}
const sources = [
  ["hermes", "hermes", ".hermes"], ["open-claw", "openclaw", ".openclaw"],
  ["open-maus-bot", "openmausbot", ".openmausbot"],
  ["open-bot", "openbot-transfer.zip", "transfer.zip"], ["grok-bot", "grok-bot.zip", "grok.zip"],
];
for (const [source, fixture, file] of sources) {
  test(`Import ${source}: preview, persona, memory, skills, wake-ups, off integrations and no credentials`, { timeout: 90000 }, async t => {
    const { home, account, ask, call } = await lab(t);
    const selected = path.join(account, file);
    fs.cpSync(path.join(fixtures, fixture), selected, { recursive: true });
    if (source === "hermes") write(path.join(selected, ".env"), `GARDEN_TOKEN=${secret}\n`);
    const discovered = await ask("GET", "sources");
    if (file.startsWith(".")) assert.ok(discovered.sources.some(row => row.source === source && row.path === selected));
    else assert.equal(discovered.sources.length, 0);
    const before = await ask("POST", "preview", { source, ...(file.startsWith(".") ? {} : { path: selected }) });
    assert.equal(before.bots.length, 1);
    const items = before.bots[0].items;
    const withChats = source === "open-bot";
    for (const kind of ["persona", "memory", "skill", "wake", "integration", "secret", withChats ? "chat" : "history"]) {
      assert.ok(items.some(i => i.kind === kind), JSON.stringify(items));
    }
    assert.ok(items.every(i => i.reason.length && ["ready", "skipped"].includes(i.state)));
    assert.equal(before.bots[0].state, "new");
    assert.equal(before.bots[0].selected, true);
    assert.equal(before.groups.length, 1);
    assert.equal(before.groups[0].title, `${before.sourceName} · 1 bot`);
    assert.equal(before.groups[0].history, withChats ? "Past chats come over as conversations."
      : `Past chats stay in ${before.sourceName}. Its memories keep what it learned.`);
    if (withChats) {
      assert.deepEqual(items.filter(i => i.kind === "chat").map(i => [i.name, i.state]),
        [["Watering plan", "ready"], ["Shed keys", "skipped"]]);
      assert.ok(before.bots[0].chips.includes("1 chat"), JSON.stringify(before.bots[0].chips));
    } else {
      assert.equal(items.find(i => i.kind === "history").state, "skipped");
    }
    if (source !== "open-maus-bot") assert.equal(items.find(i => i.kind === "channel").reason, "Connect again in Kuvo.");
    assert.ok(!JSON.stringify(before).includes(secret));
    assert.equal(items.find(i => i.kind === "integration").state, "ready");
    // Wake-ups and skills with scripts come over by default.
    assert.equal(items.find(i => i.kind === "wake").state, "ready");
    if (source === "hermes") assert.equal(items.find(i => i.name === "scripted").state, "ready");
    const done = await ask("POST", "apply", options(before));
    assert.equal(done.bots[0].state, "imported", JSON.stringify(done));
    const folder = path.join(home, "bots", done.bots[0].botId);
    assert.match(fs.readFileSync(path.join(folder, "job.json"), "utf8"), /Review garden notes/);
    assert.match(fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8"), /memory\/kuvo-import.md/);
    const memory=fs.readFileSync(path.join(folder,"memory","kuvo-import.md"),"utf8");
    assert.match(memory,/watered on Tuesdays/);
    if(source==="hermes") {
      assert.match(memory,/Prefers short summaries/);
      assert.equal(fs.readFileSync(path.join(folder,"workspace",".opencode","skills","garden-script","scripts","report.sh"),"utf8"),fs.readFileSync(path.join(selected,"skills","scripted","scripts","report.sh"),"utf8"));
    }
    if(source==="open-claw"||source==="open-maus-bot") assert.match(memory,/2026-11-17.md/);
    assert.match(fs.readFileSync(path.join(folder, "workspace", ".opencode", "skills", "garden-notes", "SKILL.md"), "utf8"), /Sort notes by plant/);
    assert.equal(fs.readdirSync(path.join(folder, "wakes")).length, 1);
    const name = fs.readdirSync(path.join(folder, "wakes"))[0];
    assert.match(name, /-1h$/);
    assert.match(fs.readFileSync(path.join(folder, "wakes", name), "utf8"), /Review garden notes each hour/);
    const config = JSON.parse(fs.readFileSync(path.join(home, "box", "kuvo-settings-v1.json"), "utf8"));
    const servers = Object.values(config.mcp.servers);
    assert.equal(servers.length, 1);
    assert.equal(servers[0].disabled, true);
    assert.deepEqual(servers[0].command, ["notes-mcp"]);
    if (withChats) {
      // The chat that may hold a secret stays at the source; the other is a conversation of the bot,
      // its messages as they were.
      const [made] = await chats(call, done.bots[0].botId);
      assert.ok(made, "The chat never became a conversation.");
      const page = await call("GET", "kuvo/agents/api/session/" + made + "/message");
      assert.equal(page.status, 200, page.text);
      assert.match(page.text, /When should I water the tomatoes\?/);
      assert.match(page.text, /Tuesdays, early in the morning/);
      assert.ok(!page.text.includes("fixture-only-token"));
    }
    noSecret(home);
    const renamed = file.endsWith(".zip") ? path.join(account, "second-export.zip") : selected;
    if (renamed !== selected) fs.copyFileSync(selected, renamed);
    const again = await ask("POST", "preview", { source, path: renamed });
    assert.equal(again.bots[0].existingBot, done.bots[0].botId);
    // Brought over already with nothing new: up to date, not picked, no chips.
    assert.deepEqual([again.bots[0].state, again.bots[0].selected, again.bots[0].chips],
      ["upToDate", false, []], JSON.stringify(again.bots[0]));
    assert.deepEqual([again.bots[0].badge, again.bots[0].status], ["Already in Kuvo", "Up to date"]);
    const updated = await ask("POST", "apply", options(again, "update"));
    assert.equal(updated.bots[0].state, "updated", JSON.stringify(updated));
    assert.equal(updated.bots[0].botId, done.bots[0].botId);
    assert.equal(fs.readdirSync(path.join(home, "bots")).filter(n => n.startsWith("bot_")).length, 1);
    // An update replaces its own wake-up rather than adding a second; chats aren't brought twice.
    assert.equal(fs.readdirSync(path.join(folder, "wakes")).length, 1);
    if (source === "hermes") assert.ok(fs.existsSync(path.join(folder,"workspace",".opencode","skills","garden-script")));
    if (withChats) assert.equal((await chats(call, done.bots[0].botId)).length, 1);
    const last = await ask("POST", "preview", { source, path: selected });
    assert.equal((await ask("POST", "apply", options(last, "leave"))).bots[0].state, "left");
  });
}
test("Import a local OpenBot database without changing it or copying chat history", { timeout: 90000 }, async t => {
  const { home, account, ask } = await lab(t);
  const selected = path.join(account, "OpenBot");
  fs.mkdirSync(selected);
  const file = path.join(selected, "openbot.db");
  const db = new DatabaseSync(file);
  db.exec(`CREATE TABLE projection_agents(agent_id TEXT,agent_json TEXT,sort_order INTEGER);
    CREATE TABLE projection_agent_memories(agent_id TEXT,text TEXT);
    CREATE TABLE projection_agent_routines(routine_id TEXT,agent_id TEXT,name TEXT,instruction TEXT,active INTEGER);
    CREATE TABLE projection_routine_triggers(routine_id TEXT,schedule_json TEXT);
    CREATE TABLE projection_mcp_servers(name TEXT,command TEXT,url TEXT,env_json TEXT,headers_json TEXT,args_json TEXT,env_passthrough_json TEXT);
    CREATE TABLE projection_channels(channel_json TEXT);
    CREATE TABLE projection_thread_messages(text TEXT);
    INSERT INTO projection_thread_messages VALUES ('CHAT MUST STAY BEHIND');`);
  const workspace=path.join(selected,"workspace");
  write(path.join(workspace,".agents","skills","garden-notes","SKILL.md"),"---\nname: garden-notes\ndescription: Garden notes\n---\nSort notes by plant.");
  db.prepare("INSERT INTO projection_agents VALUES (?,?,?)").run("openbot-one", JSON.stringify({name:"Local Garden",description:"Review garden notes.",workspacePath:workspace}), 1);
  db.prepare("INSERT INTO projection_agent_routines VALUES (?,?,?,?,?)").run("r-one","openbot-one","Garden round","Review garden notes each hour.",1);
  db.prepare("INSERT INTO projection_routine_triggers VALUES (?,?)").run("r-one",JSON.stringify({kind:"interval",amount:1,unit:"hours"}));
  db.prepare("INSERT INTO projection_mcp_servers VALUES (?,?,?,?,?,?,?)").run("garden","notes-mcp","",JSON.stringify([{key:"GARDEN_TOKEN",value:secret}]),"[]","[]","[]");
  db.prepare("INSERT INTO projection_channels VALUES (?)").run(JSON.stringify({name:"Garden chat"}));
  db.prepare("INSERT INTO projection_agent_memories VALUES (?,?)").run("openbot-one","The garden is watered on Tuesdays.");
  db.close();
  const before = fs.readFileSync(file);
  const preview = await ask("POST", "preview", {source:"open-bot",path:selected});
  const made = await ask("POST","apply",options(preview));
  assert.equal(made.bots[0].state,"imported",JSON.stringify(made));
  assert.deepEqual(fs.readFileSync(file),before);
  assert.deepEqual(fs.readdirSync(selected).sort(),["openbot.db","workspace"]);
  const folder = path.join(home,"bots",made.bots[0].botId);
  assert.match(fs.readFileSync(path.join(folder,"memory","kuvo-import.md"),"utf8"),/watered on Tuesdays/);
  assert.ok(!fs.readFileSync(path.join(folder,"memory","kuvo-import.md"),"utf8").includes("CHAT MUST STAY BEHIND"));
  assert.ok(fs.existsSync(path.join(folder,"workspace",".opencode","skills","garden-notes","SKILL.md")));
  assert.equal(fs.readdirSync(path.join(folder,"wakes")).length,1);
  assert.equal(preview.bots[0].items.find(i=>i.kind==="channel").state,"skipped");
  assert.equal(Object.values(JSON.parse(fs.readFileSync(path.join(home,"box","kuvo-settings-v1.json"),"utf8")).mcp.servers)[0].disabled,true);
  assert.ok(preview.bots[0].items.some(i=>i.kind==="secret"&&i.name==="GARDEN_TOKEN"));
  noSecret(home);
});
test("A failed bot is rolled back and the next profile still imports", { timeout: 90000 }, async t => {
  const { home, account, ask } = await lab(t);
  const root = path.join(account,".hermes");
  fs.cpSync(path.join(fixtures,"hermes"),root,{recursive:true});
  const jobs = JSON.parse(fs.readFileSync(path.join(root,"cron","jobs.json"),"utf8"));
  jobs.jobs = Array.from({length:51},(_,i)=>({...jobs.jobs[0],id:"routine-"+i,name:"Round "+i}));
  write(path.join(root,"cron","jobs.json"),JSON.stringify(jobs));
  write(path.join(root,"profiles","good","SOUL.md"),"Review garden notes.");
  const before = await ask("POST","preview",{source:"hermes",path:root});
  const done = await ask("POST","apply",options(before));
  assert.deepEqual(done.bots.map(b=>b.state),["failed","imported"],JSON.stringify(done));
  assert.equal(fs.readdirSync(path.join(home,"bots")).filter(n=>n.startsWith("bot_")).length,1);
  noSecret(home);
  assert.deepEqual(JSON.parse(fs.existsSync(path.join(home,"box","kuvo-settings-v1.json"))?fs.readFileSync(path.join(home,"box","kuvo-settings-v1.json"),"utf8"):"{}").mcp?.servers??{},{});
});

test("A preview is read-only and single-use, and an update keeps what the person added", { timeout: 90000 }, async t => {
  const { home, account, ask, raw, config } = await lab(t);
  const root = path.join(account,".hermes");
  fs.cpSync(path.join(fixtures,"hermes"),root,{recursive:true});
  assert.equal((await raw("GET","sources",undefined,{"x-kuvo-from":"agent"})).status,403);
  const before = await ask("POST","preview",{source:"hermes"});
  assert.equal(before.bots[0].items.find(i=>i.name==="scripted").state,"ready");
  assert.ok(!fs.existsSync(path.join(home,"bots")) || fs.readdirSync(path.join(home,"bots")).every(n=>!n.startsWith("bot_")));
  assert.deepEqual(JSON.parse(fs.existsSync(path.join(home,"box","kuvo-settings-v1.json"))?fs.readFileSync(path.join(home,"box","kuvo-settings-v1.json"),"utf8"):"{}").mcp?.servers??{},{});
  // Input changes after preview do not change what was approved.
  write(path.join(root,"SOUL.md"),"Different instructions after preview.");
  const made=await ask("POST","apply",options(before));
  assert.equal(made.bots[0].state,"imported",JSON.stringify(made));
  assert.equal((await raw("POST","apply",options(before))).status,400);
  const folder=path.join(home,"bots",made.bots[0].botId);
  assert.match(fs.readFileSync(path.join(folder,"job.json"),"utf8"),/Review garden notes/);
  assert.ok(fs.existsSync(path.join(folder,"workspace",".opencode","skills","garden-script","scripts","report.sh")));
  assert.equal(fs.readdirSync(path.join(folder,"wakes")).length,1);
  // Update replaces only imported data; a note and skill added locally stay.
  write(path.join(folder,"MEMORY.md"),fs.readFileSync(path.join(folder,"MEMORY.md"),"utf8")+"\nMy own memory.\n");
  write(path.join(folder,"workspace",".opencode","skills","local-skill","SKILL.md"),"Local skill");
  const server=Object.keys((await config("GET")).json.mcp.servers)[0];
  const patched=await config("PATCH",{changes:[{path:["mcp","servers",server,"command"],value:["notes-mcp","--chosen-by-user"]}]});
  assert.equal(patched.status,200,patched.text);
  const next=await ask("POST","preview",{source:"hermes"});
  // Only what's missing: the changed persona.
  assert.deepEqual([next.bots[0].state,next.bots[0].selected,next.bots[0].chips],["update",false,["New persona"]],JSON.stringify(next.bots[0]));
  const updated=await ask("POST","apply",options(next,"update"));
  assert.equal(updated.bots[0].state,"updated",JSON.stringify(updated));
  assert.match(fs.readFileSync(path.join(folder,"job.json"),"utf8"),/Different instructions after preview/);
  assert.match(fs.readFileSync(path.join(folder,"MEMORY.md"),"utf8"),/My own memory/);
  assert.equal(fs.readFileSync(path.join(folder,"workspace",".opencode","skills","local-skill","SKILL.md"),"utf8"),"Local skill");
  assert.deepEqual((await config("GET")).json.mcp.servers[server].command,["notes-mcp","--chosen-by-user"]);
});

test("An invalid archive and unrelated folder are refused before a preview", { timeout: 90000 }, async t => {
  const { home, account, raw } = await lab(t);
  const bad = path.join(account,"invalid.zip");
  fs.copyFileSync(path.join(fixtures,"invalid-path.zip"),bad);
  const refused = await raw("POST","preview",{source:"grok-bot",path:bad});
  assert.equal(refused.status,400);
  assert.match(refused.json.message,/unsafe or repeated path/);
  const unrelated = path.join(account,"unrelated");
  fs.mkdirSync(unrelated);
  const noBots = await raw("POST","preview",{source:"open-claw",path:unrelated});
  assert.equal(noBots.status,400);
  assert.match(noBots.json.message,/No bots were found/);
  assert.ok(!fs.existsSync(path.join(account,"outside.txt")));
  assert.ok(!fs.existsSync(path.join(home,"bots")) || fs.readdirSync(path.join(home,"bots")).every(n=>!n.startsWith("bot_")));
});

test("A remote integration brings only its public origin and its key names, turned off", { timeout: 90000 }, async t => {
  const { home, account, ask } = await lab(t);
  const root=path.join(account,".openclaw");
  write(path.join(root,"openclaw.json"),JSON.stringify({mcpServers:{
    garden:{url:"https://fixture.example/private-path-secret?token="+secret,headers:{Authorization:"Bearer "+secret}}
  }}));
  write(path.join(root,"workspace","SOUL.md"),"Review garden notes.");
  write(path.join(root,"workspace","MEMORY.md"),"Do not keep "+secret);
  const preview=await ask("POST","preview",{source:"open-claw"});
  assert.ok(preview.bots[0].items.some(i=>i.kind==="secret"&&i.name==="Authorization"));
  assert.ok(preview.bots[0].items.some(i=>i.kind==="secret"&&i.name==="token"));
  assert.equal(preview.bots[0].items.find(i=>i.kind==="memory").state,"skipped");
  const made=await ask("POST","apply",options(preview));
  assert.equal(made.bots[0].state,"imported",JSON.stringify(made));
  const servers=Object.values(JSON.parse(fs.readFileSync(path.join(home,"box","kuvo-settings-v1.json"),"utf8")).mcp.servers);
  assert.deepEqual(servers,[{type:"remote",url:"https://fixture.example",disabled:true,codemode:false}]);
  noSecret(home);
});

test("Starting Kuvo clears abandoned import integrations but keeps ones the person has changed", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Interrupted import");
  const { home }=lab;
  const id="a".repeat(64), prefix="import-"+id.slice(0,16)+"-";
  const original={type:"local",command:["notes-mcp"],disabled:true};
  const changed={...original,command:["notes-mcp","--chosen-by-user"]};
  write(path.join(home,"box","kuvo-settings-v1.json"),JSON.stringify({mcp:{servers:{[prefix+"lost"]:original,[prefix+"changed"]:changed}}}));
  write(path.join(home,"run","bot-import",id+".json"),JSON.stringify({[prefix+"lost"]:original,[prefix+"changed"]:original}));
  const ready=await lab.start().ready();
  const config=await request(ready,"GET","kuvo/config",undefined,{"x-kuvo-from":"app"});
  assert.equal(config.status,200,config.text);
  assert.deepEqual(config.json.mcp.servers,{[prefix+"changed"]:{...changed,codemode:false}});
  assert.ok(!fs.existsSync(path.join(home,"run","bot-import",id+".json")));
});

test("A picked ZIP previews by what it holds; an old preview asks again by reason; Still to do ticks off as keys and channels are set up", { timeout: 90000 }, async t => {
  const { account, ask, raw, call, config } = await lab(t);
  const selected = path.join(account, "export.zip");
  fs.copyFileSync(path.join(fixtures, "grok-bot.zip"), selected);
  const first = await ask("POST", "preview", { source: "file", path: selected });
  assert.equal(first.source, "grok-bot");
  assert.equal(first.sourceName, "Grok Bot");
  const bot = first.bots[0];
  assert.deepEqual(bot.chips, ["Persona", "1 memory", "1 skill", "1 schedule", "1 integration"]);
  assert.equal(bot.note, "1 Vault key · Garden chat to reconnect");
  assert.equal(bot.items.find(i => i.kind === "wake").detail, "Every hour · Review garden notes each hour.");
  // A second preview replaces the first: its token is refused with a reason a client acts on.
  const second = await ask("POST", "preview", { source: "file", path: selected });
  const old = await raw("POST", "apply", options(first));
  assert.equal(old.status, 400, old.text);
  assert.equal(old.json.reason, "previewExpired");
  assert.deepEqual((await ask("GET", "todo")).items, []);
  const done = await ask("POST", "apply", options(second));
  assert.equal(done.bots[0].state, "imported", JSON.stringify(done));
  const id = done.bots[0].botId;
  const key = { id: "key:GARDEN_TOKEN", kind: "key", name: "GARDEN_TOKEN", title: "Add GARDEN_TOKEN to Vault",
    action: "Add", line: "Grok Garden", bots: [id] };
  const channel = { id: "channel:Garden chat", kind: "channel", name: "Garden chat", title: "Reconnect Garden chat",
    action: "Connect", line: "Grok Garden", bots: [id] };
  const todo = await ask("GET", "todo");
  assert.deepEqual([todo.items, todo.said], [[{ ...key, state: "todo" }, { ...channel, state: "todo" }], "2 left"]);
  const reminder = items => [{ bot: id, title: "Finish bringing Grok Garden over", items }];
  const plain = ({ id, line, bots, ...rest }) => rest;
  assert.deepEqual((await ask("GET", "reminders")).reminders, reminder([plain({ ...key, state: "todo" }), plain({ ...channel, state: "todo" })]));
  // The key goes into the Vault: its row ticks itself off.
  const added = await call("POST", "kuvo/vault/items", { kind: "key", name: "GARDEN_TOKEN", values: { token: "fixture-vault-value" } });
  assert.equal(added.status, 200, added.text);
  assert.deepEqual((await ask("GET", "todo")).items, [{ ...key, state: "done" }, { ...channel, state: "todo" }]);
  // A turned-on integration for the channel: everything is done, said once with both ticked, then let go.
  const patched = await config("PATCH", { changes: [{ path: ["mcp", "servers", "garden-chat"], value: { type: "local", command: ["chat-mcp"] } }] });
  assert.equal(patched.status, 200, patched.text);
  assert.deepEqual((await ask("GET", "todo")).items, [{ ...key, state: "done" }, { ...channel, state: "done" }]);
  assert.deepEqual((await ask("GET", "todo")).items, []);
  assert.deepEqual((await ask("GET", "reminders")).reminders, []);
  const unknown = await raw("POST", "preview", { source: "file", path: path.join(fixtures, "invalid-path.zip") });
  assert.equal(unknown.status, 400, unknown.text);
});

test("Several sources preview together, grouped by app, new bots first; one that can't be read says why", { timeout: 90000 }, async t => {
  const { account, ask } = await lab(t);
  const hermes = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), hermes, { recursive: true });
  const claw = path.join(account, ".openclaw");
  fs.cpSync(path.join(fixtures, "openclaw"), claw, { recursive: true });
  const once = await ask("POST", "preview", { source: "open-claw" });
  assert.equal((await ask("POST", "apply", options(once))).bots[0].state, "imported");
  const broken = path.join(account, "empty");
  fs.mkdirSync(broken);
  const both = await ask("POST", "preview", { sources: [
    { source: "hermes" }, { source: "open-claw" }, { source: "open-maus-bot", path: broken },
  ] });
  assert.deepEqual(both.groups.map(g => [g.source, g.title, g.bots.map(b => b.state)]), [
    ["hermes", "Hermes Agent · 1 bot", ["new"]],
    ["open-claw", "OpenClaw · 1 bot", ["upToDate"]],
    ["open-maus-bot", "OpenMausBot", []],
  ]);
  assert.match(both.groups[2].problem, /No bots were found/);
  assert.equal(both.source, undefined);
  assert.deepEqual(both.bots.map(b => b.key), both.groups.flatMap(g => g.bots.map(b => b.key)));
  assert.equal(new Set(both.bots.map(b => b.key)).size, both.bots.length);
});
