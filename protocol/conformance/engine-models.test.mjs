// Read OpenCode model readiness through a real resident with a local engine fixture.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, relayAddress, request, until, write } from "./adapter.mjs";
import { bench, namedBeta } from "./bench.mjs";
import { announcedAgents } from "./peer-fixture.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";
import { sessionOf } from "./engine.mjs";
import { seedAcpSession } from "./acp.mjs";
import { stopPids } from "./claude.mjs";
import { openCodeEnv, openCodeProgram, PLUGIN_RAN } from "./opencode-model.mjs";

// The computer's own OpenCode (#5540), found on its PATH as Kuvo finds it: a stand-in program, not
// an OpenCode binary or a sign-in. It says it's 2.2.6 and answers the box's checks of its commands
// and HTTP surface (run with an in-memory database) by itself; started as the box's server, it
// forwards every request to this computer's deterministic HTTP engine stand-in.
function installModelServer(here) {
  const root = path.dirname(here.env.HOME);
  const program = openCodeProgram(root, here.home);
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
  ${PLUGIN_RAN}
  const upstream = http.request({ hostname: "127.0.0.1", port: ${here.engine.record.port},
    method: req.method, path: req.url, headers: req.headers }, reply => {
    res.writeHead(reply.statusCode, reply.headers);
    reply.pipe(res);
    res.on("close", () => reply.destroy());
  });
  upstream.on("error", () => res.destroy());
  req.pipe(upstream);
  res.on("close", () => upstream.destroy());
}).listen(port, "127.0.0.1");
`, { mode: 0o755 });
  // (Its update checks ask a registry that isn't there, not npm's.)
  Object.assign(here.env, openCodeEnv(root, here.env), { KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" });
}
// (Windows runs a program, not a script, as the computer's OpenCode.)
const noScripts = process.platform === "win32" && "The stand-in OpenCode is a script, which Windows doesn't run as a program.";
async function modelsBench(t) {
  // Before the bench clears its scratch home, stop only the process it records
  // from the executable this fixture installed. A resident can leave a server alive.
  const servers = [];
  t.after(async () => {
    for (const here of servers) {
      const file = path.join(here.home, "run/agents/opencode/server.json");
      if (fs.existsSync(file)) await stopPids([readJSON(file).pid]);
    }
  });
  const base = await bench(t);
  return {
    ...base,
    async computer(...args) {
      const here = await base.computer(...args);
      installModelServer(here);
      servers.push(here);
      const start = here.start;
      here.start = (...args) => {
        const proc = start(...args);
        const ready = proc.ready.bind(proc);
        let started;
        proc.ready = () => started ??= (async () => {
          const record = await ready();
          const answer = await request(record, "POST", "kuvo/engine/start", {});
          assert.equal(answer.status, 202, answer.text);
          await until(() => here.engine.subscribers() > 0, () => "Managed OpenCode didn't start: " + proc.log(), 15000);
          return record;
        })();
        return proc;
      };
      // Retired engine sessions live only in the server fixture; readiness and picker
      // scope now look up the actual agent-backed header.
      return here;
    },
  };
}

test("a model starred on a member is signed by the main and appears in both pickers", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Stars Main");
  const other = await computer("Stars Member");
  const kept = { providerID: "opencode", id: "already-starred" };
  const newStar = { providerID: "opencode-go", id: "deepseek-v4.1-flash" };
  const route = "kuvo/models/starred";
  const desktop = { "x-kuvo-from": "app" };
  write(path.join(main.home, "box/models.json"), JSON.stringify({ starred: [kept] }));
  const holder = main.connect(await main.start().ready());
  const setup = await holder("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const code = await holder("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main computer did not take the relay lease.");
  const joined = await other.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = other.connect(await other.start().ready());
  const view = await member("GET", "kuvo/setup");
  assert.equal(view.json.you.role, "member", view.text);
  const mainFeatures = (await holder("GET", "kuvo/info")).json.features;
  if (mainFeatures.includes("data.ownership")) {
    await until(() => {
      try {
        return announcedAgents(other.home)[setup.json.you.key]?.features?.includes("data.ownership");
      } catch { return false; }
    }, "The member did not receive the main computer's forwarding capability.");
  }
  await until(async () => (await member("GET", route)).json?.starred?.some(star => star.id === kept.id),
    "The member did not receive the shared stars before changing them.");
  const starred = await member("POST", route, { ...newStar, starred: true }, desktop);
  assert.equal(starred.status, 200, starred.text);
  assert.deepEqual(starred.json.starred, [kept, newStar]);
  assert.deepEqual((await holder("GET", route)).json.starred, [kept, newStar]);
  await until(async () => {
    const result = await member("GET", "kuvo/models/offered");
    return result.json?.starred?.some(star => star.id === newStar.id);
  }, "The member's picker did not receive the accepted stars.", 20000, 100);
  const removed = await holder("POST", route, { ...kept, starred: false }, desktop);
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual(removed.json.starred, [newStar]);
  const followed = await until(async () => {
    const result = await member("GET", route);
    return result.json?.starred?.length === 1 && result.json.starred;
  }, "The member kept a removed star.", 20000, 100);
  assert.deepEqual(followed, [newStar]);

  const copied = { providerID: "opencode-go", id: "historical-copy" };
  const later = { providerID: "opencode", id: "new-local-copy" };
  write(path.join(other.home, "box/models.json"), JSON.stringify({ starred: [copied] }));
  write(path.join(main.home, "box/models.json"), JSON.stringify({ starred: [kept, later] }));
  const received = await until(async () => {
    const result = await member("GET", route);
    return result.json?.starred?.length >= 3 && result.json.starred;
  }, "The main did not merge the computers' own stars.", 40000, 150);
  assert.deepEqual(new Set(received.map(star => star.id)), new Set([newStar.id, copied.id, later.id]));
  assert.deepEqual((await holder("GET", route)).json.starred, received);
});

test("model speeds and standalone stars share one file and survive a restart", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("engine-model-preferences");
  const stars = "kuvo/models/starred";
  const speed = "kuvo/models/speed";
  const one = { providerID: "anthropic", id: "one" };
  const two = { providerID: "codex-cli@work", id: "two" };
  // Keep the machine standalone while the SSH enrollment fixture holds the account reservation.
  fs.mkdirSync(path.join(path.dirname(here.home), ".kuvo-code-adding"));
  const file = path.join(here.home, "box", "models.json");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ starred: [one, one], speeds: { "codex-cli": "priority" }, other: 42 }));
  const first = here.start();
  const record = await first.ready();
  assert.deepEqual((await request(record, "GET", stars)).json, { starred: [one] });
  assert.deepEqual((await request(record, "POST", stars, { ...two, starred: true })).json, { starred: [one, two] });
  assert.deepEqual((await request(record, "POST", stars, { ...one, starred: true })).json, { starred: [one, two] });
  assert.equal((await request(record, "POST", speed, { providerID: two.providerID, speed: "fast mode" })).status, 400);
  assert.deepEqual((await request(record, "POST", speed, { providerID: two.providerID, speed: "priority" })).json,
    { providerID: two.providerID, speed: "priority" });
  await first.stop();
  const restarted = await here.start().ready();
  assert.deepEqual((await request(restarted, "GET", stars)).json, { starred: [one, two] });
  assert.deepEqual((await request(restarted, "POST", stars, { ...one, starred: false })).json, { starred: [two] });
  assert.deepEqual((await request(restarted, "POST", speed, { providerID: two.providerID, speed: null })).json,
    { providerID: two.providerID, speed: null });
  assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf8")), {
    starred: [two], speeds: { "codex-cli": "priority", [two.providerID]: null }, other: 42,
  });
});

// The box answers for its integrated coding agents even with no signed-in accounts.
async function agentKnowledge(record) {
  const info = await request(record, "GET", "kuvo/info");
  assert.equal(info.status, 200, info.text);
  const known = info.json.features.includes("agents.accounts");
  return { known, fields: known ? { generations: {} } : {} };
}

const reference = (providerID, id) => ({ providerID, id });
const session = (here, id, model, directory = here.home) => {
  seedAcpSession(here.home, id, model?.providerID ?? "opencode", { model: model?.id, directory, variant: model?.variant });
  // A saved header with no model is not a missing session. The native
  // readiness route leaves it unknown, rather than guessing the engine's default.
  if (!model) {
    const file = path.join(here.home, "agents/sessions", id, "session.json");
    const header = readJSON(file);
    delete header.model;
    write(file, JSON.stringify(header));
  }
  return { ...sessionOf({ id, directory }), ...(model && { model }) };
};

test("the model picker offers models that run and chooses a supported starting model", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-picker");
  const ready = reference("opencode", "one");
  const retired = reference("opencode", "old");
  const signedOut = reference("openai", "signed-out");
  here.engine.providers.push({ id: "opencode" });
  here.engine.models.push(
    { ...ready, name: "One Free", aliases: ["latest"], variants: [{ id: "low" }, { id: "high" }] },
    { ...retired, name: "Old", status: "deprecated", time: { released: 2 } },
    { ...signedOut, name: "Sign in" },
  );
  here.engine.integrations.push(
    { id: "opencode", name: "OpenCode Zen", methods: [{ type: "key" }], connections: [] },
    { id: "openai", name: "OpenAI", methods: [{ type: "key" }], connections: [] },
  );
  here.engine.defaultModel = retired;
  here.engine.sessions.push(session(here, "ses_picker", ready));
  const record = await here.start().ready();
  const route = "kuvo/models/offered";
  const answer = await request(record, "GET", route + "?provider=opencode&model=latest&variant=high");
  assert.equal(answer.status, 200, answer.text);
  const offered = [
    { ...retired, name: "Old", side: "engine", aliases: [], efforts: [], retiring: true },
    { ...ready, name: "One Free", side: "engine", aliases: ["latest"], efforts: ["low", "high"], free: true },
  ];
  const agents = await agentKnowledge(record);
  assert.deepEqual(answer.json, {
    models: offered, providers: [{ id: "opencode", name: "OpenCode Zen",
      group: { id: "opencode", name: "OpenCode", heading: "OpenCode Zen · through OpenCode" } }], starred: [],
    ...agents.fields, known: { engine: true, agents: agents.known }, starting: { ...ready, variant: "high" },
  });
  const defaults = await request(record, "GET", route + "?for=defaults");
  assert.equal(defaults.status, 200, defaults.text);
  assert.deepEqual(defaults.json.models, [offered[1]]);
  assert.equal(defaults.json.starting, null);
  assert.equal(defaults.json.scoped, true);
  const scoped = await request(record, "GET", route + "?session=ses_picker");
  assert.deepEqual(scoped.json.models, offered);
  assert.equal(scoped.json.scoped, true);
  assert.equal(scoped.json.note, undefined, "OpenCode is itself a coding agent.");
});

test("the picker distinguishes free access from zero pricing and supplies an unnamed provider’s id", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-free");
  const stock = [
    { providerID: "github-copilot", id: "mini", name: "Mini", cost: { input: 0, output: 0 } },
    { providerID: "anthropic", id: "opus", name: "Opus", cost: { input: 5, output: 25 } },
    { providerID: "opencode", id: "zen", name: "Zen", cost: { input: 0, output: 0 } },
    { providerID: "private-gateway", id: "local", name: "Local" },
  ];
  here.engine.models.push(...stock);
  here.engine.providers.push(...stock.filter(model => model.providerID !== "opencode").map(model => ({ id: model.providerID })));
  here.engine.integrations.push(
    { id: "anthropic", name: "Anthropic", methods: [{ type: "key" }], connections: [{}] },
    { id: "github-copilot", name: "GitHub Copilot", methods: [{ type: "oauth" }], connections: [{}] },
    { id: "opencode", name: "OpenCode Zen", methods: [{ type: "key" }], connections: [] },
  );
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the resident to follow model updates");
  const offered = () => request(record, "GET", "kuvo/models/offered");
  const answer = await offered();
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json.models.map(model => [model.providerID, model.id, model.free ?? false]),
    stock.map(model => [model.providerID, model.id, model.providerID === "opencode"]));
  assert.deepEqual(answer.json.providers, [
    { id: "github-copilot", name: "GitHub Copilot" }, { id: "anthropic", name: "Anthropic" },
    { id: "opencode", name: "OpenCode Zen" }, { id: "private-gateway", name: "private-gateway" },
  ].map(provider => ({ ...provider, group: { id: "opencode", name: "OpenCode", heading: `${provider.name} · through OpenCode` } })));
  here.engine.models.length = 0;
  here.engine.models.push({ providerID: "unavailable", id: "only", name: "Unavailable" });
  here.engine.integrations.push({ id: "unavailable", methods: [{ type: "key" }], connections: [] });
  here.engine.emit({ type: "model.updated", data: {} });
  let empty;
  await until(async () => {
    empty = await offered();
    return empty.json?.models?.length === 0;
  }, "the catalog without a runnable model to replace the saved models");
  const agents = await agentKnowledge(record);
  assert.deepEqual(empty.json, { ...agents.fields, known: { engine: true, agents: agents.known }, models: [],
    providers: [], starred: [], starting: null,
    startChoice: { label: "Choose a Model", refusal: "Choose a model to send it." } });
});

test("the picker falls back from a signed-out default and says none when nothing runs", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-picker-fallback");
  const chosen = reference("github-copilot", "chosen");
  const ready = reference("local", "ready");
  here.engine.integrations.push({ id: "github-copilot", name: "GitHub Copilot", connections: [], methods: [{ type: "oauth", id: "device" }] });
  here.engine.providers.push({ id: "local" });
  here.engine.models.push({ ...chosen, name: "Signed out" }, { ...ready, name: "Ready" });
  here.engine.defaultModel = chosen;
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the picker to follow provider changes");
  const picker = async () => {
    const answer = await request(record, "GET", "kuvo/models/offered");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  assert.deepEqual((await picker()).starting, ready);
  here.engine.defaultModel = null;
  here.engine.emit({ type: "provider.updated", data: {} });
  assert.deepEqual((await picker()).starting, ready);
  here.engine.models.pop();
  here.engine.emit({ type: "provider.updated", data: {} });
  const empty = await until(async () => {
    const answer = await picker();
    return answer.models.length === 0 && answer;
  }, "the unavailable provider to leave the picker");
  assert.deepEqual(empty.models, []);
  assert.equal(empty.starting, null);
});

test("catalog reads are reused until a credential change publishes the new picker", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-cache");
  const first = { ...reference("anthropic", "first"), name: "First" };
  const go = { ...reference("opencode-go", "go"), name: "Go" };
  here.engine.providers.push({ id: "anthropic" });
  here.engine.models.push(first, go);
  here.engine.integrations.push(
    { id: "anthropic", name: "Anthropic", methods: [{ type: "key" }], connections: [{}] },
    { id: "opencode-go", name: "OpenCode Go", methods: [{ type: "key" }], connections: [] },
  );
  here.engine.sessions.push({
    ...session(here, "ses_providerBot", first),
    metadata: { kuvo: { bot: "bot_provider" } },
  });
  seedAcpSession(here.home, "ses_providerBot", first.providerID, {
    model: first.id, metadata: { kuvo: { bot: "bot_provider" } },
  });
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "The box did not subscribe to catalog changes.");
  const read = async (refresh = false) => {
    const answer = await request(record, "GET", "kuvo/models/offered" + (refresh ? "?refresh=1" : ""));
    assert.equal(answer.status, 200, answer.text);
    return answer.json.models.map(model => model.id);
  };
  const reads = () => here.engine.asked.filter(call => call.path === "/api/model").length;
  assert.deepEqual(await read(), ["first"]);
  const firstReads = reads();
  assert.deepEqual(await read(), ["first"]);
  assert.equal(reads(), firstReads);
  assert.deepEqual(await read(true), ["first"]);
  const reopenReads = reads();
  assert.equal(reopenReads, firstReads + 1);
  assert.deepEqual(await read(true), ["first"]);
  assert.equal(reads(), reopenReads);

  here.engine.providers.push({ id: "opencode-go" });
  here.engine.integrations[1].connections.push({});
  here.engine.emit({ type: "credential.updated", data: {} });
  await until(async () => (await read(true)).join() === "first,go", "The refreshed credentials did not reach the picker.");
  const bot = await request(record, "GET", "kuvo/models/offered?session=ses_providerBot");
  assert.equal(bot.status, 200, bot.text);
  assert.equal(bot.json.scoped, true);
  assert.deepEqual(bot.json.models.map(model => model.id), ["first", "go"]);
  assert.equal(bot.json.note, undefined, "The native conversation is on a coding agent.");
  here.engine.providers.pop();
  here.engine.integrations[1].connections.length = 0;
  here.engine.emit({ type: "credential.switched", data: {} });
  await until(async () => (await read()).join() === "first", "The picker kept the signed-out credentials.");
});

test("the engine's catalog distinguishes a working model, an account key and no default", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-models");
  const free = reference("opencode", "free");
  const needsKey = reference("openai", "example");
  here.engine.providers.push({ id: "opencode" });
  here.engine.models.push({ ...free, name: "Free" }, { ...needsKey, name: "Example" });
  here.engine.integrations.push({
    id: "openai", name: "OpenAI", connections: [],
    methods: [{ type: "oauth", id: "chatgpt-device" }, { type: "key", id: "api" }],
  });
  here.engine.sessions.push(session(here, "ses_free", free), session(here, "ses_key", needsKey), session(here, "ses_choose"));
  const record = await here.start().ready();
  const response = await request(record, "GET", "kuvo/sessions/models?sessions=ses_free,ses_key,ses_choose,ses_missing");
  assert.equal(response.status, 200, response.text);
  assert.deepEqual(response.json.sessions, {
    ses_free: { model: free, name: "Free", runs: true, effectiveEffort: "default", provider: "opencode" },
    ses_key: { model: needsKey, name: "Example", runs: false, missing: "key", provider: "codex", account: { id: "openai", name: "OpenAI" },
      needs: { first: "key", side: "engine", why: "never", account: { id: "openai", name: "OpenAI", shortName: "OpenAI" },
        words: "OpenAI isn’t signed in on {computer} yet." },
      plan: { name: "ChatGPT", agent: "Codex", provider: "codex-cli" },
      refusal: "Example needs an OpenAI key: add one, or choose another model (with a ChatGPT plan, one under Codex).",
      action: { do: "addKey", label: "Add Key", help: "Add an OpenAI key (with a ChatGPT plan, choose a model under Codex instead)" } },
  });
  // A current agent conversation cannot be created with no model; the
  // comparable Choose Model refusal comes when creating it.
  const existing = await request(record, "GET", "kuvo/sessions/ses_choose/location");
  assert.equal(existing.status, 200, existing.text);
  assert.equal(existing.json.place, "agents");
  const choose = await request(record, "POST", "kuvo/sessions", { folder: here.home });
  assert.equal(choose.status, 409, choose.text);
  assert.equal(choose.json.message, "Choose a model to start a session.");
});

test("only known folders use a project’s models, and session readiness uses its own folder", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-folders");
  const project = path.join(here.home, "project");
  const worktree = path.join(here.home, "tree");
  const chat = path.join(here.home, "chat");
  const stranger = path.join(here.home, "stranger");
  // (Models of a folder's own come from the OpenCode settings in it.)
  for (const folder of [project, worktree, chat, stranger]) write(path.join(folder, "opencode.json"), "{}");
  const plain = reference("anthropic", "base");
  here.engine.providers.push({ id: plain.providerID });
  here.engine.models.push({ ...plain, name: "Base" });
  here.engine.defaultModel = plain;
  const names = [[project, "project"], [worktree, "worktree"], [chat, "chat"], [stranger, "stranger"]];
  here.engine.catalogs = new Map(names.map(([folder, name]) => {
    const model = reference("own-" + name, "local");
    return [folder, { models: [{ ...model, name }], providers: [{ id: model.providerID }], defaultModel: model }];
  }));
  const projects = (directory, removed = false) => write(path.join(here.home, "box", "projects.json"),
    JSON.stringify({ projects: [{ directory, folders: [], removed }] }));
  projects(project + "/");
  write(path.join(here.home, "box", "worktrees.json"),
    JSON.stringify({ worktrees: [{ project, root: worktree, folder: worktree, branch: "kuvo/fixture" }] }));
  here.engine.sessions.push(session(here, "ses_folder", reference("own-chat", "local"), chat));
  const record = await here.start().ready();
  const picker = folder => request(record, "GET", "kuvo/models/offered" +
    (folder ? "?folder=" + encodeURIComponent(folder.replaceAll("\\", "/")) : ""));
  const assertStarting = async (folder, model) => {
    const reply = await picker(folder);
    assert.equal(reply.status, 200, reply.text);
    assert.deepEqual(reply.json.starting, model, folder);
    assert.equal(reply.json.models.length, 1);
    assert.equal(reply.json.models[0].providerID, model.providerID, folder);
  };
  await assertStarting(project, reference("own-project", "local"));
  await assertStarting(worktree, reference("own-worktree", "local"));
  const ready = await request(record, "GET", "kuvo/sessions/models?sessions=ses_folder");
  assert.equal(ready.status, 200, ready.text);
  assert.deepEqual(ready.json.sessions, { ses_folder: { model: reference("own-chat", "local"), name: "chat", runs: true, effectiveEffort: "default" } });
  await until(async () => (await picker(chat)).json?.starting?.providerID === "own-chat", "the session folder to join the picker");
  for (const folder of [null, stranger, "relative/folder", path.join(here.home, "missing")]) await assertStarting(folder, plain);
  projects(project, true);
  await assertStarting(project, plain);
});

test("session readiness retries a default the engine could not answer", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-default-temporary");
  const model = reference("anthropic", "base");
  here.engine.providers.push({ id: model.providerID });
  here.engine.models.push({ ...model, name: "Base" });
  here.engine.defaultUnavailable = true;
  here.engine.sessions.push(session(here, "ses_default"), session(here, "ses_explicit", model));
  const record = await here.start().ready();
  const picker = await request(record, "GET", "kuvo/models/offered");
  assert.equal(picker.status, 200, picker.text);
  assert.equal(Object.hasOwn(picker.json, "starting"), false);
  assert.equal((await request(record, "GET", "kuvo/sessions/models")).status, 400);
  assert.equal((await request(record, "POST", "kuvo/sessions/models?sessions=ses_explicit", {})).status, 405);
  const read = async () => {
    const reply = await request(record, "GET", "kuvo/sessions/models?sessions=ses_default,ses_explicit");
    assert.equal(reply.status, 200, reply.text);
    return reply.json.sessions;
  };
  const ready = { model, name: "Base", runs: true, effectiveEffort: "default", provider: "claude" };
  assert.deepEqual(await read(), { ses_explicit: ready });
  here.engine.defaultUnavailable = false;
  here.engine.defaultModel = model;
  const settled = await until(async () => {
    const result = await request(record, "GET", "kuvo/models/offered?refresh=1");
    return result.json?.starting?.id === model.id && result;
  }, "The OpenCode default to become available.");
  assert.deepEqual(settled.json.starting, model);
  assert.deepEqual(await read(), { ses_explicit: ready });
  const existing = await request(record, "GET", "kuvo/sessions/ses_default/location");
  assert.equal(existing.status, 200, existing.text);
  assert.equal(existing.json.place, "agents");
});

test("an unloaded model catalog leaves session readiness and the picker start unknown", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("unloaded-model-catalog");
  const model = reference("local", "one");
  const unlisted = reference("own-project", "private");
  const signingIn = reference("example-remote", "listedSoon");
  here.engine.sessions.push(session(here, "ses_loading", model), session(here, "ses_default"),
    session(here, "ses_projectOnly", unlisted), session(here, "ses_providerLoading", signingIn));
  const record = await here.start().ready();
  const readiness = () => request(record, "GET",
    "kuvo/sessions/models?sessions=ses_loading,ses_default,ses_missing,ses_projectOnly,ses_providerLoading");
  const offered = () => request(record, "GET", "kuvo/models/offered");
  await until(() => here.engine.subscribers() > 0, "the resident to follow the engine catalog");
  const first = await readiness();
  assert.equal(first.status, 200, first.text);
  assert.deepEqual(first.json.sessions, {});
  const picker = await offered();
  const agents = await agentKnowledge(record);
  assert.deepEqual(picker.json.known, { engine: false, agents: agents.known });
  assert.deepEqual(Object.hasOwn(picker.json, "generations") ? { generations: picker.json.generations } : {}, agents.fields);
  assert.equal(Object.hasOwn(picker.json, "starting"), false);
  assert.equal((await request(record, "POST", "kuvo/models/offered", {})).status, 405);
  here.engine.integrations.push({ id: signingIn.providerID, name: "Example", connections: [{ id: "signed-in" }], methods: [{ type: "oauth" }] });
  here.engine.emit({ type: "provider.updated", data: {} });
  assert.equal((await offered()).json.known.engine, false, "A connected provider can still be loading its models.");
  here.engine.providers.push({ id: "local" }, { id: signingIn.providerID });
  here.engine.emit({ type: "provider.updated", data: {} });
  assert.deepEqual((await readiness()).json.sessions, {});
  here.engine.models.push({ ...model, name: "Ready" });
  here.engine.defaultModel = model;
  here.engine.emit({ type: "provider.updated", data: {} });
  const settled = await until(async () => {
    const state = await readiness();
    return state.json?.sessions?.ses_loading?.runs && state.json.sessions;
  }, "the provider and model to be known");
  assert.deepEqual(settled, {
    ses_loading: { model, name: "Ready", runs: true, effectiveEffort: "default" },
  });
  assert.deepEqual((await offered()).json.starting, model);
});

test("session readiness distinguishes sign-in, project credentials, and a model turned off", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-credentials");
  const openai = reference("openai", "main");
  const copilot = reference("github-copilot", "base");
  const grok = reference("xai", "grok-main");
  const free = reference("opencode", "free");
  const zenPaid = reference("opencode", "paid");
  const local = reference("ollama", "default");
  const disabled = reference("ollama", "previous");
  here.engine.providers.push({ id: "opencode" });
  here.engine.models.push(
    { ...openai, name: "Main" }, { ...copilot, name: "Base" }, { ...grok, name: "Grok 4.7" }, { ...free, name: "Free" },
    { ...local, name: "Local" }, { ...disabled, name: "Previous", enabled: false },
  );
  here.engine.integrations.push(
    { id: "openai", name: "OpenAI", connections: [], methods: [{ type: "key" }] },
    { id: "github-copilot", name: "GitHub Copilot", connections: [], methods: [{ type: "oauth", id: "device" }] },
    { id: "xai", name: "xAI", connections: [], methods: [{ type: "key" }, { type: "oauth", id: "device" }] },
    { id: "opencode", name: "OpenCode Zen", connections: [], methods: [{ type: "key" }, { type: "oauth", id: "device" }] },
    { id: "ollama", name: "Ollama", methods: [] },
  );
  const entries = [[openai, "key"], [copilot, "signIn"], [grok, "grokSignIn"], [free, "free"], [zenPaid, "paid"],
    [local, "local"], [disabled, "disabled"]];
  here.engine.sessions.push(...entries.map(([model, id]) => session(here, "ses_" + id, model)));
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the resident to follow accounts");
  const read = async () => {
    const reply = await request(record, "GET", "kuvo/sessions/models?sessions=" + entries.map(([, id]) => "ses_" + id).join(","));
    assert.equal(reply.status, 200, reply.text);
    return reply.json.sessions;
  };
  const start = await read();
  for (const state of Object.values(start)) {
    assert.doesNotMatch(JSON.stringify({ refusal: state.refusal, action: state.action }), /Settings|›| on your | on Studio/);
  }
  assert.equal(start.ses_key.missing, "key");
  assert.equal(start.ses_key.plan.agent, "Codex");
  assert.deepEqual(start.ses_signIn, {
    model: copilot, name: "Base", runs: false, missing: "signIn", provider: "copilot",
    account: { id: "github-copilot", name: "GitHub Copilot" },
    needs: { first: "signIn", side: "engine", why: "never", account: { id: "github-copilot", name: "GitHub Copilot", shortName: "GitHub Copilot" },
      words: "GitHub Copilot isn’t signed in on {computer} yet." },
    refusal: "Base needs a sign-in to GitHub Copilot: sign in, or choose another model.",
    action: { do: "signIn", label: "Sign In", help: "Sign in to GitHub Copilot" },
  });
  assert.equal(start.ses_grokSignIn.refusal, "Grok 4.7 needs a sign-in to xAI: sign in, or choose another model.");
  assert.equal(start.ses_grokSignIn.action.do, "signIn");
  assert.equal(start.ses_paid.missing, "signIn");
  assert.deepEqual(start.ses_free, { model: free, name: "Free", runs: true, effectiveEffort: "default", provider: "opencode" });
  assert.deepEqual(start.ses_local, { model: local, name: "Local", runs: true, effectiveEffort: "default", provider: "ollama" });
  assert.equal(start.ses_disabled.missing, "gone");
  assert.equal(start.ses_disabled.refusal, "Previous is no longer among Ollama’s models: choose another model.");

  here.engine.providers.push({ id: "openai" });
  here.engine.models.push({ ...zenPaid, name: "Zen Paid" });
  here.engine.emit({ type: "provider.updated", data: {} });
  await until(async () => (await read()).ses_key?.runs, "the engine’s own credentials to reach the picker");
  const next = await read();
  assert.deepEqual(next.ses_key, { model: openai, name: "Main", runs: true, effectiveEffort: "default", provider: "codex" });
  assert.deepEqual(next.ses_paid, { model: zenPaid, name: "Zen Paid", runs: true, effectiveEffort: "default", provider: "opencode" });
  const picker = await request(record, "GET", "kuvo/models/offered?provider=openai&model=main");
  assert.ok(picker.json.models.some(model => model.providerID === "openai" && model.id === "main"));
  assert.deepEqual(picker.json.starting, openai);
});

test("a model removed from a catalog keeps the name the box last knew", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-name");
  const known = reference("local", "one");
  const other = reference("local", "two");
  here.engine.providers.push({ id: "local" });
  here.engine.models.push({ ...known, name: "Model One" }, { ...other, name: "Model Two" });
  here.engine.sessions.push(session(here, "ses_named", known), session(here, "ses_newName", other));
  const first = here.start();
  const route = "kuvo/sessions/models?sessions=ses_named";
  const before = await request(await first.ready(), "GET", route);
  assert.deepEqual(before.json.sessions.ses_named, { model: known, name: "Model One", runs: true, effectiveEffort: "default" });
  const file = path.join(here.home, "box/model-names.json");
  await until(() => fs.existsSync(file), "the name to be retained");
  const kept = [
    ...Array.from({ length: 1999 }, (_, at) => ["other-provider", `id-${at}`, `Older name ${at}`]),
    [known.providerID, known.id, "Model One"],
  ];
  fs.writeFileSync(file, JSON.stringify({ names: kept }));
  const added = await request(await first.ready(), "GET", "kuvo/sessions/models?sessions=ses_newName");
  assert.deepEqual(added.json.sessions.ses_newName, { model: other, name: "Model Two", runs: true, effectiveEffort: "default" });
  const retained = await until(() => {
    const { names } = JSON.parse(fs.readFileSync(file));
    return names.at(-1)?.[2] === "Model Two" && names;
  }, "the name index did not retain the second name", 15000, 50);
  assert.equal(retained.length, 2000);
  assert.deepEqual(retained.slice(0, 2), kept.slice(1, 3));
  await first.stop();
  here.engine.models.shift();
  const after = await request(await here.start().ready(), "GET", route);
  assert.deepEqual(after.json.sessions.ses_named, {
    model: known, runs: false, missing: "gone", choose: true,
    refusal: "Model One is no longer available: choose another model.",
    action: { do: "choose", label: "Choose a Model", help: "Choose another model" },
  });
});

test("a model missing from a signed-in provider is marked gone while later models remain available", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("signed-in-gone-model");
  const gone = reference("anthropic", "ended");
  const replacement = reference("anthropic", "replacement");
  here.engine.providers.push({ id: "anthropic" });
  here.engine.integrations.push({ id: "anthropic", name: "Anthropic", connections: [{}], methods: [{ type: "key" }] });
  here.engine.models.push({ ...replacement, name: "Replacement" });
  here.engine.defaultModel = replacement;
  here.engine.sessions.push(session(here, "ses_gone", gone));
  const record = await here.start().ready();
  const result = await request(record, "GET", "kuvo/sessions/models?sessions=ses_gone");
  assert.equal(result.status, 200, result.text);
  assert.deepEqual(result.json.sessions.ses_gone, {
    model: gone, runs: false, missing: "gone", account: { id: "anthropic", name: "Anthropic" }, provider: "claude",
    refusal: "ended is no longer among Anthropic’s models: choose another model.", choose: true,
    action: { do: "choose", label: "Choose a Model", help: "Choose another model" },
  });
  const fallback = await request(record, "GET", "kuvo/models/offered?provider=anthropic&model=ended");
  assert.deepEqual(fallback.json.starting, replacement);
  await until(() => here.engine.subscribers() > 0, "the resident to follow the catalog");
  here.engine.models.push({ ...gone, name: "Previous model" });
  here.engine.emit({ type: "provider.updated", data: {} });
  const readiness = async () => (await request(record, "GET", "kuvo/sessions/models?sessions=ses_gone")).json?.sessions?.ses_gone;
  await until(async () => (await readiness())?.runs, "the model name to be remembered");
  here.engine.models.pop();
  here.engine.emit({ type: "provider.updated", data: {} });
  const changed = await until(async () => {
    const state = await readiness();
    return state?.missing === "gone" && state;
  }, "the removed model to be marked again");
  assert.equal(changed.refusal, "Previous model is no longer among Anthropic’s models: choose another model.");
});

test("provider refresh holds folders with active work and settles them after the work ends", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-refresh");
  const quiet = path.join(here.home, "quiet");
  // (A command OpenCode runs there holds it: the app's terminals are the box's own since 4.7c, and
  // closing an OpenCode project leaves them be.)
  const busy = path.join(here.home, "busy");
  here.engine.open.add(quiet).add(busy);
  here.engine.shells = [{ id: "shl_busy", folder: busy, status: "running", command: "sleep 60" }];
  for (const id of ["gitlab", "github-copilot"]) {
    here.engine.providers.push({ id });
    here.engine.integrations.push({ id, methods: [], connections: [] });
  }
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the box to follow engine work");
  const refreshable = await request(record, "GET", "kuvo/accounts/refreshable");
  assert.deepEqual(refreshable.json, { providers: ["digitalocean", "github-copilot", "gitlab", "modal", "opencode"] });
  const shared = await request(record, "POST", "kuvo/accounts/github-copilot/refresh");
  assert.equal(shared.status, 409, shared.text);
  assert.match(shared.json.message, /within twenty minutes/);
  assert.deepEqual(here.engine.closed, []);
  const local = await request(record, "POST", "kuvo/accounts/gitlab/refresh");
  assert.equal(local.status, 200, local.text);
  assert.deepEqual(local.json, { waiting: [busy] });
  assert.deepEqual(here.engine.closed, [quiet]);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(here.home, "run/models-due.json"), "utf8")).folders, [busy]);

  here.engine.shells = [];
  here.engine.emit({ type: "shell.exited", data: { id: "shl_busy" } });
  await until(() => !fs.existsSync(path.join(here.home, "run/models-due.json")), "the deferred refresh to settle");
  assert.deepEqual(here.engine.closed, [quiet, busy]);
  here.engine.open.add(quiet).add(busy);
  const refreshed = await request(record, "POST", "kuvo/accounts/github-copilot/refresh");
  assert.equal(refreshed.status, 200, refreshed.text);
  assert.deepEqual(refreshed.json, { waiting: [] });
  assert.deepEqual(here.engine.closed, [quiet, busy, quiet, busy]);
});

test("a replacement engine clears an older pending provider refresh without closing a folder", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-refresh-restart");
  const folder = path.join(here.home, "project");
  here.engine.open.add(folder);
  const due = path.join(here.home, "run/models-due.json");
  write(due, JSON.stringify({ engine: `0:${here.engine.record.port}`, folders: [folder] }));
  await here.start().ready();
  await until(() => !fs.existsSync(due), "The replacement engine kept the old refresh.");
  assert.deepEqual([...here.engine.open], [folder]);
  assert.deepEqual(here.engine.closed, []);
});

test("the picker settles a folder that finishes before its deferred GitLab refresh is saved", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-picker-refresh-race");
  const folder = path.join(here.home, "project");
  const id = "ses_finishing";
  here.engine.sessions.push(sessionOf({ id, directory: folder }));
  here.engine.open.add(folder);
  here.engine.providers.push({ id: "gitlab" });
  here.engine.models.push({ providerID: "gitlab", id: "duo", name: "Duo" });
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the resident to follow engine work");
  here.engine.locationsRead = () => {
    here.engine.locationsRead = null;
    here.engine.running.add(id);
    here.engine.activeRead = () => {
      here.engine.activeRead = null;
      here.engine.running.delete(id);
    };
  };
  const refreshed = await request(record, "GET", "kuvo/models/offered?refresh=1");
  assert.equal(refreshed.status, 200, refreshed.text);
  await until(() => here.engine.closed.includes(folder), "the refresh to close the folder after the last step finished");
  await until(() => !fs.existsSync(path.join(here.home, "run/models-due.json")), "the deferred refresh to clear");
  assert.deepEqual(here.engine.closed, [folder]);
});

test("overlapping picker refreshes share the release of a quiet folder and keep the busy one", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-overlapping-picker");
  const quiet = path.join(here.home, "quiet");
  const busy = path.join(here.home, "busy");
  const id = "ses_busyPicker";
  here.engine.sessions.push(sessionOf({ id, directory: busy }));
  here.engine.running.add(id);
  here.engine.open.add(quiet).add(busy);
  here.engine.providers.push({ id: "gitlab" });
  here.engine.integrations.push({ id: "gitlab", connections: [{}] });
  here.engine.models.push({ providerID: "gitlab", id: "stale", name: "Stale" });
  here.engine.locationClosed = folder => {
    if (folder === quiet) here.engine.models.splice(0, 1, { providerID: "gitlab", id: "updated", name: "Updated" });
  };
  const record = await here.start().ready();
  await until(() => here.engine.subscribers() > 0, "the resident to follow engine work");
  const open = async () => {
    const answer = await request(record, "GET", "kuvo/models/offered?refresh=1");
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json.models.map(model => model.id), ["updated"]);
  };
  await Promise.all([open(), open()]);
  await open();
  assert.deepEqual(here.engine.closed, [quiet]);
  here.engine.running.delete(id);
  here.engine.emit({ type: "session.execution.succeeded", data: { sessionID: id } });
  await until(() => here.engine.closed.length > 1, "the deferred folder to close after the session becomes idle");
  assert.deepEqual(here.engine.closed, [quiet, busy]);
});

test("an engine-wide refresh checks new work and locations reopened while it closes them", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-refresh-sweep");
  const one = path.join(here.home, "one");
  const two = path.join(here.home, "two");
  const reopened = path.join(here.home, "reopened");
  here.engine.open.add(one).add(two);
  const session = "ses_refreshStarted";
  here.engine.sessions.push(sessionOf({ id: session, directory: two }));
  here.engine.providers.push({ id: "github-copilot" });
  here.engine.integrations.push({ id: "github-copilot", methods: [], connections: [] });
  const record = await here.start().ready();
  const refresh = () => request(record, "POST", "kuvo/accounts/github-copilot/refresh");
  here.engine.locationClosed = folder => {
    if (folder === one) here.engine.running.add(session);
  };
  const busy = await refresh();
  assert.equal(busy.status, 409, busy.text);
  assert.deepEqual(here.engine.closed, [one]);
  assert.deepEqual([...here.engine.open], [two]);

  here.engine.running.clear();
  here.engine.locationClosed = folder => {
    if (folder === two) here.engine.open.add(reopened);
  };
  const quiet = await refresh();
  assert.equal(quiet.status, 200, quiet.text);
  assert.deepEqual(quiet.json, { waiting: [] });
  assert.deepEqual(here.engine.closed, [one, two, reopened]);
  assert.equal(fs.existsSync(path.join(here.home, "run/models-due.json")), false);
});

// Refresh Models while another client opens a project again each time it's closed (#5193). OpenCode
// says nothing as a project opens again, so the box looks again: soon at first, then less often,
// and at its ten seconds it gives up with its reason, the project left open. The clock is real:
// looking every half second, as it once did, closed the project about twenty times.
test("an engine-wide refresh looks again less often as a project keeps opening, and gives up at its deadline", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-refresh-reopening");
  const project = path.join(here.home, "project");
  here.engine.open.add(project);
  here.engine.providers.push({ id: "github-copilot" });
  here.engine.integrations.push({ id: "github-copilot", methods: [], connections: [] });
  const closes = [];
  here.engine.locationClosed = folder => {
    closes.push(performance.now());
    here.engine.open.add(folder);
  };
  const record = await here.start().ready();
  const began = performance.now();
  const refreshed = await request(record, "POST", "kuvo/accounts/github-copilot/refresh", undefined, {}, 30000);
  const took = performance.now() - began;
  assert.equal(refreshed.status, 409, refreshed.text);
  assert.equal(refreshed.json.message, "A project on this computer kept opening again as its engine closed them, so it couldn't ask for these models again now: try again in a moment, or they show by themselves within twenty minutes.");
  assert.ok(took >= 10000, `It gave up after ${Math.round(took)} ms, before its ten seconds.`);
  const gaps = closes.slice(1).map((at, i) => Math.round(at - closes[i]));
  assert.ok(closes.length >= 4 && closes.length <= 12, `It closed the project ${closes.length} times, ${gaps.join(", ")} ms apart.`);
  // (The last look comes whenever the ten seconds leave it, so it's not compared on its own.)
  assert.ok(Math.max(...gaps) > 2 * gaps[0], `Its looks didn't get further apart: ${gaps.join(", ")} ms.`);
  assert.deepEqual([...here.engine.open], [project]);
  assert.equal(fs.existsSync(path.join(here.home, "run/models-due.json")), false);
});

