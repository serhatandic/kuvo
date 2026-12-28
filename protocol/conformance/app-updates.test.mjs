// The installed app on Windows and Linux, updated with its computer's own Kuvo
// (docs/architecture/updates-unstoppable.md, "The installed app").
//
// Real: the keeper, the box and their signed releases, switched and confirmed as they are anywhere; the
// app's folder, its versions, its lock and its launcher; a web server in place of GitHub. A stand-in: the
// app's own program (`kuvo-app-stand-in`), which opens nothing. It notes its openings as the app does, and
// the test says for it that it's open, as the app would once its window is drawn.
// A Mac has no such app: these run there only with a folder of the test's own for one.
//
//   KUVO_BOX_BIN=… KUVO_CONFORMANCE_APP_BIN=<kuvo-app-stand-in> node --test protocol/conformance/app-updates.test.mjs
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { boxBinary, holdWindowsFile, launch, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { canUse, headers, heldClaude, result, seedSession, transcript } from "./claude.mjs";
import { digest, encode, envelope, target } from "./install-media.mjs";
import { appFiles, boxPack, carriedLauncher, computer, exe, program, releases, settled, tar, windows } from "./installed-app.mjs";
// MARK: An update

test("the app is switched with its computer's Kuvo, and the one before goes once the new one opened", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  const before = pc.app.launcher();
  const old = pc.open();
  await old.began();
  let box = await pc.on("0.8.0");
  pc.say(old);
  assert.deepEqual(await pc.app_(box).then(({ checked, busy, preparing, ...rest }) => rest), { installed: "0.8.0" });
  // Prepared ahead of its time, beside the one that's open.
  const at = new Date(Date.now() + 3_600_000).toISOString();
  pc.offer("0.8.1", { switchAt: at });
  pc.look();
  await until(() => pc.app.versions().includes("v_0.8.1"), () => `the app's new version should be ready before its time\n${pc.log()}`, 90000);
  assert.deepEqual([pc.app.current(), pc.app.previous(), pc.app.versions()], ["v_0.8.0", undefined, ["v_0.8.0", "v_0.8.1"]]);
  await until(() => !fs.existsSync(path.join(pc.home, "updates/app")), "its download is gone once it's ready");
  // What it carries sets a computer up as an installed one's does: the same files, from the box's own pack.
  const carried = path.join(pc.app.folder, "versions/v_0.8.1/box-release");
  assert.equal(digest(fs.readFileSync(path.join(carried, "box-0.8.1.tar.gz"))), digest(boxPack("0.8.1").bytes));
  assert.deepEqual(fs.readFileSync(path.join(carried, windows ? "kuvo-box.exe" : "kuvo-install-bin")), boxPack("0.8.1").files[`bin/kuvo-box${exe}`]);
  // Its time comes (the same release, signed for now, reaches no keeper: the clock is moved on).
  await pc.powerGoes();
  if (process.platform === "darwin") {
    assert.throws(() => process.kill(box.pid, 0), { code: "ESRCH" }, "power loss must stop the resident before restart");
  }
  const clocked = { ...pc.env };
  pc.env.KUVO_TEST_KEEPER_CLOCK = "1";
  write(path.join(pc.run, "test-keeper-clock.json"), String(3_700_000));
  pc.start();
  box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  assert.equal(pc.app.previous(), "v_0.8.0");
  assert.equal(pc.feed.times("/app-0.8.1.tar.gz"), 1, "it's downloaded once");
  assert.equal(old.ended(), false, "the app that's open goes on");
  // The open app hears of it on the line it follows its computers by.
  const events = await openLine(box, "", "kuvo/computers/events");
  t.after(() => events.close());
  for await (const frame of events.frames()) {
    if (frame.computers?.find(row => row.here)?.appCheck === "0.8.1") break;
  }
  const said = await pc.app_(box);
  assert.equal(said.waiting.version, "0.8.1");
  assert.ok(Math.abs(said.waiting.since - Date.now()) < 60000);
  await old.close();
  assert.deepEqual(pc.app.launcher(), before, "the launcher stays until the new version is known to open");
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "the new version proved itself");
  await until(() => pc.app.versions().length === 1, "one version is left");
  assert.deepEqual([pc.app.current(), pc.app.versions()], ["v_0.8.1", ["v_0.8.1"]]);
  assert.deepEqual(pc.app.launcher(), appFiles("0.8.1")[carriedLauncher]);
  const after = await pc.app_(box);
  assert.deepEqual([after.installed, after.waiting, after.said], ["0.8.1", undefined, undefined]);
  assert.ok(clocked && after.checked > Date.now() - 120000);
});

