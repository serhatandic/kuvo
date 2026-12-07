// The installed app on Windows and Linux, updated with its computer's own Kuvo
// (docs/architecture/updates-unstoppable.md, "The installed app").
//
// Real: the keeper, the box and their signed releases, switched and confirmed as they are anywhere; the
// app's folder, its versions, its lock and its launcher; a web server in place of GitHub. A stand-in: the
// app's own program (`kuvo-app-stand-in`), which opens nothing. It notes its openings as the app does, and
// the test tells the box that it's open, as the app would once its window is drawn.
// A Mac has no such app: these run there only with a folder of the test's own for one.
//
//   KUVO_BOX_BIN=… KUVO_CONFORMANCE_APP_BIN=<kuvo-app-stand-in> node --test protocol/conformance/app-updates.test.mjs
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";

import { boxBinary, boxCommand, launch, openLine, readJSON, request, until, windowsRuntimeFiles, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { canUse, claudeEnvironment, headers, heldClaude, result, seedSession, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { digest, encode, envelope, keypair, releaseProgram, target } from "./install-media.mjs";

const windows = process.platform === "win32";
const exe = windows ? ".exe" : "";
const program = `kuvo${exe}`, carriedLauncher = `launcher${exe}`;
const engine = "2.2.6";
const root = new URL("../../", import.meta.url);

// MARK: What a release is

/** An archive of `files` ({name: bytes}), each a plain file, as a release's are. */
function tar(files) {
  const blocks = [];
  for (const [name, bytes] of Object.entries(files)) {
    const header = Buffer.alloc(512);
    header.write(name, 0);
    header.write("0000755\0" + "0000000\0" + "0000000\0" + bytes.length.toString(8).padStart(11, "0") + "\0" + "00000000000\0" + "        " + "0", 100);
    header.write("ustar\0" + "00", 257);
    header.write([...header].reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0") + "\0 ", 148);
    blocks.push(header, bytes, Buffer.alloc((512 - bytes.length % 512) % 512));
  }
  return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]), { level: 1 });
}

const packs = new Map();
/** The box's pack of `version`: the box under test (or `binary`), named as that release. */
function boxPack(version, binary = boxBinary()) {
  if (!packs.has(version) || packs.get(version).binary !== binary.file) {
    const files = { [`bin/kuvo-box${exe}`]: fs.readFileSync(releaseProgram(binary)), "bin/box-version": Buffer.from(version + "\n"),
      ...Object.fromEntries(Object.entries(windowsRuntimeFiles(binary)).map(([name, bytes]) => [name.startsWith("bin/") ? name : `bin/${name}`, Buffer.from(bytes)])) };
    const record = encode({ kuvo: "box/1", version, launch: "rust", engine, files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) });
    packs.set(version, { binary: binary.file, files: { "box.json": record, ...files }, bytes: tar({ "box.json": record, ...files }) });
  }
  return packs.get(version);
}

/** The app's files in `version`, which opens as `opens` says (`stays`, `crashes`, `lies`, `fails`). */
function appFiles(version, opens = "stays") {
  const standIn = process.env.KUVO_CONFORMANCE_APP_BIN;
  assert.ok(standIn, "Set KUVO_CONFORMANCE_APP_BIN to the built kuvo-app-stand-in.");
  return {
    [program]: Buffer.concat([fs.readFileSync(standIn), Buffer.from(`\nstand-in ${version} ${opens}\n`)]),
    [carriedLauncher]: windows ? Buffer.from(`launcher ${version}`) : Buffer.concat([fs.readFileSync(new URL("box/crates/kuvo_installed_app/src/linux/launcher.sh", root)), Buffer.from(`# ${version}\n`)]),
    ...(windows ? {} : { "kuvo.png": Buffer.from("a picture"), "kuvo-install": fs.readFileSync(new URL("box/resources/install/kuvo-install", root)) }),
  };
}

