// The resident reads the helper's permission facts, not the client's process or OS.
// The test process stands in for the helper; no OS permission is read or changed.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import { createHmac } from "node:crypto";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, launch, localRelay, privateHome, readJSON, scratch, startBox, request, until, write } from "./adapter.mjs";
import { standInEngine } from "./engine.mjs";
import { seed } from "./fixtures.mjs";
import { offShape } from "./match.mjs";

const binary = boxBinary();
const route = "kuvo/box/permissions";
async function fixture(t, mac) {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const env = isolatedEnv(root);
  const engine = await standInEngine(root, env);
  const relay = await localRelay();
  let box;
  t.after(async () => {
    await box?.stop();
    await Promise.all([engine.close(), relay.close()]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  });
  privateHome(home);
  seed(home, root, mac, engine.record);
  write(path.join(root, ".kuvo-code-adding"), "");
  box = startBox({ binary, home, env, relay, mac });
  const record = await box.ready();
  await until(async () => {
    try { return (await request(record, "GET", "kuvo/info")).status === 200; }
    catch { return false; }
  }, () => `The resident has not installed its routes: ${box.log()}`);
  const ask = async (method = "GET", body, status = 200) => {
    const answer = await request(record, method, route, body);
    assert.equal(answer.status, status, answer.text);
    assert.equal(offShape(method, route, answer), null);
    return answer.json;
  };
  return { home, ask };
}

const facts = { applies: false, name: null, known: false, screenRecording: null, accessibility: null, bundle: null, list: [] };
test("a machine with no helper says that no macOS permissions apply", async t => {
  const { home, ask } = await fixture(t, false);
  write(path.join(home, "run/permissions.json"), JSON.stringify({ v: 1, pid: process.pid, observedAt: Date.now(), started: Math.floor(Date.now() / 1000 - process.uptime()), screenRecording: true, accessibility: true }));
  assert.deepEqual(await ask(), facts);
  assert.deepEqual(await ask("POST", { ask: "accessibility" }, 409), { message: "Nothing on this computer needs macOS's permission." });
  assert.deepEqual(await ask("POST", { later: "accessibility" }, 409), { message: "Nothing on this computer needs macOS's permission." });
});

test("a Mac keeps Not Now until the helper says macOS allowed that permission", { skip: process.platform !== "darwin" }, async t => {
  const { home, ask } = await fixture(t, true);
  const file = path.join(home, "run/permissions.json");
  const started = Math.floor(Date.now() / 1000 - process.uptime());
  const note = fields => write(file, JSON.stringify({ v: 1, pid: process.pid, observedAt: Date.now(), started, screenRecording: true, accessibility: false, ...fields }));
  const unknown = await ask();
  assert.equal(unknown.applies, true);
  assert.equal(unknown.known, false);
  assert.equal(unknown.bundle, path.join(home, "bin/Kuvo Helper.app"));
  assert.deepEqual(unknown.list.map(({ id, allowed, asks }) => ({ id, allowed, asks })), ["screenRecording", "accessibility", "fullDiskAccess"].map(id => ({ id, allowed: null, asks: false })));
  note({});
  let answer = await ask();
  assert.equal(answer.known, true);
  assert.equal(answer.screenRecording, true);
  assert.equal(answer.accessibility, false);
  assert.deepEqual(answer.list.map(({ allowed, asks }) => [allowed, asks]), [[true, false], [false, true], [null, false]]);
  answer = await ask("POST", { later: "accessibility" });
  assert.equal(answer.list[1].asks, false);
  assert.deepEqual(readJSON(path.join(home, "box/permissions-later.json")), { later: ["accessibility"] });
  assert.equal((await ask()).list[1].asks, false);
  note({ accessibility: true, fullDiskAccess: false });
  answer = await ask();
  assert.equal(answer.list[1].allowed, true);
  assert.equal(answer.list[2].asks, true);
  note({});
  assert.equal((await ask()).list[1].asks, true);
  note({ started: started - 3600 });
  assert.deepEqual(await ask(), unknown);
  assert.deepEqual(await ask("POST", { ask: "unrecognized" }, 400), { message: "Say which permission to ask for, or to ask about later." });
  assert.deepEqual(await ask("POST", { later: "unrecognized" }, 400), { message: "Say which permission to ask for, or to ask about later." });
});

test("a Mac's next permission read asks the helper to look again", { skip: process.platform !== "darwin" }, async t => {
  const { home, ask } = await fixture(t, true);
  const password = "fixture".repeat(8);
  const started = Math.floor(Date.now() / 1000 - process.uptime());
  let allowed = false, knows = true;
  const asked = [];
  let copy;
  const note = () => write(path.join(home, "run/permissions.json"), JSON.stringify({ v: 1, pid: process.pid, observedAt: Date.now(), started, screenRecording: allowed, accessibility: false }));
  const host = http.createServer(async (req, res) => {
    const body = [];
    for await (const chunk of req) body.push(chunk);
    const answer = (status, json) => { res.writeHead(status, { "content-type": "application/json", connection: "close" }); res.end(JSON.stringify(json)); };
    if (req.url === "/hello") {
      const { nonce } = JSON.parse(Buffer.concat(body));
      const proof = createHmac("sha256", password).update(["kuvo-host-hello", nonce, `127.0.0.1:${host.address().port}`].join("\0")).digest("hex");
      return answer(200, { proof });
    }
    if (req.headers.authorization !== `Bearer ${password}`) return answer(401, {});
    if (req.url === "/permissions" && knows) { note(); return answer(200, {}); }
    if (req.url === "/permissions/ask" && knows) { asked.push(JSON.parse(Buffer.concat(body))); return answer(200, copy ? { copy } : {}); }
    answer(404, {});
  });
  await new Promise(resolve => host.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => host.close(resolve)));
  write(path.join(home, "run/host.json"), JSON.stringify({ url: `http://127.0.0.1:${host.address().port}`, password }), { mode: 0o600 });
  note();
  assert.equal((await ask()).screenRecording, false);
  allowed = true;
  assert.equal((await ask()).screenRecording, true);
  // macOS lists only a program that asked, so the helper asks before a client opens the list.
  assert.deepEqual(asked, [], "nothing is asked by a read");
  const answer = await ask("POST", { ask: "accessibility" });
  assert.deepEqual(asked, [{ permission: "accessibility", app: null }]);
  assert.deepEqual(answer.list.map(({ id, allowed, asks }) => ({ id, allowed, asks })), (await ask()).list.map(({ id, allowed, asks }) => ({ id, allowed, asks })), "asking puts nothing off");
  assert.ok(answer.list.every(each => each.waitingLine.startsWith("Switch on Kuvo Helper in the list.") && each.byHand && each.byHandLine.startsWith("Drag Kuvo Helper")));
  assert.deepEqual(answer.list.map(each => /Quit & Reopen/.test(each.waitingLine)), [true, false, true]);
  // Whether the copy of it in Kuvo.app asked too is kept beside the list, with what kept it from asking.
  assert.deepEqual(answer.copy, { state: "unregistered" });
  const app = "/Applications/Kuvo.app";
  write(path.join(home, "run/app.json"), JSON.stringify({ desktop: app, at: 1 }), { mode: 0o600 });
  for (copy of [{ state: "failed", why: "The application cannot be opened: -10810" }, { state: "private" }, { state: "asked" }]) {
    assert.deepEqual((await ask("POST", { ask: "accessibility" })).copy, copy);
    assert.deepEqual(asked.at(-1), { permission: "accessibility", app });
    assert.deepEqual((await ask()).copy, copy);
  }
  // One that doesn't say, or says what this Kuvo doesn't know: nothing is claimed.
  for (copy of [undefined, { state: "later" }]) assert.equal("copy" in await ask("POST", { ask: "accessibility" }), false);
  // A helper from before it could still leaves the list to be opened.
  knows = false; allowed = false;
  assert.equal((await ask("POST", { ask: "screenRecording" })).screenRecording, true);
});

