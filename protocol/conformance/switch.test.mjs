// The one switch from the TypeScript beta to the Rust box on one computer: the
// reference box runs the current beta's golden home with a coding agent's turn under way, the
// switch stops it and saves the home, and the Rust box's first start takes the home over as it
// lies. What the app sees is the same, the running turn ends once, and a cut-short first start
// recovers. The keeper's cases run the real `kuvo-start stop --switch`.
import { releasedFixture } from "./released-pack.mjs";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { agentsOn } from "./acp.mjs";
import { boxBinary, isolatedEnv, launch, localRelay, queueReady, readJSON, request, scratch, startBox, typescriptRuntime, until, write } from "./adapter.mjs";
import { settingsEngine, startClaudeBridge, stopFixtureHolders } from "./claude.mjs";
import { generateCurrent } from "./compat/generate.mjs";
import { standInEngine } from "./engine.mjs";
import { saveItems } from "./queue-store.mjs";

const rust = boxBinary();
// Only the live beta scenario needs its actual link and agents bridge. The
// keeper's migration scenarios below drive the staged Rust release alone.
const referenceFile = process.env.KUVO_CONFORMANCE_TS_BIN;
const skip = process.platform === "win32" && "No computer runs the TypeScript beta on native Windows."
  || (!process.env.KUVO_CONFORMANCE_BRIDGE && "Set KUVO_CONFORMANCE_BRIDGE to the stored release: the live beta scenario needs its agents bridge.")
  || (referenceFile && !fs.existsSync(referenceFile) && "KUVO_CONFORMANCE_TS_BIN must name the beta executable.");
const app = { "x-kuvo-from": "app" };
const turnID = "ses_switchturn";

/** What the app reads of a computer: every list it opens, without what moves by itself. */
async function seen(listener) {
  const call = (method, route) => request(listener, method, route, undefined, app, 20000);
  const get = async route => {
    const reply = await call("GET", route);
    assert.equal(reply.status, 200, `${route}: ${reply.text}`);
    return reply.json;
  };
  const sessions = (await get("kuvo/sessions/list")).sessions;
  const { json: queue } = await queueReady(call, "kuvo/work-queue?owner=all");
  const items = (queue.items ?? []).map(({ id, number, title, status }) => ({ id, number, title, status }))
    .sort((a, b) => a.id.localeCompare(b.id));
  const setup = await get("kuvo/setup");
  return {
    sessions,
    conversations: Object.fromEntries(Object.entries(sessions).map(([id, row]) => [id, row.title ?? null])),
    items,
    bots: (await get("kuvo/bots")).bots.map(({ id, name }) => ({ id, name })).sort((a, b) => a.id.localeCompare(b.id)),
    // (The beta doesn't say what to call one.)
    projects: (await get("kuvo/projects")).projects.map(({ displayName: _, ...kept }) => kept),
    personalities: (await get("kuvo/personalities")).personalities,
    setup: { setup: setup.setup, computers: setup.computers.map(({ name, role }) => [name, role]) },
    vault: (await get("kuvo/vault")).items?.map(({ id, name }) => ({ id, name })) ?? [],
  };
}

/** Its rows from the turn the test began, oldest first. */
async function turnRows(agents, listener, token) {
  const rows = await agents.rows(listener, turnID);
  const start = rows.findIndex(row => row.type === "user" && row.text?.includes(token));
  assert.ok(start >= 0, `The turn's message is gone: ${JSON.stringify(rows).slice(-800)}`);
  return rows.slice(start);
}