test("a computer two releases behind, whose app was closed, goes to the newest of both at once", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  await pc.powerGoes();
  pc.offer("0.8.1");
  pc.offer("0.8.2");
  pc.start();
  const box = await pc.on("0.8.2");
  await pc.becomes("0.8.2");
  assert.equal(pc.feed.times("/app-0.8.1.tar.gz"), 0);
  // The next release comes before anyone opened this one: what's gone back to is still the one that's known to open.
  pc.offer("0.8.3");
  pc.look();
  await pc.on("0.8.3");
  await pc.becomes("0.8.3");
  assert.equal(pc.app.previous(), "v_0.8.0");
  await until(() => pc.app.versions().length === 2, () => `two versions at most: ${pc.app.versions()}`);
  assert.deepEqual(pc.app.versions(), ["v_0.8.0", "v_0.8.3"]);
  assert.ok(box);
});

test("a computer without the app updates as it always did, and asks for none", { timeout: 240000 }, async t => {
  const pc = await computer(t, { app: null });
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  for (const [method, body] of [["GET", undefined], ["POST", { version: "0.8.1", process: process.pid }]]) {
    const answer = await request(box, method, "kuvo/box/app", body, { "x-kuvo-from": "app" });
    assert.deepEqual([answer.status, answer.json], [409, { message: "Only Kuvo on a Mac in its own folder has its app register with it." }]);
  }
  assert.equal(pc.feed.times("/app-0.8.1.tar.gz"), 0);
  assert.equal(fs.existsSync(pc.app.folder), false);
});

test("a release that names no app, or one it can't name, updates the computer and leaves the app", { timeout: 300000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1", { apps: null });
  pc.look();
  await pc.on("0.8.1");
  pc.offer("0.8.2", { apps: { url: "file:///etc/passwd", sha256: "x", size: -1 } });
  pc.look();
  const box = await pc.on("0.8.2");
  assert.deepEqual([pc.app.current(), (await pc.app_(box)).said], ["v_0.8.0", undefined]);
  // The next one names it: both are together again.
  pc.offer("0.8.3");
  pc.look();
  await pc.on("0.8.3");
  await pc.becomes("0.8.3");
});

test("a Kuvo people run now takes a release that names the app, and the new one updates the app", { timeout: 300000 }, async t => {
  const released = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (!released) return t.skip("Supply the released executable people run now in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.");
  // (Its keeper can't update the app, nor replace itself: the new box puts its own updater in its place.)
  const pc = await computer(t, { binary: boxBinary(released), starts: true });
  // (That app says nothing to its box, and knows of no restart.)
  const old = pc.open();
  await old.began();
  pc.offer("0.8.1", { updater: "works" });
  pc.look();
  await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  assert.equal(old.ended(), false);
  await old.close();
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "it opened");
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`);
});

// MARK: What can be wrong with it

for (const [name, wrong, words, fix] of [
  ["isn't there", pc => pc.feed.files.delete("/app-0.8.1.tar.gz"), /couldn’t be downloaded: the server answered 404/, (pc, bytes) => pc.feed.files.set("/app-0.8.1.tar.gz", bytes)],
  ["has a byte changed", (pc, bytes) => { const changed = Buffer.from(bytes); changed[changed.length >> 1] ^= 1; pc.feed.files.set("/app-0.8.1.tar.gz", changed); }, /was damaged on its way here/, (pc, bytes) => pc.feed.files.set("/app-0.8.1.tar.gz", bytes)],
  ["is a page in its place, whatever is asked for", pc => pc.feed.faults.set("/app-0.8.1.tar.gz", { page: "<p>Blocked here" }), /the server sent something else/, pc => pc.feed.faults.delete("/app-0.8.1.tar.gz")],
  ["finds no room on the disk", pc => write(path.join(pc.run, "test-app-free"), "1000000"), /isn’t enough space on this disk.*\d+ MB more/, pc => fs.rmSync(path.join(pc.run, "test-app-free"))],
  // (On Windows a folder's own mark doesn't stop anything: what's held there is below.)
  ...(windows ? [] : [["can't be put in the app's folder", pc => fs.chmodSync(path.join(pc.app.folder, "versions"), 0o500), /can’t be written to/, pc => fs.chmodSync(path.join(pc.app.folder, "versions"), 0o700)]]),
]) {
  test(`an app's pack that ${name} never holds its computer's update up, says why, and is taken once it can be`, { timeout: 240000 }, async t => {
    const pc = await computer(t);
    pc.offer("0.8.1");
    const bytes = pc.feed.files.get("/app-0.8.1.tar.gz");
    wrong(pc, bytes);
    pc.look();
    const box = await pc.on("0.8.1");
    // (Said by the one before the switch too: this one's own try is waited for.)
    const said = await until(async () => { const { by, said } = pc.app.journal().attempt ?? {}; return by === "0.8.1" && said && (await pc.app_(box))?.said; }, () => `why it isn't there should be said\n${pc.log()}`, 60000);
    assert.match(said, words);
    assert.deepEqual([pc.app.current(), pc.app.versions()], ["v_0.8.0", ["v_0.8.0"]]);
    const tries = pc.app.journal().attempt.tries;
    // A box that's started again and again doesn't begin it again each time.
    const asked = pc.feed.times("/app-0.8.1.tar.gz");
    // (Three times by the box before the switch, and three by the one after it.)
    assert.ok(asked <= 6, `asked for a few times, not over and over: ${asked}`);
    await pc.powerGoes();
    pc.start();
    const again = await pc.on("0.8.1");
    assert.match((await pc.app_(again)).said, words, "still known, and said at once");
    assert.deepEqual([pc.app.journal().attempt.tries, pc.feed.times("/app-0.8.1.tar.gz")], [tries, asked]);
    fix(pc, bytes);
    assert.equal((await request(again, "POST", "kuvo/update", { now: true })).status, 202);
    await pc.becomes("0.8.1");
    await until(async () => (await pc.app_(again)).said === undefined, "it isn't said any more");
  });
}

