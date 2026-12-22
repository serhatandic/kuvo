// The actual settings routes, with a private home and stored records.
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync } from "node:crypto";
import { chmodSync, closeSync, copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, symlinkSync } from "node:fs";
import http from "node:http";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { write, openLine, boxBinary, until, queueReady } from "./adapter.mjs";

import { sessionOf } from "./engine.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { opencodePid, installOpenCode as installNativeOpenCode, openCodeEnv, openCodeProgram } from "./opencode-model.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";

const row = (page, id) => page.groups.flatMap(g => g.rows).find(r => r.id === id);
// (The Rust box has no engine: OpenCode is a coding agent that starts on first use, and Settings
// reads what's on disk without starting it. The pinned one is installed where it's given, so a
// start would be possible.)
const settingsFile = "box/kuvo-settings-v1.json";
test("computer settings migrate once and changing them leaves OpenCode's file alone", async t => {
  const { computer } = await bench(t);
  const box = await computer("Settings move");
  const legacy = path.join(box.home,"config/opencode/opencode.json");
  const before = JSON.stringify({ branch_prefix:"before/", permissions:[{action:"shell",resource:"git push *",effect:"deny"}] });
  write(legacy,before);
  const resident = box.start();
  const ask = box.connect(await resident.ready());
  const first = await ask("GET","kuvo/config");
  assert.equal(first.status,200,first.text);
  assert.equal(first.json.branch_prefix,"before/");
  const changed = await ask("PATCH","kuvo/config",{changes:[{path:["branch_prefix"],value:"after/",was:"before/"}]});
  assert.equal(changed.status,200,changed.text);
  assert.equal(readFileSync(legacy,"utf8"),before);
  assert.equal(JSON.parse(readFileSync(path.join(box.home,settingsFile),"utf8")).branch_prefix,"after/");
  write(legacy,JSON.stringify({branch_prefix:"old-again/"}));
  await resident.stop();
  const later=await box.connect(await box.start().ready())("GET","kuvo/config");
  assert.equal(later.json.branch_prefix,"after/");
  assert.deepEqual(later.json.permissions,first.json.permissions);
});

test("corrupt legacy computer settings are refused until repaired", async t => {
  const {computer}=await bench(t);
  const box=await computer("Unreadable settings");
  const legacy=path.join(box.home,"config/opencode/opencode.json");
  write(legacy,"{bad");
  const ask=box.connect(await box.start().ready());
  assert.equal((await ask("GET","kuvo/config")).status,409);
  const models = await ask("GET", "kuvo/settings/models");
  assert.equal(models.status, 200, models.text);
  assert.deepEqual(models.json.groups, []);
  assert.equal(models.json.notes[0].tone, "warning");
  assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["branch_prefix"],value:"lost/"}]})).status,409);
  assert.equal(readFileSync(legacy,"utf8"),"{bad");
  assert.equal(existsSync(path.join(box.home,settingsFile)),false);
  write(legacy,JSON.stringify({branch_prefix:"recovered/"}));
  const recovered=await ask("GET","kuvo/config");
  assert.equal(recovered.status,200,recovered.text);
  assert.equal(recovered.json.branch_prefix,"recovered/");
  assert.equal(JSON.parse(readFileSync(path.join(box.home,settingsFile),"utf8")).branch_prefix,"recovered/");
});

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
function installOpenCode(box) {
  if (!pinned) return;
  const root = path.dirname(box.env.HOME);
  installNativeOpenCode(root, box.home, pinned);
  Object.assign(box.env, openCodeEnv(root, box.env));
}
/**
 * A stand-in for the computer's own OpenCode, on its PATH as Kuvo runs it (#5540): it says it's
 * 2.2.6, answers the box's checks of its commands and of its HTTP surface (run with an in-memory
 * database) by itself, and once started as the box's server answers with `serve`, the body of a
 * request handler given `req`, `res` and `at` (the path).
 */
function standInOpenCode(box, serve) {
  const root = path.dirname(box.env.HOME);
  const program = openCodeProgram(root, box.home);
  write(program, `#!${process.execPath}
const http = require("node:http");
const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("opencode v2.2.6"); process.exit(0); }
if (args.includes("--help")) { console.log(args[0] === "serve" ? "serve --hostname --port" : "api GET"); process.exit(0); }
const port = Number(args[args.indexOf("--port") + 1]);
const checking = process.env.OPENCODE_DB === ":memory:";
const schema = { paths: { "/api/experimental/session/import": { post: {} }, "/api/experimental/session/{sessionID}/export": { get: {} } } };
http.createServer((req, res) => {
  const at = new URL(req.url, "http://opencode").pathname;
  if (at === "/openapi.json") return res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(schema));
  if (checking && at === "/api/event") return res.writeHead(200, { "content-type": "text/event-stream" }).write('data: {"type":"server.connected","data":{}}\\n\\n');
  if (checking) return res.writeHead(200, { "content-type": "application/json" }).end('{"data":[]}');
${serve}
}).listen(port, "127.0.0.1");
`);
  chmodSync(program, 0o755);
  // (Its update checks ask a registry that isn't there, not npm's.)
  Object.assign(box.env, openCodeEnv(root, box.env), { KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" });
}
/** The OpenCode processes under `pid`. */
function openCodeUnder(pid) {
  if (process.platform === "win32") {
    const rows = JSON.parse(execFileSync("powershell.exe", ["-NoProfile", "-Command",
      "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name | ConvertTo-Json"], { encoding: "utf8" }))
      .map(row => ({ pid: row.ProcessId, ppid: row.ParentProcessId, name: row.Name }));
    return descendants(pid, rows);
  }
  const rows = execFileSync("ps", ["-axo", "pid=,ppid=,comm="], { encoding: "utf8" }).trim().split("\n")
    .map(line => line.trim().split(/\s+/)).map(([p, pp, ...name]) => ({ pid: +p, ppid: +pp, name: name.join(" ") }));
  return descendants(pid, rows);
}
function descendants(pid, rows) {
  const ours = new Set([pid]);
  for (let grew = true; grew;) {
    grew = false;
    for (const row of rows) if (!ours.has(row.pid) && ours.has(row.ppid)) { ours.add(row.pid); grew = true; }
  }
  return rows.filter(row => ours.has(row.pid) && /opencode/i.test(path.basename(row.name)));
}
async function noOpenCodeServer(box, pid) {
  assert.equal(opencodePid(box.home), undefined, "Settings started no OpenCode server");
  await until(() => openCodeUnder(pid).length === 0, "A program check did not finish.", 10000, 100);
}
// A coding agent's conversations here, as their store keeps them.
const kept = (box, id) => JSON.parse(readFileSync(path.join(box.home,"agents","sessions",id,"session.json"),"utf8"));
const keptAll = box => { const root=path.join(box.home,"agents","sessions"); return existsSync(root) ? readdirSync(root).filter(id=>existsSync(path.join(root,id,"session.json"))).map(id=>kept(box,id)) : []; };
const rev = fields => createHash("sha256").update(JSON.stringify(fields)).digest("base64url").slice(0,16);

test("your instructions for every session: kept as given, refused when stale or too long, and taken out when emptied", async t => {
  const { computer } = await bench(t);
  const box = await computer("Instructions");
  const ask = box.connect(await box.start().ready());
  const file = path.join(box.home, "box", "instructions.json");
  const shown = await ask("GET", "kuvo/settings/instructions");
  assert.equal(shown.status, 200, shown.text);
  const at = row(shown.json, "instructions");
  assert.equal(at.kind, "text");
  assert.equal(at.value, "");
  assert.match(shown.json.groups[0].note, /on this computer\.$/);
  const saved = await ask("PATCH", "kuvo/settings/instructions", { row: at.id, was: at.revision, value: "  Answer in Turkish.\n" });
  assert.equal(saved.status, 200, saved.text);
  assert.equal(row(saved.json, at.id).value, "Answer in Turkish.");
  assert.deepEqual(JSON.parse(readFileSync(file, "utf8")), { text: "Answer in Turkish." });
  const stale = await ask("PATCH", "kuvo/settings/instructions", { row: at.id, was: at.revision, value: "Use pnpm." });
  assert.equal(stale.status, 409, stale.text);
  // (Asked as another computer's app would: it says where the page was updated from (e411885f6, #994).)
  assert.deepEqual(stale.json, { message: "Updated from Instructions — check and try again", page: saved.json });
  const was = row(saved.json, at.id).revision;
  const long = await ask("PATCH", "kuvo/settings/instructions", { row: at.id, was, value: "a".repeat(20001) });
  assert.equal(long.status, 400, long.text);
  const notText = await ask("PATCH", "kuvo/settings/instructions", { row: at.id, was, value: 7 });
  assert.equal(notText.status, 400, notText.text);
  assert.deepEqual(JSON.parse(readFileSync(file, "utf8")), { text: "Answer in Turkish." });
  const emptied = await ask("PATCH", "kuvo/settings/instructions", { row: at.id, was, value: "" });
  assert.equal(emptied.status, 200, emptied.text);
  assert.ok(!existsSync(file), "Emptied, they're still kept.");
});

test("your instructions changed on a member are the setup's: the main computer keeps them and both computers' agents have them", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const shown = await until(async () => {
    const page = await member("GET", "kuvo/settings/instructions");
    return page.status === 200 && !/this computer/.test(page.json.groups[0].note) && page.json;
  }, "The member says they're for itself alone, not the setup's.", 30000);
  const at = row(shown, "instructions");
  const saved = await member("PATCH", "kuvo/settings/instructions", { row: at.id, was: at.revision, value: "Use pnpm, never npm." });
  assert.equal(saved.status, 200, saved.text);
  const kept = home => { const file = path.join(home, "box", "instructions.json"); return existsSync(file) && JSON.parse(readFileSync(file, "utf8")).text; };
  assert.equal(kept(lab.home), "Use pnpm, never npm.");
  await until(() => kept(studio.home) === "Use pnpm, never npm.", "The main computer didn't keep them.", 30000);
  const there = await main("GET", "kuvo/settings/instructions");
  assert.equal(row(there.json, "instructions").value, "Use pnpm, never npm.");
});

// Two computers joined as a real setup, each in its own temp home: Studio (the main) and Lab. The
// app reads a computer's pages, its servers and its news from that computer itself.
async function joined(t, options) {
  const { computer, leases } = await bench(t, options);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const done = await lab.join(invite.json.code);
  assert.equal(done.code, 0, done.log);
  const member = lab.connect(await lab.start().ready());
  await until(async () => ((await member("GET", "kuvo/setup")).json.computers ?? []).length === 2, "Lab never joined Studio's setup.", 30000);
  return { studio, lab, main, member };
}

test("a newly joined computer can read and change its own model defaults", { timeout: 60000 }, async t => {
  const { lab, main, member } = await joined(t);
  const tab = await member("GET", "kuvo/settings/tabs/agents");
  assert.equal(tab.status, 200, tab.text);
  const models = tab.json.sections.find(section => section.id === "models");
  assert.deepEqual(models.groups.flatMap(group => group.rows.map(item => item.id)),
    ["new-model", "title-model", "subagent-model"]);
  assert.equal(row(models, "new-model").value, "automatic");
  assert.equal(existsSync(path.join(lab.home, settingsFile)), false);
  const changed = await member("PATCH", "kuvo/config", {
    changes: [{ path: ["model"], value: "test/example" }]
  });
  assert.equal(changed.status, 200, changed.text);
  assert.equal(row((await member("GET", "kuvo/settings/models")).json, "new-model").value, "test/example");
  assert.equal(row((await main("GET", "kuvo/settings/models")).json, "new-model").value, "automatic");
});

test("another computer's Permissions and Accounts remain its own; subagents are shared", { timeout: 120000 }, async t => {
  const { studio, lab, main, member } = await joined(t);
  const library = row((await member("GET", "kuvo/settings/agents")).json, "agents");
  const made = await perform(member,"agents",library,"add",{...opening(library,"add"),name:"Reviewer",description:"Reviews changes on Lab."});
  assert.equal(made.status,200,made.text);
  // Permissions: the mode Lab's new sessions start in, picked on Lab's page.
  const mode = row((await member("GET", "kuvo/settings/permissions")).json, "default-mode");
  const picked = await member("PATCH", "kuvo/settings/permissions", { row: mode.id, was: mode.revision, value: "acceptEdits" });
  assert.equal(picked.status, 200, picked.text);
  assert.equal((await member("GET", "kuvo/approval")).json.default, "acceptEdits");
  assert.equal(row((await main("GET", "kuvo/settings/permissions")).json, "default-mode").value, "askFirst", "Studio's own stays");
  assert.equal((await main("GET", "kuvo/approval")).json.default, "askFirst");
  // Agents: Lab's edits are visible on both computers.
  const agents = await until(async () => { const page = await member("GET", "kuvo/settings/agents"); return page.status === 200 && JSON.stringify(page.json).includes("Reviews changes on Lab.") && page.json; }, "Lab's page never listed its agent.", 30000);
  assert.ok(agents);
  const there = await main("GET", "kuvo/settings/agents");
  assert.equal(there.status, 200, there.text);
  assert.ok(JSON.stringify(there.json).includes("Reviews changes on Lab."), "Studio sees Lab's edit");
  // Accounts: each computer answers its own catalog.
  for (const ask of [member, main]) {
    const catalog = await ask("GET", "kuvo/accounts/catalog");
    assert.equal(catalog.status, 200, catalog.text);
    assert.ok(Array.isArray(catalog.json.agents) && Array.isArray(catalog.json.engine), catalog.text);
  }
  assert.ok(existsSync(path.join(studio.home, "box")) && existsSync(path.join(lab.home, "box")));
});

// The stand-ins run the same OpenCode version and know the same integrations. One computer's
// last model list came from a signed-in provider, the other's from only OpenCode's free models.
// Neither has local provider configuration.
test("Add a Provider lists the same providers on two computers with different kept model lists", {
  timeout: 120000,
  skip: process.platform === "win32" && "The stand-in OpenCode is a script, which Windows doesn't run as a program.",
}, async t => {
  const { computer } = await bench(t);
  const openai = { id: "openai", name: "OpenAI", methods: [{ type: "key" }], connections: [] };
  const opencode = { id: "opencode", name: "OpenCode Zen", methods: [{ type: "key" }], connections: [] };
  const go = { id: "opencode-go", name: "OpenCode Go", methods: [{ type: "key" }], connections: [] };
  const live = [openai, opencode, go];
  const boxes = [await computer("Studio"), await computer("Lab")];
  for (const [i, box] of boxes.entries()) {
    // The computer's OpenCode, started, forwards to this computer's HTTP stand-in.
    standInOpenCode(box, `
  const upstream = http.request({ hostname: "127.0.0.1", port: ${box.engine.record.port},
    method: req.method, path: req.url, headers: req.headers }, reply => {
    res.writeHead(reply.statusCode, reply.headers); reply.pipe(res);
  });
  upstream.on("error", () => res.writeHead(502).end());
  res.on("close", () => upstream.destroy());
  req.pipe(upstream);`);
    // The model cache is not an integration catalogue: it can have inferred rows, no methods.
    const providers = (i === 0 ? live : [opencode]).map(({ id }) => ({ id }));
    const models = providers.map(({ id }) => ({ providerID: id, id: "example", name: "Example" }));
    const raw = { providers, models,
      accounts: (i === 0 ? live : [opencode]).map(({ id, name }) => ({ id, name, methods: [], connections: [] })) };
    write(path.join(box.home, "run/engine/catalog.json"), JSON.stringify({ source: "disk", agent: 0, raw }));
    // Give the stand-in its real answer after starting: bench otherwise seeds its own cache.
    box.resident = box.start();
    box.engine.integrations = live;
    box.engine.providers = [{ id: "opencode" }];
    box.engine.models = [{ providerID: "opencode", id: "free", name: "Free" }];
    box.ask = box.connect(await box.resident.ready());
  }
  try {
    for (const box of boxes) {
      const picker = await box.ask("GET", "kuvo/models/offered");
      assert.equal(picker.status, 200, picker.text);
      assert.ok(!opencodePid(box.home), "Opening the picker must not start OpenCode");
      const agents = await box.ask("GET", "kuvo/sign-in/accounts?agents=1");
      assert.equal(agents.status, 200, agents.text);
      assert.ok(!opencodePid(box.home), "Reading only coding-agent accounts must not start OpenCode");
      // How-to help uses the passive account read: no model-cache guesses or engine start.
      const helpAccounts = await box.ask("GET", "kuvo/accounts/catalog?passive=1");
      assert.equal(helpAccounts.status, 200, helpAccounts.text);
      assert.equal(helpAccounts.json.engineDown?.reason, "notRunning", helpAccounts.text);
      assert.deepEqual(helpAccounts.json.engine, []);
      assert.ok(!opencodePid(box.home), "A help question must not start OpenCode");
    }
    const catalogOf = box => until(async () => {
      const reply = await box.ask("GET", "kuvo/accounts/catalog");
      assert.equal(reply.status, 200, reply.text);
      return reply.json.engineDown?.reason !== "providersReading" && reply;
    }, "OpenCode's providers were not read.");
    const rows = await Promise.all(boxes.map(async box => {
      const catalog = await catalogOf(box);
      assert.equal(catalog.json.engineDown, undefined, catalog.text);
      return catalog.json.engine.filter(row => row.section === "addProvider" && row.id !== "github-work-queue");
    }));
    assert.deepEqual(rows[0], rows[1], "Both computers offer the same provider rows");
    assert.deepEqual(rows[0].map(row => [row.id, row.actions.map(action => action.id)]),
      [["openai", ["signIn"]], ["opencode", ["signIn"]], ["opencode-go", ["signIn"]]]);
    for (const box of boxes) {
      assert.ok(box.engine.asked.some(request => request.path === "/api/integration"), "Accounts reads the live integration list");
    }

    // OpenCode 2.4 can answer its health probe before loading integrations.
    // The selected provider can temporarily disappear across a server restart.
    const retryBox = boxes[1];
    retryBox.engine.integrations = [];
    let firstLookup, load;
    const lookup = new Promise(resolve => { firstLookup = resolve; });
    const loaded = new Promise(resolve => { load = resolve; });
    retryBox.engine.holdIntegrationRead = { entered: firstLookup, finish: loaded };
    const ways = retryBox.ask("GET", "kuvo/sign-in/methods?integration=opencode-go");
    await lookup;
    load();
    // The stand-in captured the old list before the gate; the next read will see this one.
    retryBox.engine.integrations = live;
    const methods = await ways;
    assert.equal(methods.status, 200, methods.text);
    assert.ok(methods.json.methods.some(method => method.type === "key"));
    retryBox.engine.integrations = { invalid: true };
    const failedWays = await retryBox.ask("GET", "kuvo/sign-in/methods?integration=opencode-go");
    assert.equal(failedWays.status, 502, failedWays.text);
    assert.equal(failedWays.json.message, "The accounts couldn’t be read. Try again.");
    retryBox.engine.integrations = live;
    const retriedWays = await retryBox.ask("GET", "kuvo/sign-in/methods?integration=opencode-go");
    assert.equal(retriedWays.status, 200, retriedWays.text);
    assert.ok(retriedWays.json.methods.some(method => method.type === "key"));
    const stalled = new Promise(resolve => { firstLookup = resolve; });
    const releaseStalled = new Promise(resolve => { load = resolve; });
    retryBox.engine.holdIntegrationRead = { entered: firstLookup, finish: releaseStalled };
    const refusedLookup = retryBox.ask("GET", "kuvo/sign-in/methods?integration=opencode-go", undefined, {}, 30000);
    try {
      await stalled;
      const late = await refusedLookup;
      // The transport can give up before the enclosing route deadline. In either
      // case the sheet must receive a server failure, not wait for its reply forever.
      assert.ok(late.status >= 500 && late.status < 600, late.text);
      assert.match(late.json.message, /Try again/);
    } finally {
      load();
    }
    const afterTimeout = await retryBox.ask("GET", "kuvo/sign-in/methods?integration=opencode-go");
    assert.equal(afterTimeout.status, 200, afterTimeout.text);


    // Hold the next discovery. The response must say it's reading, never invent rows from
    // the model cache. Once released, a failed answer must also leave the list out.
    const box = boxes[1];
    let entered, release;
    const requested = new Promise(resolve => { entered = resolve; });
    const finish = new Promise(resolve => { release = resolve; });
    box.engine.holdIntegrationRead = { entered, finish };
    box.engine.integrations = { invalid: true };
    const reading = box.ask("GET", "kuvo/accounts/catalog");
    try {
      await Promise.race([requested, reading.then(answer => assert.fail("Discovery returned before contacting OpenCode: " + answer.text))]);
      const pending = await reading;
      assert.equal(pending.status, 200, pending.text);
      assert.equal(pending.json.engineDown?.reason, "providersReading", pending.text);
      assert.deepEqual(pending.json.engine, []);
    } finally {
      release();
    }
    const failed = await catalogOf(box);
    assert.equal(failed.json.engineDown?.message, "The accounts couldn’t be read. Try again.", failed.text);
    assert.deepEqual(failed.json.engine, []);
    box.engine.integrations = live;
    const recovered = await catalogOf(box);
    assert.equal(recovered.status, 200, recovered.text);
    assert.equal(recovered.json.engineDown, undefined, recovered.text);
    assert.deepEqual(recovered.json.engine.filter(row => row.section === "addProvider" && row.id !== "github-work-queue"), rows[0]);

    // A key added while an older read is pending must show the new local sign-in, not the
    // previous snapshot. The other computer still offers OpenAI as a provider to add.
    const beforeKey = new Promise(resolve => { entered = resolve; });
    const releaseOld = new Promise(resolve => { release = resolve; });
    box.engine.holdIntegrationRead = { entered, finish: releaseOld };
    const oldRead = box.ask("GET", "kuvo/accounts/catalog");
    try {
      await Promise.race([beforeKey, oldRead.then(answer => assert.fail("Discovery returned before contacting OpenCode: " + answer.text))]);
      assert.equal((await oldRead).json.engineDown?.reason, "providersReading");
      box.engine.integrationAction = (route, body) => {
        assert.equal(route, "/api/integration/openai/connect/key");
        assert.equal(body.key, "fixture-key");
        box.engine.integrations = [{ ...openai, connections: [{ type: "credential", id: "fixture", method: "key" }] }, opencode, go];
        return { data: {} };
      };
      box.engine.integrationActionNotReady = true;
      const added = await box.ask("POST", "kuvo/sign-in/action?integration=openai", { action: "addKey", key: "fixture-key" });
      assert.equal(added.status, 200, added.text);
    } finally {
      release();
    }
    const signed = await catalogOf(box);
    assert.equal(signed.status, 200, signed.text);
    const signedIn = signed.json.engine.find(row => row.id === "openai");
    assert.deepEqual([signedIn?.section, signedIn?.state], ["providers", "signedIn"], signed.text);
    const other = await catalogOf(boxes[0]);
    assert.equal(other.status, 200, other.text);
    assert.equal(other.json.engine.find(row => row.id === "openai")?.section, "addProvider", other.text);
  } finally {
    for (const box of boxes) await box.resident.stop();
  }
});

test("Your Servers are each computer's own: one added on another computer is there, not here", { timeout: 120000 }, async t => {
  const { studio, lab, main, member } = await joined(t);
  for (const each of [studio, lab]) write(path.join(each.home, settingsFile), "{}");
  const list = row((await member("GET", "kuvo/settings/mcp")).json, "servers");
  const values = { name: "lab-files", runs: "remote", url: "mcp.example.test/mcp", oauth: false, headers: [], codemode: false };
  const added = await member("POST", "kuvo/settings/mcp/servers/add", { was: list.add.form.revision, values });
  assert.equal(added.status, 200, added.text);
  assert.ok(row(added.json, "servers").items.some(i => i.id === "server-lab-files"));
  assert.deepEqual(Object.keys(JSON.parse(readFileSync(path.join(lab.home, settingsFile), "utf8")).mcp.servers), ["lab-files"]);
  const here = await main("GET", "kuvo/settings/mcp");
  assert.equal(here.status, 200, here.text);
  assert.ok(!row(here.json, "servers").items.some(i => i.id === "server-lab-files"), "Studio's servers are Studio's");
  assert.equal(JSON.parse(readFileSync(path.join(studio.home, settingsFile), "utf8")).mcp, undefined);
});

test("news on another computer is told by that computer, for the bell: once, and not by this one", { timeout: 120000 }, async t => {
  const { lab, main, member } = await joined(t, { agents: true });
  const session = "ses_labNews";
  lab.agents.seed(session, { directory: lab.home });
  lab.agents.script("Fix the test", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Fixed the flaky test." } } }]);
  const app = { "x-kuvo-from": "app" };
  assert.equal((await member("GET", "kuvo/notices", undefined, app)).status, 200);
  const sent = await member("POST", `kuvo/sessions/${session}/send`, { id: "msg_labNews", words: "Fix the test", delivery: "steer" }, app);
  assert.equal(sent.status, 200, sent.text);
  const told = await until(async () => (await member("GET", "kuvo/notices", undefined, app)).json.notices?.find(n => n.notice.data?.session === session), "Lab never told its news.", 30000, 200);
  assert.equal(told.notice.category, "finished");
  const here = await main("GET", "kuvo/notices", undefined, app);
  assert.equal(here.status, 200, here.text);
  assert.ok(!here.json.notices.some(n => n.notice.data?.session === session), "Studio tells only its own news");
});

test("the analytics switch turned off on a member is off for the setup: the main computer keeps it", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const before = await main("GET", "kuvo/analytics");
  assert.equal(before.status, 200, before.text);
  assert.equal(before.json.enabled, true, before.text);
  // (Until the member has heard the main computer, the switch holds on the member alone.)
  await until(async () => {
    const off = await member("PUT", "kuvo/analytics", { enabled: false });
    assert.equal(off.status, 200, off.text);
    const there = await main("GET", "kuvo/analytics");
    return off.json.setupWide && there.json.enabled === false;
  }, "The main computer didn't keep the switch turned off on the member.", 30000, 1000);
  assert.equal((await main("GET", "kuvo/analytics")).json.setupWide, true);
});

// What's New is acknowledged through the real Help routes on joined computers.
async function newsSetup(t, oldMain) {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio", oldMain ?? boxBinary());
  const lab = await computer("Lab");
  const version = "0.8.1";
  const updated = box => {
    write(path.join(box.home, "bin/box-version"), version);
    write(path.join(box.home, "box/whats-new.json"), JSON.stringify({ seen: "0.8.0" }));
  };
  updated(studio);
  const mainResident = studio.start();
  const main = studio.connect(await mainResident.ready());
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  updated(lab);
  const resident = lab.start();
  const member = lab.connect(await resident.ready());
  // Wait for the main's real announcement, not a request made before discovery.
  await until(() => {
    try { return JSON.parse(readFileSync(path.join(lab.home, "run/peer-agents.json")))[setup.json.you.key]?.features; }
    catch { return false; }
  }, "Lab did not hear Studio's announcement.");
  const read = async ask => {
    const answer = await ask("GET", "kuvo/help");
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.version, version);
    return answer.json.news.show;
  };
  const seen = async ask => {
    const answer = await ask("POST", "kuvo/help/seen", { version });
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.news.show, false, answer.text);
  };
  return { studio, lab, main, member, mainResident, resident, read, seen, version };
}

for (const fromMember of [false, true]) {
  test(`What's New seen on the ${fromMember ? "member" : "main"} is not shown on the other computer`, { timeout: 90000 }, async t => {
    const { studio, lab, main, member, mainResident, resident, read, seen } = await newsSetup(t);
    assert.equal(await read(main), true);
    assert.equal(await read(member), true);
    await seen(fromMember ? member : main);
    await until(async () => !await read(fromMember ? main : member), "The other computer still shows What's New.");
    assert.ok(JSON.parse(readFileSync(path.join(studio.home, "run/link.json"))).shared.setupWhatsNewSeen.value.includes("0.8.1"));
    await mainResident.stop();
    const newMain = studio.connect(await studio.start().ready());
    assert.equal(await read(newMain), false, "The main keeps the setup's record across restart.");
    await resident.stop();
    const restarted = lab.connect(await lab.start().ready());
    assert.equal(await read(restarted), false, "The seen record survives restart.");
  });
}

const olderNewsMain = process.env.KUVO_CONFORMANCE_WHATS_NEW_OLD_MAIN;
test("What's New seen on a member stays seen there with an older main", { timeout: 90000, skip: !olderNewsMain }, async t => {
  const { studio, lab, main, member, mainResident, resident, read, seen, version } = await newsSetup(t, boxBinary(olderNewsMain));
  assert.equal(await read(member), true);
  await seen(member);
  assert.equal(JSON.parse(readFileSync(path.join(lab.home, "box/whats-new.json"))).seen, version);
  assert.equal(await read(main), true, "The older main does not know the setup record.");
  await resident.stop();
  const restarted = lab.connect(await lab.start().ready());
  assert.equal(await read(restarted), false);
  // The acknowledgement made with an older main survives a restart and
  // reaches the main once it updates, rather than being lost forever.
  await mainResident.stop();
  const upgraded = studio.connect(await studio.start(boxBinary()).ready());
  await until(async () => !await read(upgraded), "The earlier acknowledgment did not reach the updated main.", 60000, 250);
});