test("a beta home switches to Rust with everything kept and its running turn ended once", { skip, timeout: 240000 }, async t => {
  const reference = boxBinary(referenceFile ?? releasedFixture("kuvo-link.js"));
  const root = fs.realpathSync(scratch());
  const golden = path.join(root, "golden");
  const { home, directory } = generateCurrent(golden, reference);
  const env = { ...isolatedEnv(golden), KUVO_SANDBOX: "off" };
  // The stand-in agent's PATH holds only its own programs: name the reference's runtime by its path.
  const runtime = typescriptRuntime();
  if (!path.isAbsolute(runtime)) {
    const found = spawnSync("sh", ["-c", 'command -v "$1"', "sh", runtime], { env, encoding: "utf8" }).stdout.trim();
    assert.ok(path.isAbsolute(found), `The reference's runtime ${runtime} isn't on PATH.`);
    process.env.KUVO_CONFORMANCE_BUN = found;
  }
  const agents = agentsOn(home, env);
  Object.assign(env, agents.env);
  agents.seed(turnID, { directory, title: "Working at the switch" });
  const relay = await localRelay();
  const engine = await standInEngine(golden, env);
  const settings = await settingsEngine(home);
  write(path.join(home, "run", "engine.json"), JSON.stringify(engine.record));
  const children = [];
  t.after(async () => {
    for (const child of children.reverse()) await child.stop();
    await stopFixtureHolders(home);
    await Promise.all([relay.close(), engine.close(), settings.close()]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });
  const serve = binary => {
    const box = startBox({ binary, home, env, relay });
    children.push(box);
    return box;
  };

  // The beta, as it runs on the user's computer: its resident and its coding agents' bridge.
  const bridge = await startClaudeBridge(reference, home, env, { engine: settings });
  children.push(bridge);
  const beta = serve(reference);
  const betaListener = await beta.ready();
  await agents.holdTurn(turnID);
  const token = (await agents.rows(betaListener, turnID)).filter(row => row.type === "user").at(-1).text;
  const before = await seen(betaListener);
  assert.equal(before.sessions[turnID]?.running, true, "the beta shows the turn under way");
  const holders = fs.readdirSync(path.join(home, "run", "agents", "hold")).filter(name => name.endsWith(".json"));
  assert.ok(holders.length, "the beta's agent runs under a holder");

  // The switch, as the keeper does it: the beta's writers stopped (its holders by their own
  // records), the home saved, then the Rust box.
  const ready = spawnSync(rust.file, ["preserve-before-rust", "--check"], { env: { ...env, KUVO_HOME: home }, encoding: "utf8" });
  assert.equal(ready.status, 0, ready.stderr);
  await beta.stop();
  await bridge.stop();
  await stopFixtureHolders(home);
  const saved = spawnSync(rust.file, ["preserve-before-rust"], { env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 60000 });
  assert.equal(saved.status, 0, saved.stderr);
  const copy = path.join(home, "backups", "before-rust");
  assert.deepEqual(readJSON(path.join(copy, "agents", "sessions", turnID, "session.json")).id, turnID);
  assert.deepEqual(fs.readFileSync(path.join(copy, "run", "link.json")), fs.readFileSync(path.join(home, "run", "link.json")));

  // The beta's Work Queue is in files; what moves it into the database runs once, before the Rust
  // box first starts here, as Kuvo itself doesn't read those files.
  const workQueue = path.join(home, "run", "work-queue");
  saveItems(workQueue, "usr_you", readJSON(path.join(workQueue, "queues", "usr_you.json")).items);

  // Its first start cut short (power off, a crash) before it read anything: nothing to undo.
  const cut = serve(rust);
  await cut.ready();
  cut.child.kill("SIGKILL");
  await cut.exited;

  const first = serve(rust);
  const rustListener = await first.ready();
  const started = performance.now();
  // Every conversation the beta listed is listed, under its name, with OpenCode's history too.
  const db = new DatabaseSync(path.join(home, "data", "opencode", "opencode.db"), { readOnly: true });
  const history = db.prepare("SELECT id FROM session_v2 WHERE parent_id IS NULL AND time_archived IS NULL").all().map(({ id }) => id);
  db.close();
  assert.ok(history.length, "the golden home has OpenCode history");
  let after;
  await until(async () => {
    after = await seen(rustListener);
    return [...Object.keys(before.conversations), ...history].every(id => id in after.conversations);
  }, () => `Not every conversation is listed: ${JSON.stringify(after?.conversations)}`, 20000, 100);
  t.diagnostic(`every conversation listed ${Math.round(performance.now() - started)} ms after the first start answered`);
  for (const [id, title] of Object.entries(before.conversations)) {
    if (title) assert.equal(after.conversations[id], title, id);
  }
  // Rust assigns each beta project an ID. The next restart below must keep it.
  assert.ok(before.projects.length, "the beta has a project");
  assert.deepEqual(after.projects, before.projects.map((project, index) => {
    const id = after.projects[index]?.id;
    assert.match(id, /^project_[0-9a-f]{16}$/);
    return { id, ...project };
  }));
  for (const key of ["items", "bots", "personalities", "setup", "vault"]) {
    assert.deepEqual(after[key], before[key], key);
  }
  assert.ok(after.items.some(item => item.number === 1), "the Work Queue keeps its numbers");
  // Every agent conversation reads.
  for (const id of fs.readdirSync(path.join(home, "agents", "sessions")).filter(name => name.startsWith("ses_"))) {
    const read = await request(rustListener, "GET", `kuvo/agents/api/session/${id}/message?order=asc`, undefined, app);
    assert.equal(read.status, 200, `${id}: ${read.text}`);
  }
  // The running turn ended once, as Kuvo restarting, and nothing runs.
  const ended = await until(async () => {
    const rows = await turnRows(agents, rustListener, token);
    return rows.some(row => row.type === "idle") && rows;
  }, "The turn running at the switch never ended.", 20000);
  assert.deepEqual(ended.filter(row => row.type === "idle").map(({ outcome, reason }) => ({ outcome, reason })),
    [{ outcome: "interrupted", reason: "restart" }]);
  assert.notEqual((await seen(rustListener)).sessions[turnID]?.running, true);
  assert.equal(fs.existsSync(path.join(home, "run", "agents", "hold")) &&
    fs.readdirSync(path.join(home, "run", "agents", "hold")).some(name => holders.includes(name)), false,
    "no holder of the beta's is taken up");
  await first.stop();

  // Started again, nothing ends twice and everything stays.
  const again = serve(rust);
  const listener = await again.ready();
  const rows = await turnRows(agents, listener, token);
  assert.equal(rows.filter(row => row.type === "idle").length, 1);
  const later = await seen(listener);
  for (const key of ["conversations", "items", "bots", "projects", "personalities", "setup", "vault"]) {
    assert.deepEqual(later[key], after[key], key);
  }
  // The beta's copy is the one kept for going back.
  assert.deepEqual(readJSON(path.join(copy, "agents", "sessions", turnID, "session.json")).id, turnID);
});

// ---- The keeper's switch: `kuvo-start stop --switch <Rust target>` in a scratch account. ----

const keeperSource = fileURLToPath(new URL("../../box/resources/keeper/kuvo-start", import.meta.url));
const betaBin = "versions/0.8.0-beta.48-000000000048/bin";
const rustBin = "versions/0.8.0-123456789abc/bin";

test("the removed restart command tells a Rust computer's user where to restart instead", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, rustBin, "kuvo-start");
  write(starter, fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, rustBin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(rustBin, path.join(home, "bin"));
  write(path.join(home, rustBin, "kuvo-box"), '#!/bin/sh\nexit 1\n', { mode: 0o700 });
  const ran = spawnSync("/bin/sh", [starter, "restart"], { env, cwd: home, encoding: "utf8" });
  assert.equal(ran.status, 2, ran.stdout + ran.stderr);
  assert.match(ran.stderr, /Unknown Kuvo command: restart.*Settings.*Restart/s);
  assert.equal(fs.existsSync(path.join(home, "run", "box.pid")), false, "no keeper was started");
});

