// Hold the keeper's decision open after its authenticated health check. The
// previous writer and the candidate use the same storage, as after 0.8.0.
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:http";
import { createConnection } from "node:net";
import { createInterface } from "node:readline";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, boxCommand, launch, queueReady, readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { freePort, headers, keptListener, stopPids, twoReleases } from "./claude.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { toolDoor } from "./tool-door.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";

const session = "ses_trial", clock = "ses_alarm", composer = "ses_composer";
const message = "Handed over by the app", due = "Due during the switch";
const alarm = "From the tool";
const prefix = value => ({ changes: [{ path: ["branch_prefix"], value }] });

async function health(here, resident) {
  const record = await resident.ready();
  const checked = await until(async () => {
    const answer = await here.command(["resident-info", String(record.pid)]);
    return answer.code === 0 && answer;
  }, () => resident.log(), 15000);
  assert.equal(JSON.parse(checked.text).serverGeneration, record.generation);
  return record;
}

async function fixture(t) {
  const { computer, relay } = await bench(t, { agents: true });
  const here = await computer("Studio"), peer = await computer("Lab");
  const { home, agents } = here;
  const { main } = seedPeerSetup(home, relay.url, 1);
  seedPeerSetup(peer.home, relay.url, 2);
  const address = Buffer.from(main.address, "base64url");
  const { old, next } = twoReleases(boxBinary(), home, here.env, relay, null);
  const installed = folder => boxBinary(path.join(home, folder, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box"));
  const selected = path.join(home, "active-release"), previous = path.join(home, "run/previous");
  write(selected, old);
  for (const [box, name] of [[here, "ivy"], [peer, "mira"]]) {
    const id = "bot_" + name, directory = path.join(box.home, "bots", id);
    const at = "2026-10-01T09:00:00Z";
    write(path.join(directory, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
    write(path.join(directory, "session"), "ses_" + name);
    box.agents.seed("ses_" + name, { directory, metadata: { kuvo: { bot: id } } });
  }
  for (const id of [session, clock, composer]) agents.seed(id, { directory: home });
  const other = peer.start();
  const lab = await other.ready();
  const first = here.start(installed(old)), before = await first.ready();
  const ask = here.connect(before);
  await queueReady(ask);
  const made = await ask("POST", "kuvo/work-queue/items", { operation: "trial-item", title: "Trial" }, headers);
  assert.equal(made.status, 200, made.text);
  const item = "kuvo/work-queue/items/" + made.json.item.id;
  await until(async () => (await ask("GET", "kuvo/group_chats/candidates", undefined, headers)).json?.candidates?.some(
    p => p.canJoin && p.person.member.bot === "bot_mira"), () => first.log() + other.log(), 30000);
  const created = await ask("POST", "kuvo/group_chats", { operation: "trial-chat", host: main.key, leader: "bot_ivy", members: [{ bot: "bot_mira" }] }, headers);
  assert.equal(created.status, 200, created.text);
  const { groupChat } = created.json, chat = "kuvo/group_chats/" + groupChat.id;
  await first.stop();
  await until(() => !relay.has(address), "The original resident stayed connected.");
  setWakes(home, clock, { wakes: { [Math.floor(Date.now() / 1000) - 3 + "-Trial1"]: due } });
  const sends = [
    ["PATCH", item, { comment: { text: "Trial note" } }, { ...headers, "x-kuvo-operation": "trial-note" }],
    ["POST", chat + "/send", { operation: "trial-post", groupChat, text: "Trial post", mentions: [], pasted: [] }, headers],
    ["PATCH", "kuvo/config", prefix("trial/"), headers],
    ["POST", "kuvo/sessions/" + session + "/send", { id: "msg_trial", words: message, delivery: "queue" }, headers],
    ["POST", "kuvo/sessions/" + composer + "/delivery?computer=here", { id: "msg_draft", text: "From the composer", message: { files: [] } }, headers],
    ["POST", "kuvo/agent-tools", { name: "schedule_wake_up", session: clock, operation: "trial-tool", arguments: { when: "+4h", note: alarm } }, {}],
  ];
  const count = text => agents.inputs().filter(input => input.includes(text)).length;
  const check = async record => {
    const call = here.connect(record);
    await queueReady(call);
    await until(() => count(due) && count(message) && count("From the composer"), () => JSON.stringify(agents.inputs()), 30000);
    assert.deepEqual([count(due), count(message), count("From the composer")], [1, 1, 1]);
    assert.deepEqual((await agents.users(record, session)).filter(id => id === "msg_trial"), ["msg_trial"]);
    const get = async route => (await call("GET", route, undefined, headers)).json;
    assert.equal((await get(item)).item.notes.filter(row => row.text === "Trial note").length, 1);
    assert.equal((await get(chat + "?host=" + main.key)).page.messages.filter(row => row.text === "Trial post").length, 1);
    assert.equal((await get("kuvo/config")).branch_prefix, "trial/");
    assert.equal(wakesOf(home, clock).wakes.filter(wake => wake.note === alarm).length, 1);
    await until(async () => (await request(lab, "GET", item, undefined, headers)).json?.item?.notes?.filter(row => row.text === "Trial note").length === 1, "The peer never received the note.", 30000);
  };
  return { here, old, next, installed, selected, previous, sends, check, count, connected: () => relay.has(address) };
}

for (const rollback of [false, true]) test("a trial takes no writes before the keeper " + (rollback ? "goes back" : "confirms"), { timeout: 120000 }, async t => {
  const { here, old, next, installed, selected, previous, sends, check, count, connected } = await fixture(t);
  write(previous, old);
  write(selected, next);
  const candidate = here.start(installed(next));
  const record = await health(here, candidate);
  // Keep the caller's original inputs. Only the surviving release can acknowledge them.
  const replies = [];
  const send = (to, call) => request(to, ...call, 40000);
  const waiting = sends.map(call => send(record, call).then(answer => {
    replies.push([call[1], answer.status]);
    return answer;
  }, error => ({ error })));
  await delay(1500);
  assert.deepEqual({ replies, peer: connected(), due: count(due), prompt: count(message), draft: count("From the composer") },
    { replies: [], peer: false, due: 0, prompt: 0, draft: 0 });
  assert.equal(wakesOf(here.home, clock).wakes.some(wake => wake.note === alarm), false);
  let winner = candidate, listener = record;
  if (rollback) {
    await candidate.stop();
    write(selected, old);
    assert.ok((await Promise.all(waiting)).every(answer => answer.error));
  }
  fs.unlinkSync(previous);
  if (rollback) {
    winner = here.start(installed(old));
    listener = await winner.ready();
  }
  for (const [at, call] of sends.entries()) {
    let answer = rollback ? await send(listener, call) : await waiting[at];
    // The Work Queue opens independently, as on a regular restart.
    if (at === 0 && answer.status === 503 && answer.json?.retryToolCall) {
      await queueReady(here.connect(listener));
      answer = await send(listener, call);
    }
    if (call[1].endsWith("/delivery?computer=here")) {
      assert.equal(answer.status, 202, answer.text ?? String(answer.error));
      const receipt = "kuvo/data/messages/" + answer.json.operation;
      await until(async () => (await request(listener, "GET", receipt, undefined, headers)).json?.status === "committed",
        "The app never saw the saved message delivered.", 30000);
    } else {
      assert.equal(answer.status, 200, answer.text ?? String(answer.error));
    }
    assert.ok(!answer.json?.isError, answer.text);
  }
  await check(listener);
  const changed = await request(listener, "PATCH", "kuvo/config", { changes: [{ path: ["permissions"], value: [{ action: "shell", resource: "git push *", effect: "deny" }] }] }, headers);
  assert.equal(changed.status, 200, changed.text);
  await winner.stop();
  write(previous, rollback ? old : next);
  const following = "versions/0.8.0-beta.3-123456789abc/bin";
  fs.renameSync(path.dirname(path.join(here.home, rollback ? next : old)), path.dirname(path.join(here.home, following)));
  write(path.join(here.home, following, "..", "box.json"), JSON.stringify({ kuvo: "box/1", launch: "rust", version: "0.8.0-beta.3" }));
  write(selected, following);
  const last = here.start(installed(following));
  const final = await health(here, last);
  fs.unlinkSync(previous);
  await check(final);
});

test("the keeper can die on either side of confirmation without admitting a canceled request", {
  skip: process.platform === "win32" && "The Windows keeper's job ends its worker with it.", timeout: 90000,
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Alone");
  const { home, env } = here;
  const binary = boxBinary();
  const { old, next, control } = twoReleases(binary, home, env, relay, null);
  const previous = path.join(home, "run/previous");
  const serve = path.join(home, "run/serve.json");
  const start = () => boxCommand(binary, home, env, relay, ["keep"]);
  const first = here.start();
  const initial = await first.ready();
  assert.equal((await request(initial, "PATCH", "kuvo/config", prefix("before/"), headers)).status, 200);
  await first.stop();
  await control(["select", old]);
  await control(["select", next]);
  // Its real first transaction holds up the health check long enough to lose
  // the keeper. Nobody's connected and it needs no relay for confirmation.
  const lock = new DatabaseSync(path.join(home, "box/settings.db"));
  const residents = [];
  let keeper;
  try {
    let record;
    try {
      lock.exec("BEGIN IMMEDIATE");
      keeper = start();
      record = await until(() => {
        if (!fs.existsSync(serve)) return;
        const seen = readJSON(serve);
        return seen.pid !== initial.pid && seen;
      }, keeper.log, 15000);
      residents.push(record.pid);
      keeper.child.kill("SIGKILL");
      await keeper.exited;
    } finally { lock.close(); }
    await health(here, { ready: () => record, log: keeper.log });
    const abandoned = request(record, "PATCH", "kuvo/config", JSON.stringify(prefix("withdrawn/")) + " ".repeat(256 * 1024), headers, 300);
    await assert.rejects(abandoned, { code: "ABORT_ERR" });
    let answered = false;
    const info = request(record, "GET", "kuvo/info", undefined, headers, 30000).then(answer => {
      answered = true;
      return answer;
    });
    await delay(1250);
    assert.ok(fs.existsSync(previous));
    assert.equal(answered, false);
    keeper = start();
    assert.equal((await info).json.serverGeneration, record.generation);
    assert.ok(!fs.existsSync(previous));
    const current = async () => (await request(record, "GET", "kuvo/config", undefined, headers)).json.branch_prefix;
    assert.equal(await current(), "before/");
    assert.equal((await request(record, "PATCH", "kuvo/config", prefix("confirmed/"), headers)).status, 200);
    keeper.child.kill("SIGKILL");
    await keeper.exited;
    assert.equal(await current(), "confirmed/");
    keeper = start();
    assert.equal((await keptListener(home, keeper)).pid, record.pid);
    assert.equal(await current(), "confirmed/");
  } finally {
    await control(["off"]);
    await keeper?.stop();
    await stopPids(residents);
  }
});

for (const failed of ["rolled back", "replaced", "refused by the bridge"]) test("a trial stays closed when " + failed, {
  skip: failed === "refused by the bridge" && process.platform === "win32", timeout: 45000,
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Home");
  const { home, env } = here;
  const { old, next } = twoReleases(boxBinary(), home, env, relay, null);
  const previous = path.join(home, "run/previous"), selector = path.join(home, "active-release");
  const bridge = failed === "refused by the bridge";
  write(previous, old);
  if (bridge) fs.symlinkSync(next, path.join(home, "bin"));
  else write(selector, next);
  const candidate = here.start(boxBinary(path.join(home, next, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box")));
  const record = await health(here, candidate);
  const reply = request(record, "PATCH", "kuvo/config", prefix("never/"), headers).catch(() => null);
  if (bridge) {
    // The beta keeper additionally checks its own Helper. A failed first
    // crossing leaves Rust selected and publishes a refusal before unlinking.
    assert.notEqual((await here.command(["resident-info", String(record.pid), "--own-helper"])).code, 0);
    write(path.join(home, "run/update-cannot"), "1790000000 0.8.0-beta.2 123456789abc\n");
  } else if (failed === "rolled back") {
    write(selector, old);
  } else {
    write(path.join(home, "run/other"), old);
    fs.renameSync(path.join(home, "run/other"), previous);
  }
  if (failed !== "replaced") fs.unlinkSync(previous);
  const answer = await reply;
  assert.ok(!answer || answer.status === 503, answer?.text);
  assert.notEqual((await candidate.exited).code, 0);
  if (failed === "replaced") fs.unlinkSync(previous);
  const started = here.start();
  const now = await request(await started.ready(), "GET", "kuvo/config", undefined, headers);
  assert.equal(now.status, 200, now.text);
  assert.notEqual(now.json.branch_prefix, "never/");
});

test("the old SSH settings writer cannot change a key during a trial", async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Machine");
  const { home, env } = here;
  const { old, next } = twoReleases(boxBinary(), home, env, relay, null);
  const previous = path.join(home, "run/previous");
  const file = path.join(home, "box/keys/KUVO_KEY_EXAMPLE");
  const change = () => here.command(["box", "key", "KUVO_KEY_EXAMPLE"], "synthetic");
  write(path.join(home, "active-release"), next);
  write(previous, old);
  assert.notEqual((await change()).code, 0);
  assert.ok(!fs.existsSync(file));
  fs.unlinkSync(previous);
  assert.equal((await change()).code, 0);
  assert.equal(fs.readFileSync(file, "utf8"), "synthetic");
});

test("an update refused while opening its stores leaves the older files in charge", { timeout: 45000 }, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Late");
  const { home, env } = here;
  const { old, next } = twoReleases(boxBinary(), home, env, relay, null);
  const previous = path.join(home, "run/previous"), selected = path.join(home, "active-release");
  const settings = path.join(home, "box/kuvo-settings-v1.json");
  const folder = path.join(home, "wakes", clock);
  const wake = path.join(folder, "wakes", Math.floor(Date.now() / 1000 + 3600) + "-Once01");
  write(settings, JSON.stringify({ branch_prefix: "before/" }));
  write(path.join(folder, "session"), clock);
  write(path.join(folder, "directory"), home);
  write(wake, "Before the trial");
  write(selected, next);
  write(previous, old);
  const lock = new DatabaseSync(path.join(home, "box/settings.db"));
  const program = boxBinary(path.join(home, next, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box"));
  let candidate;
  try {
    lock.exec("BEGIN IMMEDIATE");
    candidate = here.start(program);
    await candidate.ready();
    write(selected, old);
    fs.unlinkSync(previous);
  } finally { lock.close(); }
  assert.notEqual((await candidate.exited).code, 0, candidate.log());
  assert.equal(fs.readFileSync(wake, "utf8"), "Before the trial");
  // The earlier release can still change either source. A later trial must see both.
  write(settings, JSON.stringify({ branch_prefix: "later/" }));
  write(wake, "After going back");
  write(previous, old);
  write(selected, next);
  const retry = here.start(program);
  const record = await health(here, retry);
  fs.unlinkSync(previous);
  const config = await request(record, "GET", "kuvo/config", undefined, headers);
  assert.equal(config.json.branch_prefix, "later/");
  assert.deepEqual(wakesOf(home, clock).wakes.map(row => row.note), ["After going back"]);
});

test("an SSH change still reading its input when the trial starts cannot write", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const { home, env } = await computer("Slow");
  const child = launch(boxBinary().file, ["box", "key", "KUVO_KEY_EXAMPLE"], { ...env, KUVO_HOME: home }, home);
  t.after(() => child.stop());
  // More than the stdin pipe holds, so this knows the writer is reading.
  await new Promise((resolve, reject) => child.child.stdin.write("a".repeat(1024 * 1024), error => error ? reject(error) : resolve()));
  write(path.join(home, "run/previous"), "versions/0.8.0-beta.1-123456789abc/bin");
  child.child.stdin.end();
  assert.notEqual((await child.exited).code, 0, child.log());
  assert.ok(!fs.existsSync(path.join(home, "box/keys/KUVO_KEY_EXAMPLE")));
});

for (const matches of [true, false, "committed"]) test(matches === "committed"
  ? "Helper inspection follows the committed key before its selection file is repaired"
  : matches
  ? "a delayed Helper can confirm locally without changing its identity"
  : "an unrelated Helper identity cannot pass the local probe", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Mac");
  const { home, env } = here;
  seedPeerSetup(home, relay.url);
  const { old, next } = twoReleases(boxBinary(), home, env, relay, null);
  const file = path.join(home, "run/link.json");
  let committed, stale;
  if (matches === "committed") {
    const run = here.start();
    const opened = await here.connect(await run.ready())("GET", "kuvo/setup");
    assert.equal(opened.status, 200, opened.text);
    await run.stop();
    committed = readJSON(file);
    assert.ok(committed.keyNow && committed.formatVersion === 2);
    stale = JSON.stringify({ ...committed, keyNow: Buffer.alloc(32, 8).toString("base64url") });
    write(file, stale);
  }
  const password = "helper-fixture";
  const requests = [];
  let release;
  const hold = new Promise(resolve => { release = resolve; });
  const host = createServer(async (req, res) => {
    const bytes = [];
    for await (const chunk of req) bytes.push(chunk);
    const input = JSON.parse(Buffer.concat(bytes).toString());
    const send = data => res.writeHead(200, { "content-type": "application/json", "x-kuvo-host-version": "1" }).end(JSON.stringify(data));
    if (req.url === "/hello") {
      return send({ proof: createHmac("sha256", password).update(`kuvo-host-hello\0${input.nonce}\0${req.headers.host}`).digest("hex") });
    }
    if (req.headers.authorization !== "Bearer " + password) return res.writeHead(401).end();
    requests.push(req.url);
    if (req.url === "/keys/names") return send({ names: [] });
    const bytesOf = n => Buffer.alloc(32, n).toString("base64url");
    await hold;
    const selected = !committed || (input.keyNow ?? readJSON(file).keyNow) === committed.keyNow;
    const n = matches && selected ? 1 : 7;
    send({ key: bytesOf(n), sign: bytesOf(n), secret: bytesOf(n + 50) });
  });
  host.listen(0, "127.0.0.1");
  await once(host, "listening");
  t.after(() => { release(); host.close(); host.closeAllConnections(); });
  write(path.join(home, "box/kind"), "mac");
  write(path.join(home, "run/host.json"), JSON.stringify({ url: "http://127.0.0.1:" + host.address().port, password }));
  write(path.join(home, "active-release"), next);
  write(path.join(home, "run/previous"), old);
  const trial = here.start(boxBinary(path.join(home, next, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box")));
  const record = await trial.ready();
  await until(() => requests.length, trial.log, 10000);
  assert.notEqual((await here.command(["resident-info", String(record.pid)])).code, 0);
  release();
  if (matches) {
    await health(here, trial);
    assert.deepEqual(requests, ["/link/inspect"]);
    if (committed) assert.equal(fs.readFileSync(file, "utf8"), stale);
    fs.unlinkSync(path.join(home, "run/previous"));
    assert.equal((await request(record, "GET", "kuvo/info", undefined, headers)).status, 200);
    // Other services can now use the Helper. Reuse the identity it inspected.
    assert.deepEqual(requests.filter(route => route.startsWith("/link/")), ["/link/inspect"]);
  } else {
    assert.notEqual((await trial.exited).code, 0, trial.log());
    assert.match(trial.log(), /local setup membership/);
    assert.deepEqual(requests, ["/link/inspect"]);
  }
});

// Through the tools' own socket, and by the address an agent was given before there was one.
for (const door of ["socket", "address"]) for (const rollback of [false, true]) test("a held forwarder keeps its tool connection through " +
  (rollback ? "rollback" : "confirmation") + (door === "address" ? ", at the address of an earlier release" : ""), {
  timeout: 120000,
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("Forwarder");
  const { home, env } = here;
  const { old, next } = twoReleases(boxBinary(), home, env, relay, null);
  // (What the earlier release left: the port and key it told, and its OpenCode's server at work.)
  const port = door === "address" && await freePort();
  if (port) {
    write(path.join(home, "run/agents/relay.json"), JSON.stringify({ port, keys: { "@engine": "earlier-key" } }));
    write(path.join(home, "run/agents/opencode/server.json"), JSON.stringify({ pid: 999999999, port: 1, password: "p", version: "earlier", startIdentity: "earlier" }));
  }
  const first = here.start();
  assert.equal((await request(await first.ready(), "GET", "kuvo/info", undefined, headers)).status, 200);
  assert.equal(readJSON(path.join(home, "run/agents/relay.json")).port, port || undefined, "nobody new is told of a port");
  const told = port ? { KUVO_TOOL_RELAY: `http://127.0.0.1:${port}/mcp`, KUVO_TOOL_RELAY_KEY: "Bearer earlier-key" } : toolDoor(home, "@engine");
  const program = door === "address" && process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN || boxBinary().file;
  const client = launch(boxBinary(program).file, ["mcp"], {
    ...env, KUVO_HOME: home, ...told, KUVO_TOOL_TIMEOUT: "960000",
  }, home, "pipe");
  t.after(() => client.stop());
  const lines = createInterface({ input: client.child.stdout })[Symbol.asyncIterator]();
  async function ask(id, method, params) {
    client.child.stdin.write(JSON.stringify({jsonrpc: "2.0", id, method, params}) + "\n");
    for (;;) {
      const line = await lines.next();
      assert.ok(!line.done, client.log());
      const answer = JSON.parse(line.value);
      if (answer.id === undefined) continue;
      assert.equal(answer.id, id);
      assert.ok(answer.result, line.value);
      return answer.result;
    }
  }
  await ask(1, "initialize", { protocolVersion: "2025-06-18" });
  await first.stop();
  write(path.join(home, "active-release"), next);
  const previous = path.join(home, "run/previous");
  write(previous, old);
  const trial = here.start(boxBinary(path.join(home, next, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box")));
  await health(here, trial);
  // A refused connection starts the released forwarder's 80 second retry
  // timer. The old place must already accept connections with no dispatch.
  const socket = port ? createConnection(port, "127.0.0.1") : createConnection(told.KUVO_TOOL_SOCKET);
  try { await once(socket, "connect"); } finally { socket.destroy(); }
  let answered = false;
  const call = ask(2, "tools/call", { name: "find_tools", arguments: { query: "schedule_wake_up" } })
    .finally(() => { answered = true; });
  await delay(1000);
  assert.equal(answered, false);
  if (rollback) {
    await trial.stop();
    write(path.join(home, "active-release"), old);
  }
  fs.unlinkSync(previous);
  if (rollback) await here.start().ready();
  const result = await call;
  assert.ok(!result.isError, JSON.stringify(result));
  assert.match(result.content[0].text, /schedule_wake_up/);
});