test("new sessions: the agent and thinking level kept here, and the mode they start in picked on Permissions and kept with the approvals", async t => {
  const { computer } = await bench(t);
  const box = await computer("NewSessions");
  const ask = box.connect(await box.start().ready());
  const shown = await ask("GET", "kuvo/settings/new-sessions");
  assert.equal(shown.status, 200, shown.text);
  assert.deepEqual(["agent", "thinking"].map(id => row(shown.json, id).value), ["automatic", "automatic"]);
  assert.ok(!shown.json.groups.flatMap(g => g.rows).some(r => r.id === "mode"), "The mode is picked on Permissions.");
  const permissions = (await ask("GET", "kuvo/settings/permissions")).json;
  assert.ok(!row(permissions, "default-mode").choices.some(choice => choice.id === "fullAccess"), "Full Access isn't offered before it's confirmed here.");
  const pick = async (id, value, section = "new-sessions") => {
    const page = await ask("GET", `kuvo/settings/${section}`);
    return ask("PATCH", `kuvo/settings/${section}`, { row: id, was: row(page.json, id).revision, value });
  };
  const high = await pick("thinking", "high");
  assert.equal(high.status, 200, high.text);
  assert.deepEqual(JSON.parse(readFileSync(path.join(box.home, "box", "new-sessions.json"), "utf8")), { thinking: "high" });
  const mode = await pick("default-mode", "acceptEdits", "permissions");
  assert.equal(mode.status, 200, mode.text);
  assert.equal(row(mode.json, "default-mode").value, "acceptEdits");
  assert.equal((await ask("GET", "kuvo/approval")).json.default, "acceptEdits");
  assert.equal((await pick("default-mode", "fullAccess", "permissions")).status, 400);
  assert.equal((await pick("agent", "not-an-agent")).status, 400);
  assert.equal((await pick("thinking", "automatic")).status, 200);
  assert.ok(!existsSync(path.join(box.home, "box", "new-sessions.json")), "Nothing chosen, nothing kept.");
});

test("Advanced: recent logs on request, diagnostics to copy, and Reset to Defaults for this computer's own", async t => {
  const { computer } = await bench(t);
  const box = await computer("Advanced");
  const ask = box.connect(await box.start().ready());
  const app = { "x-kuvo-from": "app" };
  const read = async headers => {
    const page = await ask("GET", "kuvo/settings/advanced", undefined, headers);
    assert.equal(page.status, 200, page.text);
    return page.json;
  };
  const far = await read({});
  assert.match(row(far, "logs-folder").actions[0].can.why, /desktop app on this computer or a paired computer/);
  assert.equal(row(far, "logs-folder").actions[0].opens, undefined);
  assert.ok(!far.groups.flatMap(g => g.rows).some(r => r.id === "settings-file"), "The engine's file isn't Kuvo's settings file.");
  const near = await read(app);
  const logs = row(near, "logs-folder");
  assert.equal(logs.actions[0].opens, undefined);
  assert.equal(near.diagnosticLogs, undefined);
  write(path.join(box.home, "run", "keeper.log"), "Sample log line");
  const shown = await ask("POST", "kuvo/settings/advanced/logs-folder/show", { was: logs.revision }, app);
  assert.equal(shown.status, 200, shown.text);
  assert.match(shown.json.diagnosticLogs, /keeper\.log\nSample log line/);
  assert.equal((await read(app)).diagnosticLogs, undefined);
  const diagnostics = row(near, "diagnostics").actions[0].copies;
  assert.match(diagnostics, /^Kuvo .*\nMachine · /);
  assert.ok(!diagnostics.includes(path.basename(path.dirname(box.home))), "No names in what's copied.");
  // Reset: this computer's own choices go; what you confirmed stays.
  write(path.join(box.home, "box", "new-sessions.json"), JSON.stringify({ thinking: "high" }));
  write(path.join(box.home, "box", "conversation-compaction.json"), '"600000"');
  write(path.join(box.home, "box", "conversation-compaction-bots.json"), '"200000"');
  write(path.join(box.home, "box", "conversation-compaction-sessions.json"), '"250000"');
  assert.equal((await ask("PATCH", "kuvo/approval", { fullAccess: true })).status, 200);
  write(path.join(box.home, "box", "approval.json"), JSON.stringify({ ...JSON.parse(readFileSync(path.join(box.home, "box", "approval.json"), "utf8")), last: "acceptEdits" }));
  const reset = row(near, "reset");
  assert.equal(reset.actions[0].confirm.button, "Reset");
  const done = await ask("POST", `kuvo/settings/advanced/${reset.id}/reset`, { was: reset.revision }, app);
  assert.equal(done.status, 200, done.text);
  assert.deepEqual(["new-sessions.json", "conversation-compaction.json", "conversation-compaction-bots.json", "conversation-compaction-sessions.json"].map(file => existsSync(path.join(box.home, "box", file))), [false, false, false, false]);
  const approval = JSON.parse(readFileSync(path.join(box.home, "box", "approval.json"), "utf8"));
  assert.deepEqual([approval.last, approval.fullAccess], [undefined, true]);
});

test("a search finds this computer's sections by their words, and the rows and list items on its pages", async t => {
  const { computer } = await bench(t);
  const box = await computer("Search");
  write(path.join(box.home, settingsFile), JSON.stringify({ agents: { Reviewer: { description: "Reviews changes before they merge.", mode: "subagent" } } }));
  const ask = box.connect(await box.start().ready());
  const search = async q => {
    const answer = await ask("GET", `kuvo/settings?q=${encodeURIComponent(q)}`);
    assert.equal(answer.status, 200, answer.text);
    assert.ok(answer.json.sections.length > 0, "its sections, as without a search");
    return answer.json.found;
  };
  // Without a query, nothing's searched; with one of only spaces, nothing's found.
  assert.equal((await ask("GET", "kuvo/settings")).json.found, undefined);
  assert.deepEqual(await search("   "), []);
  // A search starts no measuring of what Kuvo keeps (Storage's page read for it uses what was
  // last measured), and finds no meter that says it's measuring.
  assert.ok(!(await search("kuvo keeps")).some(f => f.row === "used"));
  await new Promise(done => setTimeout(done, 1500));
  assert.ok(!existsSync(path.join(box.home, "run/storage-sizes.json")), "Nothing was measured.");
  // A section by its own words, first; then its rows, each with its card's title.
  const engine = await search("Search ENGINE");
  assert.deepEqual(engine[0], { section: "browser", title: "Browser", line: "The browser's search engine, and offering to save sign-ins." });
  assert.ok(engine.some(f => f.section === "browser" && f.row === "search-engine" && f.title === "Search engine"), JSON.stringify(engine));
  // Every word, in the row's own words or with its card's and page's.
  const branch = await search("branch prefix");
  assert.ok(branch.some(f => f.section === "git" && f.row === "branch-prefix"), JSON.stringify(branch));
  assert.ok(!branch.some(f => f.row === "commit-instructions"), "not every row on the page");
  // A list's item, by its own line.
  const reviewer = await until(async () => (await search("reviews changes")).find(f => f.section === "agents"), "The agent was never found.", 30000);
  assert.match(reviewer.line, /Reviews changes before they merge\.$/);
  assert.ok(reviewer.row);
  // Archived sessions are the sessions list's to find.
  assert.ok(!(await search("archive")).some(f => f.section === "archived"));
  assert.deepEqual(await search("nothing-is-called-this"), []);
});

test("settings lists sections and keeps the conversation threshold with its own revision", async t => {
  const { computer } = await bench(t);
  const box = await computer("Settings");
  const record = await box.start().ready();
  const ask = box.connect(record);
  const features=(await ask("GET","kuvo/info")).json.features;
  for (const feature of ["settings","settings.vault","settings.tabs"]) assert.ok(features.includes(feature));
  const index = await ask("GET","kuvo/settings");
  assert.equal(index.status,200,index.text);
  // (Rust: the Activity Card its own section, MCP drawn in Marketplace rather than listed.)
  assert.deepEqual(index.json.sections.map(s => s.id),["clock","instructions","activity","conversations","permissions","browser","computer","git","worktrees","storage","archived","new-sessions","agents","vault","advanced","accounts","models","usage"]);
  // Each says the computer's tab it's drawn on; none for the setup's or what's drawn elsewhere.
  assert.deepEqual(Object.fromEntries(index.json.sections.map(s=>[s.id,s.tab??null])),{clock:null,instructions:null,activity:null,conversations:"agents",permissions:"permissions",browser:"browser",computer:"overview",git:"projects",worktrees:"projects",storage:"storage",archived:null,"new-sessions":"agents",agents:"agents",vault:"vault",advanced:"advanced",accounts:"accounts",models:"agents",usage:"accounts"});
  write(path.join(box.home, "box", "conversation-compaction.json"), '"600000"');
  const shown = await ask("GET","kuvo/settings/conversations");
  assert.equal(shown.status,200,shown.text);
  const at = row(shown.json,"compaction-bots");
  assert.ok(at, "Settings must offer a separate row for bots' conversations");
  assert.equal(at.kind,"text");
  const unit = {name:"k",factor:1000,decimals:3,rounding:"nearest"};
  assert.deepEqual(at.unit,unit);
  assert.equal(at.value,"600");
  assert.deepEqual(row(shown.json,"compaction-sessions").unit,unit);
  assert.equal(row(shown.json,"compaction-sessions").value,"600");
  const change = {row:at.id,was:at.revision,value:"250k"};
  const saved = await ask("PATCH","kuvo/settings/conversations",change);
  assert.equal(saved.status,200,saved.text);
  assert.equal(row(saved.json,at.id).value,"250");
  assert.equal(row(saved.json,"compaction-sessions").value,"600");
  assert.equal(readFileSync(path.join(box.home,"box","conversation-compaction-bots.json"),"utf8"),'"250000"');
  const stale = await ask("PATCH","kuvo/settings/conversations",{...change,value:"300"});
  assert.equal(stale.status,409,stale.text);
  assert.deepEqual(stale.json,{message:"Updated from Settings — check and try again",page:saved.json});
  const invalid = await ask("PATCH","kuvo/settings/conversations",{row:at.id,was:row(saved.json,at.id).revision,value:"not a number"});
  assert.equal(invalid.status,400,invalid.text);
  assert.match(invalid.json.message,/number of tokens/);
  const sessionRow = row(saved.json,"compaction-sessions");
  const sessionSaved = await ask("PATCH","kuvo/settings/conversations",{row:sessionRow.id,was:sessionRow.revision,value:"575125"});
  assert.equal(sessionSaved.status,200,sessionSaved.text);
  assert.equal(row(sessionSaved.json,sessionRow.id).value,"575.125");
  assert.equal(row(sessionSaved.json,at.id).value,"250");
  const tab = await ask("GET","kuvo/settings/tabs/agents");
  assert.equal(tab.status,200,tab.text);
  const conversations = tab.json.sections.find(section=>section.id==="conversations");
  assert.deepEqual(row(conversations,sessionRow.id).unit,unit);
  assert.equal(row(conversations,at.id).value,"250");
  assert.equal(row(conversations,sessionRow.id).value,"575.125");
  const absent = await ask("GET","kuvo/settings/unknown");
  assert.equal(absent.status,404,absent.text);
  assert.equal(absent.json.message,"This computer has no settings by that name.");
});

test("the activity card shows every section until you choose, and keeps each choice", async t => {
  const { computer } = await bench(t);
  const box = await computer("Settings");
  const record = await box.start().ready();
  const ask = box.connect(record);
  const shown = await ask("GET","kuvo/settings/activity");
  assert.equal(shown.status,200,shown.text);
  const card = shown.json.groups.find(g => g.id === "activity-card");
  assert.deepEqual(card.rows.map(r => [r.id,r.kind,r.value]),[
    ["activity-sessions","switch",true],["activity-subagents","switch",true],["activity-processes","switch",true],["activity-wake-ups","switch",true],
    ["activity-outputs","switch",true],["activity-pictures","switch",true],["activity-side-chats","switch",true],["activity-context","switch",true],
  ]);
  const side = row(shown.json,"activity-side-chats");
  const saved = await ask("PATCH","kuvo/settings/activity",{row:side.id,was:side.revision,value:false});
  assert.equal(saved.status,200,saved.text);
  assert.equal(row(saved.json,"activity-side-chats").value,false);
  const outputs = row(saved.json,"activity-outputs");
  const hidden = await ask("PATCH","kuvo/settings/activity",{row:outputs.id,was:outputs.revision,value:false});
  assert.equal(hidden.status,200,hidden.text);
  assert.equal(row(hidden.json,"activity-side-chats").value,false,"the other choice stays");
  // The summarize point is a conversation's, on a computer's own page.
  assert.equal(row(hidden.json,"compaction-bots"),undefined);
  const stale = await ask("PATCH","kuvo/settings/activity",{row:side.id,was:side.revision,value:true});
  assert.equal(stale.status,409,stale.text);
  const invalid = await ask("PATCH","kuvo/settings/activity",{row:outputs.id,was:row(hidden.json,outputs.id).revision,value:"off"});
  assert.equal(invalid.status,400,invalid.text);
  assert.equal(invalid.json.message,"Send true or false.");
  // Read again, the page says what's kept.
  const again = await ask("GET","kuvo/settings/activity");
  assert.equal(row(again.json,"activity-outputs").value,false);
});

test("the activity card's sections chosen on one computer show on another in the same setup", {timeout:120000}, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("CardStudio"), lab = await computer("CardLab");
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET","kuvo/setup");
  const invite = await main("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"CardStudio did not claim its relay lease");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const member = lab.connect(await lab.start().ready());
  const shows = async (ask,id) => row((await ask("GET","kuvo/settings/activity")).json,id).value;

  // Chosen on the main computer, the other computer shows it.
  const outputs = row((await main("GET","kuvo/settings/activity")).json,"activity-outputs");
  const hidden = await main("PATCH","kuvo/settings/activity",{row:outputs.id,was:outputs.revision,value:false});
  assert.equal(hidden.status,200,hidden.text);
  await until(async()=>await shows(member,"activity-outputs")===false,"CardLab did not take the choice",30000,100);

  // Chosen on the other computer, it goes to the main computer, and both show it.
  const side = row((await member("GET","kuvo/settings/activity")).json,"activity-side-chats");
  const off = await member("PATCH","kuvo/settings/activity",{row:side.id,was:side.revision,value:false});
  assert.equal(off.status,200,off.text);
  assert.equal(row(off.json,"activity-side-chats").value,false,"hidden at once where it was chosen");
  await until(async()=>await shows(main,"activity-side-chats")===false,"CardStudio did not take the choice",30000,100);
  assert.equal(await shows(main,"activity-outputs"),false,"the earlier choice stays");
  await until(async()=>await shows(member,"activity-side-chats")===false&&await shows(member,"activity-outputs")===false,"CardLab lost a choice",30000,100);
});

test("Git settings retain independent revisions, clean text, and follow external edits", async t => {
  const { computer } = await bench(t);
  const box = await computer("Git");
  // The fixture is an added computer that owns its engine settings.
  write(path.join(box.home,settingsFile),'{"unrelated":true}');
  const record = await box.start().ready();
  const ask = box.connect(record);
  const shown = await ask("GET","kuvo/settings/git");
  assert.equal(shown.status,200,shown.text);
  const prefix = row(shown.json,"branch-prefix");
  const commit = row(shown.json,"commit-instructions");
  assert.equal(prefix.value,"kuvo/");
  assert.equal(prefix.revision,rev({can:true,kind:"text",value:"kuvo/"}));
  const changed = await ask("PATCH","kuvo/settings/git",{row:prefix.id,was:prefix.revision,value:" -/. feature / "});
  assert.equal(changed.status,200,changed.text);
  assert.equal(row(changed.json,prefix.id).value,"feature/");
  assert.equal(changed.json.configChanges.length,1);
  const receiptId = changed.json.configChanges[0];
  assert.match(receiptId,/^[a-f0-9]{32}$/);
  const receipts = JSON.parse(readFileSync(path.join(box.home,"box","config-apply","receipts.json"),"utf8"));
  const receipt = receipts.find(r=>r.id===receiptId);
  assert.deepEqual(receipt.changes,[{path:["branch_prefix"],before:null,after:"feature/"}]);
  const setup = await ask("GET","kuvo/setup");
  assert.equal(receipt.setup,setup.json.setup);
  assert.equal(receipt.epoch,setup.json.epoch);
  assert.equal(row(changed.json,commit.id).revision,commit.revision);
  const saved = await ask("PATCH","kuvo/settings/git",{row:commit.id,was:commit.revision,value:"  Keep it short.  "});
  assert.equal(saved.status,200,saved.text);
  assert.equal(row(saved.json,commit.id).value,"Keep it short.");
  const config = await ask("GET","kuvo/config");
  assert.deepEqual(config.json,{unrelated:true,branch_prefix:"feature/",commit_instructions:"Keep it short."});
  const stale = await ask("PATCH","kuvo/settings/git",{row:prefix.id,was:prefix.revision,value:""});
  assert.equal(stale.status,409,stale.text);
  const events = await openLine(record,"","kuvo/settings/git/events");
  try {
    const iter = events.frames();
    let next = await iter.next();
    assert.equal(row(next.value,"branch-prefix").value,"feature/");
    await ask("PATCH","kuvo/config",{changes:[{path:["branch_prefix"],value:""}]});
    next = await iter.next();
    assert.equal(row(next.value,"branch-prefix").value,"");
    // The box must also follow a settings change made outside all its routes.
    write(path.join(box.home,settingsFile),JSON.stringify({unrelated:true,branch_prefix:"external/",commit_instructions:"Keep it short."}));
    next = await iter.next();
    assert.equal(row(next.value,"branch-prefix").value,"external/");
  } finally { events.close(); }
});

test("Skills checks a form without writing, creates the skill, and refuses a stale form", async t => {
  const { computer } = await bench(t);
  const box = await computer("Skills");
  write(path.join(box.home,settingsFile),'{}');
  const record = await box.start().ready();
  const ask = box.connect(record);
  const shown = await ask("GET","kuvo/settings/skills");
  assert.equal(shown.status,200,shown.text);
  const list = row(shown.json,"skills");
  assert.equal(list.kind,"list");
  const add = list.add;
  const route = "kuvo/settings/skills/skills/add";
  const values = {name:"Release Notes",description:"Write release notes",instructions:"# Notes"};
  const checked = await ask("POST",route+"/check",{was:add.form.revision,values});
  assert.equal(checked.status,200,checked.text);
  assert.equal(checked.json.ready,true);
  assert.deepEqual(checked.json.fields,[{id:"name",words:"It's saved as release-notes.",tone:"quiet"}]);
  const before = await ask("GET","kuvo/skills");
  assert.deepEqual(before.json.folders,[]);
  const created = await ask("POST",route,{was:add.form.revision,values});
  assert.equal(created.status,200,created.text);
  const skill = row(created.json,"skills").items.find(i=>i.id==="skill-release-notes");
  assert.equal(skill.title,"release-notes");
  const old = skill.actions.find(a=>a.id==="edit").form.revision;
  const edit = "kuvo/settings/skills/skill-release-notes/edit";
  const updated = await ask("POST",edit,{was:old,values:{description:"Summarize releases",instructions:"# New"}});
  assert.equal(updated.status,200,updated.text);
  const stale = await ask("POST",edit,{was:old,values:{description:"Stale",instructions:"Old"}});
  assert.equal(stale.status,409,stale.text);
  const kept = await ask("GET","kuvo/skills/release-notes");
  assert.equal(kept.json.text,'---\nname: "release-notes"\ndescription: "Summarize releases"\n---\n\n# New\n');
});

test("coding-agent automatic updates are off by default and the switch keeps the same file", async t => {
  const { computer } = await bench(t);
  const box = await computer("Computer");
  const ask = box.connect(await box.start().ready());
  const shown=await ask("GET","kuvo/settings/computer");
  assert.equal(shown.status,200,shown.text);
  const toggle=row(shown.json,"agents-update");
  assert.equal(toggle.value,false);
  const changed=await ask("PATCH","kuvo/settings/computer",{row:toggle.id,was:toggle.revision,value:true});
  assert.equal(changed.status,200,changed.text);
  assert.equal(row(changed.json,toggle.id).value,true);
  assert.equal(readFileSync(path.join(box.home,"box","agents-update-themselves.json"),"utf8"),"true");
});

test("Permissions keeps a rule without rewriting an unrelated rule, and refuses Full Access on", async t => {
  const { computer } = await bench(t);
  const box = await computer("Permissions");
  const prior = {action:"edit",resource:"notes.md",effect:"deny"};
  write(path.join(box.home,settingsFile),JSON.stringify({permissions:[prior]}));
  const ask = box.connect(await box.start().ready());
  const shown = await ask("GET","kuvo/settings/permissions");
  assert.equal(shown.status,200,shown.text);
  // (Rust: Full Access is a mode the first row offers once it's confirmed here, not a row of its own.)
  const full = row(shown.json,"default-mode");
  assert.ok(!full.choices.some(choice=>choice.id==="fullAccess"));
  const denied = await ask("PATCH","kuvo/settings/permissions",{row:full.id,was:full.revision,value:"fullAccess"});
  assert.ok([400,403].includes(denied.status),denied.text);
  const edit = row(shown.json,"when-edit");
  const saved = await ask("PATCH","kuvo/settings/permissions",{row:edit.id,was:edit.revision,value:"deny"});
  assert.equal(saved.status,200,saved.text);
  assert.equal(row(saved.json,edit.id).value,"deny");
  assert.deepEqual((await ask("GET","kuvo/config")).json.permissions,[{action:"edit",resource:"*",effect:"deny"},prior]);
});

// The user's 0.8 scope: Auto is left out everywhere.
test("a saved Auto session reads as Ask First without changing its saved mode", async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Auto postponed");
  write(path.join(box.home,"box","approval.json"),'{"last":"auto","fullAccess":false}');
  write(path.join(box.home,"box","opencode.json"),'{}');
  box.agents.seed("ses_oldAuto",{directory:box.home,metadata:{kuvo:{approval:"auto",applied:"auto"}},permissions:[]});
  const ask = box.connect(await box.start().ready());
  const here=await ask("GET","kuvo/approval");
  assert.equal(here.status,200,here.text);
  assert.equal(here.json.default,"askFirst");
  assert.deepEqual(here.json.options.engine.map(o=>o.approval),["askFirst","acceptEdits","fullAccess"]);
  assert.deepEqual(here.json.options.agents.map(o=>o.approval),["askFirst","acceptEdits","fullAccess"]);
  const settings=await ask("GET","kuvo/settings/permissions");
  assert.equal(settings.status,200,settings.text);
  const index = await ask("GET","kuvo/settings");
  assert.equal(index.status, 200, index.text);
  assert.doesNotMatch(JSON.stringify(index.json.sections.find(s => s.id === "permissions")), /sandbox/i);
  assert.doesNotMatch(JSON.stringify(here.json.options), /sandbox/i);
  assert.doesNotMatch(JSON.stringify(settings.json), /sandbox/i);
  assert.equal(row(settings.json,"default-mode").value,"askFirst");
  assert.equal(settings.json.groups.some(g=>["sandbox","allowed"].includes(g.id)),false);
  assert.equal(settings.json.groups.flatMap(g=>g.rows).some(r=>r.id.startsWith("auto-held-")),false);
  const saved=await ask("GET","kuvo/sessions/ses_oldAuto/approval");
  assert.equal(saved.status,200,saved.text);
  assert.equal(saved.json.approval,"askFirst");
  assert.equal(saved.json.effective,"askFirst");
  assert.equal(saved.json.held,undefined);
  assert.equal(kept(box,"ses_oldAuto").metadata.kuvo.approval,"auto");
  assert.equal(JSON.parse(readFileSync(path.join(box.home,"box","approval.json"),"utf8")).last,"auto");
  const created=await ask("POST","kuvo/sessions",{title:"New conversation",chat:true});
  assert.equal(created.status,200,created.text);
  const newSession=keptAll(box).find(s=>s.title==="New conversation");
  assert.equal(newSession.metadata.kuvo.approval,"askFirst");
  assert.equal(newSession.metadata.kuvo.applied,"askFirst");
  // Auto asked for anyway: turned down, saying why as it is on this computer (Windows' words only there).
  const auto=await ask("PUT","kuvo/sessions/ses_oldAuto/approval",{approval:"auto"});
  assert.equal(auto.status,409,auto.text);
  if(process.platform==="win32") assert.deepEqual(auto.json,{message:"Coming soon on Windows.",reason:"windows"});
  else assert.deepEqual(auto.json,{message:"Auto isn't available in this version.",reason:"sandbox"});
  assert.equal(kept(box,"ses_oldAuto").metadata.kuvo.approval,"auto","what it was saved with stays");
  for (const [method, path] of [
    ["GET", "kuvo/sandbox"], ["POST", "kuvo/sandbox/check"],
    ["GET", "kuvo/sandbox/allowed"], ["DELETE", "kuvo/sandbox/allowed/missing"],
    ["GET", "kuvo/sandbox/tools"],
  ]) {
    const removed = await ask(method, path);
    assert.equal(removed.status, 404, `${method} ${path}: ${removed.text}`);
  }
});

test("MCP forms check and save a remote server, with independent timeout changes where they're kept", async t => {
  const { computer } = await bench(t);
  const box = await computer("MCP");
  write(path.join(box.home,settingsFile),'{}');
  const ask=box.connect(await box.start().ready());
  const shown=await ask("GET","kuvo/settings/mcp");
  assert.equal(shown.status,200,shown.text);
  const list=row(shown.json,"servers");
  const route="kuvo/settings/mcp/servers/add";
  const values={name:"Example Server",runs:"remote",url:"mcp.example.test/mcp",oauth:false,headers:[],codemode:false};
  const check=await ask("POST",route+"/check",{was:list.add.form.revision,values});
  assert.equal(check.status,200,check.text);
  assert.equal(check.json.ready,true);
  assert.deepEqual(check.json.fields,[{id:"name",words:"It'll be called Example-Server.",tone:"quiet"},{id:"url",words:"It'll be saved as https://mcp.example.test/mcp.",tone:"quiet"}]);
  assert.deepEqual((await ask("GET","kuvo/config")).json,{});
  const added=await ask("POST",route,{was:list.add.form.revision,values});
  assert.equal(added.status,200,added.text);
  const server=row(added.json,"servers").items.find(i=>i.id==="server-Example-Server");
  assert.equal(server.value,true);
  assert.deepEqual((await ask("GET","kuvo/config")).json.mcp.servers["Example-Server"],{type:"remote",oauth:false,url:"https://mcp.example.test/mcp",codemode:false});
  // (Rust has no timeouts to set: the engine's own stand.)
  const off=await ask("PATCH","kuvo/settings/mcp",{row:server.id,was:server.revision,value:false});
  assert.equal(off.status,200,off.text);
  assert.equal(row(off.json,"servers").items.find(i=>i.id===server.id).value,false);
});

test("Storage measures files by category and only the recorded outside worktree", async t => {
  const { computer } = await bench(t);
  const box = await computer("Storage");
  const outside=path.join(path.dirname(box.home),"projects");
  const tree=path.join(outside,"tree");
  write(path.join(box.home,"browser","data"),Buffer.alloc(150000,7));
  write(path.join(tree,"work"),Buffer.alloc(120000,9));
  write(path.join(outside,"mine","unrelated"),Buffer.alloc(3000000,3));
  write(path.join(box.home,"box","worktrees.json"),JSON.stringify({worktrees:[{root:tree,project:outside,branch:"topic"}]}));
  // (A coding agent's session as the Rust box keeps it, and logs: Kuvo's and the engine's.)
  write(path.join(box.home,"agents","sessions","ses_sized","messages.json"),Buffer.alloc(200000,5));
  write(path.join(box.home,"run","sized.log"),Buffer.alloc(90000,4));
  write(path.join(box.home,"data","opencode","log","engine.log"),Buffer.alloc(80000,6));
  // (The Library's own copies of images are their own part, #5367.)
  write(path.join(box.home,"library","images","copy.png"),Buffer.alloc(110000,8));
  const ask=box.connect(await box.start().ready());
  const page=await until(async()=>{
    const reply=await ask("GET","kuvo/settings/storage");
    assert.equal(reply.status,200,reply.text);
    return row(reply.json,"used")?.parts && reply.json;
  },"Storage did not measure its files.");
  const used=row(page,"used");
  assert.deepEqual(used.parts.map(p=>p.id),["sessions","worktrees","made","browser","library","logs","other"]);
  const library=used.parts.find(p=>p.id==="library").value;
  assert.ok(library>=110000 && library<150000,`library: ${library}`);
  const logs=used.parts.find(p=>p.id==="logs").value;
  assert.ok(logs>=170000 && logs<400000,`logs: ${logs}`);
  assert.ok(used.parts.find(p=>p.id==="sessions").value>=200000);
  // Each counted once: the parts make the whole.
  const outsideBytes=page.groups.flatMap(g=>g.rows).filter(r=>r.id.startsWith("worktree-folder-")).reduce((sum,r)=>sum+r.value,0);
  assert.equal(used.parts.reduce((sum,p)=>sum+p.value,0),row(page,"home-folder").value+outsideBytes);
  assert.ok(used.parts.find(p=>p.id==="browser").value>=150000);
  assert.ok(used.parts.find(p=>p.id==="worktrees").value>=120000);
  const folder=row(page,"worktree-folder-0");
  assert.equal(folder.title,"1 worktree in");
  assert.ok(folder.value>=120000 && folder.value<1000000);
  // Clean Up weighs the worktree there; no row only sends you to another page.
  assert.ok(row(page,"worktrees-safe"));
  assert.ok(page.groups.flatMap(g=>g.rows).every(r=>r.section===undefined));
});