test("the box's pack, which a version carries for repairs, is downloaded again where the stored one is damaged or gone", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  for (const [version, harms] of [["0.8.1", file => fs.writeFileSync(file, "damaged")], ["0.8.2", file => fs.rmSync(file)]]) {
    // The app can't be had until the box runs it, so the box's pack is needed later.
    pc.offer(version);
    pc.feed.faults.set(`/app-${version}.tar.gz`, { status: 503 });
    pc.look();
    const box = await pc.on(version);
    await until(() => { const { by, said } = pc.app.journal().attempt ?? {}; return by === version && said; }, () => pc.log(), 60000);
    const stored = path.join(pc.home, "versions", fs.readdirSync(path.join(pc.home, "versions")).find(name => name.startsWith(version)), "pack");
    const whole = digest(fs.readFileSync(stored)), asked = pc.feed.times(`/box-${version}.tar.gz`);
    harms(stored);
    pc.feed.faults.clear();
    await request(box, "POST", "kuvo/update", { now: true });
    await pc.becomes(version);
    assert.equal(pc.feed.times(`/box-${version}.tar.gz`), asked + 1);
    assert.equal(digest(fs.readFileSync(stored)), whole, "it's whole again");
    const opened = pc.open();
    await opened.began();
    pc.say(opened);
    await settled(pc, "it opened");
    await opened.close();
  }
});

for (const [opens, name] of [["fails", "doesn't run here"], ["lies", "is another version than its release says"]]) {
  test(`an app that ${name} is found out before it's switched to`, { timeout: 240000 }, async t => {
    const pc = await computer(t);
    pc.offer("0.8.1", { opens });
    pc.look();
    const box = await pc.on("0.8.1");
    const said = await until(async () => (await pc.app_(box))?.said, () => pc.log(), 60000);
    assert.match(said, /doesn’t run on this (Mac|PC|computer)/);
    assert.deepEqual([pc.app.current(), pc.app.versions()], ["v_0.8.0", ["v_0.8.0"]]);
  });
}