test("provider refresh refuses unavailable catalogs and engines without closing a folder", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("engine-model-refresh-errors");
  here.engine.open.add(path.join(here.home, "project"));
  here.engine.providers.push({ id: "github-copilot" });
  here.engine.integrations.push({ id: "github-copilot", methods: [], connections: [] });
  const record = await here.start().ready();
  const refresh = (provider, method = "POST") => request(record, method, `kuvo/accounts/${provider}/refresh`);
  const catalog = await refresh("anthropic");
  assert.equal(catalog.status, 409, catalog.text);
  assert.match(catalog.json.message, /by itself/);
  const missing = await refresh("modal");
  assert.equal(missing.status, 404, missing.text);
  assert.match(missing.json.message, /isn't on this computer's engine/);
  assert.equal((await refresh("github-copilot", "GET")).status, 405);
  here.engine.cantClose = true;
  const cant = await refresh("github-copilot");
  assert.equal(cant.status, 503, cant.text);
  assert.match(cant.json.message, /restart/i);
  assert.deepEqual(here.engine.closed, []);
  assert.equal(fs.existsSync(path.join(here.home, "run/models-due.json")), false);

  const down = await (await bench(t)).computer("engine-model-refresh-down");
  fs.rmSync(path.join(down.home, "run/engine.json"));
  const unavailable = await request(await down.start().ready(), "POST", "kuvo/accounts/github-copilot/refresh");
  assert.equal(unavailable.status, 503, unavailable.text);
  assert.equal(unavailable.json.message, "OpenCode isn't running.");
});