test("Storage: the app on this Mac shows Kuvo's folder and an outside worktree's in Finder", { skip: process.platform !== "darwin" && "Finder is the Mac's." }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Storage Finder");
  const tree=path.join(path.dirname(box.home),"projects","tree");
  write(path.join(tree,"work"),Buffer.alloc(1000,9));
  write(path.join(box.home,"box","worktrees.json"),JSON.stringify({worktrees:[{root:tree,project:path.dirname(tree),branch:"topic"}]}));
  const ask=box.connect(await box.start().ready());
  const read=headers=>until(async()=>{
    const reply=await ask("GET","kuvo/settings/storage",undefined,headers);
    assert.equal(reply.status,200,reply.text);
    return row(reply.json,"worktree-folder-0") && reply.json;
  },"Storage did not list the outside worktree.");
  const near=await read({ "x-kuvo-from": "app" });
  for (const id of ["home-folder","worktree-folder-0"]) {
    assert.equal(row(near,id).kind,"actions",id);
    assert.deepEqual(row(near,id).actions.map(a=>[a.id,a.title]),[["show","Show in Finder"]],id);
  }
  assert.equal(decodeURIComponent(new URL(row(near,"worktree-folder-0").actions[0].opens).pathname).replace(/\/$/,""),path.dirname(tree));
  assert.match(row(near,"home-folder").actions[0].opens,/^file:\/\//);
  const far=await read({});
  for (const id of ["home-folder","worktree-folder-0"]) {
    assert.equal(row(far,id).kind,"status",id);
    assert.equal(row(far,id).actions,undefined,id);
  }
});

const allRows = page => page.groups.flatMap(g => g.rows.flatMap(r => [r,...(r.items ?? [])]));
const item = (page,id) => allRows(page).find(r=>r.id===id);
const action = (r,id) => [...(r.actions??[]),...(r.add?[r.add,...(r.add.menu??[])]:[]),...(r.emptyActions??[]).flatMap(a=>[a,...(a.menu??[])])].find(a=>a.id===id);
const opening = (r,id) => Object.fromEntries(action(r,id).form.fields.map(f=>[f.id,f.value??""]));
const perform = (ask,section,r,id,values,headers,check=false) =>
  ask("POST",`kuvo/settings/${section}/${encodeURIComponent(r.id)}/${id}${check?"/check":""}`,
    {was:action(r,id).form?.revision??r.revision,...(values===undefined?{}:{values})},headers);

test("Git migration takes a legacy prefix and a Mac's preferences once", async t => {
  const {computer} = await bench(t);
  const box = await computer("Migration");
  write(path.join(box.home,settingsFile),'{"unrelated":true}');
  write(path.join(box.home,"box/git.json"),'{"branchPrefix":"legacy/","unknown":42}');
  const ask = box.connect(await box.start().ready());
  assert.equal(row((await ask("GET","kuvo/settings/git")).json,"branch-prefix").value,"legacy/");
  let answer=await ask("POST","kuvo/git/settings/move",{branchPrefix:"mac/",commitInstructions:"  Be brief.  "});
  assert.equal(answer.status,200,answer.text);
  assert.equal(answer.json.moved,true);
  assert.equal(row((await ask("GET","kuvo/settings/git")).json,"commit-instructions").value,"Be brief.");
  answer=await ask("POST","kuvo/git/settings/move",{pullRequestInstructions:"Not taken"});
  assert.equal(answer.status,200,answer.text);
  assert.equal(answer.json.moved,false);
  assert.equal(JSON.parse(readFileSync(path.join(box.home,"box/git.json"),"utf8")).branchPrefix,undefined);
  assert.equal(JSON.parse(readFileSync(path.join(box.home,"box/git.json"),"utf8")).unknown,42);
});

test("Agents keeps independent custom records and refuses invalid or stale forms", async t => {
  const {computer} = await bench(t);
  const box = await computer("Agents Settings");
  write(path.join(box.home,settingsFile),'{"agents":{"Reviewer":{"description":"Reviews changes.","mode":"subagent","unknown":42}}}');
  write(path.join(box.env.HOME,".claude","agents","fixture.md"),"---\nname: Fixture Reviewer\ndescription: Checks findings.\n---\nReview the findings.");
  const ask = box.connect(await box.start().ready());
  const page=await ask("GET","kuvo/settings/agents");
  assert.equal(page.status,200,page.text);
  const list=row(page.json,"agents");
  assert.equal(list.items.some(r=>r.id==="agent-build"),false);
  const values=opening(list,"add");
  const invalid=await perform(ask,"agents",list,"add",{...values,name:"Reviewer"},undefined,true);
  assert.equal(invalid.status,200,invalid.text);
  assert.equal(invalid.json.ready,false);
  const made=await perform(ask,"agents",list,"add",{...values,name:"Bug Hunter",description:"Finds bugs.",system:"Report the findings."});
  assert.equal(made.status,200,made.text);
  assert.ok(item(made.json,"agent-Bug Hunter"));
  const saved={agents:JSON.parse(readFileSync(path.join(box.home,"box/subagents-v1.json"),"utf8"))};
  assert.equal(saved.agents["Bug Hunter"].description,"Finds bugs.");
  assert.equal(saved.agents.Reviewer.unknown,42);
  const imported=item(made.json,"claude-fixture-reviewer");
  assert.ok(imported);
  const brought=await perform(ask,"agents",imported,"import");
  assert.equal(brought.status,200,brought.text);
  const kept={agents:JSON.parse(readFileSync(path.join(box.home,"box/subagents-v1.json"),"utf8"))};
  assert.deepEqual(kept.agents["fixture-reviewer"],{mode:"subagent",description:"Checks findings.",system:"Review the findings."});
  const original=item(made.json,"agent-Bug Hunter");
  const edit=await perform(ask,"agents",original,"edit",{...opening(original,"edit"),description:"Finds issues."});
  assert.equal(edit.status,200,edit.text);
  const stale=await perform(ask,"agents",original,"edit",{...opening(original,"edit"),description:"Stale"});
  assert.equal(stale.status,409,stale.text);
  const gone=await perform(ask,"agents",item(edit.json,original.id),"delete");
  assert.equal(gone.status,200,gone.text);
  assert.equal(item(gone.json,original.id),undefined);
});

test("Vault Settings forms never return values and edits keep the empty secret unchanged", async t => {
  const {computer}=await bench(t);
  const box=await computer("Vault Settings");
  const {randomBytes,generateKeyPairSync,sign}=await import("node:crypto");
  const signing=generateKeyPairSync("ed25519");
  const mac=randomBytes(32).toString("base64url");
  const id=randomBytes(12).toString("hex");
  const linkFile=path.join(box.home,"run/link.json");
  write(linkFile,JSON.stringify({ ...JSON.parse(readFileSync(linkFile,"utf8")), id, macs:[mac],
    macSigns:{[mac]:signing.publicKey.export({type:"spki",format:"der"}).subarray(-32).toString("base64url")} }));
  const ask=box.connect(await box.start().ready());
  const header={"x-kuvo-from":"app"};
  const secret=randomBytes(24).toString("base64url");
  const page=await ask("GET","kuvo/settings/vault",undefined,header);
  assert.equal(page.status,200,page.text);
  const list=row(page.json,"items");
  const values={...opening(list,"add"),kind:"login",name:"Fixture login",site:"example.test",username:"tester",password:secret,signInOnly:true};
  const added=await perform(ask,"vault",list,"add",values,header);
  assert.equal(added.status,200,added.text);
  assert.ok(!added.text.includes(secret));
  const login=row(added.json,"items").items.find(i=>i.title==="Fixture login");
  assert.ok(login);
  // Export…: the app's own sheet on this computer, once there's something to export.
  assert.equal(row(page.json,"export"),undefined);
  assert.equal(action(row(added.json,"export"),"export").sheet,"vault-export");
  assert.equal(row(added.json,"backup"),undefined);
  const edit=opening(login,"edit");
  assert.equal(edit.password,"");
  const saved=await perform(ask,"vault",login,"edit",{...edit,username:"other"},header);
  assert.equal(saved.status,200,saved.text);
  assert.ok(!saved.text.includes(secret));
  const actual=await ask("GET","kuvo/vault",undefined,header);
  const record=actual.json.items.find(i=>i.name==="Fixture login");
  assert.equal(record.username,"other");
  assert.deepEqual((await ask("POST",`kuvo/vault/items/${record.id}/same`,{values:{password:secret}},header)).json,{same:true});
  const untrusted=await ask("GET","kuvo/settings/vault");
  assert.deepEqual(untrusted.json.groups,[]);
  assert.ok(!untrusted.text.includes(secret));
  // The signed request is bound to this exact outer route, not to a nested
  // vault read. Its authority is usable only during the admitted request.
  {
    const pause=row(saved.json,"pause");
    const route="kuvo/settings/vault";
    const body={row:"pause",was:pause.revision,value:true};
    const at=Date.now(),nonce=randomBytes(20).toString("base64url");
    const hash=createHash("sha256").update(JSON.stringify(body)).digest("hex");
    const proof=sign(null,Buffer.from(`kuvo-vault-request\0${id}\0${at}\0${nonce}\0PATCH\0${route}\0${hash}`),signing.privateKey).toString("base64url");
    const signed={"x-kuvo-vault-proof":Buffer.from(JSON.stringify({mac,at,nonce,proof})).toString("base64url")};
    const paused=await ask("PATCH",route,body,signed);
    assert.equal(paused.status,200,paused.text);
    assert.equal(row(paused.json,"pause").value,true);
    assert.notEqual((await ask("PATCH",route,body,signed)).status,200);
  }
});
async function archiveAfterTurn(t) {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Archive");
  const id = "ses_manualArchive";
  box.agents.seed(id);
  const ask = box.connect(await box.start().ready());
  await box.agents.holdTurn(id);
  await box.agents.finishTurn(id);
  const archive = async () => {
    const result = await ask("POST", `kuvo/sessions/${id}/archive`, { archived: true });
    assert.equal(result.status, 200, result.text);
    const { activity, updated } = kept(box, id).time;
    assert.ok(updated > activity);
  };
  await archive();
  const read = () => until(async () => {
    const page = await ask("GET", "kuvo/settings/archived");
    assert.equal(page.status, 200, page.text);
    return item(page.json, "session-" + id) && page.json;
  }, id);
  return { box, id, ask, archive, read };
}

test("Archived Sessions can unarchive and delete a session archived by hand after a turn", async t => {
  const { box, id, ask, archive, read } = await archiveAfterTurn(t);
  const original = item(await read(), "session-" + id);
  const restore = await perform(ask, "archived", original, "unarchive");
  assert.equal(restore.status, 200, restore.text);
  assert.equal(kept(box, id).metadata["kuvo.archived"], false);
  await box.agents.holdTurn(id);
  await box.agents.finishTurn(id);
  await archive();
  const rearchived = item(await read(), "session-" + id);
  assert.notEqual(rearchived.revision, original.revision);
  assert.equal((await perform(ask, "archived", original, "delete")).status, 409);
  assert.equal(kept(box, id).id, id);
  const remove = await perform(ask, "archived", item(await read(), "session-" + id), "delete");
  assert.equal(remove.status, 200, remove.text);
  assert.deepEqual(keptAll(box).map(s => s.id), []);
});

test("Archived Sessions unarchives with the revision it showed after a message waits in the stopped queue", async t => {
  const { box, id, ask, read } = await archiveAfterTurn(t);
  const before = item(await read(), "session-" + id);
  const stopped = await ask("POST", `kuvo/sessions/${id}/stop`, {});
  assert.equal(stopped.status, 200, stopped.text);
  const sent = await ask("POST", `kuvo/sessions/${id}/send`, { id: "msg_archivedQueue", words: "Later.", delivery: "queue" });
  assert.equal(sent.status, 200, sent.text);
  // Delete still refuses while a message waits.
  assert.notEqual((await perform(ask, "archived", before, "delete")).status, 200);
  const restored = await perform(ask, "archived", before, "unarchive");
  assert.equal(restored.status, 200, restored.text);
  assert.equal(kept(box, id).metadata["kuvo.archived"], false);
});

test("Archived Sessions refuses stale actions after a change that leaves last use alone", async t => {
  const { box, id, ask, read } = await archiveAfterTurn(t);
  const page = await read();
  const before = kept(box, id).time;
  const pin = await ask("POST", `kuvo/sessions/${id}/pin`, { pinned: true });
  assert.equal(pin.status, 200, pin.text);
  const after = kept(box, id).time;
  assert.equal(after.activity, before.activity);
  assert.ok(after.updated > before.updated);
  const current = await read();
  for (const action of ["delete", "unarchive", "delete-all"]) {
    const at = item(page, action === "delete-all" ? action : "session-" + id);
    assert.notEqual(item(current, at.id).revision, at.revision);
    assert.equal((await perform(ask, "archived", at, action)).status, 409);
    assert.equal(kept(box, id).metadata["kuvo.archived"], true);
  }
});