test("the open app hears each step of its own update as it begins and ends, and nothing in between", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  const old = pc.open();
  await old.began();
  await pc.on("0.8.0");
  pc.say(old);
  pc.offer("0.8.1");
  let goOn;
  pc.feed.faults.set("/app-0.8.1.tar.gz", { holdAfter: 100_000, until: new Promise(go => { goOn = go; }) });
  pc.look();
  // The computer switched, and its app's new version is still on its way.
  const box = await pc.on("0.8.1");
  const line = await openLine(box, "", "kuvo/box/app/events", { "x-kuvo-from": "app" }, 120000);
  t.after(() => line.close());
  assert.equal(line.status, 200);
  const said = [];
  for await (const { update } of line.frames()) {
    said.push(update);
    if (update.preparing && !update.waiting) goOn();
    if (update.waiting && !update.busy) break;
  }
  const last = said.at(-1);
  assert.ok(said.some(update => update.busy && update.preparing && !update.waiting), JSON.stringify(said));
  assert.deepEqual([last.waiting.version, last.preparing, last.busy], ["0.8.1", false, false]);
  assert.ok(said.every((update, at) => at === 0 || JSON.stringify(update) !== JSON.stringify(said[at - 1])), "nothing is said twice");
  assert.ok(said.length <= 8, JSON.stringify(said));
});

test("a download that's cut is gone on with, also after the computer was off", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1");
  const url = "/app-0.8.1.tar.gz";
  pc.feed.faults.set(url, { holdAfter: 100_000 });
  pc.look();
  await pc.on("0.8.1");
  const part = path.join(pc.home, "updates/app");
  await until(() => fs.existsSync(part) && fs.readdirSync(part).some(name => fs.statSync(path.join(part, name)).size >= 100_000), () => `some of it should be here\n${pc.log()}`, 60000);
  await pc.powerGoes();
  pc.feed.faults.set(url, { cutAfter: 50_000 });
  pc.start();
  const box = await pc.on("0.8.1");
  assert.equal((await request(box, "POST", "kuvo/update", { now: true })).status, 202);
  await pc.becomes("0.8.1");
  const ranges = pc.feed.asked.filter(one => one.url === url).map(one => Number(/\d+/.exec(one.range ?? "0")[0]));
  assert.equal(ranges[0], 0);
  assert.ok(ranges.length >= 3 && ranges[1] >= 100_000 && ranges[2] > ranges[1], `each goes on from where it was: ${ranges}`);
});

test("Kuvo and its app come from the releases' second address where the first has them no more", { timeout: 240000 }, async t => {
  const second = await releases(t);
  const pc = await computer(t, { env: feed => ({ KUVO_TEST_RELEASES: feed.url, KUVO_TEST_SECOND_RELEASES: second.url }) });
  pc.offer("0.8.1");
  // (A computer past 0.8.0 reads the live feed.)
  second.files.set("/boxes-current.json", pc.feed.files.get("/boxes.json"));
  for (const [name, bytes] of pc.feed.files) second.files.set(name, bytes);
  pc.feed.files.clear();
  const url = "/app-0.8.1.tar.gz";
  second.faults.set(url, { cutAfter: 100_000 });
  pc.look();
  const box = await pc.on("0.8.1");
  await until(() => second.times(url) === 1 && !second.faults.has(url), () => `the app is asked for there\n${pc.log()}`, 60000, 50);
  assert.equal(pc.feed.times(url), 1, "at once, as the first says it has it no more");
  await until(async () => (await request(box, "POST", "kuvo/update", { now: true })).status === 202 && second.times(url) > 1, () => `it's gone on with\n${pc.log()}`, 90000, 3000);
  await pc.becomes("0.8.1");
  const ranges = second.asked.filter(one => one.url === url).map(one => Number(/\d+/.exec(one.range ?? "0")[0]));
  assert.equal(ranges[0], 0);
  assert.ok(ranges[1] >= 100_000, `what's downloaded stays, though the first address says there's no such file: ${ranges}`);
});

test("another file at the second address takes nothing away from what the first gave of the app", { timeout: 240000 }, async t => {
  const second = await releases(t);
  const pc = await computer(t, { env: feed => ({ KUVO_TEST_RELEASES: feed.url, KUVO_TEST_SECOND_RELEASES: second.url }) });
  pc.offer("0.8.1");
  pc.feed.files.set("/boxes-current.json", pc.feed.files.get("/boxes.json"));
  const url = "/app-0.8.1.tar.gz";
  second.files.set(url, Buffer.alloc(pc.feed.files.get(url).length));
  pc.feed.faults.set(url, { cutAfter: 100_000, cuts: 2 });
  pc.look();
  await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  const ranges = pc.feed.asked.filter(one => one.url === url).map(one => Number(/\d+/.exec(one.range ?? "0")[0]));
  assert.equal(second.times(url), 1);
  assert.equal(ranges.length, 3, `${ranges}`);
  assert.ok(ranges[1] >= 100_000 && ranges[2] >= ranges[1] + 100_000, `each goes on from where it was: ${ranges}`);
  assert.doesNotMatch(pc.log(), /damaged/);
});