/** GitHub's stand-in: what it's told to have, what it was asked for, and how it misbehaves. */
async function releases(t) {
  const files = new Map(), asked = [];
  const faults = new Map();
  const server = createServer((req, res) => {
    const bytes = files.get(req.url);
    asked.push({ url: req.url, range: req.headers.range });
    if (!bytes) return res.writeHead(404).end();
    const from = Number(/^bytes=(\d+)-$/.exec(req.headers.range ?? "")?.[1] ?? 0);
    const fault = faults.get(req.url);
    if (fault?.status) return res.writeHead(fault.status).end();
    const sent = bytes.subarray(from);
    res.writeHead(from ? 206 : 200, { "content-length": sent.length, ...(from ? { "content-range": `bytes ${from}-${bytes.length - 1}/${bytes.length}` } : {}) });
    if (fault?.cutAfter !== undefined) {
      faults.delete(req.url);
      return res.write(sent.subarray(0, fault.cutAfter), () => res.socket.destroySoon());
    }
    if (fault?.holdAfter !== undefined) return res.write(sent.subarray(0, fault.holdAfter));
    res.end(sent);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.closeAllConnections(); server.close(); });
  const url = `http://127.0.0.1:${server.address().port}`;
  return { url, files, asked, faults, times: name => asked.filter(one => one.url === name).length };
}

// MARK: A computer with the app