test("Archived Sessions publishes owner menus and checks a remote change again on its computer", {timeout:90000}, async t => {
  const {computer,leases}=await bench(t,{agents:true});
  const main = await computer("Studio");
  const peerBinary=process.env.KUVO_CONFORMANCE_SETTINGS_PEER_BIN?boxBinary(process.env.KUVO_CONFORMANCE_SETTINGS_PEER_BIN):boxBinary();
  const other = await computer("Lab",peerBinary);
  const nearRecord=await main.start().ready();
  const near = main.connect(nearRecord);
  const original=await near("GET","kuvo/setup");
  assert.equal(original.status,200,original.text);
  const invite=await near("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(original.json.setup),"The main computer did not claim a relay lease.");
  const joined=await other.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const session={id:"ses_archive_owner",title:"Archived on Lab"};
  other.agents.seed(session.id,{title:session.title,metadata:{"kuvo.archived":true}});
  const far = other.connect(await other.start().ready());
  const theirs=await far("GET","kuvo/setup");
  const peer=theirs.json.you.key;
  const remoteId=`session-${peer}:${session.id}`;
  const owner=await until(async()=>{
    const reply=await far("GET","kuvo/settings/archived");
    return item(reply.json,"session-"+session.id)&&reply.json;
  },"The owner must list the archived session.");
  const remote=await until(async()=>{
    const reply=await near("GET","kuvo/settings/archived");
    return item(reply.json,remoteId)&&reply.json;
  },"The archived menu must come from its owner.",20000);
  const copied=item(remote,remoteId);
  assert.deepEqual(copied.computer,{id:peer,name:"Lab"});
  assert.deepEqual(copied.actions,item(owner,"session-"+session.id).actions);
  assert.match(copied.line,/^[A-Z][a-z]{2} \d{1,2}, \d{4} at \d{1,2}:\d{2} [AP]M$/);
  assert.ok(item(remote,"delete-all-"+peer));
  const followed=await openLine(nearRecord,"","kuvo/settings/archived/events",{},45000);
  try {
    const frames=followed.frames();
    assert.ok(item((await frames.next()).value,remoteId));
    // A message waiting on Lab since Studio read the page doesn't stop Unarchive from Studio.
    const stopped=await far("POST",`kuvo/sessions/${session.id}/stop`,{});
    assert.equal(stopped.status,200,stopped.text);
    const queued=await far("POST",`kuvo/sessions/${session.id}/send`,{id:"msg_archiveWaiting",words:"Later.",delivery:"queue"});
    assert.equal(queued.status,200,queued.text);
    const restored=await perform(near,"archived",copied,"unarchive");
    assert.equal(restored.status,200,restored.text);
    let next;
    do { next=await frames.next(); assert.equal(next.done,false); } while(item(next.value,remoteId));
  } finally {followed.close();}
});

test("a paired device's change to an archived conversation on another computer is decided there once", {
  timeout:120000, skip:!hasWire()&&"Provide the stored release Noise fixture",
}, async t => {
  const {computer,leases,relay}=await bench(t,{agents:true});
  const main=await computer("Studio");
  const other=await computer("Lab");
  const near=main.connect(await main.start().ready());
  const setup=(await near("GET","kuvo/setup")).json.setup;
  const invite=await near("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup),"The main computer did not claim a relay lease.");
  const joined=await other.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const session={id:"ses_archive_paired",title:"Archived on Lab"};
  other.agents.seed(session.id,{title:session.title,metadata:{"kuvo.archived":true}});
  const far=other.connect(await other.start().ready());
  const peer=(await far("GET","kuvo/setup")).json.you.key;
  await until(async()=>(await near("GET","kuvo/computers")).json.computers.find(each=>each.key===peer)?.features?.includes("data.scoped-forward"),
    "Studio did not hear that Lab takes a paired device's changes.",30000);
  // The app on another computer reaches Studio as a paired device; Lab checks the device itself.
  const laptop=await relayDesktop(t,relay,main,near,Buffer.alloc(32,94),417,"Laptop");
  await until(async()=>(await far("GET","kuvo/phones")).json.phones?.some(phone=>phone.key===laptop.key),"Lab did not hear of the paired desktop.",30000);
  const remoteId=`session-${peer}:${session.id}`;
  const copied=await until(async()=>item((await laptop.ask("GET","kuvo/settings/archived")).json,remoteId),"The paired desktop did not see Lab's archived conversation.",20000);
  const operation={"x-kuvo-operation":"laptop-unarchive"};
  const restored=await perform(laptop.ask,"archived",copied,"unarchive",undefined,operation);
  assert.equal(restored.status,200,JSON.stringify(restored.json));
  await until(()=>!kept(other,session.id).metadata?.["kuvo.archived"],"Lab did not unarchive its conversation.");
  // Lab keeps its decision where a move carries it.
  const file=createHash("sha256").update(JSON.stringify(["scoped-forward",setup,"laptop-unarchive"])).digest("base64url")+".json";
  const decision=JSON.parse(readFileSync(path.join(other.home,"run","owned-data","mutations",file),"utf8"));
  assert.equal(decision.forward.kind,"forwardedSessionDecisions");
  assert.deepEqual(decision.forward.ref,{kind:"conversations",id:session.id});
  assert.deepEqual(decision.forward.submitter,{kind:"paired",key:laptop.key,pairing:laptop.pairing});
  assert.equal(decision.answer.status,200);
});

// A tiny MCP server over stdio: it answers starting up and lists no tools.
const sampleServer=`let rest="";process.stdin.on("data",d=>{rest+=d;let at;while((at=rest.indexOf("\\n"))>=0){const line=rest.slice(0,at);rest=rest.slice(at+1);if(!line.trim())continue;const m=JSON.parse(line);if(m.id===undefined)continue;const result=m.method==="initialize"?{protocolVersion:m.params?.protocolVersion??"2024-11-05",capabilities:{tools:{}},serverInfo:{name:"sample",version:"1"}}:m.method==="tools/list"?{tools:[]}:{};process.stdout.write(JSON.stringify({jsonrpc:"2.0",id:m.id,result})+"\\n");}});`;

test("MCP shows how a server is doing while OpenCode runs, and no status otherwise", {timeout:90000,skip:!pinned&&"Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode."}, async t => {
  const {computer}=await bench(t);
  const box=await computer("Live MCP");
  const script=path.join(box.home,"sample-mcp.cjs");
  write(script,sampleServer);
  write(path.join(box.home,settingsFile),JSON.stringify({mcp:{servers:{sample:{type:"local",command:[process.execPath,script]}}}}));
  installOpenCode(box);
  const started=box.start(undefined,{OPENCODE_DISABLE_MODELS_FETCH:"1"});
  const ask=box.connect(await started.ready());
  const sample=async()=>allRows((await ask("GET","kuvo/settings/mcp")).json).find(r=>r.title==="sample");
  const before=await sample();
  assert.deepEqual([before.value,before.badge,before.notice],[true,undefined,undefined]);
  await noOpenCodeServer(box, started.child.pid);
  try {
    const start=await ask("POST","kuvo/engine/start",{});
    assert.equal(start.status,202,start.text);
    let shown;
    await until(async()=>(shown=await sample())?.badge?.words==="Connected",()=>`The server never showed as connected: ${JSON.stringify(shown)}`,60000,500);
    assert.deepEqual(shown.badge,{words:"Connected",tone:"good"});
    assert.notDeepEqual(openCodeUnder(started.child.pid),[]);
  } finally {
    // (OpenCode outlives the box by design, and a box stopped outright on Windows leaves it: it's
    // stopped here, by the process the box recorded, so the home can go.)
    const server=opencodePid(box.home);
    await started.stop();
    if (server) await stopPids([server]);
    await stopFixtureHolders(box.home);
  }
});

// Your Servers' sign-ins (#5310), made by the box itself (#991): to a stand-in server on the web
// that you sign in to (oauth-mcp.mjs); the browser is the test's. OpenCode is "installed" as a
// program that only leaves a mark if anything starts it, which nothing may.
function markingOpenCode(home) {
  const pin = JSON.parse(readFileSync(new URL("../../box/resources/shared/engine-pin.json", import.meta.url), "utf8"));
  const program = path.join(home, "engine", pin.version, "opencode");
  const mark = path.join(home, "opencode-started");
  // (Asked only its version, it answers; anything else is a start.)
  write(program, `#!/bin/sh\ncase "$1" in --version|-v) echo ${pin.version}; exit 0;; esac\necho "$@" >> '${mark}'\nexit 1\n`);
  chmodSync(program, 0o755);
  return () => existsSync(mark) ? readFileSync(mark, "utf8") : null;
}
async function signingBox(t, name, options) {
  const { oauthMcp } = await import("./oauth-mcp.mjs");
  const server = await oauthMcp(options);
  t.after(() => server.close());
  const {computer}=await bench(t);
  const box=await computer(name);
  write(path.join(box.home,settingsFile),JSON.stringify({mcp:{servers:{}}}));
  const opencodeStarted=markingOpenCode(box.home);
  const started=box.start();
  const plain=box.connect(await started.ready());
  t.after(async()=>{await started.stop();await stopFixtureHolders(box.home);});
  const ask=(method,route,body)=>plain(method,route,body,{"x-kuvo-from":"app"});
  const page=async()=>{const r=await ask("GET","kuvo/settings/mcp");assert.equal(r.status,200,r.text);return r.json;};
  // An action of a row or its flow, as a client sends it.
  const act=(r,id,values)=>ask("POST",`kuvo/settings/mcp/${encodeURIComponent(r.id)}/${id}`,{was:r.revision,...(values?{values}:{})});
  const add=async()=>{
    const servers=row(await page(),"servers");
    return perform(ask,"mcp",servers,"add",{...opening(servers,"add"),name:"Cloudflare MCP",runs:"remote",url:server.url,oauth:true,codemode:true},{"x-kuvo-from":"app"});
  };
  const shown=async(what,check)=>{let now;await until(async()=>check(now=item(await page(),"server-Cloudflare-MCP")),()=>`${what}: ${JSON.stringify(now)}`,30000,200);return now;};
  const noOpenCode=()=>{assert.equal(opencodeStarted(),null,"OpenCode was started");assert.deepEqual(openCodeUnder(started.child.pid),[]);};
  return {box,server,ask,page,act,add,shown,noOpenCode,plain};
}

// A server whose sign-in page is on the computer it's added to (a program's own 127.0.0.1 page that
// sends the browser on to the service on the web), added from Kuvo Code somewhere else: nothing to do
// on that computer (a server or a sandbox has no app). The page on the web it leads to opens in the
// browser elsewhere, and the address that browser ends on, pasted, finishes it there: the sign-in is
// kept on that computer (#5635).
test("a server's sign-in page on its own computer opens elsewhere as the page on the web it leads to, and is kept there", {timeout:120000}, async t => {
  const http = await import("node:http");
  const start = http.createServer((request, answer) => {
    answer.writeHead(302, {location: `https://idp.example.test/authorize${new URL(request.url, "http://127.0.0.1").search}`});
    answer.end();
  });
  await new Promise(resolve => start.listen(0, "127.0.0.1", resolve));
  t.after(() => start.close());
  const startPage = `http://127.0.0.1:${start.address().port}/start`;
  const {box,server,page,plain,shown}=await signingBox(t,"MCP Elsewhere",{page:startPage});
  // (Asked without the app's header: a client on another computer.)
  const elsewhere=(method,route,body)=>plain(method,route,body);
  const servers=row(await page(),"servers");
  const added=await perform(elsewhere,"mcp",servers,"add",{...opening(servers,"add"),name:"Cloudflare MCP",runs:"remote",url:server.url,oauth:true,codemode:true});
  assert.equal(added.status,200,added.text);
  const waiting=item(added.json,"server-Cloudflare-MCP");
  const flow=waiting.flow;
  assert.equal(flow?.state,"waiting",JSON.stringify(waiting));
  assert.ok(flow.opens.startsWith("https://idp.example.test/authorize?"),flow.opens);
  assert.ok(!JSON.stringify(waiting).includes("Kuvo on"),"nothing to do on that computer");
  assert.equal(flow.code?.action,"finish","the address it ends on can be pasted");
  // The browser elsewhere, signed in on that page: sent back to an address on the server's computer.
  const back=await server.browse(startPage+flow.opens.slice("https://idp.example.test/authorize".length));
  const finished=await elsewhere("POST",`kuvo/settings/mcp/${encodeURIComponent(waiting.id)}/finish`,{was:waiting.revision,values:{code:back}});
  assert.equal(finished.status,200,finished.text);
  await shown("The sign-in never finished",s=>s?.flow?.state==="done"&&s.badge?.words==="Connected");
  assert.deepEqual(server.tokens,["authorization_code"]);
  await until(()=>server.calls.some(c=>c.method==="tools/list"&&c.authorization.startsWith("Bearer ")),()=>`Its tools were never listed: ${JSON.stringify(server.calls)}`,30000,100);
  const token=server.calls.find(c=>c.method==="tools/list").authorization.slice("Bearer ".length);
  assert.ok(readFileSync(path.join(box.home,"keys/mcp-oauth.json"),"utf8").includes(token),"kept on that computer");
});

test("adding a server on the web that asks for a sign-in starts it: its page opens, and once signed in its tools are there", {timeout:120000}, async t => {
  const {box,server,ask,add,shown,noOpenCode}=await signingBox(t,"MCP Sign In");
  const added=await add();
  assert.equal(added.status,200,added.text);
  const flow=item(added.json,"server-Cloudflare-MCP").flow;
  assert.deepEqual([flow.state,flow.title,flow.line],["waiting","Signing in to Cloudflare-MCP","Finish signing in on its page in your browser."]);
  assert.ok(flow.opens.startsWith(`${server.page}?`),flow.opens);
  assert.deepEqual(flow.actions.map(a=>[a.id,a.title]),[["open-sign-in","Open Sign-In Page"],["cancel","Cancel"]]);
  assert.equal(flow.code,undefined,"The app beside the box has nothing to paste back.");
  // Signed in on its page: the browser comes back to the box here.
  const back=await server.browse(flow.opens);
  const wrong=new URL(back);
  wrong.searchParams.append("state", wrong.searchParams.get("state"));
  assert.equal((await fetch(wrong)).status,400,"Duplicating the state must not consume the return.");
  assert.deepEqual(server.tokens,[]);
  assert.equal((await fetch(back)).ok,true);
  const done=await shown("The sign-in never finished",s=>s?.flow?.state==="done"&&s.badge?.words==="Connected");
  assert.equal(done.flow.line,"Signed in. The agent can use its tools now.");
  assert.ok(!done.actions.some(a=>a.id==="sign-in"));
  // Its tools, listed with the sign-in it gave; discovery, a client registered, the code exchanged.
  await until(()=>server.calls.some(c=>c.method==="tools/list"&&c.authorization.startsWith("Bearer ")),()=>`Its tools were never listed: ${JSON.stringify(server.calls)}`,30000,100);
  for (const step of ["GET /.well-known/oauth-protected-resource","GET /.well-known/oauth-authorization-server","POST /register","POST /token"]) assert.ok(server.asked.includes(step),`${step}: ${JSON.stringify(server.asked)}`);
  assert.deepEqual(server.registrations.map(({client_name, client_uri, logo_uri}) => ({client_name, client_uri, logo_uri})), [{
    client_name: "Kuvo", client_uri: "https://www.kuvo.run/", logo_uri: "https://www.kuvo.run/code/icon.png",
  }]);
  assert.ok(server.initializers.length >= 2);
  assert.ok(server.initializers.every(info => info.name === "Kuvo"));
  assert.deepEqual(server.tokens,["authorization_code"]);
  // Kept by the box, privately, and given to no settings file.
  const kept=path.join(box.home,"keys/mcp-oauth.json");
  assert.equal(statSync(kept).mode&0o777,0o600);
  const token=server.calls.find(c=>c.method==="tools/list").authorization.slice("Bearer ".length);
  assert.ok(readFileSync(kept,"utf8").includes(token));
  assert.ok(!readFileSync(path.join(box.home,settingsFile),"utf8").includes(token));
  noOpenCode();
  // Removed: its sign-in goes with it.
  const removed=await perform(ask,"mcp",done,"remove",undefined,{"x-kuvo-from":"app"});
  assert.equal(removed.status,200,removed.text);
  assert.ok(!readFileSync(kept,"utf8").includes(token));
});

test("a sign-in turned down on its page, or cancelled, leaves Sign In on the server's row, and signing in then connects it", {timeout:150000}, async t => {
  const {server,act,add,shown,noOpenCode}=await signingBox(t,"MCP Sign In Again");
  const flow=item((await add()).json,"server-Cloudflare-MCP").flow;
  await fetch(await server.browse(flow.opens,{deny:true}));
  const failed=await shown("The turned-down sign-in never said so",s=>s?.flow?.state==="failed");
  assert.equal(failed.flow.line,"The sign-in was turned down on its page.");
  assert.deepEqual(failed.flow.actions.map(a=>[a.id,a.title]),[["sign-in","Try Again"],["dismiss","OK"]]);
  // Put away: the row offers to sign in.
  const seen=await act(failed,"dismiss");
  assert.equal(seen.status,200,seen.text);
  const offered=item(seen.json,"server-Cloudflare-MCP");
  assert.equal(offered.flow,undefined);
  assert.deepEqual(offered.actions[0],{id:"sign-in",title:"Sign In…"});
  assert.deepEqual(offered.badge,{words:"Needs sign-in",tone:"warning"});
  // Started, then cancelled: offered again.
  const again=item((await act(offered,"sign-in")).json,"server-Cloudflare-MCP");
  assert.equal(again.flow.state,"waiting");
  assert.ok(!again.actions.some(a=>a.id==="sign-in"));
  const cancelled=item((await act(again,"cancel")).json,"server-Cloudflare-MCP");
  assert.deepEqual([cancelled.flow,cancelled.actions[0]],[undefined,{id:"sign-in",title:"Sign In…"}]);
  // Its page's return, once cancelled, signs nothing in (nothing listens there any more, or what
  // still does says it ended).
  const late=await fetch(await server.browse(again.flow.opens)).catch(()=>null);
  assert.ok(!late||late.status===400,`${late?.status}`);
  assert.equal(server.tokens.length,0,"no code was exchanged");
  // Signed in from its row: connected.
  const last=item((await act(cancelled,"sign-in")).json,"server-Cloudflare-MCP").flow;
  await fetch(await server.browse(last.opens));
  await shown("Signing in from its row never connected it",s=>s?.flow?.state==="done"&&s.badge?.words==="Connected");
  noOpenCode();
});

test("Agents and MCP read the running engine's catalog rather than inventing unavailable state", async t => {
  const {computer}=await bench(t);
  const box=await computer("Live Settings");
  write(path.join(box.home,settingsFile),JSON.stringify({mcp:{servers:{sample:{type:"local",command:["sample"]}}}}));
  box.engine.agents=[{id:"build",name:"Build",mode:"primary",description:"Builds things",permissions:[]}];
  box.engine.providers=[{id:"lab",name:"Lab"}];
  box.engine.models=[{id:"fast",providerID:"lab",name:"Fast"}];
  box.engine.mcpServers=[{name:"sample",status:{status:"connected"}}];
  installOpenCode(box);
  const started=box.start();
  const ask=box.connect(await started.ready());
  const agents=await ask("GET","kuvo/settings/agents");
  assert.equal(agents.status,200,agents.text);
  const model=action(row(agents.json,"agents"),"add").form.fields.find(f=>f.id==="model");
  assert.deepEqual(model.choices.map(c=>c.id),["","lab/fast"]);
  const mcp=await ask("GET","kuvo/settings/mcp");
  assert.equal(mcp.status,200,mcp.text);
  // (OpenCode isn't running: its models as kept, the server as configured, with no status.)
  assert.deepEqual(allRows(mcp.json).find(r=>r.title==="sample").badge,undefined,mcp.text);
  await noOpenCodeServer(box, started.child.pid);
});

test("Permissions changes serialize per row, keep unrelated rows and follow the old route", async t => {
  const {computer}=await bench(t);
  const box=await computer("Permission Revisions");
  const otherRule={action:"read",resource:"example.txt",effect:"deny"};
  write(path.join(box.home,settingsFile),JSON.stringify({permissions:[otherRule]}));
  const record=await box.start().ready();
  const ask=box.connect(record);
  const first=(await ask("GET","kuvo/settings/permissions")).json;
  const shell=row(first,"when-shell"), other=row(first,"other-computers");
  const parallel=await Promise.all(["ask","deny"].map(value=>ask("PATCH","kuvo/settings/permissions",{row:shell.id,was:shell.revision,value})));
  assert.deepEqual(parallel.map(r=>r.status).sort(),[200,409]);
  const current=parallel.find(r=>r.status===200).json;
  assert.equal(row(current,other.id).revision,other.revision);
  const disabled=await ask("PATCH","kuvo/settings/permissions",{row:other.id,was:other.revision,value:false});
  assert.equal(disabled.status,200,disabled.text);
  assert.equal((await ask("GET","kuvo/approval")).json.otherComputers,false);
  const saved=row(disabled.json,shell.id);
  const reset=await ask("PATCH","kuvo/settings/permissions",{row:saved.id,was:saved.revision,value:"allow"});
  assert.equal(reset.status,200,reset.text);
  assert.deepEqual((await ask("GET","kuvo/config")).json.permissions,[otherRule]);
  const stream=await openLine(record,"","kuvo/settings/permissions/events");
  try {
    const iter=stream.frames();
    assert.equal(row((await iter.next()).value,other.id).value,false);
    assert.equal((await ask("PATCH","kuvo/approval",{otherComputers:true})).status,200);
    assert.equal(row((await iter.next()).value,other.id).value,true);
  } finally {stream.close();}
});

// The user's pick, 2026-11-29: keep a Mac awake while agents work, on This Computer's page.
test("This Computer keeps a Mac awake while agents work, as you set it there", {skip:process.platform !== "darwin"}, async t => {
  const {computer}=await bench(t);
  const box=await computer("Awake");
  // (A Mac's home, as Kuvo Code makes it.)
  write(path.join(box.home,"box","kind"),"mac\n");
  const ask=box.connect(await box.start().ready());
  const page=async()=>{const r=await ask("GET","kuvo/settings/computer");assert.equal(r.status,200,r.text);return r.json;};
  const awake=row(await page(),"keep-awake");
  assert.deepEqual([awake.kind,awake.value],["switch",true]);
  // A laptop's: on battery too, unless you say only while it's plugged in.
  const laptop=execFileSync("/usr/bin/pmset",["-g","batt"],{encoding:"utf8"}).includes("InternalBattery");
  const battery=row(await page(),"awake-on-battery");
  assert.equal(Boolean(battery),laptop,"Also on battery is for a Mac with a battery");
  if (battery) {
    assert.deepEqual([battery.kind,battery.value],["switch",true]);
    const plugged=await ask("PATCH","kuvo/settings/computer",{row:battery.id,was:battery.revision,value:false});
    assert.equal(plugged.status,200,plugged.text);
    assert.equal((await ask("GET","kuvo/work/settings")).json.awakeOnBattery,false);
    assert.equal(row(plugged.json,"keep-awake").value,true);
  }
  const off=await ask("PATCH","kuvo/settings/computer",{row:awake.id,was:row(await page(),"keep-awake").revision,value:false});
  assert.equal(off.status,200,off.text);
  assert.equal(row(off.json,"keep-awake").value,false);
  assert.equal((await ask("GET","kuvo/work/settings")).json.keepsAwake,false);
  if (battery) assert.match(row(off.json,"awake-on-battery").can.why,/first\.$/);
  assert.equal((await ask("PATCH","kuvo/settings/computer",{row:awake.id,was:row(off.json,"keep-awake").revision,value:"yes"})).status,400);
});

// The user's pick, 2026-11-29: Stop Kuvo Here… on a computer's Overview, as Kuvo Helper stops it.
test("This Computer offers to stop Kuvo on a Mac, saying what stops and what stays, through Kuvo Helper's stop", {skip:process.platform !== "darwin"}, async t => {
  const {computer}=await bench(t);
  const box=await computer("Stops");
  // (A Mac's home, as Kuvo Code makes it.)
  write(path.join(box.home,"box","kind"),"mac\n");
  const ask=box.connect(await box.start().ready());
  const app={"x-kuvo-from":"app"};
  assert.equal((await ask("GET","kuvo/info")).json.kind,"mac");
  // The restart and stop confirmations depend on the at-work snapshot. Read the row
  // after that snapshot is available so its revision stays current for the POSTs.
  await queueReady(ask,"kuvo/box/at-work");
  const stopOf=async headers=>{
    const page=await ask("GET","kuvo/settings/computer",undefined,headers);
    assert.equal(page.status,200,page.text);
    const state=row(page.json,"state");
    return [state,state.actions.find(action=>action.id==="stop")];
  };
  // Asked from elsewhere: Kuvo Helper offers Stop even with no desktop app open.
  const [elsewhere,far]=await stopOf({});
  assert.equal(far.title,"Stop Kuvo…");
  assert.equal(far.confirm,undefined);
  assert.match(far.can.why,/menu bar and choose “Stop Kuvo on this Mac…”\.$/);
  const denied=await ask("POST",`kuvo/settings/computer/${elsewhere.id}/stop`,{was:elsewhere.revision});
  assert.equal(denied.status,403,denied.text);
  assert.equal(denied.json.message,far.can.why);
  // From the app on the Mac: what stops and what stays, said before it's done.
  const [state,stop]=await stopOf(app);
  assert.equal(stop.can,undefined);
  assert.equal(stop.confirm.button,"Stop Kuvo");
  assert.match(stop.confirm.body,/until Kuvo Helper starts it again, at your next login\. Your sessions, settings and files stay\.$/);
  // (This test's home has no keeper to stop: the box says so, and nothing else stops.)
  const stopped=await ask("POST",`kuvo/settings/computer/${state.id}/stop`,{was:state.revision},app);
  assert.equal(stopped.status,500,stopped.text);
  assert.match(stopped.json.message,/couldn't be stopped: its keeper is missing/);
  assert.equal((await ask("GET","kuvo/info")).status,200);
});

// Both kinds of installation can run Kuvo Helper without a desktop app. Only
// the Mac home has the saved device preference. Ask the same routes as Overview.
test("Overview distinguishes a Mac home from a machine with Kuvo Helper", {skip:process.platform !== "darwin"}, async t => {
  const {computer,relay}=await bench(t);
  for (const kind of ["mac","machine"]) {
    const box=await computer(kind);
    if (kind==="mac") write(path.join(box.home,"box/kind"),"mac\n");
    else write(path.join(box.home,"run/machine-helper"),"");
    const ask=box.connect(await box.start().ready());
    const get=async (route,headers={})=>{
      const result=await ask("GET",route,undefined,headers);
      assert.equal(result.status,200,result.text);
      return result.json;
    };
    assert.equal((await get("kuvo/info")).kind,kind);
    assert.equal((await get("kuvo/box/permissions")).name,"Kuvo Helper");
    const devices=async headers=>row(await get("kuvo/settings/computer",headers),"devices");
    const missing=await devices();
    assert.deepEqual([missing.kind,missing.value],["status",kind==="mac"?"Unknown":"On"]);

    write(path.join(box.home,"run/mac-link.json"),JSON.stringify({phones:false,relay:relay.url,own:true}));
    const remote=await devices();
    assert.deepEqual([remote.kind,remote.value],["status",kind==="mac"?"Off when saved":"On"]);
    const local=await devices({"x-kuvo-from":"app"});
    if (kind==="mac") {
      assert.deepEqual([local.kind,local.value],["switch",false]);
      assert.equal(local.can.why,"You can’t change this setting here.");
    } else {
      assert.deepEqual([local.kind,local.value],["status","On"]);
    }
  }
});

test("This Computer uses the added computer's update and device state", async t => {
  const {computer}=await bench(t);
  const box=await computer("Computer Settings");
  const ask=box.connect(await box.start().ready());
  const answer=await ask("GET","kuvo/settings/computer");
  assert.equal(answer.status,200,answer.text);
  const page=answer.json;
  assert.equal(row(page,"state").title,"Running");
  assert.equal(row(page,"devices").value,"On");
  assert.equal(row(page,"devices").kind,"status");
  assert.equal(page.groups.some(g=>g.id==="macos"),false);
  assert.ok(row(page,"version"));
});

test("reading catalog-backed Settings pages does not start an absent OpenCode", async t => {
  const {computer}=await bench(t);
  const box=await computer("Cold Settings");
  write(path.join(box.home,settingsFile),'{}');
  const engineRecord=path.join(box.home,"run/engine.json");
  rmSync(engineRecord);
  const ask=box.connect(await box.start().ready());
  for (const section of ["agents","mcp","skills","computer"]) {
    const answer=await ask("GET","kuvo/settings/"+section);
    assert.equal(answer.status,200,answer.text);
  }
  assert.equal(existsSync(engineRecord),false);
  assert.equal(box.engine.asked.length,0);
});

// Settings › MCP Servers, with the servers a user keeps: one on this computer, one on the web, and
// Kuvo Code's own browser tools, which aren't listed.
const mcpServers = {files:{type:"local",command:["sh","-c","serve files"],environment:{ROOT:"/srv"},codemode:false},
  tracker:{type:"remote",url:"https://tracker.example.com/mcp"},"kuvo":{type:"local",command:["kuvo"]}};
const mcpHere = process.platform==="darwin"?"this Mac":"this computer";
const mcpBox = async (t,name,settings={mcp:{servers:mcpServers}}) => {
  const {computer}=await bench(t);
  const box=await computer(name);
  write(path.join(box.home,settingsFile),JSON.stringify(settings));
  installOpenCode(box);
  const app={"x-kuvo-from":"app"};
  const started=box.start();
  const record=await started.ready();
  box.pid=started.child.pid;
  const plain=box.connect(record);
  const ask=(method,route,body,headers=app)=>plain(method,route,body,headers);
  const page=async()=>{const r=await ask("GET","kuvo/settings/mcp");assert.equal(r.status,200,r.text);return r.json;};
  const config=()=>JSON.parse(readFileSync(path.join(box.home,settingsFile),"utf8"));
  const change=(r,value,was=r.revision)=>ask("PATCH","kuvo/settings/mcp",{row:r.id,value,was});
  const check=(r,id,values)=>perform(ask,"mcp",r,id,values,app,true);
  const submit=(r,id,values)=>perform(ask,"mcp",r,id,values,app);
  return {box,record,ask,page,config,change,check,submit};
};

test("MCP lists your servers with how each is doing, and Try Again connects a failed one", async t => {
  const {box,ask,page,submit}=await mcpBox(t,"MCP List");
  box.engine.mcpServers=[{name:"files",status:{status:"failed",error:"spawn serve ENOENT"}},{name:"tracker",status:{status:"needs_auth"}}];
  // (Rust: drawn in Marketplace, so not in Settings' list.)
  const listed=(await ask("GET","kuvo/settings")).json.sections.find(s=>s.id==="mcp");
  assert.equal(listed,undefined);
  const shown=await page();
  const servers=row(shown,"servers");
  assert.deepEqual(servers.items.map(i=>i.id),["server-files","server-tracker"]);
  assert.equal(shown.groups[0].title,"Servers");
  assert.equal(shown.groups[0].note,`A server on ${mcpHere} runs a command; one on the web is a URL.`);
  assert.deepEqual([servers.add.id,servers.add.title,servers.add.form.title,servers.add.form.submit],["add","Add Server…","Add Server","Add Server"]);
  const files=item(shown,"server-files");
  assert.deepEqual([files.kind,files.value,files.can,files.line],["switch",true,true,'sh -c "serve files"']);
  {
    // As the settings have them, how each is doing only while OpenCode runs: none started for it, no warning.
    assert.equal(files.badge,undefined);
    assert.equal(files.notice,undefined);
    assert.deepEqual(files.actions.map(a=>a.title),["Edit…","Remove…"]);
    assert.deepEqual([files.actions[1].style,files.actions[1].confirm],["destructive",{title:"Remove files?",body:"The agent loses its tools.",button:"Remove"}]);
    const tracker=item(shown,"server-tracker");
    assert.deepEqual([tracker.line,tracker.badge],["https://tracker.example.com/mcp",undefined]);
    assert.deepEqual(shown.groups.map(g=>g.id),["servers"],"No timeouts or popular servers: Marketplace has the catalog.");
    assert.equal(shown.notes,undefined);
    await noOpenCodeServer(box, box.pid);
    return;
  }
  assert.deepEqual(files.badge,{words:"Couldn’t connect",tone:"failed"});
  assert.deepEqual(files.notice,{words:"spawn serve ENOENT",tone:"warning"});
  assert.deepEqual(files.actions.map(a=>a.title),["Try Again","Edit…","Remove…"]);
  assert.deepEqual([files.actions[2].style,files.actions[2].confirm],["destructive",{title:"Remove files?",body:"The agent loses its tools.",button:"Remove"}]);
  const tracker=item(shown,"server-tracker");
  assert.equal(tracker.line,"https://tracker.example.com/mcp");
  assert.deepEqual(tracker.badge,{words:"Needs sign-in",tone:"warning"});
  const startup=row(shown,"timeout-startup");
  assert.deepEqual([startup.title,startup.kind,startup.placeholder,startup.can],["Time to start, in milliseconds","number","30000",true]);
  assert.deepEqual([shown.groups.at(-1).title,shown.groups.at(-1).note],["Timeouts","For every server, unless one sets its own."]);
  assert.equal(shown.notes,undefined);
  // Try Again asks the engine to connect it again.
  const tried=await submit(files,"try-again");
  assert.equal(tried.status,200,tried.text);
  assert.ok(box.engine.asked.some(r=>r.method==="POST"&&r.path==="/api/experimental/mcp/files/connect"));
  // How a server is doing never makes a reading stale.
  box.engine.mcpServers[0].status={status:"connected"};
  const now=item(await page(),"server-files");
  assert.deepEqual(now.badge,{words:"Connected",tone:"good"});
  assert.equal(now.notice,undefined);
  assert.deepEqual(now.actions.map(a=>a.id),["edit","remove"]);
  assert.equal(now.revision,files.revision);
  // With its engine down, the servers are still listed, and the page says why it can't say how they are.
  await box.engine.close();
  const down=await page();
  assert.equal(item(down,"server-files").badge,undefined);
  assert.deepEqual(down.notes,[{words:`The engine isn’t running on ${mcpHere}, so how each server is doing isn’t known. They’re listed as the settings have them.`,tone:"warning"}]);
});

test("MCP switches a server off and on, refusing a stale switch with the page now", async t => {
  const {page,config,change}=await mcpBox(t,"MCP Switch");
  const files=item(await page(),"server-files");
  const off=await change(files,false);
  assert.equal(off.status,200,off.text);
  assert.equal(config().mcp.servers.files.disabled,true);
  assert.deepEqual([item(off.json,"server-files").value,item(off.json,"server-files").badge],[false,{words:"Off",tone:"quiet"}]);
  const stale=await change(files,false);
  assert.equal(stale.status,409,stale.text);
  assert.equal(stale.json.message,"It changed since you read it.");
  assert.equal(item(stale.json.page,"server-files").value,false);
  assert.equal((await change(item(await page(),"server-tracker"),false)).status,200);
  assert.equal((await change(item(await page(),"server-files"),"off")).status,400);
  assert.equal((await change(item(await page(),"server-files"),true)).status,200);
  assert.equal(config().mcp.servers.files.disabled,undefined);
  assert.equal(config().mcp.servers.tracker.disabled,true);
});

test("MCP Add Server checks as it's typed, fills in a pasted setup, refuses without writing, and adds", async t => {
  const {box,page,config,change,check,submit}=await mcpBox(t,"MCP Add");
  const servers=row(await page(),"servers");
  assert.deepEqual(servers.add.form.fields.map(f=>[f.id,f.kind,f.shown?.is??null]),[
    ["name","text",null],["runs","choice",null],["command","lines",["local"]],["cwd","folder",["local"]],
    ["environment","pairs",["local"]],["url","text",["remote"]],["oauth","switch",["remote"]],["headers","pairs",["remote"]],["codemode","switch",null]]);
  assert.deepEqual(servers.add.form.fields[1].choices,[{id:"local",title:`On ${mcpHere}`},{id:"remote",title:"On the web"}]);
  const opened=opening(servers,"add");
  let checked=(await check(servers,"add",{...opened,name:"my files"})).json;
  assert.equal(checked.ready,false);
  assert.ok(checked.fields.some(f=>f.id==="name"&&f.words==="It'll be called my-files."&&f.tone==="quiet"),JSON.stringify(checked));
  checked=(await check(servers,"add",{...opened,name:"files",command:"sh -c 'x'"})).json;
  assert.equal(checked.ready,false);
  assert.ok(checked.fields.some(f=>f.id==="name"&&f.words==="There's a server called files already."));
  assert.ok(checked.fields.some(f=>f.id==="command"&&f.words===`sh is on ${mcpHere}.`&&f.tone==="good"),JSON.stringify(checked));
  checked=(await check(servers,"add",{...opened,name:"kuvo-browser",command:"no-such-program-here --flag"})).json;
  assert.ok(checked.fields.some(f=>f.id==="name"&&f.words==="Kuvo uses that name for its own tools."));
  assert.ok(checked.fields.some(f=>f.id==="command"&&f.words===`no-such-program-here isn’t on ${mcpHere}. Install it there first, or use a command it has.`),JSON.stringify(checked));
  checked=(await check(servers,"add",{...opened,name:"web",runs:"remote",url:"not an address"})).json;
  assert.ok(checked.fields.some(f=>f.id==="url"&&f.words==="That isn’t a web address. Give one like https://example.com/mcp."&&f.tone==="warning"));
  // A server's setup pasted into its name fills the form in.
  const pasted=JSON.stringify({mcpServers:{github:{command:"npx",args:["-y","@github/mcp"],env:{GITHUB_TOKEN:"x"}}}});
  checked=(await check(servers,"add",{...opened,name:pasted})).json;
  assert.deepEqual(checked.values,{name:"github",runs:"local",command:"npx -y @github/mcp",environment:[{key:"GITHUB_TOKEN",value:"x"}]});
  assert.ok(checked.fields.some(f=>f.id==="command"&&f.words==="Filled in from the setup you pasted."&&f.tone==="good"));
  const remote=(await check(servers,"add",{...opened,name:"claude mcp add --transport http linear https://mcp.linear.app/mcp"})).json;
  assert.deepEqual([remote.values.name,remote.values.runs,remote.values.url],["linear","remote","https://mcp.linear.app/mcp"]);
  const several=(await check(servers,"add",{...opened,name:JSON.stringify({mcpServers:{a:{command:"a"},b:{command:"b"}}})})).json;
  assert.ok(several.fields.some(f=>f.id==="name"&&f.words==="This sets up 2 servers (a, b). Paste one server’s part at a time."&&f.tone==="warning"));
  // What isn't ready is refused with the same words, and nothing is written.
  const before=readFileSync(path.join(box.home,settingsFile),"utf8");
  const refused=await submit(servers,"add",{...opened,name:"files",command:"sh"});
  assert.equal(refused.status,400,refused.text);
  assert.equal(refused.json.message,"There's a server called files already.");
  assert.ok(refused.json.fields.some(f=>f.id==="name"&&f.words==="There's a server called files already."&&f.tone==="warning"));
  assert.equal(readFileSync(path.join(box.home,settingsFile),"utf8"),before);
  assert.equal((await submit(servers,"add")).status,400);
  // Another server changed meanwhile: the form read before still goes.
  await change(item(await page(),"server-tracker"),false);
  const added=await submit(servers,"add",{...opened,name:"docs",command:"npx -y docs-server ~/Docs",environment:[{key:"TOKEN",value:"{env:DOCS}"}],codemode:true});
  assert.equal(added.status,200,added.text);
  assert.deepEqual(config().mcp.servers.docs,{type:"local",command:["npx","-y","docs-server","~/Docs"],environment:{TOKEN:"{env:DOCS}"},codemode:true});
  assert.deepEqual([item(added.json,"server-docs").value,item(added.json,"server-docs").line],[true,"npx -y docs-server ~/Docs"]);
});

test("a server that turned its sign-in down for an agent offers Sign In on its row while OpenCode isn't running", async t => {
  const {box,ask}=await mcpBox(t,"MCP Turned Down");
  // (As the tools relay keeps it: OpenCode's name for the sign-in, and when it was turned down.)
  const integration="mcp_"+createHash("sha1").update("tracker\0https://tracker.example.com/mcp").digest("hex").slice(0,16);
  write(path.join(box.home,"run/mcp-sign-ins.json"),JSON.stringify({[integration]:Date.now()}));
  const shown=(await ask("GET","kuvo/settings/mcp")).json;
  const tracker=item(shown,"server-tracker");
  assert.deepEqual(tracker.actions[0],{id:"sign-in",title:"Sign In…"});
  assert.deepEqual(tracker.badge,{words:"Needs sign-in",tone:"warning"});
  // One that signs in no way is as it was.
  assert.ok(!item(shown,"server-files").actions.some(a=>a.id==="sign-in"));
  await noOpenCodeServer(box, box.pid);
});

test("a server added whose sign-in can't be started says so and leaves Sign In on its row; one that can't be reached asks for none; no OpenCode is started for either", async t => {
  const {computer}=await bench(t);
  const box=await computer("MCP Sign-In Not Started");
  write(path.join(box.home,settingsFile),JSON.stringify({mcp:{servers:{}}}));
  const opencodeStarted=markingOpenCode(box.home);
  const plain=box.connect(await box.start().ready());
  const ask=(method,route,body)=>plain(method,route,body,{"x-kuvo-from":"app"});
  // A server that asks for a sign-in but publishes nothing about it, and takes no client.
  const asking=http.createServer((request,response)=>{request.resume();response.writeHead(request.url==="/mcp"?401:404);response.end();});
  await new Promise(resolve=>asking.listen(0,"127.0.0.1",resolve));
  t.after(()=>new Promise(resolve=>{asking.closeAllConnections();asking.close(resolve);}));
  const add=async(name,url)=>{
    const servers=row((await ask("GET","kuvo/settings/mcp")).json,"servers");
    const added=await perform(ask,"mcp",servers,"add",{...opening(servers,"add"),name,runs:"remote",url},{"x-kuvo-from":"app"});
    assert.equal(added.status,200,added.text);
    return item(added.json,`server-${name}`);
  };
  const web=await add("web",`http://127.0.0.1:${asking.address().port}/mcp`);
  assert.equal(web.flow.state,"failed");
  assert.ok(web.flow.line.startsWith("web can't be signed in to from here."),web.flow.line);
  const seen=await ask("POST","kuvo/settings/mcp/server-web/dismiss",{was:web.revision});
  assert.equal(seen.status,200,seen.text);
  assert.deepEqual(item(seen.json,"server-web").actions[0],{id:"sign-in",title:"Sign In…"});
  // (Port 1: nothing listens there.) Not reached, it asks for no sign-in.
  const down=await add("down","http://127.0.0.1:1/mcp");
  assert.equal(down.flow,undefined);
  assert.ok(!down.actions.some(a=>a.id==="sign-in"));
  assert.notDeepEqual(down.badge,{words:"Needs sign-in",tone:"warning"});
  assert.equal(opencodeStarted(),null,"OpenCode was started");
});

test("MCP Edit keeps what its form doesn't show and goes stale, Remove keeps the rest, and the page follows the file", async t => {
  const {box,record,page,config,submit}=await mcpBox(t,"MCP Edit",{mcp:{servers:{files:{type:"local",command:["sh"],timeout:9000,codemode:true},tracker:mcpServers.tracker,"kuvo":mcpServers["kuvo"]}}});
  const files=item(await page(),"server-files");
  const edit=action(files,"edit");
  assert.deepEqual([edit.form.title,edit.form.submit],["files","Save"]);
  const values=opening(files,"edit");
  assert.deepEqual([values.runs,values.command,values.codemode],["local","sh",true]);
  const saved=await submit(files,"edit",{...values,runs:"remote",url:"mcp.example.com/mcp",oauth:false});
  assert.equal(saved.status,200,saved.text);
  assert.deepEqual(config().mcp.servers.files,{type:"remote",url:"https://mcp.example.com/mcp",oauth:false,timeout:9000,codemode:true});
  const stale=await submit(files,"edit",{...values,command:"sh -x"});
  assert.equal(stale.status,409,stale.text);
  assert.equal(config().mcp.servers.files.type,"remote");
  const removed=await submit(item(await page(),"server-files"),"remove");
  assert.equal(removed.status,200,removed.text);
  assert.deepEqual(Object.keys(config().mcp.servers).sort(),["kuvo","tracker"]);
  assert.equal(item(removed.json,"server-files"),undefined);
  const lines=await openLine(record,"","kuvo/settings/mcp/events");
  try {
    const frames=lines.frames();
    assert.ok(item((await frames.next()).value,"server-tracker"));
    write(path.join(box.home,settingsFile),JSON.stringify({mcp:{servers:{other:{type:"local",command:["sh"]}}}}));
    let next;
    do { next=await frames.next(); assert.equal(next.done,false); } while(!item(next.value,"server-other"));
    assert.equal(item(next.value,"server-tracker"),undefined);
  } finally { lines.close(); }
});

// Settings › Agents, with the engine's built-in agents and one of yours.
const agentBuiltIns=[{id:"build",name:"Build",mode:"primary"},{id:"plan",name:"Plan",mode:"primary"},{id:"general",name:"General",mode:"subagent"},
  {id:"explore",name:"Explore",mode:"subagent"},{id:"title",name:"Title",mode:"primary",hidden:true}];
const agentSettings={default_agent:"reviewer",agents:{
  reviewer:{mode:"all",description:"Reviews changes\nand says what's wrong",steps:12,permissions:[{action:"edit",resource:"*",effect:"deny"},{action:"shell",resource:"git diff *",effect:"allow"}]},
  plan:{system:"Plan in short steps."},title:{model:"lab/fast"}}};
const agentsBox=async(t,name,settings=agentSettings,{app=true}={})=>{
  const {computer}=await bench(t);
  const box=await computer(name);
  write(path.join(box.home,settingsFile),JSON.stringify(settings));
  box.engine.agents=[...agentBuiltIns,{id:"reviewer",name:"reviewer",mode:"subagent"}];
  box.engine.providers=[{id:"lab"}];
  box.engine.models=[{id:"fast",providerID:"lab",name:"Lab Fast"},{id:"big",providerID:"lab",name:"Lab Big"},{id:"off",providerID:"elsewhere",name:"No Account"}];
  installOpenCode(box);
  const headers=app?{"x-kuvo-from":"app"}:{};
  const started=box.start();
  const plain=box.connect(await started.ready());
  box.pid=started.child.pid;
  const ask=(method,route,body)=>plain(method,route,body,headers);
  const page=async()=>{const r=await ask("GET","kuvo/settings/agents");assert.equal(r.status,200,r.text);return r.json;};
  const config=()=>({agents:JSON.parse(readFileSync(path.join(box.home,"box/subagents-v1.json"),"utf8"))});
  const change=(r,value,was=r.revision)=>ask("PATCH","kuvo/settings/agents",{row:r.id,value,was});
  const check=(r,id,values)=>perform(ask,"agents",r,id,values,headers,true);
  const submit=(r,id,values)=>perform(ask,"agents",r,id,values,headers);
  const field=(r,id,f)=>action(r,id).form.fields.find(x=>x.id===f);
  return {box,ask,page,config,change,check,submit,field};
};

test("Agents lists the built-in agents, then yours, each with how it's used, and keeps listing them with the engine down", async t => {
  const {box,ask,page,field}=await agentsBox(t,"Agents List");
  const listed=(await ask("GET","kuvo/settings")).json.sections.find(s=>s.id==="agents");
  assert.deepEqual([listed.title,listed.group,listed.icon],["Agents","Agents & Tools","bot"]);
  const shown=await page();
  const agents=row(shown,"agents");
  assert.deepEqual(agents.items.map(i=>i.title),["reviewer"]);
  assert.equal(item(shown,"agent-reviewer").line,"A subagent · Reviews changes");
  assert.deepEqual(item(shown,"agent-reviewer").actions.map(a=>a.id),["edit","delete"]);
  assert.deepEqual(field(item(shown,"agent-reviewer"),"edit","model").choices.map(c=>c.id),["","lab/fast","lab/big"]);
  await noOpenCodeServer(box, box.pid);
});

test("Agents turns one off and on through the engine's settings, and one turned off stops being where sessions start", async t => {
  const {page,config,change}=await agentsBox(t,"Agents Switch");
  let shown=(await change(item(await page(),"agent-reviewer"),false)).json;
  assert.equal(config().agents.reviewer.disabled,true);
  assert.equal(config().default_agent,undefined);
  assert.equal(item(shown,"agent-reviewer").value,false);
  assert.equal((await change(item(await page(),"agent-reviewer"),false,"old")).status,409);
  shown=(await change(item(shown,"agent-reviewer"),true)).json;
  assert.equal(config().agents.reviewer.disabled,undefined);
});

test("Agents New Agent checks as it's typed, refuses with the same words, and makes an agent the engine reads", async t => {
  const {box,page,config,check,submit,field}=await agentsBox(t,"Agents New");
  const agents=row(await page(),"agents");
  const opened=opening(agents,"add");
  assert.deepEqual(action(agents,"add").form.fields.map(f=>[f.id,f.kind]),[
    ["name","text"],["description","lines"],["model","choice"],["system","lines"],
    ["may-edit","choice"],["may-shell","choice"],["may-read","choice"],["may-external_directory","choice"],
    ["may-webfetch","choice"],["may-websearch","choice"],["may-subagent","choice"],["may-skill","choice"],
    ["allowed","lines"],["asks","lines"],["never","lines"]]);
  assert.equal(opened.mode,undefined);
  assert.deepEqual(field(agents,"add","model").choices.map(c=>c.id),["","lab/fast","lab/big"]);
  const external=field(agents,"add","may-external_directory");
  assert.deepEqual([external.value,external.choices],["ask",[{id:"allow",title:"Allow"},{id:"ask",title:"Ask First (Default)"},{id:"deny",title:"Don't Allow"}]]);
  const has=(c,id,words,tone)=>c.fields.some(f=>f.id===id&&(words instanceof RegExp?words.test(f.words):f.words===words)&&(!tone||f.tone===tone));
  let checked=(await check(agents,"add",{...opened,name:"Bug  Hunter!"})).json;
  assert.equal(checked.ready,true,JSON.stringify(checked));
  assert.ok(has(checked,"name","It'll be called Bug Hunter.","quiet"),JSON.stringify(checked));
  checked=(await check(agents,"add",{...opened,name:"Reviewer"})).json;
  assert.equal(checked.ready,false);
  assert.ok(has(checked,"name","There's an agent called Reviewer already.","warning"));
  assert.equal((await check(agents,"add",{...opened,name:"plan"})).json.ready,false);
  checked=(await check(agents,"add",{...opened,name:"x",asks:"git push *"})).json;
  assert.ok(has(checked,"asks","“git push *” needs what it's for first, like Run commands: npm test *.","warning"),JSON.stringify(checked));
  checked=(await check(agents,"add",{...opened,name:"x",never:"Run commands: *"})).json;
  assert.ok(has(checked,"never","For all of them, set Run commands above.","warning"),JSON.stringify(checked));
  for (const name of ["__proto__","toString","x".repeat(65)]) assert.equal((await check(agents,"add",{...opened,name})).json.ready,false,name);
  const before=readFileSync(path.join(box.home,settingsFile),"utf8");
  const refused=await submit(agents,"add",{...opened,name:"reviewer"});
  assert.equal(refused.status,400,refused.text);
  assert.equal(refused.json.message,"There's an agent called reviewer already.");
  assert.equal((await submit(agents,"add",{...opened,name:"__proto__"})).status,400);
  assert.equal(readFileSync(path.join(box.home,settingsFile),"utf8"),before);
  const made=await submit(agents,"add",{...opened,name:"Bug Hunter",description:"Finds bugs.",model:"lab/big",system:"Look for bugs; change nothing.",
    "may-edit":"deny",allowed:"Run commands: npm test *\nshell: bun test *",never:"open web pages: https://*.internal/*"});
  assert.equal(made.status,200,made.text);
  assert.deepEqual(config().agents["Bug Hunter"],{mode:"subagent",description:"Finds bugs.",model:"lab/big",system:"Look for bugs; change nothing.",
    permissions:[{action:"edit",resource:"*",effect:"deny"},{action:"shell",resource:"npm test *",effect:"allow"},
      {action:"shell",resource:"bun test *",effect:"allow"},{action:"webfetch",resource:"https://*.internal/*",effect:"deny"}]});
  const hunter=item(made.json,"agent-Bug Hunter");
  assert.deepEqual([hunter.title,hunter.line],["Bug Hunter","A subagent · Finds bugs."]);
  const edit=opening(hunter,"edit");
  assert.deepEqual([edit["may-edit"],edit.allowed,edit.never,edit.on],["deny","Run commands: npm test *\nRun commands: bun test *","Open web pages: https://*.internal/*",true]);
});

test("Agents Edit saves what changed, keeps what it doesn't show, writes nothing for what's built in, and is stale after", async t => {
  const {page,config,submit}=await agentsBox(t,"Agents Edit");
  const reviewer=item(await page(),"agent-reviewer");
  const values=opening(reviewer,"edit");
  assert.deepEqual([values.mode,values["may-edit"],values.allowed,values.asks,values.never],[undefined,"deny","Run commands: git diff *","",""]);
  const saved=await submit(reviewer,"edit",{...values,mode:"subagent","may-edit":"allow",asks:"Edit files: *.lock"});
  assert.equal(saved.status,200,saved.text);
  assert.deepEqual(config().agents.reviewer,{mode:"subagent",description:"Reviews changes\nand says what's wrong",steps:12,
    permissions:[{action:"shell",resource:"git diff *",effect:"allow"},{action:"edit",resource:"*.lock",effect:"ask"}]});
  assert.equal(config().default_agent,undefined);
  assert.equal((await submit(reviewer,"edit",values)).status,409);
});

test("Agents leaves permissions in an order its form can't show, a model written as an object, and one only turned off", async t => {
  const why="Its permissions are in an order only the settings file keeps: change them there.";
  const lists={odd:[{action:"shell",resource:"rm *",effect:"deny"},{action:"shell",resource:"rm -i *",effect:"allow"}],
    late:[{action:"shell",resource:"git *",effect:"allow"},{action:"shell",resource:"*",effect:"deny"}]};
  const {page,config,change,submit,field}=await agentsBox(t,"Agents Kept",{agents:{odd:{mode:"subagent",permissions:lists.odd},late:{mode:"subagent",permissions:lists.late},
    object:{mode:"subagent",model:{providerID:"lab",modelID:"big"}},bare:{disabled:true}}});
  for (const id of ["odd","late"]) {
    const agent=item(await page(),`agent-${id}`);
    const allowed=field(agent,"edit","allowed");
    assert.deepEqual([allowed.value,allowed.can],["",{why}]);
    assert.deepEqual(field(agent,"edit","may-shell").can,{why});
    assert.equal((await submit(agent,"edit",{...opening(agent,"edit"),description:"Careful"})).status,200);
    assert.deepEqual(config().agents[id],{mode:"subagent",description:"Careful",permissions:lists[id]});
  }
  const object=item(await page(),"agent-object");
  assert.equal((await submit(object,"edit",opening(object,"edit"))).status,200);
  assert.deepEqual(config().agents.object.model,{providerID:"lab",modelID:"big"});
  const shown=(await change(item(await page(),"agent-bare"),true)).json;
  assert.deepEqual(config().agents.bare,{mode:"subagent"});
  assert.equal(item(shown,"agent-bare").value,true);
});

test("Agents Reset and Delete take the settings out; agents that aren't an object are left alone and said so", async t => {
  const {box,ask,page,config,submit}=await agentsBox(t,"Agents Reset");
  {
    const shown=(await submit(item(await page(),"agent-reviewer"),"delete")).json;
    assert.deepEqual(config().agents,{});
    assert.equal(item(shown,"agent-reviewer"),undefined);
    // Later changes to the old configuration cannot restore deleted subagents.
    write(path.join(box.home,settingsFile),JSON.stringify(agentSettings));
    assert.deepEqual(row(await page(),"agents").items,[]);
    return;
  }
  let shown=(await submit(item(await page(),"agent-plan"),"reset")).json;
  assert.equal(config().agents.plan,undefined);
  assert.deepEqual(item(shown,"agent-plan").actions.map(a=>a.id),["edit"]);
  shown=(await submit(item(shown,"agent-reviewer"),"delete")).json;
  assert.equal(config().agents.reviewer,undefined);
  assert.equal(config().default_agent,undefined);
  assert.deepEqual(config().agents.title,{model:"lab/fast"});
  assert.equal(item(shown,"agent-reviewer"),undefined);
  write(path.join(box.home,settingsFile),JSON.stringify({agents:["not","an","object"]}));
  const before=readFileSync(path.join(box.home,settingsFile),"utf8");
  const unread=await page();
  assert.deepEqual(unread.groups,[]);
  assert.equal(unread.notes[0].tone,"warning");
  assert.match(unread.notes[0].words,/Couldn't read settings/);
  assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["agents"],value:{}}]})).status,409);
  assert.equal(readFileSync(path.join(box.home,settingsFile),"utf8"),before);
});