test("a plan whose sign-in was refused shows Sign-in ended until a step works again", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("ended-plan");
  const provider = "github-copilot";
  const model = reference(provider, "paid");
  const id = "ses_ended";
  const other = "ses_other";
  const unrelated = "ses_unrelated";
  here.engine.providers.push({ id: provider });
  here.engine.models.push({ ...model, name: "Paid" });
  here.engine.sessions.push(session(here, id, model), session(here, other, model),
    session(here, unrelated, reference("other-provider", "unrelated")));
  const connection = { type: "credential", method: "oauth", id: "cred_first", label: "Work" };
  here.engine.integrations.push({ id: provider, name: "GitHub Copilot",
    methods: [{ type: "oauth", id: "device" }], connections: [connection] });
  const box = here.start();
  try {
    const record = await box.ready();
    const account = async (route = "kuvo/accounts/catalog") => {
      const result = await request(record, "GET", route);
      return (result.json?.engine ?? result.json?.accounts ?? []).find(row => row.id === provider);
    };
    await until(async () => (await account())?.state === "signedIn", "the plan to be listed as signed in");
    await until(() => here.engine.subscribers() > 0, "the computer to follow its provider's events");
    const failed = () => here.engine.emit({ type: "session.execution.failed", data: {
      sessionID: id, error: { type: "provider.auth", message: "Request failed with status 401" },
    } });
    failed();
    const ended = await until(async () => {
      const row = await account();
      return row?.state === "ended" && row;
    }, "the refused plan to be listed as Sign-in ended");
    assert.equal(ended.line, "Sign-in ended");
    assert.equal(ended.actions.find(a => a.id === "signInAgain")?.label, "Sign In Again");
    assert.equal((await account("kuvo/sign-in/accounts")).state, "ended");
    assert.deepEqual((await request(record, "GET", "kuvo/accounts/ended")).json, { providers: [provider] });

    // A different credential must not inherit the old one's failure.
    connection.id = "cred_second";
    assert.equal((await account()).state, "signedIn");
    assert.deepEqual((await request(record, "GET", "kuvo/accounts/ended")).json, { providers: [] });
    // Successful steps on another provider do not clear this plan's failure.
    for (let i = 0; i < 32; i++) {
      here.engine.emit({ type: "session.step.ended", data: { sessionID: unrelated } });
    }
    failed();
    await until(async () => (await account())?.state === "ended", "the second credential's refusal to be recorded");
    here.engine.emit({ type: "session.step.ended", data: { sessionID: id } });
    await until(async () => (await account())?.state === "signedIn", "a successful step to clear the prior refusal");
    assert.deepEqual((await request(record, "GET", "kuvo/accounts/ended")).json, { providers: [] });

    // The Rust observer also orders a failure and a subsequent success in different
    // conversations on the same plan. Hold the latter lookup: the failure must already
    // have been recorded, and it must clear once that lookup completes.
    let accepted = false, release;
    const gate = new Promise(resolve => { release = resolve; });
    here.engine.holdSessionRead = { when: session => session === other,
      accepted: () => { accepted = true; }, release: gate };
    try {
      failed();
      here.engine.emit({ type: "session.step.ended", data: { sessionID: other } });
      await until(() => accepted, "the successful step to ask for its conversation's model");
      assert.equal((await account()).state, "ended");
    } finally { release(); }
    await until(async () => (await account())?.state === "signedIn", "the later success to clear the earlier failure");
  } finally { await box.stop(); }
});