// MARK: One that doesn't open

test("an app that crashes twice goes back by itself, isn't taken again, and a newer one is", { timeout: 300000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1", { opens: "crashes" });
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  await pc.open().exited;
  await until(async () => (await request(box, "GET", "kuvo/info")).status === 200, "the box goes on");
  assert.equal(pc.app.current(), "v_0.8.1", "once can be anything");
  await pc.open().exited;
  await pc.becomes("0.8.0", "again");
  await settled(pc, "it went back");
  const said = await until(async () => (await pc.app_(box))?.said, () => `why it's the one before should be said\n${pc.log()}`);
  assert.equal(said, "Kuvo 0.8.1 didn’t open, so you’re back on 0.8.0.");
  assert.deepEqual((await pc.app_(box)).back, { version: "0.8.1", words: "Kuvo 0.8.1 didn’t open, so you’re back on 0.8.0." });
  await until(() => pc.app.versions().length === 1, "the broken one is gone");
  assert.equal((await request(box, "GET", "kuvo/update")).json.version, "0.8.1", "its Kuvo is healthy, and stays");
  // The app before it works with the newer Kuvo, and isn't asked to restart.
  const old = pc.open();
  await old.began();
  pc.say(old);
  assert.equal((await pc.app_(box)).waiting, undefined);
  // Not taken again, asked or restarted.
  const asked = pc.feed.times("/app-0.8.1.tar.gz");
  await request(box, "POST", "kuvo/update", { now: true });
  await pc.powerGoes();
  pc.start();
  const again = await pc.on("0.8.1");
  assert.match((await pc.app_(again)).said, /didn’t open/);
  assert.deepEqual([pc.feed.times("/app-0.8.1.tar.gz"), pc.app.current()], [asked, "v_0.8.0"]);
  pc.offer("0.8.2");
  pc.look();
  const next = await pc.on("0.8.2");
  await pc.becomes("0.8.2");
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "the newer one opened");
  await until(async () => { const { said, back } = await pc.app_(next); return said === undefined && back === undefined; }, "it isn't said any more");
});