test("Agents offers Claude Code's agents, and one by a built-in one's name comes over beside it", async t => {
  const {box,page,config,submit}=await agentsBox(t,"Agents Claude");
  write(path.join(box.env.HOME,".claude/agents/security.md"),"---\nname: Security Auditor\ndescription: Checks for security problems\n---\nLook for injection.\n");
  write(path.join(box.env.HOME,".claude/agents/plan.md"),"---\nname: plan\ndescription: Claude's planner\n---\nPlan it.\n");
  const shown=await until(async()=>{const p=await page();return item(p,"claude-security-auditor")&&p;},"Claude Code's agents must be offered.");
  const last=shown.groups.at(-1);
  assert.deepEqual([last.id,last.title],["claude-code","From Claude Code"]);
  const security=item(shown,"claude-security-auditor");
  assert.deepEqual([security.title,security.line,security.kind],["Security Auditor","Checks for security problems","actions"]);
  const after=(await submit(security,"import")).json;
  assert.deepEqual(config().agents["security-auditor"],{mode:"subagent",description:"Checks for security problems",system:"Look for injection."});
  // (Rust: one imported is among your agents, so it leaves the card rather than staying with nothing to do.)
  assert.equal(item(after,"claude-security-auditor"),undefined);
  assert.equal(item(after,"claude-plan-claude").title,"plan");
  assert.equal(item(after,"agent-security-auditor").line,"A subagent · Checks for security problems");
});

// Settings › Skills, with one skill of yours written as the editor writes it.
const skillText=(name,description,body)=>`---\nname: "${name}"\ndescription: "${description}"\n---\n\n${body}\n`;
const skillsBox=async(t,name)=>{
  const {computer}=await bench(t);
  const box=await computer(name);
  write(path.join(box.home,settingsFile),"{}");
  installOpenCode(box);
  const started=box.start();
  const record=await started.ready();
  box.pid=started.child.pid;
  const ask=box.connect(record);
  const folder=(await ask("GET","kuvo/skills")).json.folder;
  assert.ok(folder);
  const skill=(id,text)=>write(path.join(folder,id,"SKILL.md"),text);
  skill("release",skillText("release","Write releases","Instructions"));
  const page=async()=>{const r=await ask("GET","kuvo/settings/skills");assert.equal(r.status,200,r.text);return r.json;};
  const config=(value)=>value===undefined?readFileSync(path.join(box.home,settingsFile),"utf8"):write(path.join(box.home,settingsFile),JSON.stringify(value));
  const change=(r,value,was=r.revision)=>ask("PATCH","kuvo/settings/skills",{row:r.id,value,was});
  return {box,record,ask,folder,skill,page,config,change};
};

test("Skills lists editable skills, refuses a name taken in the check's words, and keeps unrelated settings", async t => {
  const {ask,page,config,change}=await skillsBox(t,"Skills List");
  const shown=await page();
  const release=item(shown,"skill-release");
  assert.equal(release.value,true);
  assert.deepEqual(release.actions[0].form.fields.map(f=>f.title),["Use it when","Instructions"]);
  assert.equal(shown.groups[0].title,"Skills the Agent Can Use");
  assert.equal(shown.groups.find(g=>g.id==="other-places").note,"A catalog is a web address with an index.json listing its skills.");
  const list=row(shown,"skills");
  const body={was:list.add.form.revision,values:{name:"release",description:"Test",instructions:"Text"}};
  const checked=await ask("POST","kuvo/settings/skills/skills/add/check",body);
  assert.equal(checked.json.ready,false);
  const refused=await ask("POST","kuvo/settings/skills/skills/add",body);
  assert.equal(refused.status,400,refused.text);
  assert.deepEqual(refused.json.fields,checked.json.fields);
  config({unrelated:true});
  assert.equal((await change(release,"no")).status,400);
  const off=await change(release,false);
  assert.equal(off.status,200,off.text);
  assert.equal(item(off.json,"skill-release").value,false);
  assert.equal(JSON.parse(config()).unrelated,true);
  config({permissions:"handwritten"});
  const before=config();
  const unread=await page();
  assert.deepEqual(unread.groups,[]);
  assert.equal(unread.notes[0].tone,"warning");
  assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["permissions"],value:[]}]})).status,409);
  assert.equal(config(),before);
});

test("Skills edits keep unknown header lines, go stale only for their own file, and the old route refuses a changed one", async t => {
  const {ask,folder,skill,page}=await skillsBox(t,"Skills Edit");
  let at=item(await page(),"skill-release");
  const form=at.actions[0].form.revision;
  skill("release",skillText("release","Outside","Instructions"));
  const stale=await ask("POST","kuvo/settings/skills/skill-release/edit",{was:form,values:{description:"Changed",instructions:"New"}});
  assert.equal(stale.status,409,stale.text);
  skill("release","---\nname: release\ndescription: old\nlicense: MIT\n---\nold\n");
  at=item(await page(),"skill-release");
  skill("other",skillText("other","Other","Other"));
  const next=item(await page(),"skill-release");
  assert.equal(next.actions[0].form.revision,at.actions[0].form.revision);
  const description='Use "foo" with C:\\scripts and apostrophes';
  const saved=await ask("POST","kuvo/settings/skills/skill-release/edit",{was:at.actions[0].form.revision,values:{description,instructions:"New instructions"}});
  assert.equal(saved.status,200,saved.text);
  const text=readFileSync(path.join(folder,"release","SKILL.md"),"utf8");
  assert.match(text,/license: MIT/);
  assert.equal(item(saved.json,"skill-release").line,description);
  const legacy=await ask("PUT","kuvo/skills/release",{was:"old",text:"new"});
  assert.equal(legacy.status,409,legacy.text);
  assert.equal(legacy.json.message,"It changed since you read it.");
});

test("Skills follows its files and settings, checks install links as it submits, and leaves malformed places alone", async t => {
  const {record,ask,skill,page,config}=await skillsBox(t,"Skills Follow");
  const lines=await openLine(record,"","kuvo/settings/skills/events");
  try {
    const frames=lines.frames();
    assert.ok(item((await frames.next()).value,"skill-release"));
    skill("release",skillText("release","Changed externally","New"));
    let next;
    do { next=(await frames.next()).value; } while(item(next,"skill-release").line!=="Changed externally");
    config({permissions:[{action:"skill",resource:"release",effect:"deny"}],skills:["/example"]});
    do { next=(await frames.next()).value; } while(item(next,"skill-release").value!==false || !item(next,"place-0"));
    assert.equal(item(next,"place-0").title,"/example");
  } finally { lines.close(); }
  const install=item(await page(),"install");
  const values={repository:"not-a-repository",path:""};
  const checked=await ask("POST","kuvo/settings/skills/install/install/check",{values});
  const refused=await ask("POST","kuvo/settings/skills/install/install",{was:install.actions[0].form.revision,values});
  assert.equal(refused.status,400,refused.text);
  assert.deepEqual(refused.json.fields,checked.json.fields);
  for (const repository of ["https://example.com/acme/skills","https://github.com/acme/skills/tree/reviewed/release"])
    assert.equal((await ask("POST","kuvo/settings/skills/install/install/check",{values:{repository,path:""}})).json.ready,false,repository);
  assert.equal((await ask("POST","kuvo/settings/skills/install/install/check",{values:{repository:"https://github.com/acme/skills",path:"skills/release"}})).json.ready,true);
  config({skills:"handwritten"});
  const before=config();
  const shown=await page();
  assert.deepEqual(shown.groups,[]);
  assert.equal(shown.notes[0].tone,"warning");
  assert.equal(config(),before);
});

test("Skills lists the engine's own with search, deleted ones with theirs, and skips folders it can't read", async t => {
  const {box,ask,folder,page}=await skillsBox(t,"Skills Found");
  box.engine.skills=Array.from({length:7},(_,i)=>({id:`found-${i}`,name:`Found ${i}`,description:`Use found ${i}`,path:`/builtin/found-${i}/SKILL.md`}));
  // (OpenCode's built-in skills show while it runs; the Rust box doesn't start it for the page: the
  // skills an agent finds by itself are read from their folders.)
  const account=box.env.HOME??box.env.USERPROFILE;
  for (let i=0;i<7;i++) write(path.join(account,".agents","skills",`found-${i}`,"SKILL.md"),skillText(`Found ${i}`,`Use found ${i}`,"Text"));
  const shown=await page();
  const list=row(shown,"skills");
  assert.equal(list.search.placeholder,"Search skills");
  const found=item(shown,"skill-found-0");
  assert.deepEqual([found.title,found.line],["Found 0","Use found 0"]);
  await noOpenCodeServer(box, box.pid);
  for (let i=0;i<7;i++) {
    const name=`deleted-${i}`;
    assert.equal((await ask("PUT",`kuvo/skills/${name}`,{text:skillText(name,"For testing","Text"),new:true})).status,200);
    assert.equal((await ask("DELETE",`kuvo/skills/${name}`)).status,200);
  }
  assert.deepEqual(item(await page(),"deleted").search,{placeholder:"Search recently deleted",empty:"No deleted skill matches “{query}”."});
  for (const name of ["empty","a".repeat(129)]) mkdirSync(path.join(folder,name),{recursive:true});
  write(path.join(folder,"a".repeat(129),"SKILL.md"),"Long folder");
  const after=await page();
  assert.equal(item(after,"skill-release").title,"release");
  assert.equal(item(after,"skill-empty"),undefined);
  assert.equal(item(after,`skill-${"a".repeat(129)}`),undefined);
});

// Settings › Storage, over the artifact store the box keeps: one file with an older version.
const sha=data=>createHash("sha256").update(data).digest("hex");
const seedOlder=home=>{
  const doc=path.join(home,"notes.md"),v1="The first version.\n",v2="The second version, longer.\n";
  write(doc,v2);
  const header={id:"art_"+sha(doc).slice(0,24),path:doc,name:"notes.md",kind:"document",type:"text/markdown",
    where:{bots:[],project:home,sessions:["ses_code"],groups:[]},pinned:null,gone:null,updated:"2026-10-26T10:01:00.000Z"};
  const version=(n,text,at)=>({n,at,by:{kind:"agent",session:"ses_code",agent:"engine"},turn:{session:"ses_code",message:"m"+n},via:["write"],
    status:n===1?"added":"modified",edits:1,lines:{added:1,removed:n-1},size:Buffer.byteLength(text),hash:"sha256:"+sha(text),kept:true});
  write(path.join(home,"artifacts/key"),Buffer.alloc(32,0x24));
  for (const text of [v1,v2]) write(path.join(home,"artifacts/copies",sha(text).slice(0,2),sha(text)),text);
  write(path.join(home,"artifacts/log/2026-10.jsonl"),[{a:header,v:version(1,v1,"2026-10-26T10:00:00.000Z")},{a:header,v:version(2,v2,"2026-10-26T10:01:00.000Z")}]
    .map(e=>JSON.stringify({...e,formatVersion:1})).join("\n")+"\n");
};
const storageBox=async(t,name,older=false)=>{
  const {computer}=await bench(t);
  const box=await computer(name);
  if (older) seedOlder(box.home);
  const record=await box.start().ready();
  const plain=box.connect(record);
  const ask=(method,route,body)=>plain(method,route,body,{"x-kuvo-from":"app"});
  const page=async()=>{const r=await ask("GET","kuvo/settings/storage");assert.equal(r.status,200,r.text);return r.json;};
  const change=(r,value,extra={})=>ask("PATCH","kuvo/settings/storage",{row:r.id,was:r.revision,value,...extra});
  // (The disk's free space moves by itself.)
  const kept=async()=>{const {free,...rest}=(await ask("GET","kuvo/artifacts/storage")).json;return rest;};
  return {box,record,ask,page,change,kept};
};

test("Storage describes Outputs in decimal units, floors a budget, and refuses stale, wrong or unavailable changes", async t => {
  const {ask,page,change,kept}=await storageBox(t,"Storage Words");
  const shown=await page();
  const made=shown.groups.find(g=>g.id==="outputs");
  assert.equal(made.title,"Outputs");
  assert.equal(made.note,"0 bytes. Each version of the files agents write or change, so you can see what changed and put one back. Never what looks like a secret; for code, only the changes git keeps.");
  assert.deepEqual(made.rows.map(r=>[r.id,r.title,r.line]),[
    ["older-copies","Older versions","None kept."],
    ["older-budget","Keep older versions up to","Past it, the oldest go first."]]);
  const budget=row(shown,"older-budget");
  assert.deepEqual([budget.kind,budget.unit,budget.min],["number",{name:"GB",factor:1000000000,decimals:2,rounding:"nearest"},0]);
  assert.deepEqual(budget.suggestions.map(s=>s.value),[0.25,0.5,1,2,5,10].map(n=>n*1000000000));
  assert.equal(budget.confirmBelow.confirm.title,"Keep less of older versions?");
  assert.equal(budget.confirmBelow.confirm.body,"Older versions take 0 bytes now, so the oldest of their copies go until they fit. The newest version of each file, memory, skills and what’s kept stay.");
  const clear=row(shown,"older-copies").actions[0];
  assert.deepEqual([clear.title,clear.confirm],["Clear…",{title:"Clear older versions?",body:"Their copies go; each stays listed, without one. The newest version of each file, memory, skills and what’s kept stay.",button:"Clear"}]);
  // The default is binary, shown as 1.07 GB, and saved untouched it keeps exactly its bytes.
  assert.equal(budget.value,1073741824);
  assert.equal((await change(budget,budget.value)).status,200);
  assert.equal((await ask("GET","kuvo/artifacts/storage")).json.budget,1073741824);
  const now=row(await page(),"older-budget");
  assert.equal((await change(now,1000.9)).status,200);
  assert.equal((await ask("GET","kuvo/artifacts/storage")).json.budget,1000);
  assert.equal((await change(now,2000)).status,409);
  assert.equal((await change(row(await page(),"older-budget"),"1000")).status,400);
  assert.equal((await ask("POST","kuvo/artifacts/storage",{budget:4000000})).status,200);
  const small=row(await page(),"older-budget");
  assert.deepEqual(small.unit,{name:"MB",factor:1000000,decimals:2,rounding:"nearest"});
  assert.equal((await change(small,small.value)).status,200);
  assert.equal((await ask("GET","kuvo/artifacts/storage")).json.budget,4000000);
  // Clear with nothing to clear says why, and changes nothing.
  const before=await kept();
  const none=row(await page(),"older-copies");
  assert.equal(none.actions[0].can.why,"None kept.");
  const refused=await ask("POST","kuvo/settings/storage/older-copies/clear",{was:none.revision});
  assert.deepEqual([refused.status,refused.json.message],[403,"None kept."]);
  assert.deepEqual(await kept(),before);
});

test("Storage asks before keeping less than older versions take, and follows the page, the old budget route and Clear", async t => {
  const {record,ask,page,change,kept}=await storageBox(t,"Storage Confirm",true);
  const at=row(await page(),"older-budget");
  const before=await kept();
  assert.ok(before.older>0,JSON.stringify(before));
  // A warning read when older versions took less is stale: nothing is written or deleted.
  assert.equal((await ask("POST","kuvo/artifacts/storage",{budget:0,was:before.budget,wasOlder:0,confirmed:true})).status,409);
  assert.deepEqual(await kept(),before);
  for (const confirmed of [undefined,null,false,"true",1]) {
    const answer=await change(at,0,confirmed===undefined?{}:{confirmed});
    assert.equal(answer.status,400,String(confirmed));
    if (confirmed===undefined||confirmed===false) assert.equal(answer.json.message,at.confirmBelow.confirm.body);
    assert.deepEqual(await kept(),before);
  }
  assert.equal((await change(at,at.confirmBelow.value+100)).status,200);
  assert.equal((await change(row(await page(),"older-budget"),at.confirmBelow.value)).status,200);
  assert.equal((await ask("GET","kuvo/artifacts/storage")).json.older,before.older);
  const lines=await openLine(record,"","kuvo/settings/storage/events",{"x-kuvo-from":"app"});
  try {
    const frames=lines.frames();
    const next=async test=>{let frame;do{frame=(await frames.next()).value;}while(!test(frame));return frame;};
    const first=await next(()=>true);
    assert.equal((await change(row(first,"older-budget"),2000000)).status,200);
    await next(p=>row(p,"older-budget").value===2000000);
    assert.equal((await ask("POST","kuvo/artifacts/storage",{budget:3000000})).status,200);
    await next(p=>row(p,"older-budget").value===3000000);
    const bytes=row(await page(),"older-copies").value;
    assert.equal((await ask("POST","kuvo/artifacts/storage/clear",{was:bytes+1})).status,409);
    assert.equal((await ask("GET","kuvo/artifacts/storage")).json.older,bytes);
    assert.equal((await ask("POST","kuvo/artifacts/storage/clear",{})).status,200);
    await next(p=>row(p,"older-copies").value===0);
  } finally { lines.close(); }
});

test("Storage Refresh measures again, saying so at once", async t => {
  const {box,ask,page}=await storageBox(t,"Storage Refresh");
  const used=await until(async()=>{const r=row(await page(),"used");return r?.parts&&r;},"Storage did not measure its files.");
  assert.match(used.title,/^[\d.]+ (bytes|KB|MB|GB) used by Kuvo$/);
  assert.deepEqual(used.actions.map(a=>[a.id,a.title]),[["refresh","Refresh"]]);
  assert.equal(row(await page(),"archived-sessions").title,"No archived sessions");
  write(path.join(box.home,"browser","more"),Buffer.alloc(400000,1));
  const refreshed=await ask("POST","kuvo/settings/storage/used/refresh",{was:used.revision});
  assert.equal(refreshed.status,200,refreshed.text);
  assert.equal(row(refreshed.json,"used").busy,"Measuring…");
  await until(async()=>row(await page(),"used").parts?.find(p=>p.id==="browser").value>=400000,"Refresh did not measure again.");
});