test("Accounts disconnects current and older OpenCode plans locally, one provider at a time", { timeout: 45000, skip: noScripts }, async t => {
  const { computer, relay } = await modelsBench(t);
  const here = await computer("accounts-disconnect");
  const file = path.join(here.env.HOME, ".local/share/opencode/auth.json");
  const ids = ["opencode-go", "github-copilot", "google", "openai", "nvidia"];
  const kept = { future: { type: "unknown", details: ["synthetic"] } };
  const other = { id: "cred_other", integrationID: "other", active: true, value: { type: "key", key: "dummy-other" } };
  here.engine.credentials.push(other, { id: "cred_go", integrationID: ids[0], active: true, value: { type: "key", key: "dummy-current" } });
  for (const id of ids) {
    const method = ["opencode-go", "nvidia"].includes(id) ? "key" : "oauth";
    kept[id === "openai" ? "openai/" : id] = method === "key" ? { type: "api", key: "dummy-old" }
      : { type: "oauth", access: "dummy-access", refresh: "dummy-refresh", expires: 100 };
    if (id === "google") continue; // No longer in this computer’s v2 catalogue.
    here.engine.integrations.push({ id, name: id, methods: [{ type: method, id: method }],
      connections: id === ids[0] ? [{ id: "cred_go", type: "credential", method }] : [] });
  }
  write(file, JSON.stringify(kept));
  const retained = path.join(here.home, "data/opencode/auth.json");
  const privateCopy = JSON.stringify({ google: { type: "api", key: "dummy-private" } });
  write(retained, privateCopy);
  const box = here.start();
  try {
    const record = await box.ready();
    const address = relayAddress(Buffer.from(readJSON(path.join(here.home, "run/link.json")).secret, "base64url"));
    relay.disconnect(address);
    await until(() => !relay.has(address), "The computer did not go offline.");
    const route = "kuvo/settings/accounts";
    const rows = page => page.groups.flatMap(group => group.rows);
    for (const id of ids) {
      const page = await request(record, "GET", route);
      const row = rows(page.json).find(row => row.id === "account-engine-" + id);
      assert.ok(row?.actions.some(action => action.id === "disconnect"), id);
      const removed = await request(record, "POST", route + "/" + row.id + "/disconnect", { was: row.revision });
      assert.equal(removed.status, 200, removed.text);
      assert.ok(!rows(removed.json).some(each => each.id === row.id));
      delete kept[id === "openai" ? "openai/" : id];
      assert.equal(fs.statSync(file).mode & 0o077, 0);
      assert.deepEqual(readJSON(file), kept);
      assert.equal(fs.readFileSync(retained, "utf8"), privateCopy);
      assert.deepEqual(here.engine.credentials, [other]);
      assert.doesNotMatch(page.text + removed.text + box.log(), /dummy-/);
    }
  } finally { await box.stop(); }
});