test("an app that hangs as it opens is ended and goes back, and an agent's turn goes on through it", { timeout: 300000 }, async t => {
  if (windows) return t.skip("Claude Code's stand-in, which is a Unix script.");
  const pc = await computer(t, { agents: true });
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  // A turn that waits on its question, held by the new Kuvo.
  const session = "ses_app_goes_back", route = `kuvo/agents/api/session/${session}`;
  seedSession(pc.home, session);
  const questions = [{ question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea" }, { label: "Coffee" }], multiSelect: false }];
  write(path.join(pc.env.HOME, "claude-script.json"), JSON.stringify({ "ask me": [
    canUse("q1", "AskUserQuestion", { questions }, "toolu_q1"),
    // (A question never holds the agent: told the answer comes as a message, it carries on in its
    // turn, and takes the answer there.)
    { reply: "q1", deny: [{ wait: "user" }, { type: "assistant", message: { id: "m_after", role: "assistant", model: "opus", content: [{ type: "text", text: "After the answer." }] }, parent_tool_use_id: null, session_id: "$SESSION" }, result(["$UUID", "$UUID2"])] },
  ] }));
  assert.equal((await request(box, "POST", route + "/prompt", { id: "msg_app_back", text: "ask me" }, headers)).status, 200);
  const forms = async () => (await request(box, "GET", route + "/form", undefined, headers)).json?.data ?? [];
  const [question] = await until(async () => { const open = await forms(); return open.length && open; }, () => `the turn should wait on its question\n${pc.log()}`);
  const held = await until(() => heldClaude(pc.home, session), "Claude's holder should be recorded");
  const hung = pc.open();
  await hung.began();
  await hung.exited;
  await pc.becomes("0.8.0", "again");
  await settled(pc, "it went back");
  // The same Kuvo, the same turn.
  assert.equal(readJSON(path.join(pc.run, "serve.json")).pid, box.pid);
  const still = heldClaude(pc.home, session);
  assert.deepEqual([still.pid, still.child], [held.pid, held.child]);
  // The app before it is the one that answers.
  const old = pc.open();
  await old.began();
  pc.say(old);
  assert.equal((await request(box, "POST", `${route}/form/${encodeURIComponent(question.id)}/reply`, { answer: { q0: "Tea" } }, { ...headers, "x-kuvo-from": "app" })).status, 200);
  const rows = await until(async () => { const all = await transcript(box, route); return all.at(-1)?.outcome === "succeeded" && all; }, () => `the turn should finish\n${pc.log()}`, 20000);
  assert.ok(rows.some(row => row.type === "user" && row.text?.includes("Tea or coffee?\nTea")), JSON.stringify(rows.filter(row => row.type === "user")));
  assert.ok(rows.some(row => row.type === "assistant" && row.content?.some(part => part.text === "After the answer.")));
});

test("an app a person closes before it's ready, or that nobody opens, isn't taken for a broken one", { timeout: 240000 }, async t => {
  const pc = await computer(t, { env: { KUVO_TEST_APP_PROVES: "60000" } });
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  for (let times = 0; times < 3; times++) {
    const one = pc.open();
    await one.began();
    await one.close();
  }
  const opened = pc.open();
  await opened.began();
  // (As an app does that's from before it said so itself.)
  assert.equal((await pc.tell(box, opened)).status, 200);
  await settled(pc, "it opened");
  assert.equal(pc.app.current(), "v_0.8.1");
  // What says it's the app, and isn't, proves nothing.
  const not = await pc.tell(box, { pid: process.pid, version: "0.8.1" });
  assert.deepEqual([not.status, not.json], [409, { message: "That isn’t the app that’s installed here." }]);
  const direct = await request(box, "POST", "kuvo/box/app", { version: "0.8.1", process: opened.pid });
  assert.equal(direct.status, 403);
});

// MARK: The power goes

for (const step of ["unpacked", "in its place", "before the switch", "after the switch"]) {
  test(`the power goes ${step === "unpacked" ? "once the new app is unpacked" : step === "in its place" ? "as the new app is put in its place" : step}: one whole version opens, and the next start finishes it`, { timeout: 300000 }, async t => {
    const pc = await computer(t, { env: { KUVO_TEST_APP_RETRIES: "1" } });
    write(path.join(pc.run, "test-app-cut"), step);
    pc.offer("0.8.1");
    pc.look();
    // Kuvo updates itself first, and the app only then: each step waited for on its own. (On a
    // busy computer Kuvo's own switch alone can take most of a minute and a half.)
    const updated = () => { try { const last = readJSON(path.join(pc.run, "update.json")).last; return last?.result === "updated" && last.to === "0.8.1"; } catch { return false; } };
    await until(updated, () => `Kuvo should update itself to 0.8.1 first\n${pc.log()}`, 120000);
    await until(() => !fs.existsSync(path.join(pc.run, "test-app-cut")), () => `it should come to: ${step}\n${pc.log()}`, 120000);
    await pc.powerGoes();
    const opens = pc.app.current();
    assert.equal(opens, step === "after the switch" ? "v_0.8.1" : "v_0.8.0");
    assert.equal(spawnSync(path.join(pc.app.folder, "versions", opens, program), ["--app-version"], { encoding: "utf8" }).stdout.trim(), opens.slice(2));
    pc.start();
    const box = await pc.on("0.8.1");
    await pc.becomes("0.8.1");
    await until(() => pc.app.previous() === "v_0.8.0" && pc.app.versions().length === 2, () => `what was cut short is finished, and nothing is left of it\n${pc.log()}`, 30000);
    const opened = pc.open();
    await opened.began();
    pc.say(opened);
    await settled(pc, "it opened");
  });
}

test("the power goes as a version nobody opened is switched away from: what's gone back to is still the one that's known to open", { timeout: 240000 }, async t => {
  const pc = await computer(t, { env: { KUVO_TEST_APP_RETRIES: "1" } });
  pc.offer("0.8.1");
  pc.look();
  await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  write(path.join(pc.run, "test-app-cut"), "before the switch");
  pc.offer("0.8.2", { opens: "crashes" });
  pc.look();
  await until(() => !fs.existsSync(path.join(pc.run, "test-app-cut")), () => `it should come to the switch\n${pc.log()}`, 120000);
  await pc.powerGoes();
  assert.deepEqual([pc.app.current(), pc.app.previous()], ["v_0.8.1", "v_0.8.0"]);
  pc.start();
  await pc.on("0.8.2");
  await pc.becomes("0.8.2");
  assert.equal(pc.app.previous(), "v_0.8.0");
  await pc.open().exited;
  await pc.open().exited;
  await pc.becomes("0.8.0", "again");
});

test("the power goes as a setup repairs the version that opens: it's put back, and never taken away", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  await pc.powerGoes();
  const version = path.join(pc.app.folder, "versions/v_0.8.0");
  fs.renameSync(version, `${version}.old`);
  fs.cpSync(`${version}.old`, `${version}.new`, { recursive: true });
  pc.start();
  await pc.on("0.8.0");
  await until(() => pc.app.versions().join() === "v_0.8.0", () => pc.app.versions().join(" "), 30000);
  const opened = pc.open();
  await opened.began();
});

for (const step of ["before it stays", "after it stays", "before going back", "between its two steps of going back", "after going back"]) {
  const stays = step.endsWith("stays");
  test(`the power goes ${step}: the next start finishes it`, { timeout: 240000 }, async t => {
    const pc = await computer(t);
    pc.offer("0.8.1", { opens: stays ? "stays" : "crashes" });
    pc.look();
    const box = await pc.on("0.8.1");
    await pc.becomes("0.8.1");
    const between = step.startsWith("between");
    write(path.join(pc.run, "test-app-cut"), between ? "before going back" : step);
    if (stays) {
      const opened = pc.open();
      await opened.began();
      pc.say(opened);
    } else {
      await pc.open().exited;
      await pc.open().exited;
    }
    await until(() => !fs.existsSync(path.join(pc.run, "test-app-cut")), () => `it should come to: ${step}\n${pc.log()}`, 30000);
    await pc.powerGoes();
    // (Where it's switched back already, and the one it went back to is still named as the one before.)
    if (between) write(path.join(pc.app.folder, "current"), "v_0.8.0\n");
    pc.start();
    const again = await pc.on("0.8.1");
    assert.notEqual(again.generation, box.generation, "a new resident should finish the update");
    await pc.becomes(stays ? "0.8.1" : "0.8.0");
    await settled(pc, "it's finished");
    await until(() => pc.app.versions().length === 1, () => pc.app.versions().join(" "));
    const said = (await pc.app_(again)).said;
    if (stays) assert.equal(said, undefined); else assert.match(said, /^Kuvo 0\.8\.1 didn’t open/);
  });
}

test("a file of the old version that something holds doesn't hold the update up, and the version goes once it's let go of", { timeout: 300000, skip: windows ? false : "Only Windows keeps what's held." }, async t => {
  const pc = await computer(t);
  const letGo = await holdWindowsFile(t, path.join(pc.app.folder, "versions/v_0.8.0", carriedLauncher), path.join(pc.run, "held"), pc.env);
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "it opened");
  assert.ok(pc.app.versions().includes("v_0.8.0"), "held");
  // (Nothing is in the way of a setup meanwhile: the app's lock is free.)
  const holder = launch(process.env.KUVO_CONFORMANCE_APP_BIN, ["--hold", pc.app.folder], pc.env, pc.home, "pipe");
  await until(() => holder.log().includes("held"), () => holder.log(), 3000);
  holder.child.stdin.end();
  await holder.exited;
  await letGo();
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`, 90000);
});

// MARK: Someone else changes the app

test("a setup or a removal that's at it goes first: the computer updates on time, and the app after it", { timeout: 240000 }, async t => {
  const pc = await computer(t, { env: { KUVO_TEST_APP_RETRIES: "500" } });
  pc.offer("0.8.1", { switchAt: new Date(Date.now() + 3_600_000).toISOString() });
  pc.look();
  await until(() => pc.app.versions().includes("v_0.8.1"), () => pc.log(), 90000);
  const holder = launch(process.env.KUVO_CONFORMANCE_APP_BIN, ["--hold", pc.app.folder], pc.env, pc.home, "pipe");
  t.after(() => holder.stop());
  await until(() => holder.log().includes("held"), () => holder.log());
  await pc.powerGoes();
  pc.env.KUVO_TEST_KEEPER_CLOCK = "1";
  write(path.join(pc.run, "test-keeper-clock.json"), String(3_700_000));
  pc.start();
  const box = await pc.on("0.8.1");
  assert.equal((await pc.app_(box)).installed, "0.8.0");
  holder.child.stdin.end();
  await holder.exited;
  await pc.becomes("0.8.1");
});

test("an older version a person puts there stays until there's a newer release than the one they left", { timeout: 300000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "it opened");
  await opened.close();
  const setup = launch(process.env.KUVO_CONFORMANCE_APP_BIN, ["--hold", pc.app.folder], pc.env, pc.home);
  t.after(() => setup.stop());
  await until(() => setup.log().includes("held"), () => setup.log());
  // On Unix, pause the updater as it checks for a previous version after reading current.
  // Setup selects the older version and releases the app lock during that check.
  let writer;
  if (!windows) {
    const previous = path.join(pc.app.folder, "previous");
    const made = spawnSync("mkfifo", [previous], { encoding: "utf8", timeout: 5000 });
    assert.equal(made.status, 0, made.stderr);
    pc.look();
    writer = await until(() => {
      try { return fs.openSync(previous, fs.constants.O_WRONLY | fs.constants.O_NONBLOCK); }
      catch (error) { if (error.code !== "ENXIO") throw error; }
    }, "the updater should check for a previous version");
  }
  try {
    pc.app.put("0.8.0");
    setup.child.stdin.end();
    assert.equal((await setup.exited).code, 0);
  } finally {
    if (writer !== undefined) fs.closeSync(writer);
  }
  await until(() => pc.app.journal().refused?.byHand || pc.app.current() === "v_0.8.1", () => pc.log());
  assert.equal(pc.app.current(), "v_0.8.0");
  await request(box, "POST", "kuvo/update", { now: true });
  const said = await pc.app_(box);
  assert.deepEqual([pc.app.current(), said.said], ["v_0.8.0", undefined]);
  pc.offer("0.8.2");
  pc.look();
  await pc.on("0.8.2");
  await pc.becomes("0.8.2");
});

test("an app that's removed while its new version is being downloaded stays removed, and nothing is left", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1");
  pc.feed.faults.set("/app-0.8.1.tar.gz", { holdAfter: 100_000 });
  pc.look();
  await pc.on("0.8.1");
  const part = path.join(pc.home, "updates/app");
  await until(() => fs.existsSync(part) && fs.readdirSync(part).length, () => pc.log(), 60000);
  fs.renameSync(pc.app.folder, `${pc.app.folder}.removed`);
  fs.rmSync(`${pc.app.folder}.removed`, { recursive: true });
  pc.feed.faults.clear();
  await pc.powerGoes();
  pc.start();
  const box = await pc.on("0.8.1");
  await until(() => !fs.existsSync(part), () => `its download should be gone\n${pc.log()}`, 30000);
  assert.equal(fs.existsSync(pc.app.folder), false);
  assert.equal(await pc.app_(box), undefined);
  // Installed again with an older one, it's brought up to its computer's.
  pc.app.put("0.8.0");
  await pc.becomes("0.8.1");
});

test("what the manifest says of the app counts only as it was signed", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  pc.offer("0.8.1");
  const good = JSON.parse(pc.feed.files.get("/boxes.json"));
  const body = JSON.parse(Buffer.from(good.manifest, "base64"));
  const evil = tar({ ...appFiles("0.8.1"), [program]: Buffer.from("evil") });
  body.apps[target] = { ...body.apps[target], sha256: digest(evil), size: evil.length };
  pc.feed.files.set("/boxes.json", encode({ ...good, manifest: encode(body).toString("base64") }));
  pc.feed.files.set("/app-0.8.1.tar.gz", evil);
  const before = pc.feed.times("/boxes.json");
  pc.look();
  await until(() => pc.feed.times("/boxes.json") > before && readJSON(path.join(pc.run, "update.json")).last?.result === "failed", () => pc.log(), 30000);
  // Nor does one that's put where the keeper keeps what it was offered.
  write(path.join(pc.run, "keeper-feed.json"), encode({ channel: `${pc.feed.url}/boxes.json`, envelope: pc.feed.files.get("/boxes.json").toString() }));
  await until(() => pc.feed.times("/boxes.json") > before, () => pc.log());
  const box = await pc.on("0.8.0");
  assert.deepEqual([(await pc.app_(box)).installed, pc.feed.times("/app-0.8.1.tar.gz"), pc.app.versions()], ["0.8.0", 0, ["v_0.8.0"]]);
});