// Settings › Vault, on a machine's own vault.
const VAULT_SECRET="hunter2-correct-horse";
const vaultHere=process.platform==="darwin"?"this Mac":"this computer";
const CONFIRMS={"x-kuvo-from":"app","x-kuvo-confirms-you":"1"};
const vaultBox=async(t,name,{env,bots={},startWith}={})=>{
  const {computer}=await bench(t);
  const {randomBytes,generateKeyPairSync}=await import("node:crypto");
  const box=await computer(name,boxBinary(),env);
  const signing=generateKeyPairSync("ed25519");
  const mac=randomBytes(32).toString("base64url"),id=randomBytes(12).toString("hex");
  const linkFile=path.join(box.home,"run/link.json");
  write(linkFile,JSON.stringify({...JSON.parse(readFileSync(linkFile,"utf8")),id,macs:[mac],
    macSigns:{[mac]:signing.publicKey.export({type:"spki",format:"der"}).subarray(-32).toString("base64url")}}));
  const at=new Date().toISOString();
  for (const [bid,bname] of Object.entries(bots)) {
    write(path.join(box.home,"bots",bid,"bot.json"),JSON.stringify({kuvo:1,id:bid,name:bname,look:{color:"sky",shape:"gem",face:"wink"},created:at,updated:at}));
    write(path.join(box.home,"bots",bid,"session"),`ses_${bid}`);
  }
  let proc=box.start(startWith);
  let record=await proc.ready();
  let plain=box.connect(record);
  const v={box,client:{"x-kuvo-from":"app"}};
  v.record=()=>record;
  v.ask=(method,route,body,headers=v.client)=>plain(method,route,body,headers);
  v.add=async item=>{const r=await v.ask("POST","kuvo/vault/items",item);assert.equal(r.status,200,r.text);return r.json.item;};
  v.github=async()=>v.add({kind:"login",name:"GitHub",sites:["github.com"],username:"octo",values:{password:VAULT_SECRET},signInOnly:true});
  v.page=async()=>{const r=await v.ask("GET","kuvo/settings/vault");assert.equal(r.status,200,r.text);assert.ok(!r.text.includes(VAULT_SECRET));return r.json;};
  v.act=(r,id,values,was=action(r,id)?.form?.revision??r.revision)=>v.ask("POST",`kuvo/settings/vault/${encodeURIComponent(r.id)}/${id}`,{was,...(values===undefined?{}:{values})});
  v.check=(r,id,values)=>v.ask("POST",`kuvo/settings/vault/${encodeURIComponent(r.id)}/${id}/check`,{was:action(r,id).form.revision,values});
  v.change=(r,value)=>v.ask("PATCH","kuvo/settings/vault",{row:r.id,value,was:r.revision});
  v.items=async()=>(await v.ask("GET","kuvo/vault")).json.items;
  v.activity=async()=>(await v.ask("GET","kuvo/vault/activity")).json;
  v.restart=async()=>{await proc.stop();proc=box.start();record=await proc.ready();plain=box.connect(record);};
  return v;
};
const opened=(r,id)=>Object.fromEntries(action(r,id).form.fields.filter(f=>"value" in f).map(f=>[f.id,f.value]));
const masked=text=>"•".repeat(Array.from(text).length);

test("Vault before there's one says where its first item is added, then lists items by what they are, never a value", async t => {
  const v=await vaultBox(t,"Vault List",{bots:{bot_scout:"Scout"}});
  const listed=(await v.ask("GET","kuvo/settings")).json.sections.find(s=>s.id==="vault");
  assert.deepEqual([listed.title,listed.group,listed.icon],["Vault","Agents & Tools","shield"]);
  let shown=await v.page();
  let items=row(shown,"items");
  // One list of every kind (#5656): empty, it offers its first steps; Add… offers each kind.
  assert.deepEqual([items.title,items.items],["Items",[]]);
  assert.ok(items.emptyActions.some(a=>a.id==="add"));
  assert.deepEqual(items.add.menu.filter(a=>a.form).map(a=>a.id),["add-login","add-key","add-ssh","add-file","add-note"]);
  assert.ok(items.add.can === undefined || items.add.can === true);
  assert.equal(row(shown,"ssh-keys"),undefined);
  assert.equal(row(shown,"pause"),undefined);
  const github=await v.github();
  assert.equal((await v.ask("POST","kuvo/vault/grants",{item:github.id,who:{bot:"bot_scout"},how:"own"},CONFIRMS)).status,200);
  await v.add({kind:"key",name:"App Store",sites:[],values:{value:"key-value-1",issuer_id:"issuer-1"}});
  await v.add({kind:"note",name:"Contact",values:{text:"a note to read"},readable:true});
  shown=await v.page();
  items=row(shown,"items");
  assert.deepEqual(items.items.map(i=>[i.title,i.icon,i.line]),[["App Store","key","API key"],["Contact","note","Note bots may read"],["GitHub","globe","github.com · octo"]]);
  // Only what isn't as usual: My Bots (Scout among them) is.
  assert.equal(item(shown,`item-${github.id}`).tags,undefined);
  assert.equal(row(shown,"other-items"),undefined);
  assert.match(shown.notes.at(-1).words,/Vault’s key is kept in .*(’s Keychain|protected storage|’s keyring)\./);
  const pause=row(shown,"pause");
  assert.deepEqual([pause.kind,pause.value,pause.can],["switch",false,true]);
  for (const secret of ["key-value-1","issuer-1","a note to read"]) assert.ok(!JSON.stringify(shown).includes(secret));
  // The activity says what this client did plainly.
  assert.equal((await v.ask("GET",`kuvo/vault/items/${github.id}/values`)).status,200);
  assert.ok(row(await v.page(),"activity").items.some(i=>i.title==="Looked at “GitHub”"));
});

test("Vault Add sheets leave empty fields unexplained, keep their warnings, and say what's missing when a save is refused", async t => {
  const v=await vaultBox(t,"Vault Quiet Fields");
  const github=await v.github();
  const shown=await v.page();
  const items=row(shown,"items");
  for (const [id,filled,words] of [
    ["add-login",{site:"linear.app"},"Its password."],
    ["add-login",{},"The site it’s for, like github.com."],
    ["add-key",{},"Its value."],
    ["add-ssh",{},"Paste a private key."],
    ["add-file",{},"Choose the file."],
    ["add-note",{},"What it says."],
  ]) {
    const open=opened(items,id);
    assert.deepEqual((await v.check(items,id,open)).json,{fields:[],ready:false},`${id} as it opens`);
    const unnamed=await v.act(items,id,open);
    assert.equal(unnamed.status,400,unnamed.text);
    assert.ok(unnamed.json.fields.some(f=>f.id==="name"&&f.words==="Give it a name."),unnamed.text);
    const named={...open,...filled,name:"Linear"};
    assert.deepEqual((await v.check(items,id,named)).json,{fields:[],ready:false},`${id} with only a name`);
    const refused=await v.act(items,id,named);
    assert.deepEqual([refused.status,refused.json.message],[400,words]);
  }
  const key=opened(items,"add-key");
  assert.deepEqual((await v.check(items,"add-key",{...key,value:masked("abc")})).json,
    {fields:[{id:"value",words:"A value needs at least 4 characters, so Kuvo can hide it in what commands print.",tone:"warning"}],ready:false});
  assert.deepEqual((await v.check(items,"add-key",{...key,name:"Linear",value:masked("linear-key"),who:"some",bots:[]})).json,
    {fields:[{id:"who",words:"Pick the bots that can use it, or choose Nobody for Now.",tone:"quiet"}],ready:false});
  // The help that says what saving does stays: who can read it, and where it's kept.
  const lines=Object.fromEntries(action(items,"add-key").form.fields.map(f=>[f.id,f.line]));
  assert.deepEqual([lines.who,lines.onlyHere],["Bots that can use it can also read it.","Keep the saved value on this computer instead of sharing it with your other computers."]);
  // In Edit an empty value stays as it was, so a name taken out says why it can't be saved.
  const edit=item(shown,`item-${github.id}`);
  assert.deepEqual((await v.check(edit,"edit",{...opened(edit,"edit"),name:""})).json,
    {fields:[{id:"name",words:"Give it a name.",tone:"quiet"}],ready:false});
  assert.deepEqual((await v.items()).map(i=>i.name),["GitHub"],"nothing refused was added");
});

test("Vault Add Item checks without the values themselves, refuses in the same words, and adds sign-ins, keys and files", async t => {
  const v=await vaultBox(t,"Vault Add");
  await v.github();
  const items=row(await v.page(),"items");
  const open=opened(items,"add");
  const has=(c,id,words,tone)=>c.fields.some(f=>f.id===id&&f.words===words&&f.tone===tone);
  let checked=(await v.check(items,"add",{...open,name:"github",site:"github.com",password:masked("abc")})).json;
  assert.equal(checked.ready,false);
  assert.ok(has(checked,"name","There’s an item called “github” already.","warning"),JSON.stringify(checked));
  assert.ok(has(checked,"password","A value needs at least 4 characters, so Kuvo can hide it in what commands print.","warning"));
  checked=(await v.check(items,"add",{...open,name:"Linear",site:"not a site!",password:""})).json;
  assert.ok(has(checked,"site","“site!” isn’t a site.","warning"),JSON.stringify(checked));
  assert.ok(!checked.fields.some(f=>f.id==="password"),"an empty field isn't explained again");
  assert.deepEqual((await v.check(items,"add",{...open,name:"Linear",site:"linear.app",password:masked("linear-pass")})).json,{fields:[],ready:true});
  const refused=await v.act(items,"add",{...open,name:"Linear",site:"linear.app",password:"abc"});
  assert.equal(refused.status,400);
  assert.equal(refused.json.message,"A value needs at least 4 characters, so Kuvo can hide it in what commands print.");
  assert.ok(!refused.text.includes('"abc"'));
  const added=await v.act(items,"add",{...open,name:"Linear",site:"https://linear.app/login",username:"me",password:VAULT_SECRET});
  assert.equal(added.status,200,added.text);
  assert.ok(!added.text.includes(VAULT_SECRET));
  const linear=(await v.items()).find(i=>i.name==="Linear");
  assert.deepEqual([linear.kind,linear.sites,linear.username,linear.fields,linear.signInOnly],["login",["linear.app"],"me",["password"],true]);
  assert.deepEqual((await v.ask("POST",`kuvo/vault/items/${linear.id}/same`,{values:{password:VAULT_SECRET}})).json,{same:true});
  assert.ok(!JSON.stringify(await v.activity()).includes(VAULT_SECRET));
  {
    const keys=row(await v.page(),"items");
    assert.equal(action(keys,"add-ssh").form.fields.find(f=>f.id==="private_key").checkSecret,true);
    const invalid=await v.check(keys,"add-ssh",{...opened(keys,"add-ssh"),name:"Bad SSH",keySource:"paste",private_key:"not a key"});
    assert.equal(invalid.json.ready,false);
    assert.ok(invalid.json.fields.some(f=>f.id==="private_key"&&f.tone==="warning"));
    const pasted=generateKeyPairSync("ed25519").privateKey.export({type:"pkcs8",format:"pem"});
    const valid=await v.check(keys,"add-ssh",{...opened(keys,"add-ssh"),name:"Pasted SSH",keySource:"paste",private_key:pasted});
    assert.equal(valid.json.ready,true,valid.text);
    assert.ok(valid.json.fields.some(f=>f.id==="private_key"&&f.tone==="good"&&f.words.includes("SHA256:")));
    assert.ok(!valid.text.includes("PRIVATE KEY"));
    const generate={...opened(keys,"add-ssh"),name:"Generated SSH",keySource:"generate",onlyHere:true,private_key:"a previously pasted invalid key"};
    assert.equal((await v.check(keys,"add-ssh",generate)).json.ready,true);
    const added=await v.act(keys,"add-ssh",generate);
    assert.equal(added.status,200,added.text);
    const key=(await v.items()).find(i=>i.name==="Generated SSH");
    assert.ok(key.sshPublicKey);
    assert.equal(key.sshKeyType,"Ed25519");
    const keyRow=item(added.json,`item-${key.id}`);
    assert.equal(action(keyRow,"copy-public-key").copies,key.sshPublicKey);
    assert.equal(action(keyRow,"edit").form.fields.find(f=>f.id==="private_key").checkSecret,true);
    assert.match(keyRow.line,/Ed25519/);
    assert.match(keyRow.line,/SHA256:/);
    assert.deepEqual(keyRow.tags,["Only on This Mac"],"My Bots, as usual: only where it's kept is said");
    assert.equal(opened(keyRow,"edit").onlyHere,true);
    const forged=await v.check(keyRow,"edit",{...opened(keyRow,"edit"),keySource:"generate",private_key:"not a key"});
    assert.equal(forged.json.ready,false);
    assert.ok(forged.json.fields.some(f=>f.id==="private_key"&&f.tone==="warning"));
    return;
  }
  const more=await v.act(row(await v.page(),"items"),"add",{...open,kind:"key",name:"Store Key",hosts:"api.example.com",value:"the-key-value",more:[{key:"Issuer ID",value:"issuer-value"}]});
  assert.equal(more.status,200,more.text);
  const key=(await v.items()).find(i=>i.name==="Store Key");
  assert.deepEqual([key.sites,key.fields],[["api.example.com"],["issuer_id","value"]]);
  const big=(await v.check(row(await v.page(),"items"),"add",{...open,kind:"file",name:"Big",file:{name:"big.p8",size:900000}})).json;
  assert.ok(has(big,"file","That file is too big for the Vault (at most about 700 KB).","warning"),JSON.stringify(big));
  const sizeOnly=await v.act(row(await v.page(),"items"),"add",{...open,kind:"file",name:"Signing Key",file:{name:"AuthKey.p8",size:1234}});
  assert.equal(sizeOnly.status,400);
  const file=await v.act(row(await v.page(),"items"),"add",{...open,kind:"file",name:"Signing Key",file:{name:"AuthKey.p8",data:Buffer.from("-----BEGIN KEY-----").toString("base64")}});
  assert.equal(file.status,200,file.text);
  const kept=(await v.items()).find(i=>i.name==="Signing Key");
  assert.deepEqual([kept.fileName,kept.fields],["AuthKey.p8",["file"]]);
  assert.equal(item(file.json,`item-${kept.id}`).line,"File · AuthKey.p8");
});

test("Vault Edit refuses a secret-only change on check and save, including after a reread", async t => {
  const v=await vaultBox(t,"Vault collisions");
  const key=await v.add({kind:"key",name:"Test key",sites:[],values:{value:VAULT_SECRET}});
  const id=`item-${key.id}`, route=`kuvo/vault/items/${key.id}`;
  let edit=item(await v.page(),id);
  const draft={...opened(edit,"edit"),value:VAULT_SECRET+"-draft"};
  for (const suffix of ["-first","-second"]) {
    const values={value:VAULT_SECRET+suffix};
    assert.equal((await v.ask("PATCH",route,{values})).status,200);
    const check=await v.check(edit,"edit",{...draft,value:masked(draft.value)});
    const save=await v.act(edit,"edit",draft);
    for (const reply of [check,save]) {
      assert.ok(!reply.text.includes(VAULT_SECRET));
      assert.equal(reply.status,409);
      const current=item(reply.json.page,id);
      assert.notEqual(action(current,"edit").form.revision,action(edit,"edit").form.revision);
    }
    assert.ok((await v.ask("POST",route+"/same",{values})).json.same);
    edit=item(save.json.page,id);
  }
  await v.add({kind:"note",name:"Unrelated",values:{text:VAULT_SECRET}});
  assert.equal((await v.act(edit,"edit",draft)).status,200);
  await v.restart();
  assert.ok((await v.ask("POST",route+"/same",{values:{value:draft.value}})).json.same);
});

test("Vault Edit detects password, note, same-name file, extra key field and SSH key replacements", async t => {
  const v=await vaultBox(t,"Vault values");
  const ssh=()=>generateKeyPairSync("ed25519").privateKey.export({type:"pkcs8",format:"pem"});
  const file=text=>Buffer.from(text).toString("base64");
  for (const [metadata,field,initial,next] of [
    [{kind:"login",sites:["example.com"],username:"test"},"password",VAULT_SECRET,VAULT_SECRET+"2"],
    [{kind:"note"},"text",VAULT_SECRET,VAULT_SECRET+"2"],
    [{kind:"file",fileName:"test.txt"},"file",file("first"),file("other")],
    [{kind:"key"},"token",VAULT_SECRET,VAULT_SECRET+"2"],
    [{kind:"key"},"private_key",ssh(),ssh()],
  ]) {
    const added=await v.ask("POST","kuvo/vault/items",{...metadata,name:field,values:{[field]:initial}});
    assert.equal(added.status,200);
    const id=added.json.item.id;
    const before=item(await v.page(),`item-${id}`);
    assert.equal((await v.ask("PATCH",`kuvo/vault/items/${id}`,{values:{[field]:next}})).status,200);
    const save=await v.act(before,"edit",{...opened(before,"edit"),name:"Renamed"});
    assert.equal(save.status,409,field);
    assert.ok(!save.text.includes(VAULT_SECRET) && !save.text.includes("PRIVATE KEY"));
    assert.ok(item(save.json.page,`item-${id}`));
  }
});

test("Vault Edit opens empty for each value, saves only what changed, goes stale, and takes a key's other field away", async t => {
  const v=await vaultBox(t,"Vault Edit");
  const github=await v.github();
  let r=item(await v.page(),`item-${github.id}`);
  const password=action(r,"edit").form.fields.find(f=>f.id==="password");
  assert.deepEqual(password,{id:"password",title:"Password",kind:"secret",placeholder:"Unchanged",shows:{route:`kuvo/vault/items/${github.id}/values`,field:"password",reason:"show the password for GitHub"}});
  assert.deepEqual(action(r,"edit").form.fields.map(f=>f.id),["name","site","username","password","signInOnly","onlyHere"]);
  const shown=await v.ask("GET",password.shows.route);
  assert.equal(shown.json.values.password,VAULT_SECRET);
  const count=JSON.stringify(await v.activity()).length;
  const changed=(await v.items())[0].changed;
  assert.equal((await v.act(r,"edit",{...opened(r,"edit"),password:""})).status,200);
  assert.equal((await v.act(r,"edit",{...opened(r,"edit"),password:VAULT_SECRET})).status,200);
  assert.equal(JSON.stringify(await v.activity()).length,count);
  assert.equal((await v.items())[0].changed,changed);
  const saved=await v.act(r,"edit",{...opened(r,"edit"),username:"octocat",password:"new-password-1"});
  assert.equal(saved.status,200,saved.text);
  const now=(await v.items())[0];
  assert.deepEqual([now.username,now.sites,now.signInOnly],["octocat",["github.com"],true]);
  assert.deepEqual((await v.ask("POST",`kuvo/vault/items/${github.id}/same`,{values:{password:"new-password-1"}})).json,{same:true});
  const stale=await v.act(r,"edit",{...opened(r,"edit"),name:"GitHub 2"});
  assert.equal(stale.status,409);
  assert.equal(item(stale.json.page,`item-${github.id}`).title,"GitHub");
  r=item(await v.page(),`item-${github.id}`);
  await v.add({kind:"note",name:"Other",values:{text:"other note"}});
  assert.equal((await v.act(r,"edit",{...opened(r,"edit"),name:"GitHub Work"})).status,200);
  assert.equal((await v.items()).find(i=>i.id===github.id).name,"GitHub Work");
  const key=await v.add({kind:"key",name:"Store Key",sites:[],values:{value:"the-key-value",isuer_id:"typo-value"}});
  r=item(await v.page(),`item-${key.id}`);
  const remove=action(r,"edit").form.fields.find(f=>f.id==="remove");
  assert.deepEqual([remove.kind,remove.value,remove.choices],["choice","none",[{id:"none",title:"None"},{id:"isuer_id",title:"Isuer Id"}]]);
  assert.equal((await v.act(r,"edit",{...opened(r,"edit"),remove:"isuer_id"})).status,200);
  assert.deepEqual((await v.items()).find(i=>i.id===key.id).fields,["value"]);
  // Delete… takes the item away.
  r=item(await v.page(),`item-${github.id}`);
  const del=action(r,"delete");
  assert.deepEqual([del.style,del.confirm.title,del.confirm.button],["destructive","Delete “GitHub Work” from the Vault?","Delete"]);
  const done=await v.act(r,"delete");
  assert.equal(done.status,200,done.text);
  assert.equal(item(done.json,`item-${github.id}`),undefined);
  assert.equal((await v.items()).some(i=>i.id===github.id),false);
});

test("Vault access list loads existing grants and keeps new choices across restart", async t => {
  // Run the first save on the previous release when supplied. Restart opens
  // that same Vault with the program under test.
  const v = await vaultBox(t, "Vault access list", {
    startWith:boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN),
    bots:{bot_scout:"Scout",bot_ranger:"Ranger",bot_fixture:"Builder",bot_named:"bot_fixture"}
  });
  v.client = CONFIRMS;
  const key = await v.github();
  const id = `item-${key.id}`;
  const grant = (who, how) => v.ask("POST","kuvo/vault/grants",{item:key.id,who,how});
  // Grants kept by earlier clients, including a project which asks even when the bot needn't.
  assert.equal((await grant({bot:"bot_scout"},"own")).status,200);
  assert.equal((await grant({project:"/work/web"},"ask")).status,200);
  await v.restart();
  const before = item(await v.page(),id);
  const form = action(before,"who").form;
  assert.equal(form.fields.find(f=>f.id==="bot-bot_fixture").title,"Builder");
  assert.equal(form.fields.find(f=>f.id==="bot-bot_named").title,"bot_fixture");
  assert.equal(form.accessTitle,"Add access to GitHub");
  // The app follows the whole tab. Its typed stream must carry the same
  // recipient fields as the standalone settings request.
  const tab = await openLine(v.record(),"","kuvo/settings/tabs/vault/events",CONFIRMS);
  try {
    const first = (await tab.frames().next()).value;
    const streamed = action(item(first.sections.find(s=>s.id==="vault"),id),"who").form;
    assert.equal(streamed.accessTitle,form.accessTitle);
    assert.deepEqual(streamed.fields,form.fields);
  } finally { tab.close(); }
  assert.equal(form.fields.find(f=>f.id==="project-/work/web").title,"Agents in web");
  const check = await v.check(before,"who",opened(before,"who"));
  assert.equal(check.status,200,check.text);
  assert.equal(check.json.fields.find(f=>f.id==="bot-bot_scout").words,"My bots · Without asking");
  assert.equal(form.fields.find(f=>f.id==="bot-bot_scout").face.bot,"bot_scout");
  assert.deepEqual(opened(before,"who"),{
    "bot-bot_scout":"own","bot-bot_ranger":"no","bot-bot_fixture":"no","bot-bot_named":"no",
    "project-/work/web":"ask",bots:"own",everyone:"no",paused:false
  });
  const changes = {...opened(before,"who"),"bot-bot_ranger":"own","bot-bot_scout":"no","bot-bot_named":"ask",
    "project-/work/web":"own",bots:"ask",everyone:"ask",paused:true};
  const sent = await v.act(before,"who",changes);
  assert.equal(sent.status,200,sent.text);
  await v.restart();
  const after = item(await v.page(),id);
  assert.deepEqual(opened(after,"who"),changes);
  assert.equal((await v.act(after,"who",{...changes,paused:false})).status,200);
  assert.deepEqual(opened(item(await v.page(),id),"who"),{...changes,paused:false});
});

test("Vault Who Can Use It takes access away from any client and gives more only from one that makes sure it's you", async t => {
  const v=await vaultBox(t,"Vault Who",{bots:{bot_scout:"Scout",bot_ranger:"Ranger"}});
  const github=await v.github();
  assert.equal((await v.ask("POST","kuvo/vault/grants",{item:github.id,who:{bot:"bot_scout"},how:"ask",replaceScope:true},CONFIRMS)).status,200);
  const why="This needs Touch ID or your Mac’s password. Update Kuvo to do it here.";
  let r=item(await v.page(),`item-${github.id}`);
  let who=action(r,"who").form;
  assert.deepEqual(who.fields.filter(f=>f.kind==="choice"&&f.id!=="bots").map(f=>[f.id,f.value,f.choices.map(c=>c.id),f.can?.why??null]),[
    ["bot-bot_ranger","no",["no"],why],["bot-bot_scout","ask",["ask","no"],null],["everyone","no",["no"],why]]);
  assert.ok(who.line.includes("github.com"));
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_ranger":"ask"})).status,403);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_scout":"own"})).json.message,why);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"add-bot":"bot_ranger"})).status,403);
  const grants=async()=>(await v.ask("GET","kuvo/vault/grants")).json.grants;
  assert.deepEqual((await grants()).map(g=>[g.who,g.how]),[[{bot:"bot_scout"},"ask"]]);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_scout":"no"})).status,200);
  assert.deepEqual(await grants(),[]);
  v.client=CONFIRMS;
  r=item(await v.page(),`item-${github.id}`);
  who=action(r,"who").form;
  assert.deepEqual(who.fields.filter(f=>f.kind==="choice"&&f.id!=="bots").map(f=>[f.id,f.title,f.can??null,f.choices.map(c=>[c.id,c.verified??false])]),[
    ["bot-bot_ranger","Ranger",null,[["own",true],["ask",true],["no",false]]],
    ["bot-bot_scout","Scout",null,[["own",true],["ask",true],["no",false]]],
    ["everyone","Every agent",null,[["own",true],["ask",true],["no",false]]]]);
  // Old clients can still submit their single Add choice.
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"add-bot":"bot_scout"})).status,200);
  r=item(await v.page(),`item-${github.id}`);
  assert.deepEqual(r.tags,["Asks first","Scout"]);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_scout":"own"})).status,200);
  assert.deepEqual((await grants()).map(g=>[g.who,g.how]),[[{bot:"bot_scout"},"own"]]);
  r=item(await v.page(),`item-${github.id}`);
  assert.equal((await v.act(r,"who",{everyone:"always"})).status,400);
  r=item(await v.page(),`item-${github.id}`);
  assert.equal(opened(r,"who").paused,false);
  let paused=await v.act(r,"who",{...opened(r,"who"),paused:true});
  assert.equal(paused.status,200,paused.text);
  r=item(paused.json,`item-${github.id}`);
  assert.equal(r.badge.words,"Paused");
  assert.equal(opened(r,"who").paused,true);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),paused:false})).status,200);
});

test("Vault removing an Ask rule that would reveal an Own permission requires confirmation", async t => {
  const v=await vaultBox(t,"Vault Inherited Permission",{bots:{bot_scout:"Scout"}});
  const github=await v.github();
  assert.equal((await v.ask("POST","kuvo/vault/grants",{item:github.id,who:{bot:"bot_scout"},how:"ask"},CONFIRMS)).status,200);
  const id=`item-${github.id}`;
  let r=item(await v.page(),id);
  const field=()=>action(r,"who").form.fields.find(f=>f.id==="bot-bot_scout");
  assert.deepEqual(field().choices.map(c=>c.id),["ask"]);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_scout":"no"})).status,403);
  let grants=(await v.ask("GET","kuvo/vault/grants")).json.grants;
  assert.ok(grants.some(g=>g.who.bot==="bot_scout"&&g.how==="ask"));
  assert.ok(grants.some(g=>g.who.bots===true&&g.how==="own"));
  v.client=CONFIRMS;
  r=item(await v.page(),id);
  assert.equal(field().choices.find(c=>c.id==="no").verified,true);
  assert.equal((await v.act(r,"who",{...opened(r,"who"),"bot-bot_scout":"no"})).status,200);
  grants=(await v.ask("GET","kuvo/vault/grants")).json.grants;
  assert.ok(!grants.some(g=>g.who.bot==="bot_scout"));
  assert.ok(grants.some(g=>g.who.bots===true&&g.how==="own"));
});

test("Vault Pause stops every agent's use and lets a paused bot go on; the page follows without a value", async t => {
  const v=await vaultBox(t,"Vault Pause",{bots:{bot_scout:"Scout"}});
  const github=await v.github();
  assert.equal((await v.ask("POST","kuvo/vault/pause",{paused:true,bot:"bot_scout"})).status,200);
  let shown=await v.page();
  const paused=item(shown,"paused-bot_scout");
  assert.deepEqual([paused.title,paused.actions.map(a=>[a.id,a.title])],["Scout is paused",[["go-on","Let Go On"]]]);
  shown=(await v.change(row(shown,"pause"),true)).json;
  assert.equal(row(shown,"pause").value,true);
  assert.equal((await v.ask("GET","kuvo/vault")).json.state.paused,true);
  shown=(await v.act(item(shown,"paused-bot_scout"),"go-on")).json;
  assert.equal(item(shown,"paused-bot_scout"),undefined);
  assert.deepEqual((await v.ask("GET","kuvo/vault")).json.state.pausedBots??{},{});
  const titles=row(shown,"activity").items.map(i=>i.title);
  assert.deepEqual(titles.slice(0,2),["Scout’s use of the Vault goes on again","The Vault was paused"]);
  const lines=await openLine(v.record(),"","kuvo/settings/vault/events",{"x-kuvo-from":"app"});
  try {
    const frames=lines.frames();
    const first=(await frames.next()).value;
    const r=item(first,`item-${github.id}`);
    assert.equal(r.title,"GitHub");
    assert.equal((await v.act(r,"edit",{...opened(r,"edit"),name:"GitHub Work",password:"another-secret-9"})).status,200);
    let next;
    do { next=(await frames.next()).value; } while(item(next,`item-${github.id}`).title!=="GitHub Work");
    assert.ok(!JSON.stringify(next).includes("another-secret-9"));
  } finally { lines.close(); }
});

test("Vault locked after a restart says so and shows nothing; a request that isn't a client's reads nothing; no form carries a value", async t => {
  const v=await vaultBox(t,"Vault Locked",{bots:{bot_scout:"Scout"}});
  await v.github();
  v.client=CONFIRMS;
  const listed=(await v.ask("GET","kuvo/settings")).json;
  for (const section of listed.sections) {
    const shown=(await v.ask("GET",`kuvo/settings/${section.id}`)).json;
    const rows=(shown.groups??[]).flatMap(g=>g.rows.flatMap(r=>[r,...(r.items??[])]));
    const forms=rows.flatMap(r=>[...(r.actions??[]),...(r.add?[r.add]:[]),...(r.flow?.actions??[])]).flatMap(a=>a.form?[a.form]:[]);
    for (const field of forms.flatMap(f=>f.fields)) {
      if (field.kind==="secret") assert.equal("value" in field,false,section.id);
      if (field.kind==="pairs"&&field.secret) assert.ok((field.value??[]).every(p=>p.value===""));
      if (field.kind==="file") assert.ok(Object.keys(field.value??{}).every(k=>k==="name"));
      if (field.shows) assert.match(field.shows.route,/^kuvo\/vault\/items\/v_[a-z0-9]{10}\/values$/);
    }
    assert.ok(!JSON.stringify(shown).includes(VAULT_SECRET),section.id);
  }
  const outside=(await v.ask("GET","kuvo/settings/vault",undefined,{})).json;
  assert.deepEqual(outside.groups,[]);
  // (Named as this computer goes by: its name in the setup.)
  assert.match(outside.notes[0].words,/^Only Kuvo on your devices can open .+’s Vault\.$/);
  rmSync(path.join(v.box.home,"box/vault/test-system-key"));
  await v.restart();
  v.client={"x-kuvo-from":"app"};
  const locked=await v.page();
  assert.deepEqual(locked.groups,[]);
  const why = "’s Vault is locked. Its older key is needed once, or the computer’s safe store isn’t available. The saved items haven’t been removed.";
  assert.deepEqual(locked.notes,[{words:vaultHere[0].toUpperCase()+vaultHere.slice(1)+why,tone:"warning"}]);
});