test("Disconnect refuses an unreadable older store before changing a current key", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("accounts-invalid");
  const file = path.join(here.env.HOME, ".local/share/opencode/auth.json");
  const key = { id: "cred_go", integrationID: "opencode-go", active: true, value: { type: "key", key: "dummy-current" } };
  here.engine.credentials.push(key);
  here.engine.integrations.push({ id: key.integrationID, connections: [{ type: "credential", method: "key", id: key.id }] });
  const malformed = '{"opencode-go": "dummy-old"';
  write(file, malformed);
  const box = here.start();
  try {
    const record = await box.ready();
    const removed = await request(record, "POST", "kuvo/accounts/opencode-go/forget", {});
    assert.equal(removed.status, 502, removed.text);
    assert.match(removed.json.message, /auth.json/);
    assert.deepEqual(here.engine.credentials, [key]);
    assert.equal(fs.readFileSync(file, "utf8"), malformed);
    for (const unsafe of [
      '{"opencode-go":{"type":"api","key":"dummy-old"},"opencode-go/":{"type":"api","key":"dummy-2"}}',
      '{"other":1,"other":2}',
      '{"opencode-go":{"type":"unknown"}}',
    ]) {
      write(file, unsafe);
      const refused = await request(record, "POST", "kuvo/accounts/opencode-go/forget", {});
      assert.equal(refused.status, 502);
      assert.match(refused.json.message, /auth.json/);
      assert.doesNotMatch(refused.text, /dummy-/);
      assert.equal(fs.readFileSync(file, "utf8"), unsafe);
      assert.deepEqual(here.engine.credentials, [key]);
    }
    assert.match(box.log(), /OpenCode disconnect failed/);
    assert.doesNotMatch(removed.text + box.log(), /dummy-/);
  } finally { await box.stop(); }
});