/** A computer whose Kuvo runs `version` with its own keeper, and has the app of `version` installed. */
async function computer(t, { version = "0.8.0", app: installed = version, agents = false, binary = boxBinary(), env: more = {} } = {}) {
  const { computer: make, relay } = await bench(t);
  const here = await make("App updates");
  const home = path.join(here.env.HOME, ".kuvo-code");
  fs.renameSync(here.home, home);
  const run = path.join(home, "run");
  const folder = path.join(here.env.HOME, "Programs", "Kuvo");
  const key = keypair(), feed = await releases(t);
  const own = boxPack(version, binary), hash = digest(own.bytes);
  const pack = of => ({ url: `${feed.url}/box-${of}.tar.gz`, sha256: digest(boxPack(of, of === version ? binary : undefined).bytes) });
  const signed = (version, apps, switchAt = new Date(0).toISOString()) => encode(envelope({ kuvo: "box/1", version, engine, spreads: true, launch: "rust", switchAt,
    pack: pack(version), packs: { [target]: pack(version) }, ...(apps ? { apps: { [target]: apps } } : {}) }, key));
  // The release it runs, as its keeper left it.
  const release = `versions/${version}-${hash.slice(0, 12)}`;
  for (const [name, bytes] of Object.entries(own.files)) write(path.join(home, release, name), bytes, { mode: 0o700 });
  fs.mkdirSync(path.join(home, release, "bin/opencode-plugins"), { recursive: true });
  write(path.join(home, release, "pack"), own.bytes);
  write(path.join(home, release, "boxes.json"), signed(version));
  write(path.join(home, "active-release"), `${release}/bin\n`);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const app = {
    folder,
    versions: () => fs.existsSync(path.join(folder, "versions")) ? fs.readdirSync(path.join(folder, "versions")).sort() : [],
    current: () => fs.existsSync(path.join(folder, "current")) ? fs.readFileSync(path.join(folder, "current"), "utf8").trim() : undefined,
    previous: () => fs.existsSync(path.join(folder, "previous")) ? fs.readFileSync(path.join(folder, "previous"), "utf8").trim() : undefined,
    launcher: () => fs.readFileSync(path.join(folder, windows ? "Kuvo.exe" : "kuvo")),
    journal: () => fs.existsSync(path.join(folder, "update.json")) ? readJSON(path.join(folder, "update.json")) : {},
    /** As a setup puts a version there. */
    put(version, opens) {
      const files = appFiles(version, opens);
      for (const [name, bytes] of Object.entries(files)) write(path.join(folder, "versions", `v_${version}`, name), bytes, { mode: 0o700 });
      write(path.join(folder, windows ? "Kuvo.exe" : "kuvo"), files[carriedLauncher], { mode: 0o700 });
      if (!windows) write(path.join(folder, ".kuvo-desktop-install"), path.join(here.env.HOME, ".local/share"));
      fs.rmSync(path.join(folder, "previous"), { force: true });
      write(path.join(folder, "current"), `v_${version}\n`);
    },
  };
  if (installed) app.put(installed);
  const env = { ...(agents ? claudeEnvironment(binary, home, here.env, { turns: true }) : here.env), KUVO_SANDBOX: "off",
    KUVO_TEST_RELEASE_FEED: `${feed.url}/boxes.json`, KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_APP_FOLDER: folder,
    KUVO_TEST_APP_PROVES: "4000", KUVO_TEST_APP_RETRIES: "600000", KUVO_TEST_APP_SETTLES: "0", ...more, HOME: here.env.HOME, KUVO_HOME: home };
  let keeper;
  const residents = new Set(), opened = [], logs = [];
  const start = () => { keeper = boxCommand(binary, home, env, relay, ["keep"], {}, "pipe"); };
  const log = () => [...logs, keeper?.log(), JSON.stringify(app.journal()), app.versions().join(" "), ...["update.json", "keeper.log"].map(name => {
    const file = path.join(run, name);
    return fs.existsSync(file) ? `${name}: ${fs.readFileSync(file, "utf8").slice(-3000)}` : "";
  })].join("\n");
  const on = async version => until(async () => {
    try {
      const record = readJSON(path.join(run, "serve.json"));
      const said = await request(record, "GET", "kuvo/update");
      if (said.status !== 200 || said.json.version !== version || fs.existsSync(path.join(run, "previous"))) return false;
      residents.add(record.pid);
      return record;
    } catch { return false; }
  }, () => `Kuvo ${version} should run and be confirmed\n${log()}`, 120000, 50);
  /** The power goes: everything of Kuvo's is gone at once. The app's own windows stay, as a test's. */
  const powerGoes = async () => {
    for (const pid of [keeper.child.pid, readJSON(path.join(run, "serve.json")).pid]) { try { process.kill(pid, "SIGKILL"); } catch {} }
    await keeper.exited;
    logs.push(keeper.log());
  };
  /** Opens the app as its launcher does; it's read from the same files. */
  const open = (which = app.current()) => {
    const program_ = path.join(folder, "versions", which, program);
    const child = spawn(program_, [], { stdio: ["pipe", "pipe", "inherit"], env: here.env });
    const exited = once(child, "exit");
    const one = { pid: child.pid, version: which.slice(2), exited, ended: () => child.exitCode !== null || child.signalCode !== null,
      began: () => once(child.stdout, "data"), close: async () => { child.stdin.end(); await exited; } };
    opened.push(child);
    return one;
  };
  const say = async (record, one) => request(record, "POST", "kuvo/box/app", { version: one.version, process: one.pid }, { "x-kuvo-from": "app" });
  const offer = (version, { opens, files = appFiles(version, opens), bytes = tar(files), apps, switchAt } = {}) => {
    const unpacked = Object.values(files).reduce((sum, file) => sum + file.length, 0);
    feed.files.set(`/box-${version}.tar.gz`, boxPack(version).bytes);
    feed.files.set(`/app-${version}.tar.gz`, bytes);
    feed.files.set("/boxes.json", signed(version, apps === undefined ? { url: `${feed.url}/app-${version}.tar.gz`, sha256: digest(bytes), size: bytes.length, unpacked } : apps, switchAt));
  };
  const look = () => write(path.join(run, "keeper-check-now"), "");
  t.after(async () => {
    write(path.join(run, "off"), "");
    for (const child of opened) if (child.exitCode === null) child.kill("SIGKILL");
    await keeper?.stop();
    await stopPids([...residents]);
    await stopFixtureHolders(home);
  });
  start();
  await on(version);
  return { home, run, env, app, feed, offer, look, on, open, say, start, powerGoes, log, signed, relay,
    app_: async record => (await request(record, "GET", "kuvo/box/app")).json?.update,
    becomes: (version, why = "") => until(() => app.current() === `v_${version}`, () => `the app should open as ${version} ${why}\n${log()}`, 60000) };
}