test("a keeper that cannot detach reports the launch failure and keeps its log", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, rustBin, "kuvo-start");
  write(starter, fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, rustBin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(rustBin, path.join(home, "bin"));
  const tools = path.join(root, "tools");
  write(path.join(tools, "setsid"), '#!/bin/sh\necho "cannot detach this process" >&2\nexit 23\n', { mode: 0o700 });
  const ran = spawnSync("/bin/sh", [starter], { env: { ...env, PATH: tools + ":" + env.PATH }, cwd: home, encoding: "utf8", timeout: 15000 });
  assert.notEqual(ran.status, 0, ran.stdout + ran.stderr);
  assert.match(ran.stderr, /Kuvo couldn.t start its keeper/);
  assert.match(fs.readFileSync(path.join(home, "run", "keeper.log"), "utf8"), /cannot detach this process.*Kuvo couldn.t start its keeper/s);
  assert.equal(fs.existsSync(path.join(home, "run", "box.pid")), false);
});

test("the detached keeper reports a failure to publish its PID", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, rustBin, "kuvo-start");
  write(starter, fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, rustBin, "kuvo-setsid"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url)), { mode: 0o700 });
  write(path.join(home, rustBin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(rustBin, path.join(home, "bin"));
  // An unwriteable PID record prevents a real shell keeper from claiming the home.
  fs.mkdirSync(path.join(home, "run", "box.pid"), { recursive: true });
  const ran = spawnSync("/bin/sh", [starter], { env, cwd: home, encoding: "utf8", timeout: 15000 });
  assert.equal(ran.status, 1, ran.stdout + ran.stderr);
  assert.match(ran.stderr, /Kuvo couldn.t start its keeper/);
  assert.match(fs.readFileSync(path.join(home, "run", "keeper.log"), "utf8"), /Kuvo couldn.t record its keeper.*Kuvo couldn.t start its keeper/s);
});