test("Disconnect checks the saved credentials when OpenCode's provider list is still empty", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("accounts-starting");
  const provider = "opencode-go";
  here.engine.credentials.push({ id: "cred_go", integrationID: provider, active: true, value: { type: "key", key: "dummy-current" } });
  const box = here.start();
  try {
    const record = await box.ready();
    let entered, release;
    const reading = new Promise(resolve => { entered = resolve; });
    const finish = new Promise(resolve => { release = resolve; });
    here.engine.holdIntegrationRead = { entered, finish };
    const change = request(record, "POST", "kuvo/accounts/opencode-go/forget", {});
    await reading;
    here.engine.integrations = [{ id: provider, connections: [{ id: "cred_go", type: "credential", method: "key" }] }];
    release();
    const removed = await change;
    assert.equal(removed.status, 200, removed.text);
    assert.deepEqual(here.engine.credentials, []);
  } finally { await box.stop(); }
});

test("Disconnect preserves a concurrent change to the older store and reports the partial result", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("accounts-concurrent");
  const file = path.join(here.env.HOME, ".local/share/opencode/auth.json");
  const key = { id: "cred_go", integrationID: "opencode-go", active: true, value: { type: "key", key: "dummy-current" } };
  here.engine.credentials.push(key);
  here.engine.integrations.push({ id: key.integrationID, connections: [{ type: "credential", method: "key", id: key.id }] });
  const old = { [key.integrationID]: { type: "api", key: "dummy-old" } };
  write(file, JSON.stringify(old));
  const later = { ...old, added: { type: "api", key: "dummy-new" } };
  here.engine.credentialDeleted = () => write(file, JSON.stringify(later));
  const box = here.start();
  try {
    const record = await box.ready();
    const change = () => request(record, "POST", "kuvo/accounts/opencode-go/forget", {});
    const removed = await change();
    assert.equal(removed.status, 502, removed.text);
    assert.match(removed.json.message, /auth.json changed/);
    assert.deepEqual(here.engine.credentials, []);
    assert.deepEqual(readJSON(file), later);
    assert.doesNotMatch(removed.text + box.log(), /dummy-/);
    assert.equal((await change()).status, 200);
    assert.deepEqual(readJSON(file), { added: later.added });
  } finally { await box.stop(); }
});