const settled = (pc, why) => until(() => !pc.app.previous() && !pc.app.journal().trial, () => `${why}\n${pc.log()}`, 30000);

// MARK: An update

test("the app is switched with its computer's Kuvo, and the one before goes once the new one opened", { timeout: 240000 }, async t => {
  const pc = await computer(t);
  const before = pc.app.launcher();
  const old = pc.open();
  await old.began();
  let box = await pc.on("0.8.0");
  assert.equal((await pc.say(box, old)).status, 200);
  assert.deepEqual(await pc.app_(box).then(({ checked, busy, ...rest }) => rest), { installed: "0.8.0" });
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
  assert.equal((await pc.say(box, opened)).status, 200);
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
  assert.equal(await pc.app_(box), undefined);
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
  const pc = await computer(t, { binary: boxBinary(released) });
  // (That app says nothing to its box, and knows of no restart.)
  const old = pc.open();
  await old.began();
  pc.offer("0.8.1");
  pc.look();
  const box = await pc.on("0.8.1");
  await pc.becomes("0.8.1");
  assert.equal(old.ended(), false);
  await old.close();
  const opened = pc.open();
  await opened.began();
  assert.equal((await pc.say(box, opened)).status, 200);
  await settled(pc, "it opened");
  await until(() => pc.app.versions().length === 1, () => `one version: ${pc.app.versions()}`);
});

// MARK: What can be wrong with it