test("Vault answers what agents wait on you for from the page: once from any client, from now on only from one that makes sure it's you", {skip:process.platform==="win32"}, async t => {
  const v=await vaultBox(t,"Vault Asks",{env:()=>({KUVO_VAULT_AGENTS:"1",KUVO_TEST_LOGIN_ENV:"off"})});
  const github=await v.github();
  const project=path.join(v.box.home,"project");
  mkdirSync(project,{recursive:true});
  const session=sessionOf({id:"ses_asker",title:"Release",directory:project});
  v.box.engine.sessions.push(session);
  const args={need:"an npm token",why:"To publish"};
  v.box.engine.messages.set(session.id,[{id:"msg_vault",content:[{type:"tool",name:"vault_ask",callID:"call_ask",state:{status:"running",input:args}}]}]);
  const waiting=v.ask("POST","kuvo/vault/tools",{session:session.id,name:"vault_ask",arguments:args});
  const why="This needs Touch ID or your Mac’s password. Update Kuvo to do it here.";
  const shown=await until(async()=>{const p=await v.page();return p.groups[0]?.id!=="items"&&p.groups[0]?.rows?.length&&p;},"The ask must be on the page.");
  const group=shown.groups[0];
  assert.equal(group.title,"Waiting for You");
  const asked=group.rows[0];
  assert.match(asked.title,/needs an npm token$/);
  assert.equal(asked.line,"To publish");
  assert.deepEqual(asked.actions.map(a=>a.title),["Don’t Allow","Give…"]);
  const how=action(asked,"give").form.fields.find(f=>f.id==="how");
  assert.deepEqual(how.can,{why});
  assert.equal((await v.act(asked,"give",{item:github.id,how:"always"})).status,403);
  v.client=CONFIRMS;
  const offered=item(await v.page(),asked.id);
  assert.deepEqual(action(offered,"give").form.fields.map(f=>[f.id,f.value,f.choices.map(c=>c.verified??false)]),[["item","",[false]],["how","once",[false,true]]]);
  assert.equal((await v.act(offered,"give",{item:github.id,how:"once"})).status,200);
  const supplied=await waiting;
  assert.equal(supplied.json.isError,false,supplied.text);
  assert.equal(item(await v.page(),asked.id),undefined);
  // One answered elsewhere meanwhile is gone from the page: refused, nothing answered.
  assert.equal((await v.act(offered,"give",{item:github.id,how:"once"})).status,404);
});

// Settings › Permissions, on a computer whose engine settings hold one rule of yours.
const permissionsBox=async(t,name)=>{
  const {computer}=await bench(t);
  const box=await computer(name);
  const file=path.join(box.home,settingsFile);
  write(file,JSON.stringify({permissions:[{action:"shell",resource:"git push *",effect:"ask"}]}));
  const record=await box.start().ready();
  const ask=box.connect(record);
  const page=async()=>{const r=await ask("GET","kuvo/settings/permissions");assert.equal(r.status,200,r.text);return r.json;};
  const change=(r,value,was=r.revision)=>ask("PATCH","kuvo/settings/permissions",{row:r.id,value,was});
  // (Atomically, as an editor saves: a reader following the page never sees a half-written file.)
  const rules=value=>{
    if(value===undefined)return JSON.parse(readFileSync(file,"utf8")).permissions;
    const temporary=`${file}.tmp-${process.pid}`;
    write(temporary,JSON.stringify({permissions:value}));
    renameSync(temporary,file);
  };
  const approval=path.join(box.home,"box/approval.json");
  const kept=()=>existsSync(approval)?readFileSync(approval,"utf8"):null;
  return {box,record,ask,page,change,rules,file,approval,kept};
};

test("Permissions Full Access can't be turned on here and says why; once confirmed it's a mode new sessions can start in; other computers keep the old route's file", async t => {
  const {ask,page,change,kept,approval}=await permissionsBox(t,"Full Access");
  // (Rust: Full Access is one of the modes new sessions start in, on the first row, once it's confirmed in a conversation.)
  const off=row(await page(),"default-mode");
  assert.equal(row(await page(),"full-access"),undefined);
  assert.deepEqual([off.kind,off.value,off.choices.map(c=>c.id)],["choice","askFirst",["askFirst","acceptEdits"]]);
  assert.match(off.line,/mode menu/);
  assert.equal((await change(off,"fullAccess")).status,400);
  assert.equal((await ask("GET","kuvo/approval")).json.fullAccess,false);
  await ask("PATCH","kuvo/approval",{fullAccess:true});
  await ask("PATCH","kuvo/approval",{fullAccess:false});
  await ask("PATCH","kuvo/approval",{fullAccess:true});
  {
    const on=row(await page(),"default-mode");
    assert.ok(on.choices.some(c=>c.id==="fullAccess"),"Offered once it's confirmed.");
    const picked=await change(on,"fullAccess");
    assert.equal(picked.status,200,picked.text);
    assert.equal((await ask("GET","kuvo/approval")).json.default,"fullAccess");
  }
  rmSync(approval,{force:true});
  await ask("PATCH","kuvo/approval",{otherComputers:false});
  const otherByRoute=kept();
  rmSync(approval,{force:true});
  const other=row(await page(),"other-computers");
  assert.deepEqual([other.kind,other.value],["switch",true]);
  assert.match(other.line,/^Their bots and agents can start sessions on .+\.$/);
  // The same value through the old route leaves its revision.
  await ask("PATCH","kuvo/approval",{otherComputers:true});
  const same=row(await page(),"other-computers");
  assert.equal(same.revision,other.revision);
  rmSync(approval,{force:true});
  const done=await change(other,false);
  assert.equal(done.status,200,done.text);
  assert.equal(row(done.json,"other-computers").value,false);
  assert.equal(kept(),otherByRoute);
});

test("Permissions writes each choice as a rule for everything, keeps the others, refuses a stale one, and leaves rules it can't list", async t => {
  const {ask,page,change,rules}=await permissionsBox(t,"Permission Rules");
  let shown=await page();
  const shell=row(shown,"when-shell");
  assert.deepEqual([shell.kind,shell.value],["choice","allow"]);
  assert.deepEqual(shell.choices.map(c=>c.title),["Allow (Default)","Ask First","Don't Allow"]);
  assert.deepEqual(row(shown,"when-external_directory").choices.map(c=>c.title),["Allow","Ask First (Default)","Don't Allow"]);
  shown=(await change(shell,"deny")).json;
  assert.deepEqual(rules(),[{action:"shell",resource:"*",effect:"deny"},{action:"shell",resource:"git push *",effect:"ask"}]);
  assert.equal(row(shown,"when-shell").value,"deny");
  const read=await page();
  rules([{action:"shell",resource:"*",effect:"deny"},{action:"read",resource:"*.pem",effect:"deny"}]);
  shown=(await change(row(read,"when-shell"),"allow")).json;
  assert.deepEqual(rules(),[{action:"read",resource:"*.pem",effect:"deny"}]);
  assert.equal(row(shown,"when-shell").value,"allow");
  const before=await page();
  rules([{action:"shell",resource:"*",effect:"ask"}]);
  const stale=await change(row(before,"when-shell"),"deny");
  assert.equal(stale.status,409);
  assert.equal(row(stale.json.page,"when-shell").value,"ask");
  assert.equal((await change(row(before,"when-edit"),"ask")).status,200);
  assert.deepEqual(rules(),[{action:"edit",resource:"*",effect:"ask"},{action:"shell",resource:"*",effect:"ask"}]);
  rules({shell:"ask"});
  const unlistedPage=await page();
  assert.deepEqual(unlistedPage.groups.map(group=>group.id),["approval"]);
  assert.equal(unlistedPage.notes[0].tone,"warning");
  assert.match(unlistedPage.notes[0].words,/Couldn't read settings/);
  assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["permissions"],value:[]}]})).status,409);
  assert.deepEqual(rules(),{shell:"ask"});
});

test("Permissions picking what applies with no rule writes none, so Plan mode's own rule is never widened; the page follows the file", async t => {
  const {record,page,change,rules,file}=await permissionsBox(t,"Plan Rule");
  const untouched=readFileSync(file,"utf8");
  const edit=row(await page(),"when-edit");
  assert.equal(edit.value,"allow");
  assert.equal((await change(edit,"allow")).status,200);
  assert.equal(readFileSync(file,"utf8"),untouched);
  rules([{action:"edit",resource:"*",effect:"allow"},{action:"shell",resource:"git push *",effect:"ask"}]);
  const own=row(await page(),"when-edit");
  assert.equal(own.value,"allow");
  assert.deepEqual(own.choices.map(c=>[c.id,c.title]),[["allow","Allow (Your Rule)"],["ask","Ask First"],["deny","Don't Allow"],["default","Allow (Default)"]]);
  assert.notEqual(own.revision,edit.revision);
  const kept=readFileSync(file,"utf8");
  assert.equal((await change(own,"allow")).status,200);
  assert.equal(readFileSync(file,"utf8"),kept);
  assert.equal((await change(row(await page(),"when-edit"),"default")).status,200);
  assert.deepEqual(rules(),[{action:"shell",resource:"git push *",effect:"ask"}]);
  assert.equal((await change(row(await page(),"when-edit"),"deny")).status,200);
  assert.deepEqual(rules()[0],{action:"edit",resource:"*",effect:"deny"});
  assert.equal((await change(row(await page(),"when-edit"),"allow")).status,200);
  assert.deepEqual(rules(),[{action:"shell",resource:"git push *",effect:"ask"}]);
  const events=await openLine(record,"","kuvo/settings/permissions/events");
  try {
    const frames=events.frames();
    assert.equal(row((await frames.next()).value,"when-webfetch").value,"allow");
    rules([{action:"webfetch",resource:"*",effect:"deny"}]);
    let next;
    do { next=(await frames.next()).value; } while(row(next,"when-webfetch")?.value!=="deny");
    assert.equal(row(next,"when-webfetch").value,"deny");
  } finally { events.close(); }
});

const gitBox=async(t,name,settings="{}")=>{
  const {computer}=await bench(t);
  const box=await computer(name);
  const file=path.join(box.home,settingsFile);
  write(file,settings);
  const record=await box.start().ready();
  const ask=box.connect(record);
  const page=async()=>{const r=await ask("GET","kuvo/settings/git");assert.equal(r.status,200,r.text);return r.json;};
  const change=(r,value,was=r.revision)=>ask("PATCH","kuvo/settings/git",{row:r.id,value,was});
  return {box,record,ask,page,change,file};
};

test("Git: the prefix in a card of its own, instructions under their own headings, cleaned as they're used, and stale writes refused", async t => {
  const {ask,page,change}=await gitBox(t,"Git Rows");
  let shown=await page();
  assert.deepEqual(shown.groups.flatMap(g=>g.rows.map(r=>[r.id,r.kind,r.title,r.value])),[
    ["branch-prefix","text","Branch prefix","kuvo/"],["commit-instructions","text","Commit instructions",""],["pull-request-instructions","text","Pull request instructions",""]]);
  assert.deepEqual(shown.groups.map(g=>[g.id,g.title,g.note,g.rows.length]),[
    ["branches","Branches",undefined,1],
    ["commit-messages","Commit Instructions","Added when Suggest a Message in Changes asks the model for one.",1],
    ["pull-requests","Pull Request Instructions","Added when Create Pull Request writes the title and description.",1]]);
  assert.deepEqual(shown.groups.flatMap(g=>g.rows.map(r=>[r.title,r.line,r.placeholder,r.lines])),[
    ["Branch prefix","How a session’s own branch in a worktree starts.","None",undefined],
    ["Commit instructions",undefined,"For example: Start with the area changed, like “ui: …”, and never mention tickets.",{min:5,max:12}],
    ["Pull request instructions",undefined,"For example: Add a Testing section, and link the issue if the branch names one.",{min:5,max:12}]]);
  const prefix=row(shown,"branch-prefix");
  const answer=await change(prefix,false);
  assert.deepEqual([answer.status,answer.json.message],[400,"Send text."]);
  assert.equal((await change(prefix,"feature/")).status,200);
  assert.equal((await ask("GET","kuvo/config")).json.branch_prefix,"feature/");
  assert.equal((await change(prefix,"other/")).status,409);
  assert.equal((await change(row(shown,"commit-instructions"),"Use imperative mood")).status,200);
  shown=(await change(row(await page(),"branch-prefix"),"")).json;
  assert.equal((await ask("GET","kuvo/config")).json.branch_prefix,"");
  shown=(await change(row(shown,"branch-prefix")," /bad prefix../ ")).json;
  assert.equal(row(shown,"branch-prefix").value,"badprefix./");
  shown=(await change(row(shown,"commit-instructions"),"  Keep it short\n ")).json;
  assert.equal(row(shown,"commit-instructions").value,"Keep it short");
  const config=(await ask("GET","kuvo/config")).json;
  assert.deepEqual([config.branch_prefix,config.commit_instructions],["badprefix./","Keep it short"]);
});

test("Git follows the page, kuvo/config and the one-time move, and leaves settings it can't read or change", async t => {
  const {record,ask,page,change,file}=await gitBox(t,"Git Follow");
  const events=await openLine(record,"","kuvo/settings/git/events");
  try {
    const frames=events.frames();
    const next=async test=>{let f;do{f=(await frames.next()).value;}while(!test(f));return f;};
    const first=await next(()=>true);
    assert.equal((await change(row(first,"branch-prefix"),"session/")).status,200);
    await next(p=>row(p,"branch-prefix").value==="session/");
    assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["pull_request_instructions"],value:"Include testing"}]})).status,200);
    await next(p=>row(p,"pull-request-instructions").value==="Include testing");
  } finally { events.close(); }
  write(file,JSON.stringify({branch_prefix:false}));
  const before=readFileSync(file,"utf8");
  const unread=await page();
  assert.deepEqual(unread.groups,[]);
  assert.equal(unread.notes[0].tone,"warning");
  assert.equal((await ask("PATCH","kuvo/config",{changes:[{path:["branch_prefix"],value:"feature/"}]})).status,409);
  assert.equal(readFileSync(file,"utf8"),before);
  write(file,"{broken");
  const shown=await page();
  assert.deepEqual(shown.groups,[]);
  assert.equal(shown.notes[0].tone,"warning");
  assert.match(shown.notes[0].words,/settings/);
});

test("Git events follow the one-time move of a Mac's settings", async t => {
  const {record,ask}=await gitBox(t,"Git Move");
  const events=await openLine(record,"","kuvo/settings/git/events");
  try {
    const frames=events.frames();
    await frames.next();
    const moved=await ask("POST","kuvo/git/settings/move",{branchPrefix:"moved/",commitInstructions:"Keep it short"});
    assert.equal(moved.status,200,moved.text);
    assert.equal(moved.json.moved,true);
    let next;
    do { next=(await frames.next()).value; } while(row(next,"branch-prefix").value!=="moved/");
    assert.equal(row(next,"commit-instructions").value,"Keep it short");
  } finally { events.close(); }
});

test("This Computer and the engine's pages read quickly while the engine doesn't answer", async t => {
  const {computer}=await bench(t);
  const box=await computer("Engine Quiet");
  const ask=box.connect(await box.start().ready());
  await box.engine.close();
  for (const section of ["computer","agents","mcp","skills","worktrees"]) {
    const started=Date.now();
    const answer=await ask("GET","kuvo/settings/"+section);
    assert.equal(answer.status,200,answer.text);
    assert.ok(Date.now()-started<3000,`${section} took ${Date.now()-started} ms`);
  }
});

test("a Settings change body is checked before anything is read or written", async t => {
  const {computer}=await bench(t);
  const box=await computer("Change Shape");
  const ask=box.connect(await box.start().ready());
  const at=row((await ask("GET","kuvo/settings/conversations")).json,"compaction-bots");
  const change={row:at.id,value:"600000",was:at.revision};
  for (const body of [{...change,confirmed:"true"},{...change,extra:true},{row:at.id,was:at.revision},{...change,was:1}]) {
    const answer=await ask("PATCH","kuvo/settings/conversations",body);
    assert.equal(answer.status,400,JSON.stringify(body)+" "+answer.text);
  }
  assert.equal(existsSync(path.join(box.home,"box/conversation-compaction-bots.json")),false);
  for (const body of [{...change,confirmed:false},change]) assert.equal((await ask("PATCH","kuvo/settings/conversations",{...body,was:row((await ask("GET","kuvo/settings/conversations")).json,"compaction-bots").revision})).status,200);
});

test("Browser: a site said Never to is offered again by its row's Offer Again, and only that one", async t => {
  const { computer } = await bench(t);
  const box = await computer("Browser");
  write(path.join(box.home, "browser", "settings.json"), JSON.stringify({ never: ["example.com", "other.org"] }));
  const record = await box.start().ready();
  const ask = box.connect(record);
  const shown = await ask("GET", "kuvo/settings/browser");
  assert.equal(shown.status, 200, shown.text);
  const site = item(shown.json, "never-example.com");
  assert.ok(action(site, "offer-again"), JSON.stringify(site));
  const done = await perform(ask, "browser", site, "offer-again");
  assert.equal(done.status, 200, done.text);
  const after = await ask("GET", "kuvo/settings/browser");
  assert.equal(item(after.json, "never-example.com"), undefined);
  assert.ok(item(after.json, "never-other.org"));
  assert.equal((await ask("POST", "kuvo/settings/browser/search-engine/offer-again", { was: item(after.json, "search-engine")?.revision })).status, 404);
});

test("a computer's own page says Kuvo is running while its engine waits to be needed", async t => {
  const { computer } = await bench(t);
  const box = await computer("Running");
  const ask = box.connect(await box.start().ready());
  // (As on a computer this release runs: the earlier Kuvo's record of its engine isn't there.)
  rmSync(path.join(box.home, "run", "engine.json"), { force: true });
  const page = await ask("GET", "kuvo/settings/computer");
  assert.equal(page.status, 200, page.text);
  const state = row(page.json, "state");
  assert.equal(state.title, "Running", JSON.stringify(state));
  assert.equal(state.tone, undefined);
});

test("an unreadable approval file refuses a change without replacing it", async t => {
  const { computer } = await bench(t);
  const box = await computer("Approvals");
  const ask = box.connect(await box.start().ready());
  assert.equal((await ask("PATCH", "kuvo/approval", { fullAccess: true })).status, 200);
  const file = path.join(box.home, "box", "approval.json");
  write(file, "{ broken");
  const refused = await ask("PATCH", "kuvo/approval", { fullAccess: false });
  assert.equal(refused.status, 503, refused.text);
  assert.equal(readFileSync(file, "utf8"), "{ broken");
  assert.equal((await ask("GET", "kuvo/approval")).json.otherComputers, false);
  const malformed = '{"fullAccess":"true","otherComputers":true}';
  write(file, malformed);
  assert.equal((await ask("PATCH", "kuvo/approval", { fullAccess: false })).status, 503);
  assert.equal(readFileSync(file, "utf8"), malformed);
  rmSync(file);
  mkdirSync(file);
  const failedSave = await ask("PATCH", "kuvo/approval", { fullAccess: false });
  assert.equal(failedSave.status, 503, failedSave.text);
  rmSync(file, { recursive: true });
  write(file, JSON.stringify({ fullAccess: true, last: "fullAccess" }));
  const saved = await ask("PATCH", "kuvo/approval", { fullAccess: false });
  assert.equal(saved.status, 200, saved.text);
  assert.equal(saved.json.fullAccess, false);
  assert.equal(saved.json.default, "askFirst");
});

// OpenCode's sign-ins, answered by a stand-in exactly as OpenCode 2.6.7 does (its Integration.Attempt
// and Integration.AttemptStatus): the page, its words and mode only as one starts, then only how it
// goes, with `time` whatever the state. Just launched, it lists no providers, then GitHub Copilot
// without its sign-in, and fails to start one it hasn't loaded. The box is real.
const COPILOT = ["https://github.com/login/device", "Enter code: WDJB-MJHT", "WDJB-MJHT"];
const shownCode = said => [said.url, said.instructions, said.userCode];
const fromApp = { "x-kuvo-from": "app", "x-kuvo-sign-in-client": "a".repeat(32) };
const fromElsewhere = { "x-kuvo-sign-in-client": "b".repeat(32) };
async function signInBench(t, name, gitlabPage = "https://gitlab.com/oauth/authorize") {
  const { computer } = await bench(t);
  const box = await computer(name);
  const endings = path.join(path.dirname(box.env.HOME), "sign-in-endings.json");
  write(endings, "{}");
  standInOpenCode(box, `
  const kept = globalThis.kept ??= { attempts: new Map(), reads: 0 };
  const time = { created: 1766430000000, expires: 1766430900000 };
  const say = (status, value) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
  const located = data => say(200, { location: { directory: "/" }, data });
  const [integration, , oauth, attempt] = at.startsWith("/api/integration/") ? at.split("/").slice(3) : [];
  const device = { id: "device", type: "oauth", label: "Login with GitHub Copilot" };
  if (at === "/api/integration") {
    kept.reads += 1;
    return located(kept.reads === 1 ? [] : [
      { id: "github-copilot", name: "GitHub Copilot", connections: [], methods: kept.reads === 2 ? [{ type: "key" }] : [{ type: "key" }, device] },
      { id: "gitlab", name: "GitLab", connections: [], methods: kept.reads === 2 ? [] : [device] },
    ]);
  }
  if (oauth !== "oauth") return located([]);
  if (req.method === "POST") {
    if (kept.reads < 3) return say(500, { message: "OAuth method not found: " + integration + "/device" });
    const attemptID = "con_" + process.pid + "_" + (kept.attempts.size + 1);
    kept.attempts.set(attemptID, true);
    return located({ attemptID, mode: "auto", time, ...(integration === "gitlab"
      ? { url: ${JSON.stringify(gitlabPage)}, instructions: "Complete authorization in your browser. This window will close automatically.", paste: true, notice: "OpenCode's own words" }
      : { url: "https://github.com/login/device", instructions: "Enter code: WDJB-MJHT" }) });
  }
  if (req.method === "DELETE") { kept.attempts.set(attempt, false); return res.writeHead(204).end(); }
  if (!kept.attempts.get(attempt)) return say(404, { _tag: "IntegrationAttemptNotFoundError", integrationID: integration, attemptID: attempt, message: "OAuth attempt not found: " + attempt });
  const ended = JSON.parse(require("node:fs").readFileSync(${JSON.stringify(endings)}, "utf8"))[attempt];
  located({ ...(ended ?? { status: "pending" }), time });`);
  const ask = box.connect(await box.start().ready());
  t.after(async () => {
    const pid = opencodePid(box.home);
    if (pid) await stopPids([pid]);
  });
  return {
    box, ask,
    start: async (from, integration = "github-copilot") => {
      const started = await ask("POST", `kuvo/sign-in/start?integration=${integration}`, { methodID: "device", browserReturn: from === fromElsewhere }, from);
      assert.equal(started.status, 200, started.text);
      return started.json;
    },
    status: (from, attempt, integration = "github-copilot", wait = 0) =>
      ask("GET", `kuvo/sign-in/status?integration=${integration}&attempt=${attempt}&wait=${wait}`, undefined, from),
    end: (attempt, ending) => write(endings, JSON.stringify({ [attempt]: ending })),
  };
}

// Asked as this computer's app, and as a client elsewhere, which hears its page and code each time.
test("an OpenCode sign-in stays pending with its page until it's done, fails, expires or is cancelled", { skip: process.platform === "win32" }, async t => {
  let returned;
  const program = http.createServer((req, res) => { returned = req.url; res.end("Signed in"); });
  await new Promise(done => program.listen(0, "127.0.0.1", done));
  t.after(() => program.close());
  const callback = `http://127.0.0.1:${program.address().port}/callback`;
  const page = `https://gitlab.com/oauth/authorize?client_id=k&redirect_uri=${encodeURIComponent(callback)}&response_type=code&state=s7`;
  const { ask, start, status, end } = await signInBench(t, "OpenCodeSignIn", page);
  for (const from of [fromApp, fromElsewhere]) {
    const first = await start(from);
    assert.deepEqual(shownCode(first), COPILOT);
    for (const wait of [0, 0, 1]) {
      const going = await status(from, first.attemptID, undefined, wait);
      assert.deepEqual([going.status, going.json?.status], [200, "pending"], going.text);
      if (from === fromElsewhere) assert.deepEqual(shownCode(going.json), COPILOT);
    }
    // Cancelled: over, and trying again is a new one.
    const cancelled = await ask("POST", "kuvo/sign-in/action?integration=github-copilot", { action: "cancel", attempt: first.attemptID }, from);
    assert.equal(cancelled.status, 200, cancelled.text);
    assert.equal((await status(from, first.attemptID)).status, 404);
    for (const [ending, failure] of [
      [{ status: "failed", message: "Device authorization failed: access_denied" }, true],
      [{ status: "expired" }, true],
      [{ status: "complete" }, false],
    ]) {
      const again = await start(from);
      assert.notEqual(again.attemptID, first.attemptID);
      assert.deepEqual(shownCode(again), COPILOT);
      assert.equal((await status(from, again.attemptID)).json?.status, "pending");
      end(again.attemptID, ending);
      const ended = await status(from, again.attemptID);
      assert.deepEqual([ended.status, ended.json?.status, Boolean(ended.json?.failure)], [200, ending.status, failure], ended.text);
    }
  }
  // A page that returns to the box's computer: a client elsewhere hears its way back each time,
  // and the address it brings back is loaded there.
  const { attemptID, returnToBox } = await start(fromElsewhere, "gitlab");
  assert.equal(returnToBox, callback);
  const going = await status(fromElsewhere, attemptID, "gitlab");
  assert.deepEqual([going.json?.status, going.json?.url, going.json?.returnToBox, going.json?.pasteAddress], ["pending", page, callback, true], going.text);
  const back = await ask("POST", "kuvo/sign-in/return", { url: `${callback}?code=c7&state=s7`, integration: "gitlab", attempt: attemptID, agents: false }, fromElsewhere);
  assert.equal(back.status, 200, back.text);
  assert.equal(returned, "/callback?code=c7&state=s7");
});

// (The box stops OpenCode five seconds after its last use, and the sign-in lives only in it.)
test("OpenCode stays up for a pending sign-in no app follows, and stops once it ends", { skip: process.platform === "win32" }, async t => {
  const { box, start, status, end } = await signInBench(t, "UnfollowedSignIn");
  const { attemptID } = await start(fromElsewhere);
  const pid = opencodePid(box.home);
  assert.ok(pid);
  await new Promise(done => setTimeout(done, 9000));
  assert.equal(opencodePid(box.home), pid, "the same OpenCode still runs");
  const going = await status(fromElsewhere, attemptID);
  assert.deepEqual([going.status, going.json?.status], [200, "pending"], going.text);
  end(attemptID, { status: "complete" });
  await until(() => !opencodePid(box.home), "OpenCode stayed up after its sign-in ended.", 20000);
});

// OpenCode itself is the external boundary here. Its stand-in sends malformed
// OAuth answers over HTTP; the resident, routing and sign-in projection are real.
test("a provider's missing sign-in page is refused without losing the box", { skip: process.platform === "win32" }, async t => {
  const { computer } = await bench(t);
  const box = await computer("MissingSignInPage");
  standInOpenCode(box, `
  res.setHeader("content-type", "application/json");
  const url = req.url;
  if (url.includes("/connect/oauth/att_malformed")) res.end(JSON.stringify(["not an OAuth response"]));
  else if (url.includes("/connect/oauth")) res.end(JSON.stringify({data:{status:"pending",attemptID:"att_missing"}}));
  else res.end(JSON.stringify({data:[]}));`);
  const ask = box.connect(await box.start().ready());
  try {
    const start = await ask("POST", "kuvo/sign-in/start?integration=github-copilot", { methodID: "device" });
    assert.deepEqual([start.status, start.json?.message], [502, "The sign-in couldn't be started."]);
    const malformed = await ask("GET", "kuvo/sign-in/status?integration=github-copilot&attempt=att_malformed");
    assert.deepEqual([malformed.status, malformed.json?.message], [502, "The sign-in's status couldn't be read."]);
    assert.equal((await ask("GET", "kuvo/info")).status, 200);
  } finally {
    const pid = opencodePid(box.home);
    if (pid) await stopPids([pid]);
  }
});

test("unreadable worktree settings never show a raw Rust error", async t => {
  const { computer } = await bench(t);
  const box = await computer("Unreadable worktrees");
  write(path.join(box.home, settingsFile), "{}");
  const ask = box.connect(await box.start().ready());
  write(path.join(box.home, "box/work.json"), Buffer.from([0xff]));
  const page = await ask("GET", "kuvo/settings/worktrees");
  assert.equal(page.status, 200, page.text);
  assert.deepEqual(page.json.notes, [{ words: "It isn't plain JSON, so Kuvo leaves it alone. (Comments aren't supported here.)", tone: "warning" }]);
});