test("Disconnect from a paired desktop reaches the chosen computer's older OpenCode account", {
  timeout: 45000, skip: noScripts || (!hasWire() && "Provide the stored release wire fixture."),
}, async t => {
  const { computer, relay } = await modelsBench(t);
  const here = await computer("accounts-paired");
  here.env.XDG_DATA_HOME = path.join(here.env.HOME, "custom-data");
  const file = path.join(here.env.XDG_DATA_HOME, "opencode/auth.json");
  write(file, JSON.stringify({ nvidia: { type: "api", key: "dummy-nvidia" } }));
  here.engine.integrations.push({ id: "nvidia", name: "Nvidia", connections: [], methods: [{ type: "key" }] });
  const box = here.start();
  try {
    const record = await box.ready();
    const laptop = await relayDesktop(t, relay, here, here.connect(record), Buffer.alloc(32, 47), 317, "Laptop");
    const route = "kuvo/settings/accounts";
    const page = await laptop.ask("GET", route);
    const row = page.json.groups.flatMap(group => group.rows).find(row => row.id === "account-engine-nvidia");
    assert.ok(row?.actions.some(action => action.id === "disconnect"));
    const removed = await laptop.post(route + "/" + row.id + "/disconnect", { was: row.revision });
    assert.equal(removed.status, 200);
    assert.deepEqual(readJSON(file), {});
    assert.doesNotMatch(JSON.stringify([page, removed]) + box.log(), /dummy-/);
  } finally { await box.stop(); }
});

test("Disconnect removes only a plan's saved sign-ins and keys", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("disconnect-plan");
  const file = path.join(here.env.HOME, ".local/share/opencode/auth.json");
  const old = { "github-copilot": { type: "oauth", access: "synthetic", refresh: "dummy-refresh", expires: 100 },
    other: { type: "api", key: "dummy-other" } };
  write(file, JSON.stringify(old));
  const provider = "github-copilot";
  const credential = { id: "cred_plan", integrationID: provider, label: "Work", active: true, value: { type: "oauth" } };
  const other = { id: "cred_other", integrationID: "other", label: "Other", active: true, value: { type: "key" } };
  here.engine.credentials.push(credential, { ...credential, id: "cred_plan_backup", active: false }, other);
  here.engine.integrations.push({ id: provider, name: "GitHub Copilot",
    methods: [{ type: "oauth", id: "device" }], connections: [{ type: "credential", id: credential.id, method: "oauth" }] },
    { id: "other", metadata: { source: "mcp" } });
  write(path.join(here.home, "run", "ended-sign-ins.json"), JSON.stringify({ [provider]: credential.id }));
  const box = here.start();
  try {
    const record = await box.ready();
    const forget = id => request(record, "POST", `kuvo/accounts/${id}/forget`, {});
    // Ensure the live engine has been discovered before making the change.
    await until(async () => (await request(record, "GET", "kuvo/accounts/catalog")).json?.engine?.some(a => a.id === provider),
      "the plan to be listed before disconnecting");
    const refused = await forget("other");
    assert.equal(refused.status, 404, refused.text);
    assert.match(refused.json.message, /MCP/);
    // The credential API deletes by ID alone. An ambiguous response must not reach it.
    here.engine.credentials.push({ ...other, id: credential.id });
    const ambiguous = await forget(provider);
    assert.equal(ambiguous.status, 502, ambiguous.text);
    assert.equal(here.engine.credentials.length, 4);
    here.engine.credentials.pop();
    assert.deepEqual(readJSON(file), old);
    // A partly refused Disconnect doesn't erase the failure of the sign-in still there.
    here.engine.refuseCredentialDeletes = new Set([credential.id]);
    const partial = await forget(provider);
    assert.equal(partial.status, 502, partial.text);
    assert.equal(partial.json.message, "OpenCode didn't remove a sign-in. Try again.");
    assert.deepEqual(here.engine.credentials, [credential, other]);
    assert.deepEqual(readJSON(file), old);
    assert.deepEqual((await request(record, "GET", "kuvo/accounts/ended")).json, { providers: [provider] });
    here.engine.refuseCredentialDeletes.clear();
    const removed = await forget(provider);
    assert.equal(removed.status, 200, removed.text);
    assert.deepEqual(here.engine.credentials, [other]);
    assert.deepEqual(readJSON(file), { other: old.other });
    assert.doesNotMatch(refused.text + ambiguous.text + partial.text + box.log(), /dummy-/);
    assert.deepEqual((await request(record, "GET", "kuvo/accounts/ended")).json, { providers: [] });
  } finally { await box.stop(); }
});

// OpenCode runs only while something uses it, so by the time you press Disconnect it may have
// stopped since Accounts read its plans. Disconnect starts it again rather than refusing.
test("Disconnect works after OpenCode stopped since Accounts read the plan", { timeout: 60000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("disconnect-after-stop");
  const provider = "github-copilot";
  const credential = { id: "cred_plan", integrationID: provider, label: "Work", active: true, value: { type: "oauth" } };
  here.engine.credentials.push(credential);
  here.engine.integrations.push({ id: provider, name: "GitHub Copilot",
    methods: [{ type: "oauth", id: "device" }], connections: [{ type: "credential", id: credential.id, method: "oauth" }] });
  const box = here.start();
  try {
    const record = await box.ready();
    await until(async () => (await request(record, "GET", "kuvo/accounts/catalog")).json?.engine?.some(a => a.id === provider),
      "the plan to be listed before disconnecting");
    const server = path.join(here.home, "run/agents/opencode/server.json");
    await until(() => !fs.existsSync(server), () => "OpenCode never stopped once nothing used it: " + box.log(), 30000);
    const removed = await request(record, "POST", `kuvo/accounts/${provider}/forget`, {});
    assert.equal(removed.status, 200, removed.text);
    assert.deepEqual(here.engine.credentials, []);
  } finally { await box.stop(); }
});