test("a machine's permission note must come from the helper that keeps it", { skip: process.platform !== "darwin" }, async t => {
  const { home, ask } = await fixture(t, false);
  const env = isolatedEnv(path.dirname(home));
  const standIn = (...args) => launch(process.execPath, ["-e", "setInterval(() => {}, 1000)", ...args], env, home);
  const keeper = standIn(path.join(home, "bin/kuvo-start"), "keep");
  const helper = standIn(path.join(home, "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"), "keep-machine");
  const watcher = standIn(path.join(home, "bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper"), "watch-machine");
  t.after(() => Promise.all([keeper.stop(), helper.stop(), watcher.stop()]));
  const started = Math.floor(Date.now() / 1000);
  write(path.join(home, "run/machine-helper"), "");
  write(path.join(home, "run/box.pid"), String(keeper.child.pid));
  write(path.join(home, "run/machine-keeper"), `${keeper.child.pid} ${helper.child.pid}\n`);
  const note = (pid, fullDiskAccess, observedAt = Date.now()) => write(path.join(home, "run/permissions.json"), JSON.stringify({ v: 1, pid, started, observedAt, fullDiskAccess, screenRecording: true, accessibility: true }));
  note(helper.child.pid, false);
  let answer = await ask();
  assert.equal(answer.known, true);
  assert.equal(answer.screenRecording, null);
  assert.deepEqual(answer.list.map(({ id, allowed, asks }) => ({ id, allowed, asks })), [{ id: "fullDiskAccess", allowed: false, asks: true }]);
  note(watcher.child.pid, true);
  assert.equal((await ask()).known, false);
  note(helper.child.pid, true);
  assert.equal((await ask()).list[0].allowed, true);
  note(helper.child.pid, true, Date.now() - 60_000);
  assert.equal((await ask()).known, false);
});