test("Kuvo imports its subagents once without starting OpenCode, and shares them with every computer", {timeout: 120000}, async t => {
  const {computer, leases} = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const legacy = path.join(studio.home, "config/opencode/opencode.json");
  write(legacy, JSON.stringify({agents: {
    plan: {mode:"primary", system:"Old instructions"},
    general: {mode:"subagent"},
    reviewer: {mode:"subagent", description:"Checks changes"},
    researcher: {mode:"subagent", system:"Find facts"}
  }}));
  installOpenCode(studio);
  let resident = studio.start();
  let record = await resident.ready();
  let main = studio.connect(record);
  const read = async ask => {
    const page = await ask("GET", "kuvo/settings/agents");
    assert.equal(page.status, 200, page.text);
    return page.json;
  };
  const ids = page => row(page, "agents").items.map(item => item.id);
  const first = await read(main);
  assert.deepEqual(ids(first), ["agent-researcher", "agent-reviewer"]);
  assert.doesNotMatch(JSON.stringify(first), /\bplan\b|Reset to Built-In/i);
  await noOpenCodeServer(studio, resident.child.pid);
  write(legacy, JSON.stringify({agents:{late:{mode:"subagent"}}}));
  await resident.stop();
  resident = studio.start();
  record = await resident.ready();
  main = studio.connect(record);
  assert.deepEqual(ids(await read(main)), ids(first));
  await noOpenCodeServer(studio, resident.child.pid);
  assert.doesNotMatch(JSON.stringify((await main("GET","kuvo/settings/permissions")).json), /Plan mode/i);
  const reviewer = item(first, "agent-reviewer");
  const deleted = await perform(main,"agents",reviewer,"delete");
  assert.equal(deleted.status,200,deleted.text);
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, {"x-kuvo-from":"mac"});
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const done = await lab.join(invite.json.code);
  assert.equal(done.code, 0, done.log);
  write(path.join(lab.home,"config/opencode/opencode.json"), JSON.stringify({agents:{
    reviewer:{mode:"subagent",description:"Old member copy of deleted reviewer"},
    "lab-only":{mode:"subagent",description:"One member's old custom subagent"}
  }}));
  const member = lab.connect(await lab.start().ready());
  const wanted = ["agent-lab-only","agent-researcher"];
  await until(async () => JSON.stringify(ids(await read(member))) === JSON.stringify(wanted)
    && JSON.stringify(ids(await read(main))) === JSON.stringify(wanted), "Subagents didn't reach both computers.", 45000);
  const events = await openLine(record,"","kuvo/settings/agents/events",{},45000);
  try {
    const frames = events.frames();
    assert.deepEqual(ids((await frames.next()).value),wanted);
    const researcher = item(await read(member), "agent-researcher");
    const changed = await perform(member, "agents", researcher, "edit", {...opening(researcher,"edit"),description:"Checks work everywhere"});
    assert.equal(changed.status, 200, changed.text);
    for (;;) {
      const {value,done} = await frames.next();
      assert.equal(done,false,"The settings feed ended.");
      if (JSON.stringify(value).includes("Checks work everywhere")) break;
    }
    assert.ok(JSON.stringify(await read(main)).includes("Checks work everywhere"));
  } finally { events.close(); }
});

test("adding a personality refuses a malformed standalone library", async t=>{
  const {computer}=await bench(t);
  const here=await computer("StrictPersonalities");
  mkdirSync(path.join(path.dirname(here.home),".kuvo-code-adding"));
  const file=path.join(here.home,"bots/personalities.json"),kept=JSON.stringify({kuvo:1,personalities:[{id:"custom.saved",name:"Saved",description:"Kept.",updated:1},null],removed:[]});
  write(file,kept);
  const ask=here.connect(await here.start().ready());
  assert.equal((await ask("GET","kuvo/info")).status,200,"The resident must remain usable.");
  const list=await ask("GET","kuvo/personalities");
  assert.equal(list.status,503,list.text);
  const reply=await ask("POST","kuvo/personalities",{name:"Another",description:"New."});
  assert.equal(reply.status,503,reply.text);
  assert.equal(readFileSync(file,"utf8"),kept);
});

test("auto archive age is off by default and follows setup settings on each owner", {timeout:120000}, async t => {
  const {computer, leases} = await bench(t, {agents:true});
  const main = await computer("Archive Studio"), other = await computer("Archive Lab");
  const route = "kuvo/agents/api/kuvo/usage/settings";
  const old = Date.now() - 31 * 86400000;
  main.agents.seed("ses_old", {created:old,updated:old});
  main.agents.seed("ses_pinned", {created:old,updated:old,metadata:{"kuvo.pinned":true}});
  main.agents.seed("ses_recent", {created:Date.now(),updated:Date.now()});
  main.agents.seed("ses_witness", {created:old+20*86400000,updated:old+20*86400000});
  main.agents.seed("ses_unfinished", {created:old,updated:old,messages:[
    {type:"user",text:"Unrecovered turn",time:{created:old}}
  ]});
  main.agents.seed("ses_parent", {created:old,updated:old});
  main.agents.seed("ses_remoteParent", {created:old,updated:old});
  main.agents.seed("ses_child", {created:old,updated:old,metadata:{kuvo:{startedBy:"ses_parent"}}});
  const near = main.connect(await main.start().ready());
  await main.agents.holdTurn("ses_child");
  const setup = await near("GET","kuvo/setup");
  const invite = await near("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Main did not claim a relay lease");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  other.agents.seed("ses_farOld",{created:old,updated:old});
  other.agents.seed("ses_farHelper",{created:old,updated:old,metadata:{kuvo:{startedBy:"ses_remoteParent"}}});
  const far = other.connect(await other.start().ready());
  await other.agents.holdTurn("ses_farHelper");
  await until(async()=>(await near("GET","kuvo/work/background/ses_remoteParent")).json.activity?.sessions
      ?.some(row=>row.session==="ses_farHelper" && row.state==="working"),"Other computer's helper did not appear",20000);
  await until(async()=>(await far("GET","kuvo/work/background/ses_parent")).json.activity?.sessions
      ?.some(row=>row.session==="ses_child" && row.state==="working"),"Main computer's helper did not appear",20000);
  const read = async (call,id)=>(await call("GET","kuvo/sessions/list")).json.sessions?.[id];
  await until(async()=>await read(near,"ses_old") && await read(far,"ses_farOld"),"Both inventories did not appear");
  assert.ok(!(await read(near,"ses_old")).archived);
  assert.equal((await near("GET",route)).json.data.settings.autoArchiveDays ?? null,null);
  assert.equal((await near("GET",route)).json.data.settings.autoArchiveMerged ?? false,false);
  assert.equal((await near("PUT",route,{autoArchiveDays:8})).status,400);
  assert.equal((await near("PUT",route,{autoArchiveMerged:"true"})).status,400);
  assert.equal((await near("PUT",route,{autoArchiveDays:30,autoArchiveMerged:false})).status,200);
  await until(async()=>(await far("GET",route)).json.data.settings.autoArchiveDays===30,"Member did not get preference");
  await until(async()=>(await read(near,"ses_old"))?.archived && (await read(far,"ses_farOld"))?.archived,"Both owners did not archive");
  assert.ok(!(await read(near,"ses_pinned")).archived);
  assert.ok(!(await read(near,"ses_recent")).archived);
  assert.ok(!(await read(near,"ses_unfinished")).archived);
  assert.ok(!(await read(near,"ses_parent")).archived);
  const restored = await near("POST","kuvo/sessions/ses_old/archive",{archived:false});
  assert.equal(restored.status,200,restored.text);
  await until(async()=>!(await read(near,"ses_old"))?.archived,"Restore did not appear");
  const restoredHeader = kept(main,"ses_old");
  // Force another sweep by changing the preference, with a second old session as evidence.
  assert.equal((await near("PUT",route,{autoArchiveDays:7})).status,200);
  await until(async()=>(await read(near,"ses_witness"))?.archived,"Second sweep did not run");
  assert.ok(!(await read(near,"ses_old")).archived);
  assert.deepEqual(kept(main,"ses_old"), restoredHeader, "No write for unchanged eligibility");
  for (const id of ["ses_pinned","ses_recent","ses_unfinished","ses_parent","ses_remoteParent"]) {
    assert.ok(!(await read(near,id)).archived, id+" was archived");
  }
  // Substitute a later, already stale activity stamp for the passage of days.
  const header = kept(main,"ses_old");
  const activity = old + 86400000;
  header.time.activity = activity;
  write(path.join(main.home,"agents","sessions","ses_old","session.json"),JSON.stringify(header));
  await until(async()=>(await read(near,"ses_old"))?.updated===activity,"New activity did not appear");
  assert.equal((await near("PUT",route,{autoArchiveDays:14})).status,200);
  await until(async()=>(await read(near,"ses_old"))?.archived,"New stale activity did not archive");
  await main.agents.finishTurn("ses_child");
  await other.agents.finishTurn("ses_farHelper");
});

// Codex signed in with an API key, and OpenCode's stand-in answering as the engine.
// Returns Codex's settings folder.
function codexWithKey(box) {
  const codex = path.join(box.env.HOME, ".codex");
  Object.assign(box.env, {
    CODEX_HOME: codex, PATH: "/usr/bin:/bin", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_PATH_ONLY: "1",
  });
  const cli = path.join(box.env.HOME, ".local/bin/codex");
  write(cli, "#!/bin/sh\necho 'codex-cli 0.99.0'\n");
  chmodSync(cli, 0o755);
  write(path.join(codex, "auth.json"), JSON.stringify({ OPENAI_API_KEY: "fixture" }));
  standInOpenCode(box, `
    const upstream = http.request({ hostname: "127.0.0.1", port: ${box.engine.record.port},
      method: req.method, path: req.url, headers: req.headers }, reply => {
      res.writeHead(reply.statusCode, reply.headers); reply.pipe(res);
    });
    upstream.on("error", () => res.writeHead(502).end());
    res.on("close", () => upstream.destroy());
    req.pipe(upstream);`);
  return codex;
}
// The line an unconfirmed Codex sign-in shows: what couldn't be checked, then
// only the last known key, never the agent's name or its slot again.
const UNCONFIRMED_CODEX = "Couldn’t check the sign-in · last known: OpenAI API key";

// The native account probe and its name lookup both read Codex's local settings.
// A pipe holds that file read open until the tab has answered. Only the vendor
// programs stand in. The resident serves integration, catalog and the whole tab.
test("Accounts keeps a slow Codex sign-in read-only while other providers stay available", {
  timeout: 30000,
  skip: process.platform === "win32" && "The fixture uses a Unix pipe and executable scripts.",
}, async t => {
  const { computer } = await bench(t);
  const box = await computer("This Mac");
  const codex = codexWithKey(box);
  const record = await box.start().ready();
  const ask = box.connect(record);
  box.engine.integrations = [{ id: "openai", name: "OpenAI", methods: [{ type: "key" }],
    connections: [{ type: "credential", id: "fixture", method: "key" }] }];
  const tab = "kuvo/settings/tabs/accounts";
  const read = async route => {
    const answer = await ask("GET", route);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const agent = "account-agents-codex-cli";
  const provider = "account-engine-openai";
  // Warm provider discovery before checking which rows survive a delayed agent.
  await read("kuvo/sign-in/methods?integration=openai");
  const before = await read(tab);
  const known = row(before.sections[0], agent);
  assert.equal(known.value.state, "signedIn");
  assert.equal(known.title, "OpenAI");
  assert.equal(known.line, "");
  assert.equal(known.value.glyph, "key");
  assert.equal(known.value.chip, "API key");
  const healthy = row(before.sections[0], provider);
  assert.equal(healthy.value.state, "signedIn");
  const config = path.join(codex, "config.toml");
  execFileSync("mkfifo", [config]);
  const held = openSync(config, "r+");
  let frames;
  try {
    const integration = await read("kuvo/agents/api/integration?deferVersions=1");
    const raw = integration.data.find(entry => entry.id === "codex-cli");
    assert.equal(raw.metadata.unchecked, true);
    assert.deepEqual(raw.connections, []);
    const delayed = await read("kuvo/accounts/catalog?layout=rows&deferVersions=1");
    assert.equal(delayed.agentsDown, undefined);
    const entry = delayed.agents.find(entry => entry.id === "codex-cli");
    assert.equal(entry.state, "unchecked");
    assert.deepEqual(entry.actions, []);
    const stream = await openLine(record, "", tab + "/events");
    t.after(() => stream.close());
    frames = stream.frames();
    const pending = (await frames.next()).value;
    assert.equal(pending.retryAfter, 2000);
    const account = row(pending.sections[0], agent);
    assert.deepEqual([known.title, known.value.glyph, known.value.chip], ["OpenAI", "key", "API key"]);
    assert.equal(account.line, UNCONFIRMED_CODEX);
    assert.equal(account.value.state, "unchecked");
    assert.equal(account.tone, "warning");
    assert.deepEqual(account.actions, []);
    const warnings = pending.sections.flatMap(section => section.groups.flatMap(group =>
      group.rows.filter(item => item.tone === "warning").map(item => item.id)));
    assert.deepEqual(warnings, [agent]);
    assert.deepEqual(row(pending.sections[0], provider), healthy);
    assert.ok(row(pending.sections[0], "account-agents-cursor"));
    assert.equal(row(pending.sections[1], "underTenPercent").kind, "switch");
    // The limits route checks this same sign-in. Say what is still pending
    // without a second warning or an instruction to retry it by hand.
    const limits = row(pending.sections[1], "cap-accounts-waiting");
    assert.equal(limits?.title, "Waiting for account limits…");
    assert.notEqual(limits.tone, "warning");
    assert.equal(row(pending.sections[1], "cap-accounts-unavailable"), undefined);
  } finally {
    rmSync(config);
    closeSync(held);
  }
  // Stay on the same open tab. A frame already being read may still be
  // unchecked, but it must never replace the known account with Sign In.
  for await (const after of frames) {
    const recovered = row(after.sections[0], agent);
    assert.deepEqual(row(after.sections[0], provider), healthy);
    if (recovered.value.state === "unchecked") {
      assert.deepEqual(recovered.actions, []);
      continue;
    }
    assert.equal(recovered.value.state, "signedIn");
    assert.equal(recovered.title, known.title);
    assert.notEqual(recovered.tone, "warning");
    assert.deepEqual(recovered.actions, known.actions);
    assert.equal(row(after.sections[1], "cap-accounts-waiting"), undefined);
    return;
  }
  assert.fail("The Accounts feed ended before the sign-in recovered.");
});

// Two computers in one setup. Lab, the member, has the slow Codex sign-in; Studio,
// the main computer, answers its own Accounts as before.
test("a slow Codex sign-in on another computer says what couldn't be checked, once, and recovers", {
  timeout: 120000,
  skip: process.platform === "win32" && "The fixture uses a Unix pipe and executable scripts.",
}, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const codex = codexWithKey(lab);
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const done = await lab.join(invite.json.code);
  assert.equal(done.code, 0, done.log);
  const record = await lab.start().ready();
  const member = lab.connect(record);
  await until(async () => ((await member("GET", "kuvo/setup")).json.computers ?? []).length === 2, "Lab never joined Studio's setup.", 30000);
  const tab = "kuvo/settings/tabs/accounts";
  const read = async (ask, route) => {
    const answer = await ask("GET", route);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const warnings = page => page.sections.flatMap(section => section.groups.flatMap(group =>
    group.rows.filter(item => item.tone === "warning").map(item => item.id)));
  const agent = "account-agents-codex-cli";
  const labBefore = await read(member, tab);
  const known = row(labBefore.sections[0], agent);
  assert.equal(known.value.state, "signedIn");
  const studioBefore = await read(main, tab);
  const config = path.join(codex, "config.toml");
  execFileSync("mkfifo", [config]);
  const held = openSync(config, "r+");
  let frames;
  try {
    const stream = await openLine(record, "", tab + "/events");
    t.after(() => stream.close());
    frames = stream.frames();
    const pending = (await frames.next()).value;
    const account = row(pending.sections[0], agent);
    assert.equal(account.value.state, "unchecked");
    assert.equal(account.line, UNCONFIRMED_CODEX);
    assert.deepEqual(account.actions, []);
    // (Lab may still be reading OpenCode's providers, as it was before.)
    const added = warnings(pending).filter(id => !warnings(labBefore).includes(id));
    assert.deepEqual(added, [agent], "the one new warning is Codex's");
    assert.equal(JSON.stringify(pending).split("Couldn’t check the sign-in").length, 2, "said once");
    // Studio's own Accounts don't take on Lab's delay.
    const studioDuring = await read(main, tab);
    assert.deepEqual(warnings(studioDuring), warnings(studioBefore));
    assert.ok(!JSON.stringify(studioDuring).includes("Couldn’t check the sign-in"));
  } finally {
    rmSync(config);
    closeSync(held);
  }
  for await (const after of frames) {
    const recovered = row(after.sections[0], agent);
    if (recovered.value.state === "unchecked") {
      assert.equal(recovered.line, UNCONFIRMED_CODEX);
      assert.deepEqual(recovered.actions, []);
      continue;
    }
    assert.equal(recovered.value.state, "signedIn");
    assert.equal(recovered.title, known.title);
    assert.deepEqual(recovered.actions, known.actions);
    assert.deepEqual(warnings(after).filter(id => !warnings(labBefore).includes(id)), []);
    return;
  }
  assert.fail("Lab's Accounts feed ended before the sign-in recovered.");
});

test("a whole Accounts tab returns while OpenCode's providers are still being read", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Whole Accounts");
  standInOpenCode(box, `
    const upstream = http.request({ hostname: "127.0.0.1", port: ${box.engine.record.port},
      method: req.method, path: req.url, headers: req.headers }, reply => {
      res.writeHead(reply.statusCode, reply.headers); reply.pipe(res);
    });
    upstream.on("error", () => res.writeHead(502).end());
    res.on("close", () => upstream.destroy());
    req.pipe(upstream);`);
  const resident = box.start();
  const record = await resident.ready();
  const ask = box.connect(record);
  box.engine.integrations = [{ id: "openai", name: "OpenAI", methods: [{ type: "key" }], connections: [] }];
  // Warm the real OpenCode account route first; the next discovery is held open.
  await until(async () => {
    const answer = await ask("GET", "kuvo/accounts/catalog");
    return answer.status === 200 && !answer.json.engineDown;
  }, "OpenCode's account discovery did not answer", 12000);
  let entered, release;
  const requested = new Promise(resolve => { entered = resolve; });
  const finish = new Promise(resolve => { release = resolve; });
  box.engine.holdIntegrationRead = { entered, finish };
  const read = ask("GET", "kuvo/settings/tabs/accounts");
  try {
    await Promise.race([requested, read.then(answer => assert.fail("No provider discovery: " + answer.text))]);
    // No release until the whole tab has returned.
    const answer = await read;
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json.sections.map(s => s.id), ["accounts", "usage"]);
    const accounts = answer.json.sections[0];
    const head = row(accounts, "program-opencode-agent");
    assert.equal(head.tone, "warning");
    assert.ok(!head.actions.some(action => action.id === "signIn"));
    const notices = answer.json.sections[1].groups.find(g => g.id === "notices");
    assert.ok(notices, answer.text);
    const almost = notices.rows.find(row => row.id === "underTenPercent");
    assert.equal(almost.kind, "switch", answer.text);
    assert.equal(typeof almost.value, "boolean", answer.text);
    const toggled = await ask("PATCH", "kuvo/settings/usage", {row: almost.id, was: almost.revision, value: !almost.value});
    assert.equal(toggled.status, 200, toggled.text);
    assert.equal(row(toggled.json, almost.id).value, !almost.value);
  } finally {
    release();
  }
});

/** Every read of OpenCode's providers waits for `release`, then answers what was listed when it
 * asked. `stop` lets later reads through while those already waiting stay held. */
function holdProviders(engine) {
  let entered, finish;
  const asked = new Promise(resolve => { entered = resolve; });
  const finished = new Promise(resolve => { finish = resolve; });
  Object.defineProperty(engine, "holdIntegrationRead", { configurable: true, get: () => ({ entered, finish: finished }), set() {} });
  const stop = () => Object.defineProperty(engine, "holdIntegrationRead", { configurable: true, writable: true, value: null });
  return { asked, stop, release() { stop(); finish(); } };
}

/** A computer whose OpenCode, started for it, answers from its stand-in, its list of providers
 * `delay` ms later, with Accounts read once. */
async function accountsWithProviders(t, computer, name, providers, delay = 0) {
  const box = await computer(name);
  Object.assign(box.env, { PATH: "/usr/bin:/bin", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off" });
  write(path.join(box.home, settingsFile), "{}");
  standInOpenCode(box, `
    setTimeout(() => {
      const upstream = http.request({ hostname: "127.0.0.1", port: ${box.engine.record.port},
        method: req.method, path: req.url, headers: req.headers }, reply => {
        res.writeHead(reply.statusCode, reply.headers); reply.pipe(res);
      });
      upstream.on("error", () => res.writeHead(502).end());
      res.on("close", () => upstream.destroy());
      req.pipe(upstream);
    }, at === "/api/integration" ? ${delay} : 0);`);
  const resident = box.start();
  t.after(() => resident.stop());
  const record = await resident.ready();
  const ask = box.connect(record);
  box.engine.integrations = providers.map(([id, label, signedIn]) => ({ id, name: label, methods: [{ type: "key" }],
    connections: signedIn ? [{ type: "credential", id: "cred_" + id, method: "key" }] : [] }));
  box.engine.credentials = providers.filter(([, , signedIn]) => signedIn).map(([id]) => ({ id: "cred_" + id, integrationID: id, active: true, value: { type: "key" } }));
  const read = async () => {
    const answer = await ask("GET", "kuvo/settings/tabs/accounts");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  await until(async () => {
    const answer = await ask("GET", "kuvo/accounts/catalog");
    return answer.status === 200 && !answer.json.engineDown;
  }, "OpenCode's account discovery did not answer", 20000);
  return { box, record, ask, read };
}
const providerRow = (tab, id) => row(tab.sections[0], "account-engine-" + id);
const providersNotice = tab => row(tab.sections[0], "program-opencode-agent")?.line || undefined;

test("a signed-in OpenCode provider keeps its row after each change and when several read Accounts at once", {
  timeout: 60000,
  skip: process.platform === "win32" && "The stand-in OpenCode is a script, which Windows doesn't run as a program.",
}, async t => {
  const { computer } = await bench(t);
  const { record, ask, read } = await accountsWithProviders(t, computer, "Overlap", [["openai", "OpenAI", true]], 100);
  const before = await read();
  assert.equal(providerRow(before, "openai")?.value.state, "signedIn");
  const lost = [];
  const look = (when, tab) => { if (!providerRow(tab, "openai") || providersNotice(tab)) lost.push(when); };
  for (let i = 0; i < 4; i++) {
    for (const tab of await Promise.all([read(), read(), read()])) look("read at once", tab);
  }
  // The app follows the tab, and asks for it again after each change on it.
  const line = await openLine(record, "", "kuvo/settings/tabs/accounts/events");
  t.after(() => line.close());
  const frames = line.frames();
  look("followed", (await frames.next()).value);
  const following = (async () => { try { for await (const tab of frames) look("followed", tab); } catch {} })();
  for (let i = 0; i < 4; i++) {
    const usage = row((await read()).sections[1], "underTenPercent");
    const changed = await ask("PATCH", "kuvo/settings/usage", { row: usage.id, was: usage.revision, value: !usage.value });
    assert.equal(changed.status, 200, changed.text);
    look("after a change", await read());
  }
  line.close();
  await following;
  assert.deepEqual(lost, []);
});

test("OpenCode's providers being read again stay in their rows, marked, and a sign-out isn't undone by an older read", {
  timeout: 90000,
  skip: process.platform === "win32" && "The stand-in OpenCode is a script, which Windows doesn't run as a program.",
}, async t => {
  const { computer } = await bench(t);
  const studio = await accountsWithProviders(t, computer, "Studio", [["openai", "OpenAI", true], ["xai", "xAI", true]]);
  const lab = await accountsWithProviders(t, computer, "Lab", [["openai", "OpenAI", false]]);
  const held = [];
  const hold = each => { const reading = holdProviders(each.box.engine); held.push(reading); return reading; };
  t.after(() => held.forEach(reading => reading.release()));
  const before = await studio.read();
  const shape = tab => tab.sections[0].groups.map(group => [group.id, group.rows.map(each => each.id)]);
  const unconfirmed = (tab, id) => {
    const [now, was] = [providerRow(tab, id), providerRow(before, id)];
    assert.ok(now, `${id} keeps its row`);
    assert.deepEqual([now.title, now.line], [was.title, was.line]);
    assert.equal(now.busy, "Checking…", "It says it's being read again");
    assert.deepEqual(now.actions, [], "Nothing is offered until it's confirmed");
  };

  // A slow read: the same rows in the same places, each marked. Another computer's are its own.
  const older = hold(studio);
  const slowLab = hold(lab);
  const [pending, pendingLab] = await Promise.all([studio.read(), lab.read()]);
  await older.asked;
  assert.deepEqual(shape(pending), shape(before));
  unconfirmed(pending, "openai");
  unconfirmed(pending, "xai");
  assert.ok(!providerRow(pendingLab, "openai"));
  assert.match(providersNotice(pendingLab) ?? "", /Reading/);
  slowLab.release();

  // Signed out while that read is still held: gone, and its late answer doesn't bring it back.
  older.stop();
  const removed = await studio.ask("POST", "kuvo/accounts/openai/forget", {});
  assert.equal(removed.status, 200, removed.text);
  const after = await studio.read();
  assert.ok(!providerRow(after, "openai"));
  assert.deepEqual(providerRow(after, "xai"), providerRow(before, "xai"));
  older.release();
  const again = hold(studio);
  const later = await studio.read();
  assert.ok(!providerRow(later, "openai"), "The older answer isn't used");
  assert.equal(providersNotice(later), undefined);
  unconfirmed(later, "xai");
  again.release();

  // Signed in again: until that's read, the page says it's reading rather than leave it out.
  studio.box.engine.integrationAction = () => {
    studio.box.engine.integrations.find(each => each.id === "openai").connections = [{ type: "credential", id: "cred_new", method: "key" }];
    return { data: {} };
  };
  const added = await studio.ask("POST", "kuvo/sign-in/action?integration=openai", { action: "addKey", key: "fixture-key" });
  assert.equal(added.status, 200, added.text);
  const last = hold(studio);
  const adding = await studio.read();
  assert.ok(!providerRow(adding, "openai"));
  unconfirmed(adding, "xai");
  assert.match(providersNotice(adding) ?? "", /Reading/);
  last.release();
  const confirmed = await until(async () => {
    const tab = await studio.read();
    return !providersNotice(tab) && !providerRow(tab, "xai")?.busy && tab;
  }, "OpenCode's providers were not read again.", 20000);
  assert.equal(providerRow(confirmed, "openai")?.value.state, "signedIn");
  assert.ok(providerRow(confirmed, "openai").actions.length);
});

test("Models describes the choices, keeps a default and supplies the complete model and thinking label", async t => {
  const { computer } = await bench(t);
  const box = await computer("Model Defaults");
  write(path.join(box.home, settingsFile), "{}\n");
  box.engine.providers = [{ id: "openai", name: "OpenAI" }];
  box.engine.models = [{ providerID: "openai", id: "example", name: "Example Model" }];
  const ask = box.connect(await box.start().ready());
  const tab = await ask("GET", "kuvo/settings/tabs/agents");
  assert.equal(tab.status, 200, tab.text);
  const models = tab.json.sections.find(s => s.id === "models");
  const model = row(models, "new-model");
  assert.ok(model, tab.text);
  assert.equal(model.kind, "choice", tab.text);
  assert.equal(model.words, "The engine’s choice");
  const readThinking = async () => {
    const answer = await ask("GET", "kuvo/settings/new-sessions");
    assert.equal(answer.status, 200, answer.text);
    return row(answer.json, "thinking");
  };
  const thinking = await readThinking();
  const level = await ask("PATCH", "kuvo/settings/new-sessions", {
    row: thinking.id, was: thinking.revision, value: "high"
  });
  assert.equal(level.status, 200, level.text);
  const readModels = async () => {
    const answer = await ask("GET", "kuvo/settings/models");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  assert.equal(row(await readModels(), model.id).words, "The engine’s choice");
  const choice = model.choices.find(c => c.id === "openai/example");
  assert.deepEqual(choice?.model, {providerID: "openai", id: "example"}, tab.text);
  assert.equal(choice.title, "Example Model");
  const changed = await ask("PATCH", "kuvo/settings/models", { row: model.id, was: model.revision, value: choice.id });
  assert.equal(changed.status, 200, changed.text);
  assert.equal(row(changed.json, model.id).words, "Example Model · High");
  assert.equal(row(changed.json, model.id).value, "openai/example");
  assert.equal(row(changed.json, "title-model").words, "The session’s model");
  assert.equal(row(changed.json, "subagent-model").words, "Same as the conversation");
  assert.equal((await ask("GET", "kuvo/config")).json.model, "openai/example");
  const after = await ask("GET", "kuvo/settings/tabs/agents");
  assert.equal(after.status, 200, after.text);
  assert.equal(row(after.json.sections.find(s => s.id === "models"), model.id).words, "Example Model · High");
  const automatic = await ask("PATCH", "kuvo/settings/new-sessions", {
    row: thinking.id, was: (await readThinking()).revision, value: "automatic"
  });
  assert.equal(automatic.status, 200, automatic.text);
  assert.equal(row(await readModels(), model.id).words, "Example Model");
  const cleared = await ask("PATCH", "kuvo/settings/models", {
    row: model.id, was: row(changed.json, model.id).revision, value: "automatic"
  });
  assert.equal(cleared.status, 200, cleared.text);
  assert.equal(row(cleared.json, model.id).words, "The engine’s choice");
});