// A provider that appears only after an explicit key sign-in. All changes and reads go through
// the box; the stand-in's external server state changes without publishing credential events.
async function keyedModelBench(t, signedIn = false) {
  const { computer } = await modelsBench(t);
  const here = await computer("keyed-model-picker");
  const provider = "fixture-provider";
  const key = "fake-key-5212";
  const model = reference(provider, "chat");
  const defaultModel = reference("fixture-base", "base");
  const account = { id: provider, name: "Fixture Provider", methods: [{ type: "key" }], connections: [] };
  here.engine.integrations.push(account);
  here.engine.providers.push({ id: defaultModel.providerID });
  here.engine.models.push({ ...defaultModel, name: "Base" });
  here.engine.defaultModel = defaultModel;
  const connect = () => {
    const credential = { id: "cred_fixture", integrationID: provider, value: { type: "key", key } };
    here.engine.credentials.push(credential);
    account.connections.push({ type: "credential", id: credential.id, method: "key" });
    here.engine.providers.push({ id: provider });
    here.engine.models.push({ ...model, name: "Fixture Chat" });
  };
  if (signedIn) connect();
  here.engine.integrationAction = (route, body) => {
    assert.equal(route, `/api/integration/${provider}/connect/key`);
    assert.equal(body.key, key);
    connect();
    return { data: {} };
  };
  here.engine.credentialDeleted = () => {
    here.engine.providers = here.engine.providers.filter(row => row.id !== provider);
    here.engine.models = here.engine.models.filter(row => row.providerID !== provider);
  };
  const box = here.start();
  const record = await box.ready();
  const call = (method, route, body) => request(record, method, route, body, { "x-kuvo-from": "app" });
  const picker = async () => {
    const result = await call("GET", "kuvo/models/offered");
    assert.equal(result.status, 200, result.text);
    return result.json.models.filter(row => row.providerID === provider);
  };
  const expected = [{ ...model, name: "Fixture Chat", side: "engine", aliases: [], efforts: [] }];
  const idle = () => until(() => !fs.existsSync(path.join(here.home, "run/agents/opencode/server.json")), "the idle server to stop", 30000);
  return { here, box, provider, key, call, picker, expected, idle };
}

// The HTTP mutation can finish before the corresponding server event is delivered.
// A client's very next picker read must use the new provider state, not its cached list.
test("adding and removing a provider key updates an already-opened picker before server events arrive", { timeout: 45000, skip: noScripts }, async t => {
  const { here, box, provider, key, call, picker, expected, idle } = await keyedModelBench(t);
  try {
    assert.deepEqual(await picker(), []);
    // A second picker read is in flight with the old answer, while Settings adds the key.
    let entered, release;
    const ready = new Promise(resolve => { entered = resolve; });
    const finish = new Promise(resolve => { release = resolve; });
    here.engine.holdIntegrationRead = { entered, finish };
    const from = here.engine.asked.length;
    const older = call("GET", "kuvo/models/offered?refresh=1");
    let old;
    try {
      await Promise.race([ready, older.then(answer => assert.fail("The old read did not reach OpenCode: " + answer.status))]);
      await until(() => here.engine.asked.slice(from).some(row => row.path === "/api/model"), "the old model snapshot");
      const added = await call("POST", `kuvo/sign-in/action?integration=${provider}`, { action: "addKey", key });
      assert.equal(added.status, 200, String(added.status));
      assert.deepEqual(await picker(), expected);
    } finally {
      release();
      old = await older;
    }
    assert.equal(old.status, 200, old.text);
    assert.equal(old.json.known.engine, true, "The old read must have completed, not timed out.");
    assert.ok(!old.json.models.some(row => row.providerID === provider));
    // The read that started before the change must not replace the kept list.
    await idle();
    assert.deepEqual(await picker(), expected);
    // Accounts starts OpenCode again when opened. Warm the new run's picker before removing the key.
    await until(async () => (await call("GET", "kuvo/accounts/catalog")).json?.engine?.some(row => row.id === provider && row.state === "signedIn"),
      "the provider to be listed again");
    assert.deepEqual(await picker(), expected);
    const removed = await call("POST", `kuvo/accounts/${provider}/forget`, {});
    assert.equal(removed.status, 200, removed.text);
    assert.deepEqual(await picker(), []);
  } finally { await box.stop(); }
});

test("a successful disconnect with a temporarily unavailable model list does not keep its old models", { timeout: 45000, skip: noScripts }, async t => {
  const { here, box, provider, call, picker, expected, idle } = await keyedModelBench(t, true);
  try {
    assert.deepEqual(await picker(), expected);
    here.engine.modelListUnavailable = true;
    const removed = await call("POST", `kuvo/accounts/${provider}/forget`, {});
    assert.equal(removed.status, 200, removed.text);
    await idle();
    const offline = await call("GET", "kuvo/models/offered");
    assert.equal(offline.status, 200, offline.text);
    assert.equal(offline.json.known.engine, false, "The stale pre-disconnect list is not an authoritative answer.");
    assert.ok(!offline.json.models.some(row => row.providerID === provider));
  } finally { await box.stop(); }
});


test("a loaded account list with no model credentials is a confirmed empty picker even with search and MCP connections", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("known-empty-model-picker");
  here.engine.integrations.push(
    { id: "fixture-provider", methods: [{ type: "key" }], connections: [] },
    { id: "exa", methods: [{ type: "key" }], connections: [{ id: "cred_search", type: "credential" }] },
    { id: "workspace-mcp", metadata: { source: "mcp" }, connections: [{ id: "cred_mcp", type: "credential" }] },
  );
  const box = here.start();
  try {
    const record = await box.ready();
    const result = await request(record, "GET", "kuvo/models/offered");
    assert.equal(result.status, 200, result.text);
    assert.equal(result.json.known.engine, true);
    assert.ok(!result.json.models.some(row => row.side === "engine"));
  } finally { await box.stop(); }
});

test("a model speed edit refuses a malformed model preference file", async t=>{
  const {computer}=await bench(t);
  const here=await computer("StrictModels");
  fs.mkdirSync(path.join(path.dirname(here.home),".kuvo-code-adding"));
  const file=path.join(here.home,"box/models.json"), kept='{"starred":[{"providerID":"anthropic","id":"one"}],"speeds":42}';
  write(file,kept);
  const record=await here.start().ready();
  const reply=await request(record,"POST","kuvo/models/speed",{providerID:"codex-cli",speed:"priority"});
  assert.equal(reply.status,503,reply.text);
  assert.equal(fs.readFileSync(file,"utf8"),kept);
});

test("a computer without accounts never starts on its free model until it is picked", { timeout: 45000, skip: noScripts }, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("only-free");
  const free = onlyFreeModel(here);
  const record = await here.start().ready();
  const route = "kuvo/models/offered";
  const answer = await request(record, "GET", route);
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.models[0].free, true);
  assert.equal(answer.json.starting, null);
  assert.ok(answer.json.startChoice);
  assert.deepEqual((await request(record, "GET", route + "?provider=opencode&model=free")).json.starting, free);
});

function onlyFreeModel(here) {
  const free = reference("opencode", "free");
  here.engine.providers.push({ id: "opencode" });
  here.engine.models.push({ ...free, name: "One Free" });
  here.engine.integrations.push({ id: "opencode", name: "OpenCode", methods: [{ type: "key" }], connections: [] });
  here.engine.defaultModel = free;
  return free;
}

const beta105 = namedBeta("KUVO_CONFORMANCE_BETA105_BOX_BIN", { debug: true });
test("beta 105 cannot spend a first-model wait on its own runnable free default", {
  timeout: 90000, skip: noScripts || beta105.skip,
}, async t => {
  const { computer } = await modelsBench(t);
  const here = await computer("rollback-free");
  const free = onlyFreeModel(here);
  const running = here.start();
  const current = await running.ready();
  const headers = { "x-kuvo-from": "app" };
  const offered = await request(current, "GET", "kuvo/models/offered");
  assert.equal(offered.json.models[0].free, true);
  const made = await request(current, "POST", "kuvo/sessions", { folder:here.home, waits:true }, headers);
  assert.equal(made.status, 200, made.text);
  const chat = "kuvo/sessions/" + made.json.session;
  const sent = await request(current, "POST", chat + "/send", { id:"msg_keep", words:"Wait for me", delivery:"steer" }, headers);
  assert.equal(sent.json.waits, true, sent.text);
  for (const action of ["/stop","/queue/resume"]) {
    const result = await request(current, "POST", chat + action, {}, headers);
    assert.equal(result.status, 200, result.text);
  }
  await running.stop();

  const previous = here.start(await beta105.load());
  const old = await previous.ready();
  const fallback = await request(old, "GET", "kuvo/models/offered");
  assert.deepEqual(fallback.json.starting, free);
  const stillHeld = async record => {
    const items = await until(async () => {
      const reply = await request(record, "GET", chat + "/queue?items=1", undefined, headers);
      assert.equal(reply.status, 200, reply.text);
      assert.equal(reply.json.paused, true, reply.text);
      return reply.json.items;
    }, "The waiting queue was never read.");
    assert.deepEqual(items.map(row => row.id), ["msg_keep"]);
  };
  await stillHeld(old);
  await previous.stop();
  await stillHeld(await here.start().ready());
});