for (const [name, wrong, words, fix] of [
  ["isn't there", pc => pc.feed.files.delete("/app-0.8.1.tar.gz"), /couldn’t be downloaded: the server answered 404/, (pc, bytes) => pc.feed.files.set("/app-0.8.1.tar.gz", bytes)],
  ["has a byte changed", (pc, bytes) => { const changed = Buffer.from(bytes); changed[changed.length >> 1] ^= 1; pc.feed.files.set("/app-0.8.1.tar.gz", changed); }, /was damaged on its way here/, (pc, bytes) => pc.feed.files.set("/app-0.8.1.tar.gz", bytes)],
  ["finds no room on the disk", pc => write(path.join(pc.run, "test-app-free"), "1000000"), /isn’t enough space on this disk.*\d+ MB more/, pc => fs.rmSync(path.join(pc.run, "test-app-free"))],
]) {
  test(`an app's pack that ${name} never holds its computer's update up, says why, and is taken once it can be`, { timeout: 240000 }, async t => {
    const pc = await computer(t);
    pc.offer("0.8.1");
    const bytes = pc.feed.files.get("/app-0.8.1.tar.gz");
    wrong(pc, bytes);
    pc.look();
    const box = await pc.on("0.8.1");
    const said = await until(async () => (await pc.app_(box))?.said, () => `why it isn't there should be said\n${pc.log()}`, 60000);
    assert.match(said, words);
    assert.deepEqual([pc.app.current(), pc.app.versions()], ["v_0.8.0", ["v_0.8.0"]]);
    const tries = pc.app.journal().attempt.tries;
    // A box that's started again and again doesn't begin it again each time.
    const asked = pc.feed.times("/app-0.8.1.tar.gz");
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
  assert.match(said, /^Kuvo 0\.8\.1 didn’t open on this (Mac|PC|computer), so it went on with 0\.8\.0\.$/);
  await until(() => pc.app.versions().length === 1, "the broken one is gone");
  assert.equal((await request(box, "GET", "kuvo/update")).json.version, "0.8.1", "its Kuvo is healthy, and stays");
  // The app before it works with the newer Kuvo, and isn't asked to restart.
  const old = pc.open();
  await old.began();
  assert.equal((await pc.say(box, old)).status, 200);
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
  await pc.say(next, opened);
  await settled(pc, "the newer one opened");
  assert.equal((await pc.app_(next)).said, undefined);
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
    { reply: "q1", allow: [{ type: "assistant", message: { id: "m_after", role: "assistant", model: "opus", content: [{ type: "text", text: "After the answer." }] }, parent_tool_use_id: null, session_id: "$SESSION" }, result(["$UUID"])] },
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
  assert.equal((await pc.say(box, old)).status, 200);
  assert.equal((await request(box, "POST", `${route}/form/${encodeURIComponent(question.id)}/reply`, { answer: { q0: "Tea" } }, { ...headers, "x-kuvo-from": "app" })).status, 200);
  const rows = await until(async () => { const all = await transcript(box, route); return all.at(-1)?.outcome === "succeeded" && all; }, () => `the turn should finish\n${pc.log()}`, 20000);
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
  assert.equal((await pc.say(box, opened)).status, 200);
  await settled(pc, "it opened");
  assert.equal(pc.app.current(), "v_0.8.1");
  // What says it's the app, and isn't, proves nothing.
  const not = await pc.say(box, { pid: process.pid, version: "0.8.1" });
  assert.deepEqual([not.status, not.json], [409, { message: "That isn’t the app that’s installed here." }]);
  const direct = await request(box, "POST", "kuvo/box/app", { version: "0.8.1", process: opened.pid });
  assert.equal(direct.status, 403);
});

// MARK: The power goes

for (const step of ["unpacked", "in its place", "before the switch", "after the switch"]) {
  test(`the power goes ${step === "unpacked" ? "once the new app is unpacked" : step === "in its place" ? "as the new app is put in its place" : step}: one whole version opens, and the next start finishes it`, { timeout: 240000 }, async t => {
    const pc = await computer(t, { env: { KUVO_TEST_APP_RETRIES: "1" } });
    write(path.join(pc.run, "test-app-cut"), step);
    pc.offer("0.8.1");
    pc.look();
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
    await pc.say(box, opened);
    await settled(pc, "it opened");
  });
}

for (const step of ["before it stays", "after it stays", "before going back", "after going back"]) {
  const stays = step.endsWith("stays");
  test(`the power goes ${step}: the next start finishes it`, { timeout: 240000 }, async t => {
    const pc = await computer(t);
    pc.offer("0.8.1", { opens: stays ? "stays" : "crashes" });
    pc.look();
    const box = await pc.on("0.8.1");
    await pc.becomes("0.8.1");
    write(path.join(pc.run, "test-app-cut"), step);
    if (stays) {
      const opened = pc.open();
      await opened.began();
      await pc.say(box, opened).catch(() => {});
    } else {
      await pc.open().exited;
      await pc.open().exited;
    }
    await until(() => !fs.existsSync(path.join(pc.run, "test-app-cut")), () => `it should come to: ${step}\n${pc.log()}`, 30000);
    await pc.powerGoes();
    pc.start();
    const again = await pc.on("0.8.1");
    await pc.becomes(stays ? "0.8.1" : "0.8.0");
    await settled(pc, "it's finished");
    await until(() => pc.app.versions().length === 1, () => pc.app.versions().join(" "));
    const said = (await pc.app_(again)).said;
    if (stays) assert.equal(said, undefined); else assert.match(said, /^Kuvo 0\.8\.1 didn’t open/);
  });
}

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
  await pc.say(box, opened);
  await settled(pc, "it opened");
  await opened.close();
  pc.app.put("0.8.0");
  await until(() => pc.app.journal().refused?.byHand, () => pc.log());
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