test("the launcher confirms a detached keeper once it has claimed the home", { skip: process.platform === "win32" }, async t => {
  const root = scratch();
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, "bin", "kuvo-start");
  const tools = path.join(root, "tools");
  env.PATH = tools + ":" + env.PATH;
  write(path.join(tools, "caffeinate"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  write(path.join(home, rustBin, "kuvo-start"), fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, rustBin, "kuvo-setsid"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url)), { mode: 0o700 });
  write(path.join(home, rustBin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(rustBin, path.join(home, "bin"));
  // Kuvo Helper would start this Mac's resident separately; only the shell
  // keeper is under test here (its background repair program is a stand-in).
  write(path.join(home, "box", "kind"), "mac\n");
  write(path.join(home, "bin", "kuvo-box"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const call = (...args) => spawnSync("/bin/sh", [starter, ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
  t.after(() => {
    call("off");
    fs.rmSync(root, { recursive: true, force: true });
  });
  const ran = call();
  assert.equal(ran.status, 0, ran.stdout + ran.stderr);
  assert.match(ran.stderr, /Kuvo's keeper started/);
  const pid = Number(fs.readFileSync(path.join(home, "run", "box.pid"), "utf8"));
  assert.ok(pid > 1 && alive(pid));
  await until(() => fs.readFileSync(path.join(home, "run", "keeper.log"), "utf8").includes("Kuvo's keeper is watching this computer"), "the keeper's log");
  const again = call();
  assert.equal(again.status, 0, again.stdout + again.stderr);
  assert.match(again.stderr, /already running/);
  assert.equal(Number(fs.readFileSync(path.join(home, "run", "box.pid"), "utf8")), pid);
  const off = call("off");
  assert.equal(off.status, 0, off.stderr);
  assert.equal(fs.existsSync(path.join(home, "run", "box.pid")), false);
});

test("the legacy launch entrypoint refuses an obsolete bridge recovery before changing the home", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const launcher = path.join(home, "bin", "kuvo-launch");
  write(launcher, fs.readFileSync(new URL("../../box/resources/keeper/kuvo-launch", import.meta.url), "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, "run", "agents", "handover.json"), "saved checkpoint");
  write(path.join(home, "run", "agents", "previous", "kuvo-agents.js"), "// old bridge");
  write(path.join(home, "bin", "kuvo-agents.js"), "// Box services ownership v1\n");
  const called = path.join(home, "called");
  write(path.join(home, "bin", "kuvo-start"), '#!/bin/sh\necho "$*" >"$HOME/.kuvo-code/called"\nexit 3\n', { mode: 0o700 });
  const ran = spawnSync("/bin/sh", [launcher], {
    env, cwd: home, input: "KUVO_BRIDGE=1\nKUVO_AGENTS_PORT=1\nKUVO_AGENTS_PASSWORD=fixture\n\n", encoding: "utf8", timeout: 15000,
  });
  assert.equal(ran.status, 3, ran.stdout + ran.stderr);
  assert.match(ran.stderr, /Kuvo no longer starts a separate coding-agent bridge/);
  assert.equal(fs.existsSync(called), false, "no retired command was called");
  assert.equal(fs.readFileSync(path.join(home, "run", "agents", "handover.json"), "utf8"), "saved checkpoint");
  assert.equal(fs.existsSync(path.join(home, "run", "agents.log")), false);
});

test("the Rust keeper leaves a beta's launch environment behind on every start", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, rustBin, "kuvo-start");
  write(starter, fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, rustBin, "..", "box.json"), '{"launch":"rust"}');
  fs.symlinkSync(rustBin, path.join(home, "bin"));
  write(path.join(home, "box", "kind"), "mac\n");
  // A beta's saved launch includes its generated tool config, old engine path and settings.
  // Keep this record for migration and older releases, but nothing from it belongs in Rust.
  const legacy = path.join(home, "run", "launch.env");
  const contents = 'OPENCODE_CONFIG_CONTENT={"mcp":{"servers":{"old":{}}}}\nKUVO_VERSION=2.2.5\nKUVO_TZ=Europe/London\nPATH=/usr/bin:/bin\n';
  write(legacy, contents);
  // The external program the real keeper launches observes the inherited environment.
  write(path.join(home, rustBin, "kuvo-box"), '#!/bin/sh\nenv\n', { mode: 0o700 });
  for (const verb of ["route-to", "serve", "serve"]) {
    const ran = spawnSync("/bin/sh", [starter, verb], { env, cwd: home, encoding: "utf8" });
    assert.equal(ran.status, 0, ran.stderr);
    const started = verb === "serve" ? fs.readFileSync(path.join(home, "run", "serve.log"), "utf8") : ran.stdout;
    assert.doesNotMatch(started, /^(OPENCODE_CONFIG_CONTENT|KUVO_VERSION|KUVO_TZ)=/m);
    assert.ok(started.split("\n").includes(`PATH=${path.join(home, "bin")}:${env.PATH}`), "uses this start's PATH");
    assert.equal(fs.readFileSync(legacy, "utf8"), contents, "the old launch stays available for migration and rollback");
  }
});

test("the Rust launcher refuses to start a selected legacy release", { skip: process.platform === "win32" }, t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const starter = path.join(home, betaBin, "kuvo-start");
  write(starter, fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
  write(path.join(home, betaBin, "kuvo-link.js"), "// Kuvo folder layout 23 123456789abc\n// Kuvo resident serve v1\n");
  write(path.join(home, betaBin, "..", "box.json"), '{"launch":"typescript"}');
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "engine", "2.2.6", "opencode"), '#!/bin/sh\nenv\n', { mode: 0o700 });
  fs.symlinkSync(betaBin, path.join(home, "bin"));
  write(path.join(home, "box", "kind"), "mac\n");
  write(path.join(home, "run", "launch.env"), "KUVO_TZ=Europe/London\nOPENCODE_CLIENT=desktop\n");
  const ran = spawnSync("/bin/sh", [starter, "serve"], { env, cwd: home, encoding: "utf8" });
  assert.equal(ran.status, 1, ran.stderr);
  assert.match(ran.stderr, /Rust release isn't selected/);
  assert.equal(fs.existsSync(path.join(home, "run", "serve.log")), false);
});

/** A beta computer about to take the Rust release: its home, the staged pack, and the updater's mark. */
function betaComputer(root, { setup = { managed: true, checkpointed: true } } = {}) {
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const keeper = fs.readFileSync(keeperSource, "utf8").replaceAll("@ENGINE@", "2.2.6");
  // The Rust switch validates that the previous release has a keeper; this
  // fixture has no running beta keeper. The failure case supplies its own
  // external predecessor launcher to observe the call back to it.
  write(path.join(home, betaBin, "kuvo-start"), "#!/bin/sh\nexit 77\n", { mode: 0o700 });
  write(path.join(home, betaBin, "kuvo-link.js"), "// the beta's link\n");
  write(path.join(home, betaBin, "box-version"), "0.8.0-beta.48\n");
  write(path.join(home, rustBin, "kuvo-start"), keeper, { mode: 0o700 });
  write(path.join(home, rustBin, "kuvo-switch-from-beta"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-switch-from-beta", import.meta.url)), { mode: 0o700 });
  fs.symlinkSync(rust.file, path.join(home, rustBin, "kuvo-box"));
  write(path.join(home, rustBin, "..", "box.json"), JSON.stringify({ kuvo: "box/1", version: "0.8.0", launch: "rust" }));
  fs.symlinkSync(betaBin, path.join(home, "bin"));
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "run", "link.json"), JSON.stringify({ phones: [], name: "Beta",
    setup: { id: "set_beta", epoch: 1, primary: "key", sign: "sign", role: "primary", ...setup } }));
  write(path.join(home, "workspace", "notes.txt"), "saved before the switch");
  // The updater notes the release it leaves, then runs the staged keeper (update.ts, activate).
  write(path.join(home, "run", "previous"), betaBin + "\n");
  // A switch leaves the keeper off here, so it stops after selecting.
  write(path.join(home, "run", "off"), "");
  return { env, home };
}

/** A process whose command line names `bundle`, as the beta's own SSH requests do. */
function requestOf(bundle, env) {
  return launch(process.execPath, ["-e", "process.on('SIGTERM', () => process.exit(0)); setInterval(() => {}, 1000)", bundle, "box", "route"], env, path.dirname(bundle));
}

/** The staged keeper's switch, run as the beta's updater runs it (a beta process of its own). */
function switchTo(home, env) {
  const updater = spawn(process.execPath, ["-e", `
    const { spawnSync } = require("node:child_process");
    const ran = spawnSync("sh", [process.argv[1], "stop", "--switch", process.argv[2], "restart"], { encoding: "utf8" });
    process.stdout.write(JSON.stringify({ status: ran.status, out: ran.stdout + ran.stderr }));
  `, path.join(home, rustBin, "kuvo-start"), rustBin, path.join(home, "bin", "kuvo-link.js"), "update", "--switch"],
  { env, cwd: home, stdio: ["ignore", "pipe", "inherit"] });
  let text = "";
  updater.stdout.setEncoding("utf8").on("data", chunk => { text += chunk; });
  return new Promise(resolve => updater.on("exit", () => resolve(JSON.parse(text))));
}

const alive = pid => {
  try { process.kill(pid, 0); return true; } catch { return false; }
};

test("the switch ends the beta's earlier requests before Rust starts, and nothing else", { skip: process.platform === "win32", timeout: 60000 }, async t => {
  const root = fs.realpathSync(scratch());
  const { env, home } = betaComputer(root);
  const other = path.join(root, "other", ".kuvo-code", "bin", "kuvo-link.js");
  write(other, "// another account's beta\n");
  const earlier = requestOf(path.join(home, "bin", "kuvo-link.js"), env);
  const unrelated = requestOf(other, env);
  t.after(async () => {
    await earlier.stop();
    await unrelated.stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  await until(() => spawnSync("ps", ["-ww", "-o", "command=", "-p", String(earlier.child.pid)], { encoding: "utf8" })
    .stdout.includes("kuvo-link.js box route"), "the beta's request is running");
  const ran = await switchTo(home, env);
  assert.equal(ran.status, 0, ran.out);
  assert.equal(fs.readlinkSync(path.join(home, "bin")), rustBin);
  // The beta's request ended (told to, by its own pid); another home's didn't.
  await until(() => !alive(earlier.child.pid), "the beta's earlier request still runs");
  assert.equal(alive(unrelated.child.pid), true);
  // The home was saved as the beta left it, its selection with it.
  const copy = path.join(home, "backups", "before-rust");
  assert.equal(fs.readlinkSync(path.join(copy, "bin")), betaBin);
  assert.equal(fs.readFileSync(path.join(copy, "workspace", "notes.txt"), "utf8"), "saved before the switch");
});

test("an unreadable Rust release is not treated as a beta migration", { skip: process.platform === "win32", timeout: 60000 }, async t => {
  const root = fs.realpathSync(scratch());
  const { env, home } = betaComputer(root);
  // A native release may have lost its launch identity while it still runs.
  write(path.join(home, betaBin, "kuvo-box"), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  write(path.join(home, betaBin, "..", "box.json"), "{damaged");
  const resident = launch(process.execPath, ["-e", "process.stdin.resume()", path.join(home, "bin", "kuvo-box"), "serve"], env, home);
  write(path.join(home, "run", "link.pid"), String(resident.child.pid));
  t.after(async () => {
    await resident.stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const ran = await switchTo(home, env);
  assert.equal(ran.status, 1, ran.out);
  assert.match(ran.out, /cannot read the selected Rust release/);
  assert.equal(fs.readlinkSync(path.join(home, "bin")), betaBin);
  assert.equal(fs.existsSync(path.join(home, "run", "previous")), false);
  assert.equal(fs.existsSync(path.join(home, "backups", "before-rust")), false);
  assert.equal(alive(resident.child.pid), true, "the selected resident was left running");
});

for (const [kind, setup, layout] of [
  ["a setup the beta hasn't converted", { managed: true, checkpointed: false }, '{"version":23}\n'],
  ["a layout step under way", { managed: true, checkpointed: true }, '{"version":22,"upgradingTo":23}\n'],
]) {
  test(`a beta home with ${kind} stays on the beta, nothing stopped`, { skip: process.platform === "win32", timeout: 60000 }, async t => {
    const root = fs.realpathSync(scratch());
    const { env, home } = betaComputer(root, { setup });
    write(path.join(home, "folder-version.json"), layout);
    const earlier = requestOf(path.join(home, "bin", "kuvo-link.js"), env);
    t.after(async () => {
      await earlier.stop();
      fs.rmSync(root, { recursive: true, force: true });
    });
    const ran = await switchTo(home, env);
    assert.equal(ran.status, 1, ran.out);
    assert.match(ran.out, /tries again on its own/);
    assert.equal(fs.readlinkSync(path.join(home, "bin")), betaBin);
    assert.equal(fs.existsSync(path.join(home, "run", "previous")), false, "the updater tries again later");
    assert.equal(fs.existsSync(path.join(home, "backups", "before-rust")), false);
    assert.equal(alive(earlier.child.pid), true, "nothing of the beta's was stopped");
  });
}

test("a beta computer without room for the switch's copy stays on the beta, nothing stopped, and says what to free", { skip: process.platform === "win32", timeout: 60000 }, async t => {
  const root = fs.realpathSync(scratch());
  const { env, home } = betaComputer(root);
  const earlier = requestOf(path.join(home, "bin", "kuvo-link.js"), env);
  t.after(async () => {
    await earlier.stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  // (A scratch home's free space as the test says: 100 MB.)
  const ran = await switchTo(home, { ...env, KUVO_TEST_DISK_FREE: String(100 << 20) });
  assert.equal(ran.status, 1, ran.out);
  assert.match(ran.out, /There isn’t room on this computer to update Kuvo: it needs about \d+ GB free, and 0 GB is\. Free some space/);
  assert.match(ran.out, /carries on by itself/);
  assert.equal(fs.readlinkSync(path.join(home, "bin")), betaBin);
  assert.equal(fs.existsSync(path.join(home, "run", "previous")), false, "the updater tries again later");
  assert.equal(fs.existsSync(path.join(home, "backups", "before-rust")), false);
  assert.equal(alive(earlier.child.pid), true, "nothing of the beta's was stopped");
});

test("a switch whose copy fails once the beta stopped starts the beta again and stays on it", { skip: process.platform === "win32", timeout: 60000 }, async t => {
  const root = fs.realpathSync(scratch());
  const { env, home } = betaComputer(root);
  // The beta's own keeper, as far as this case goes: it notes what it's asked to do.
  const asked = path.join(root, "asked");
  write(path.join(home, betaBin, "kuvo-start"), `printf '%s\\n' "$*" >>'${asked}'\n`, { mode: 0o700 });
  // The Rust box's copy fails with the beta stopped (a disk that filled meanwhile, say).
  const program = path.join(home, rustBin, "kuvo-box");
  fs.rmSync(program);
  write(program, `#!/bin/sh\n[ "$*" = preserve-before-rust ] && { echo "No space left on device" >&2; exit 1; }\nexec '${rust.file}' "$@"\n`, { mode: 0o700 });
  const earlier = requestOf(path.join(home, "bin", "kuvo-link.js"), env);
  t.after(async () => {
    await earlier.stop();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const ran = await switchTo(home, env);
  assert.equal(ran.status, 1, ran.out);
  assert.equal(fs.readlinkSync(path.join(home, "bin")), betaBin, "the beta stays selected");
  assert.equal(fs.existsSync(path.join(home, "run", "previous")), false, "the updater tries again later");
  assert.deepEqual(fs.readFileSync(asked, "utf8").trim().split("\n"), ["start"], "the beta is started again");
  assert.equal(fs.existsSync(path.join(home, "run", ".launching")), false, "the keeper's lock is let go");
});
