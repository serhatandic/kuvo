// The legacy returning-member scenario requires the stored beta.60 executable in
// KUVO_CONFORMANCE_BETA60_BOX_BIN; the independent-updater scenario uses KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";
import { boxBinary, launch, readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { askFirst, canUse, claudeEnvironment, headers, holderRecords, result, seedSession, stopFixtureHolders } from "./claude.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { seedLongOutputHistory } from "./output-history.mjs";
import { digest, encode, keypair, releaseProgram, target } from "./install-media.mjs";
import { envelope, releaseReturnMs, firstPreparationMs, keeperTrialMs, box, fixtureReleaseFeed, pairedUpdateComputers } from "./updates-fixture.mjs";

// The old resident is a stand-in that never processes setup mail or update
// requests. The native keeper and signed replacement are real.
test("the independent keeper follows the signed switch time despite a silent resident", { timeout: 180000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Uses a Unix stand-in resident");
  const { home, release, key, body, env } = box(t);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const initial = "versions/0.8.0-beta.1-000000000000/bin";
  write(path.join(home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.1", launch: "rust" }));
  write(path.join(home, initial, "kuvo-box"), "#!/bin/sh\ntrap '' TERM\nexec /bin/sleep 86400\n", { mode: 0o700 });
  const control = (...args) => {
    const run = spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 15000 });
    assert.equal(run.status, 0, run.error?.message ?? run.stderr);
  };
  control("select", initial);
  let version = "0.8.0";
  const source = path.join(release, "silent-resident-pack");
  const program = fs.readFileSync(releaseProgram(binary));
  write(path.join(source, "bin/kuvo-box"), program, { mode: 0o700 });
  const packFor = version => {
    write(path.join(source, "bin/box-version"), version + "\n");
    write(path.join(source, "box.json"), encode({
      kuvo: "box/1", version, launch: "rust", engine: body.engine,
      files: { "bin/kuvo-box": digest(program), "bin/box-version": digest(version + "\n") },
    }));
    const archive = path.join(release, "silent-resident.tar");
    const packed = spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { encoding: "utf8", timeout: 90000 });
    assert.equal(packed.status, 0, packed.stderr);
    return gzipSync(fs.readFileSync(archive), { level: 1 });
  };
  let pack = packFor(version);
  let hash = digest(pack);
  let signed, available = true;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json" && available) res.end(encode(signed));
    else if (req.url === "/box.tar.gz") res.end(pack);
    else res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const base = "http://127.0.0.1:" + feed.address().port;
  const switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const signRelease = () => envelope({ ...body, version, launch: "rust", switchAt,
    packs: { [target]: { url: base + "/box.tar.gz", sha256: hash } },
  }, key);
  signed = signRelease();
  const keeperEnv = { ...env, KUVO_TEST_RELEASE_FEED: base + "/boxes.json", KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" };
  const keeperProgram = process.env.KUVO_CONFORMANCE_KEEPER_BIN;
  const startKeeper = () => keeperProgram
    ? launch(keeperProgram, [], keeperEnv, home)
    : launch(binary.file, ["keep"], keeperEnv, home);
  let keeper = startKeeper();
  const deadline = path.join(home, "run/keeper-feed.json");
  const ready = path.join(home, "run/fleet-ready.json");
  const selector = path.join(home, "active-release");
  try {
    await until(() => fs.existsSync(ready) && fs.existsSync(deadline) && fs.existsSync(path.join(home, "run/keeper-resident.json")),
      () => "the keeper should prepare without resident cooperation: " + keeper.log(), 90000);
    assert.deepEqual(readJSON(ready), { version, sha256: hash });
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    assert.equal(fs.existsSync(path.join(home, "run/keeper-switch.json")), false);
    // A newer release is staged but cannot bypass the signed time.
    version = "0.8.1";
    pack = packFor(version);
    hash = digest(pack);
    signed = signRelease();
    write(path.join(home, "run/keeper-check-now"), "");
    await until(() => {
      try { return readJSON(ready).sha256 === hash; } catch { return false; }
    }, "the keeper prepares the newer eligible release", 90000);
    assert.equal(JSON.parse(Buffer.from(JSON.parse(readJSON(deadline).envelope).manifest, "base64")).switchAt, switchAt);
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    // Restart while the signed release is cached and its feed is unavailable.
    control("off");
    await until(() => keeper.child.exitCode !== null, () => keeper.log(), 15000);
    await keeper.stop();
    const clock = readJSON(deadline);
    available = false;
    fs.rmSync(path.join(home, "run/off"));
    keeper = startKeeper();
    const worker = path.join(home, "run/keeper-resident.json");
    const oldWorker = await until(() => {
      if (!fs.existsSync(worker)) return false;
      const record = readJSON(worker);
      return record.release === initial && record;
    }, "the restarted keeper still runs the old silent resident", 15000);
    assert.deepEqual(readJSON(deadline), clock, "the signed schedule survives a keeper restart and an empty feed");
    assert.equal(fs.readFileSync(selector, "utf8"), initial);
    const clockFile = path.join(home, "run/test-keeper-clock.json");
    const switchBegan = performance.now();
    write(clockFile, encode(Date.parse(switchAt) - Date.now() + 1000));
    const selected = "versions/" + version + "-" + hash.slice(0, 12) + "/bin";
    await until(async () => {
      if (fs.readFileSync(selector, "utf8") !== selected || fs.existsSync(path.join(home, "run/previous"))) return false;
      try {
        const reply = await request(readJSON(path.join(home, "run/serve.json")), "GET", "kuvo/info");
        return reply.status === 200;
      } catch { return false; }
    }, () => "the keeper should restart on the eligible release: " + keeper.log(), 90000);
    assert.equal(fs.existsSync(path.join(home, "run/keeper-switch.json")), false);
    assert.notDeepEqual(readJSON(worker).identity, oldWorker.identity);
    const elapsed = Math.round(performance.now() - switchBegan);
    assert.ok(elapsed < keeperTrialMs, "the hung old resident must not exhaust the new release's trial");
    t.diagnostic("signed switch with an unresponsive resident confirmed in " + elapsed + " ms");
  } finally {
    try {
      control("off");
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
        () => "the keeper should finish stopping the resident: " + keeper.log(), 15000);
    } finally { await keeper.stop(); }
  }
});

// The rescue tick must not need the keeper it is recovering. Keep a real
// signed candidate staged, suspend the old keeper (not the resident), advance
// the fixture lease and release clocks and invoke the OS job's entrypoint.
test("rescue takes over an expired live keeper lease and switches without its help", { timeout: 150000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Unix process suspension and rescue entrypoint");
  const { home, release, body, env } = box(t);
  const run = path.join(home, "run");
  const initial = "versions/0.8.0-beta.57-111111111111/bin";
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, initial, "../box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.57", launch: "rust", engine: body.engine }));
  const native = fs.readFileSync(releaseProgram(binary));
  write(path.join(home, initial, "kuvo-box"), native, { mode: 0o700 });
  write(path.join(home, initial, "box-version"), "0.8.0-beta.57\n");
  write(path.join(home, "active-release"), initial);
  const source = path.join(release, "next");
  const files = { "bin/kuvo-box": native, "bin/box-version": "0.8.0\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version: "0.8.0", launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(release, "next.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { timeout: 15000 }).status, 0);
  const switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar), { level: 1 }), { engines: { switchAt } });
  const keeperEnv = { ...env, ...offer.updateEnv, KUVO_TEST_LEASE_CLOCK: "1", KUVO_TEST_KEEPER_CLOCK: "1" };
  const old = launch(binary.file, ["keep"], keeperEnv, home);
  let rescued;
  try {
    const ready = path.join(run, "fleet-ready.json");
    const lease = path.join(run, ".keeper.lock.owner.json");
    const owner = await until(() => {
      try {
        const record = readJSON(lease);
        return readJSON(ready).sha256 === offer.hash && record.identity.pid === old.child.pid && record;
      } catch { return false; }
    }, () => old.log(), 90000);
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), initial);
    process.kill(old.child.pid, "SIGSTOP");
    write(path.join(run, "test-keeper-lease-clock.json"), encode(61000));
    write(path.join(run, "test-keeper-clock.json"), encode(Date.parse(switchAt) - Date.now() + 1000));
    const began = performance.now();
    const keeperProgram = process.env.KUVO_CONFORMANCE_KEEPER_BIN || binary.file;
    rescued = launch(keeperProgram, ["keep", "rescue"], keeperEnv, home);
    const expected = `versions/${offer.version}-${offer.hash.slice(0, 12)}/bin`;
    await until(async () => {
      try {
        if (fs.readFileSync(path.join(home, "active-release"), "utf8").trim() !== expected || fs.existsSync(path.join(run, "previous"))) return false;
        if (readJSON(lease).identity.pid !== rescued.child.pid) return false;
        return (await request(readJSON(path.join(run, "serve.json")), "GET", "kuvo/info")).status === 200;
      } catch { return false; }
    }, () => old.log() + rescued.log(), keeperTrialMs);
    assert.equal((await old.exited).signal, "SIGKILL");
    assert.notDeepEqual(readJSON(lease).identity, owner.identity);
    t.diagnostic("rescue reclaimed the hung keeper and confirmed the release in " + Math.round(performance.now() - began) + " ms");
  } finally {
    try {
      if (rescued) {
        const stopped = spawnSync(binary.file, ["keep", "off"], { env: keeperEnv, cwd: home, timeout: 20000 });
        assert.equal(stopped.status, 0, stopped.stderr?.toString());
        await until(() => rescued.child.exitCode !== null || rescued.child.signalCode !== null, () => rescued.log(), 15000);
      }
    } finally { await rescued?.stop(); await old.stop(); }
  }
});

// A signed, valid executable passes preparation but never answers as a resident.
// The keeper must restore the real earlier resident and retain its failure verdict.
test("a scheduled release that never answers rolls back and its repeated offer stays refused", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Unix health-failure stand-in");
  const { home, release, body, env } = box(t);
  const run = path.join(home, "run");
  const initial = "versions/0.8.0-beta.57-111111111111/bin";
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, initial, "../box.json"), encode({ kuvo: "box/1", version: "0.8.0-beta.57", launch: "rust", engine: body.engine }));
  write(path.join(home, initial, "kuvo-box"), fs.readFileSync(releaseProgram(binary)), { mode: 0o700 });
  write(path.join(home, initial, "box-version"), "0.8.0-beta.57\n");
  write(path.join(home, "active-release"), initial);
  const work = path.join(home, "workspace/notes.txt");
  write(work, "Keep my work\n");
  const source = path.join(release, "unhealthy");
  const program = "#!/bin/sh\nif [ \"$1\" = selftest ]; then echo ok; exit 0; fi\nexec /bin/sleep 86400\n";
  const files = { "bin/kuvo-box": program, "bin/box-version": "0.8.0\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version: "0.8.0", launch: "rust", engine: body.engine,
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(release, "unhealthy.tar");
  const made = spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { encoding: "utf8", timeout: 15000 });
  assert.equal(made.status, 0, made.stderr);
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar)), { holdPack: true });
  const keeperEnv = { ...env, ...offer.updateEnv };
  const keeper = launch(binary.file, ["keep"], keeperEnv, home);
  const active = () => fs.readFileSync(path.join(home, "active-release"), "utf8").trim();
  const health = earlier => until(async () => {
    try {
      const record = readJSON(path.join(run, "serve.json"));
      if (record.pid === earlier) return false;
      return (await request(record, "GET", "kuvo/info", undefined, {}, 1000)).status === 200 && record;
    } catch { return false; }
  }, () => keeper.log(), 30000);
  try {
    const before = await health();
    assert.equal(active(), initial);
    await until(() => offer.downloaded() > 0, () => keeper.log());
    offer.releasePack();
    const selected = `versions/${offer.version}-${offer.hash.slice(0, 12)}/bin`;
    await until(() => active() === selected, () => keeper.log(), 30000);
    const began = performance.now();
    await until(() => active() === initial && !fs.existsSync(path.join(run, "previous")), () => keeper.log(), 135000);
    const after = await health(before.pid);
    t.diagnostic("automatic rollback and healthy resident in " + Math.round(performance.now() - began) + " ms");
    assert.equal(fs.readFileSync(work, "utf8"), "Keep my work\n");
    const status = async () => (await request(after, "GET", "kuvo/update")).json;
    const failed = (await status()).last;
    assert.deepEqual([failed.result, failed.from, failed.to], ["failed", "0.8.0-beta.57", "0.8.0"]);
    assert.match(failed.message, /120 seconds|didn.t run well/);
    const checked = readJSON(path.join(run, "update.json")).checked;
    write(path.join(run, "keeper-check-now"), "");
    await until(() => readJSON(path.join(run, "update.json")).checked > checked, "the keeper checked the unchanged feed again");
    assert.deepEqual((await status()).last, failed);
    assert.equal(active(), initial);
    assert.equal(offer.downloaded(), 1, "a refused digest must not be staged again");
  } finally {
    const stopped = spawnSync(binary.file, ["keep", "off"], { env: keeperEnv, cwd: home, encoding: "utf8", timeout: 20000 });
    try {
      assert.equal(stopped.status, 0, stopped.stderr);
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null, () => keeper.log(), 15000);
    } finally { await keeper.stop(); }
  }
});

// The released version sends wake-ups from its files; the new one takes those in, and holds them until
// it's sure to stay. One is due every few seconds from before the switch until after it's settled: each
// is heard once, whether the new version stays or goes back after it took the files in.
for (const stays of [true, false]) test(`wake-ups due while a computer updates ${stays ? "are" : "and goes back are"} each heard once`, { timeout: 480000 }, async t => {
  const binary = boxBinary(), older = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (process.platform === "win32" || !older) return t.skip("Requires the earlier released Unix Rust executable");
  const { computer } = await bench(t, { agents: true });
  const here = await computer("Studio"), run = path.join(here.home, "run");
  const session = "ses_updateWakes", previous = "0.8.0-beta.103", initial = `versions/${previous}-000000000000/bin`;
  here.agents.seed(session, { directory: here.home });
  for (const [name, bytes] of [["kuvo-box", fs.readFileSync(older)], ["box-version", previous + "\n"]]) write(path.join(here.home, initial, name), bytes, { mode: 0o700 });
  write(path.join(here.home, initial, "../box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine: "2.2.6" }));
  write(path.join(here.home, "active-release"), initial);
  // (The one that goes back ends right after it took the files in, each time it's started.)
  const native = stays ? fs.readFileSync(releaseProgram(binary))
    : `#!/bin/sh\nif [ "$1" = selftest ]; then echo ok; exit 0; fi\nKUVO_TEST_DATABASE_STOP=wakes.db:after-commit:0 exec '${binary.file}' "$@"\n`;
  const source = path.join(here.env.HOME, "wakes-pack"), files = { "bin/kuvo-box": native, "bin/box-version": "0.8.0\n" };
  for (const [name, bytes] of Object.entries(files)) write(path.join(source, name), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version: "0.8.0", launch: "rust", engine: "2.2.6",
    files: Object.fromEntries(Object.entries(files).map(([name, bytes]) => [name, digest(bytes)])) }));
  const tar = path.join(here.env.HOME, "wakes-pack.tar");
  assert.equal(spawnSync("tar", ["cf", tar, "-C", source, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(tar), { level: 1 }), { holdPack: true });
  const env = { ...here.env, KUVO_HOME: here.home, ...offer.updateEnv, KUVO_TEST_ROUTINE_GATHER_MS: "500" };
  const active = () => fs.readFileSync(path.join(here.home, "active-release"), "utf8").trim();
  const started = Math.floor(Date.now() / 1000), notes = [];
  const folder = path.join(here.home, "wakes", session);
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), here.home);
  for (let at = 10; at <= (stays ? 130 : 230); at += 8) {
    notes.push(`Due after ${at} seconds.`);
    write(path.join(folder, "wakes", `${started + at}-Due${at}${at % 3 ? "" : "-30m"}`), notes.at(-1));
  }
  const heard = () => notes.map(note => here.agents.prompts().join("\n").split(note).length - 1);
  const keeper = launch(older, ["keep"], env, here.home);
  const logs = () => `${JSON.stringify(heard())}\n${keeper.log().slice(-3000)}\n${fs.existsSync(path.join(run, "serve.log")) ? fs.readFileSync(path.join(run, "serve.log"), "utf8").slice(-3000) : ""}`;
  try {
    await until(() => heard()[1] === 1, () => "the released version never sent one: " + logs(), 60000);
    offer.releasePack();
    const selected = `versions/0.8.0-${offer.hash.slice(0, 12)}/bin`;
    await until(() => active() === selected, logs, 60000);
    const settled = stays ? selected : initial;
    await until(() => active() === settled && !fs.existsSync(path.join(run, "previous")) && !fs.existsSync(path.join(run, "keeper-rollback")), logs, 200000);
    t.diagnostic(`${stays ? "confirmed" : "gone back"} ${Math.floor(Date.now() / 1000) - started} s after the start, ${notes.length} wake-ups`);
    assert.ok(fs.existsSync(path.join(here.home, "wakes/wakes.db")), "the new version took them in");
    await until(() => heard().every(Boolean), () => "one was lost: " + logs(), 240000, 500);
    if (stays) await until(() => !fs.existsSync(folder), "the older files stayed", 15000);
  } finally {
    try {
      const off = spawnSync(older, ["keep", "off"], { env, cwd: here.home, encoding: "utf8", timeout: 30000 });
      assert.equal(off.status, 0, off.stderr);
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null, () => keeper.log(), 15000);
    } finally { await keeper.stop(); }
  }
  // Another start, of the new version for good: nothing goes again.
  fs.rmSync(path.join(run, "off"), { force: true });
  const again = here.start(binary, { KUVO_TEST_ROUTINE_GATHER_MS: "500" });
  const record = await again.ready();
  await until(async () => (await request(record, "GET", `kuvo/wakes/${session}`, undefined, { "x-kuvo-from": "app" })).json?.wakes?.length === notes.filter((_, index) => (10 + 8 * index) % 3 === 0).length,
    () => "the repeating ones didn't come along: " + again.log(), 20000);
  await new Promise(resolve => setTimeout(resolve, 5000));
  assert.deepEqual(heard(), notes.map(() => 1));
});

// Two real computers can update independently, including an earlier released
// resident which still speaks the old peer protocol. The only release source
// is the signed feed; the delayed pack models readiness after switchAt.
test("scheduled keepers switch independently with a mixed earlier released resident", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const older = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (process.platform === "win32" || !older) return t.skip("Requires the earlier released Unix Rust executable");
  const { computer, leases, relay } = await bench(t);
  const [main, member] = await Promise.all([computer("Studio"), computer("Lab")]);
  const initialMain = main.start();
  const before = main.connect(await initialMain.ready());
  const setup = await before("GET", "kuvo/setup");
  const invite = await before("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "the main holds its lease");
  assert.equal((await member.join(invite.json.code)).code, 0);
  await until(async () => (await before("GET", "kuvo/setup")).json.computers.length === 2, "both computers enrolled");
  await initialMain.stop();

  const version = "0.8.0", previous = "0.8.0-beta.57", engine = "2.2.6";
  const initial = `versions/${previous}-000000000000/bin`;
  const source = path.join(main.env.HOME, "scheduled-pack");
  const native = fs.readFileSync(releaseProgram(binary));
  const contents = { "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n") };
  for (const [file, bytes] of Object.entries(contents)) write(path.join(source, file), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine,
    files: Object.fromEntries(Object.entries(contents).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(main.env.HOME, "scheduled.tar");
  assert.equal(spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const pack = gzipSync(fs.readFileSync(archive), { level: 1 }), hash = digest(pack);
  const key = keypair(), switchAt = new Date(Date.now() + 60 * 60000).toISOString();
  const held = [];
  let downloads = 0, releaseHeld = false, signed;
  const feed = createServer((req, res) => {
    if (req.url === "/boxes.json") return res.end(encode(signed));
    if (req.url === "/pack.tar.gz") {
      if (++downloads === 1 || releaseHeld) return res.end(pack);
      held.push(res);
    } else res.writeHead(404).end();
  });
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const url = "http://127.0.0.1:" + feed.address().port;
  const descriptor = { url: url + "/pack.tar.gz", sha256: hash };
  signed = envelope({ kuvo: "box/1", version, engine, launch: "rust", spreads: true,
    switchAt, pack: descriptor, packs: { [target]: descriptor } }, key);
  const keepers = new Map();
  const selected = `versions/${version}-${hash.slice(0, 12)}/bin`;
  const active = peer => fs.readFileSync(path.join(peer.home, "active-release"), "utf8");
  const ready = peer => {
    try { return readJSON(path.join(peer.home, "run/fleet-ready.json")).sha256 === hash; }
    catch { return false; }
  };
  const confirmed = peer => active(peer) === selected && !fs.existsSync(path.join(peer.home, "run/previous"));
  const env = peer => ({ ...peer.env, KUVO_HOME: peer.home,
    KUVO_TEST_RELEASE_FEED: url + "/boxes.json", KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" });
  const control = (peer, ...args) => {
    const result = spawnSync(binary.file, ["keep", ...args], { env: env(peer), cwd: peer.home, encoding: "utf8", timeout: 15000 });
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
  };
  const start = peer => {
    const keeper = launch(binary.file, ["keep"], env(peer), peer.home);
    keepers.set(peer, keeper);
  };
  for (const peer of [main, member]) {
    write(path.join(peer.home, initial, "kuvo-box"), peer === member ? fs.readFileSync(older) : native, { mode: 0o700 });
    write(path.join(peer.home, initial, "box-version"), previous + "\n");
    write(path.join(peer.home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine }));
    control(peer, "select", initial);
  }
  const diagnostics = () => [...keepers.values()].map(keeper => keeper.log()).join("\n");
  try {
    start(main);
    await until(() => ready(main), diagnostics, firstPreparationMs);
    assert.equal(active(main), initial);
    start(member);
    await until(() => held.length > 0, "the member's pack is still downloading", firstPreparationMs);
    const reached = async (peer, name) => {
      try {
        const answer = await request(readJSON(path.join(peer.home, "run/serve.json")), "GET", "kuvo/computers");
        return answer.json.computers.find(row => row.name === name)?.reach === "connected";
      } catch { return false; }
    };
    await until(async () => await reached(main, "Lab") && await reached(member, "Studio"),
      "the current and released residents coexist", 30000);
    assert.equal(active(main), initial);
    assert.equal(active(member), initial);
    assert.equal(ready(member), false);
    const offset = Date.parse(switchAt) - Date.now() + 1000;
    for (const peer of [main, member]) write(path.join(peer.home, "run/test-keeper-clock.json"), encode(offset));
    await until(() => confirmed(main), diagnostics, keeperTrialMs);
    assert.equal(active(member), initial, "a slow member does not hold up the other computer");
    assert.equal(ready(member), false);
    releaseHeld = true;
    for (const response of held) response.end(pack);
    await until(() => confirmed(member), diagnostics, releaseReturnMs);
    assert.equal(active(main), selected);
    for (const peer of [main, member]) {
      assert.equal(fs.existsSync(path.join(peer.home, "run/keeper-switch.json")), false);
      if (peer === main) assert.equal(fs.existsSync(path.join(peer.home, "run/fleet-stage-clock.json")), false);
    }
  } finally {
    releaseHeld = true;
    for (const response of held) if (!response.writableEnded) response.end(pack);
    const cleanup = await Promise.allSettled([...keepers].map(async ([peer, keeper]) => {
      try {
        control(peer, "off");
        await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null, diagnostics, 15000);
      } finally { await keeper.stop(); }
    }));
    const failed = cleanup.find(result => result.status === "rejected");
    if (failed) throw failed.reason;
  }
});

// Releases before the independent updater (beta.60 and earlier) learn a release from their main
// computer, not from its channel. Once the main runs this build it sends no packs, only what it runs.
// Later releases no longer follow that offer: they must take the signed release from their own feed.
for (const legacy of [true, false]) test(legacy
  ? "a released computer that was off while its main updated takes the release its main runs"
  : "a released independent updater that returns after its main updated switches from its own feed",
{ timeout: 300000 }, async t => {
  const binary = boxBinary();
  const variable = legacy ? "KUVO_CONFORMANCE_BETA60_BOX_BIN" : "KUVO_CONFORMANCE_PREVIOUS_BOX_BIN";
  const older = process.env[variable];
  if (process.platform === "win32" || !older) return t.skip(`Supply the released Unix Rust executable in ${variable}.`);
  const { main, member } = await pairedUpdateComputers(t);
  const version = "0.8.0", previous = legacy ? "0.8.0-beta.60" : "0.8.0-beta.103", engine = "2.2.6";
  const initial = `versions/${previous}-000000000000/bin`;
  const native = fs.readFileSync(releaseProgram(binary));
  const source = path.join(main.env.HOME, "pack");
  const contents = { "bin/kuvo-box": native, "bin/box-version": Buffer.from(version + "\n") };
  for (const [file, bytes] of Object.entries(contents)) write(path.join(source, file), bytes, { mode: 0o700 });
  write(path.join(source, "box.json"), encode({ kuvo: "box/1", version, launch: "rust", engine,
    files: Object.fromEntries(Object.entries(contents).map(([file, bytes]) => [file, digest(bytes)])) }));
  const archive = path.join(main.env.HOME, "pack.tar");
  assert.equal(spawnSync("tar", ["cf", archive, "-C", source, "box.json", "bin"], { timeout: 90000 }).status, 0);
  const offer = await fixtureReleaseFeed(t, gzipSync(fs.readFileSync(archive), { level: 1 }));
  // The returning computer's own channel initially names nothing newer.
  let feedAvailable = false, feedChecks = 0, firstMemberOfferDownloads, firstMemberOfferCheck;
  let hint, hintTaken;
  const empty = createServer((_req, res) => {
    feedChecks++;
    if (feedChecks === 1 && !legacy) hintTaken = fs.fstatSync(hint).nlink === 0;
    if (feedAvailable) {
      firstMemberOfferCheck ??= feedChecks;
      firstMemberOfferDownloads ??= offer.downloaded();
      res.end(offer.signed);
    } else res.writeHead(404).end();
  });
  empty.listen(0, "127.0.0.1");
  await once(empty, "listening");
  t.after(() => { empty.closeAllConnections(); empty.close(); });
  const selected = `versions/${version}-${offer.hash.slice(0, 12)}/bin`;
  const env = peer => ({ ...peer.env, KUVO_HOME: peer.home, ...offer.updateEnv,
    ...(peer === member && { KUVO_TEST_RELEASE_FEED: `http://127.0.0.1:${empty.address().port}/boxes.json` }) });
  const program = peer => peer === member ? older : binary.file;
  const control = (peer, ...args) => spawnSync(program(peer), ["keep", ...args], { env: env(peer), cwd: peer.home, encoding: "utf8", timeout: 30000 });
  const active = peer => fs.readFileSync(path.join(peer.home, "active-release"), "utf8").trim();
  const confirmed = peer => active(peer) === selected && !fs.existsSync(path.join(peer.home, "run/previous"));
  for (const peer of [main, member]) {
    write(path.join(peer.home, initial, "kuvo-box"), peer === member ? fs.readFileSync(older) : native, { mode: 0o700 });
    write(path.join(peer.home, initial, "box-version"), previous + "\n");
    write(path.join(peer.home, initial, "..", "box.json"), encode({ kuvo: "box/1", version: previous, launch: "rust", engine }));
    const chosen = control(peer, "select", initial);
    assert.equal(chosen.status, 0, chosen.stderr);
  }
  const keepers = new Map();
  const start = peer => keepers.set(peer, launch(program(peer), ["keep"], env(peer), peer.home));
  const diagnostics = () => [...keepers].map(([peer, keeper]) => [keeper.log(), ...["update.json", "fleet-cannot.json", "serve.log"].map(name => {
    const file = path.join(peer.home, "run", name);
    return fs.existsSync(file) ? `${name}: ${fs.readFileSync(file, "utf8").slice(-2000)}` : `${name}: none`;
  })].join("\n")).join("\n---\n");
  try {
    start(main);
    await until(() => confirmed(main), diagnostics, releaseReturnMs);
    assert.equal(active(member), initial);
    const initialDownloads = offer.downloaded();
    assert.ok(initialDownloads >= 1, "the main fetched its signed pack");
    // Beta 103 takes an existing hint before its scheduled startup check. Watch
    // that file itself, since a connected peer can leave another at the same path.
    if (!legacy) {
      const marker = path.join(member.home, "run/keeper-check-peer");
      write(marker, "");
      hint = fs.openSync(marker, "r");
      t.after(() => fs.closeSync(hint));
    }
    const back = performance.now();
    start(member);
    if (!legacy) {
      // Its main is up, but the returning independent updater has not yet reached
      // a signed offer of its own. A peer's advertised version is not permission to install.
      let checked, seen;
      await until(async () => {
        if (!feedChecks) return false;
        try {
          // A 404 means there is no release in the channel, not a failed check.
          checked = readJSON(path.join(member.home, "run/update.json")).last;
          const answer = await request(readJSON(path.join(member.home, "run/serve.json")), "GET", "kuvo/computers");
          seen = answer.json.computers?.find(row => row.name === "Main");
          return checked?.result === "current" && checked.version === previous
            && seen?.reach === "connected" && seen.kuvo === version;
        } catch { return false; }
      }, () => `Feed checks: ${feedChecks}, last check: ${JSON.stringify(checked)}, main: ${JSON.stringify(seen)}\n${diagnostics()}`, 30000);
      assert.equal(active(member), initial);
      assert.equal(hintTaken, true, "the startup check must consume the waiting peer hint");
      assert.equal(feedChecks, 1, "the hint and startup share one check of the member's feed");
      assert.equal(offer.downloaded(), initialDownloads, "the returning computer does not follow its main's offer");
      feedAvailable = true;
      write(path.join(member.home, "run/keeper-check-now"), "");
    }
    await until(() => confirmed(member), diagnostics, releaseReturnMs);
    if (!legacy) {
      assert.equal(firstMemberOfferCheck, 2, "the requested check must be the next check");
      assert.equal(firstMemberOfferDownloads, initialDownloads,
        "the member received its own signed manifest before downloading its pack");
    }
    t.diagnostic(`the returning computer updated in ${Math.round(performance.now() - back)} ms`);
    assert.ok(offer.downloaded() > initialDownloads, "each computer fetched the signed pack itself");
    const serving = readJSON(path.join(member.home, "run/serve.json"));
    assert.equal((await request(serving, "GET", "kuvo/update")).json.version, version);
  } finally {
    for (const [peer, keeper] of keepers) {
      control(peer, "off");
      await keeper.stop();
    }
  }
});

// A computer whose own feed check fails is up to date while it runs the newest version any of its
// computers has; once another has a newer one it can't update, saying why its check failed, on
// itself and on the other computer; and that goes by itself once it no longer applies (#5677).
// The same for the main computer and a member.
for (const isolated of ["Member", "Main"]) test(`${isolated === "Main" ? "the main computer" : "a member"} whose feed check fails can't update only while another computer has a newer version`, { timeout: 90000 }, async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Uses the Rust keeper's file clock");
  const { main, member } = await pairedUpdateComputers(t);
  const [cut, other] = isolated === "Main" ? [main, member] : [member, main];
  const key = keypair();
  let reachable = false;
  const feed = createServer((req, res) => res.writeHead(req.url === "/cut" && !reachable ? 403 : 404).end());
  feed.listen(0, "127.0.0.1");
  await once(feed, "listening");
  t.after(() => { feed.closeAllConnections(); feed.close(); });
  const url = "http://127.0.0.1:" + feed.address().port;
  const runs = (peer, version) => write(path.join(peer.home, "bin/box-version"), version + "\n");
  for (const peer of [main, member]) runs(peer, "0.8.0-beta.1");
  const opts = peer => ({ KUVO_TEST_RELEASE_FEED: url + (peer === cut ? "/cut" : "/other"),
    KUVO_TEST_RELEASE_KEY: key.key, KUVO_TEST_KEEPER_CLOCK: "1" });
  const a = main.start(binary, opts(main)), b = member.start(binary, opts(member));
  const [mainRecord, memberRecord] = await Promise.all([a.ready(), b.ready()]);
  const cutRecord = cut === main ? mainRecord : memberRecord;
  let [otherBox, otherRecord] = cut === main ? [b, memberRecord] : [a, mainRecord];
  // (A computer on another version is one that switched: its box started again on it.)
  const switches = async version => {
    runs(other, version);
    await otherBox.stop();
    otherBox = other.start(binary, opts(other));
    otherRecord = await otherBox.ready();
  };
  const record = path.join(cut.home, "run/keeper-feed-failure.json");
  await until(() => fs.existsSync(record), "the first feed refusal is recorded");
  assert.equal(readJSON(record).unreachable, false);
  write(path.join(cut.home, "run/test-keeper-clock.json"), encode(11 * 60000));
  write(path.join(cut.home, "run/keeper-check-now"), "");
  await until(() => readJSON(record).unreachable, "the keeper records prolonged feed loss");
  assert.deepEqual(readJSON(record).cause, { kind: "answer", status: 403 });
  // Running the newest version any of its computers has: up to date, whatever its check says.
  let seen = {};
  const last = async () => (seen.last = (await request(cutRecord, "GET", "kuvo/update")).json.last);
  assert.notEqual((await last())?.result, "failed", JSON.stringify(await last()));
  // Another computer has a newer version: it can't update, and says why, here and there.
  const warning = `Kuvo's release feed answered ${isolated} with an error (403), so it can't update yet. It tries again by itself.`;
  const row = async () => (seen.row = (await request(otherRecord, "GET", "kuvo/computers")).json.computers.find(row => row.name === isolated)?.fleetUpdate);
  const said = why => () => `${why}: ${JSON.stringify(seen)}`;
  const warned = async () => (await last())?.message === warning && (await row())?.reason === warning;
  await switches("0.8.0-beta.2");
  await until(warned, said("It never said it can't update"), 30000, 100);
  // That computer goes back: up to date again, by itself.
  await switches("0.8.0-beta.1");
  await until(async () => (await last())?.result !== "failed" && (await row())?.reason !== warning,
    said("It still said it can't update"), 30000, 100);
  // A newer version again, then its feed answers: the warning goes.
  await switches("0.8.0-beta.2");
  await until(warned, said("It never said it can't update again"), 30000, 100);
  reachable = true;
  write(path.join(cut.home, "run/keeper-check-now"), "");
  await until(() => !fs.existsSync(record), "restoring feed access clears the warning");
  await until(async () => (await row())?.reason !== warning, "the peer's warning clears");
});

// Rehearse a real predecessor-to-candidate switch with held agents. The native keeper publishes the same handover marker as the
// shell updater (a bare manual stop --switch would not publish that marker).
test("a member starts after switching releases with a long Outputs history and held turns", { timeout: 240000 }, async t => {
  const binary = boxBinary();
  const predecessor = process.env.KUVO_CONFORMANCE_BETA56_BOX_BIN;
  if (process.platform === "win32" || !predecessor) {
    return t.skip("Supply released beta.56 in KUVO_CONFORMANCE_BETA56_BOX_BIN (the fixture uses its pre-strict Outputs index).");
  }
  const { computer, relay } = await bench(t);
  const main = await computer("Studio", binary, () => ({
    PATH: "/usr/bin:/bin", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json",
  }));
  const member = await computer("Lab", boxBinary(predecessor), () => ({}), { canonical: true });
  seedPeerSetup(main.home, relay.url, 1);
  seedPeerSetup(member.home, relay.url, 2);
  const home = member.home;
  // Stress above the Mini's 5,905 versions so the old quadratic replay
  // can also exhaust the real trial deadline on a faster or less busy host.
  const { id: artifact, updated, longest } = seedLongOutputHistory(home, { longest: 9000 });
  const run = path.join(home, "run");
  const old = "versions/0.8.0-beta.56-111111111111/bin";
  const next = "versions/0.8.0-beta.57-222222222222/bin";
  for (const [relative, version, program] of [[old, "0.8.0-beta.56", predecessor], [next, "0.8.0-beta.57", binary.file]]) {
    const bin = path.join(home, relative);
    write(path.join(bin, "kuvo-start"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url), "utf8").replaceAll("@ENGINE@", "2.2.6"), { mode: 0o700 });
    write(path.join(bin, "kuvo-setsid"), fs.readFileSync(new URL("../../box/resources/keeper/kuvo-setsid", import.meta.url)), { mode: 0o700 });
    fs.copyFileSync(program, path.join(bin, "kuvo-box"));
    fs.chmodSync(path.join(bin, "kuvo-box"), 0o700);
    write(path.join(bin, "box-version"), version + "\n");
    write(path.join(bin, "../box.json"), JSON.stringify({ kuvo: "box/1", launch: "rust", version, engine: "2.2.6" }));
    fs.mkdirSync(path.join(bin, "opencode-plugins"));
  }
  write(path.join(home, "active-release"), old);
  const tools = path.join(member.env.HOME, "tools");
  for (const name of ["launchctl", "caffeinate"]) write(path.join(tools, name), "#!/bin/sh\nexit 1\n", { mode: 0o700 });
  const codexBin = standInCodex(member.env.HOME);
  const codexSession = "ses_codex_held";
  const claudeSession = "ses_claude_held";
  seedCodexSession(home, codexSession, { permissions: askFirst });
  seedSession(home, claudeSession);
  write(path.join(member.env.HOME, "codex-script.json"), JSON.stringify({ "wait across update": [
    ["item/started", { item: { type: "commandExecution", id: "c1", command: "make" } }],
    { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "make" }] },
    ["item/completed", { item: { type: "commandExecution", id: "c1", command: "make", status: "completed", exitCode: 0 } }],
  ] }));
  const questions = [{ question: "Tea or coffee?", header: "Drink", options: [{ label: "Tea" }, { label: "Coffee" }], multiSelect: false }];
  write(path.join(member.env.HOME, "claude-script.json"), JSON.stringify({ "wait across update": [
    canUse("q1", "AskUserQuestion", { questions }, "toolu_q1"),
    { reply: "q1", allow: [result(["$UUID"])] },
  ] }));
  const claude = claudeEnvironment(binary, home, member.env, { turns: true });
  const env = { ...claude, PATH: [tools, codexBin, claude.PATH].join(":"), KUVO_HOME: home,
    CODEX_HOME: path.join(member.env.HOME, ".codex"), KUVO_CODEX_ROOT: member.env.HOME,
    KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, KUVO_TEST_KEEP_ROUND: "1",
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json" };
  const keeper = launch(binary.file, ["keep"], env, home);
  const log = () => keeper.log() + "\n" + (fs.existsSync(path.join(run, "serve.log")) ? fs.readFileSync(path.join(run, "serve.log"), "utf8").slice(-3000) : "");
  const ready = before => until(async () => {
    if (before && fs.existsSync(path.join(run, "update-cannot"))) {
      throw new Error("The trial rolled back: " + fs.readFileSync(path.join(run, "update-cannot"), "utf8") + "\n" + log());
    }
    try {
      const record = readJSON(path.join(run, "serve.json"));
      if (record.pid === before) return;
      return (await request(record, "GET", "kuvo/info", undefined, {}, 2000)).status === 200 && record;
    } catch {}
  }, () => "member did not start\n" + log(), keeperTrialMs + 15000);
  const control = (...args) => spawnSync(binary.file, ["keep", ...args], { env, cwd: home, encoding: "utf8", timeout: 30000 });
  try {
    const first = await ready();
    const oldOutput = await request(first, "GET", "kuvo/artifacts/" + artifact, undefined, headers);
    assert.equal(oldOutput.status, 200, oldOutput.text);
    assert.equal(oldOutput.json.versions.length, longest);
    const route = session => "kuvo/agents/api/session/" + session;
    for (const session of [codexSession, claudeSession]) {
      const asked = await request(first, "POST", route(session) + "/prompt", { id: "msg_" + session, text: "wait across update" }, headers);
      assert.equal(asked.status, 200, asked.text);
    }
    const asks = async record => {
      const codex = (await request(record, "GET", route(codexSession) + "/permission", undefined, headers)).json?.data?.[0];
      const claude = (await request(record, "GET", route(claudeSession) + "/form", undefined, headers)).json?.data?.[0];
      return codex && claude && [codex.id, claude.id];
    };
    const initialAsks = await until(() => asks(first), "Both held turns must be awaiting an answer");
    const initialHolders = holderRecords(home).map(row => row.pid).sort();
    assert.equal(initialHolders.length, 2);
    const primary = main.start();
    const mainRecord = await primary.ready();
    assert.equal((await request(mainRecord, "GET", "kuvo/info")).status, 200);
    const switched = control("select", next);
    assert.equal(switched.status, 0, switched.stderr);
    const began = performance.now();
    const second = await ready(first.pid);
    await until(() => !fs.existsSync(path.join(run, "previous")), () => "keeper didn't confirm\n" + log(), keeperTrialMs);
    assert.equal(fs.readFileSync(path.join(home, "active-release"), "utf8").trim(), next);
    assert.equal(fs.existsSync(path.join(run, "update-cannot")), false);
    const elapsed = Math.round(performance.now() - began);
    assert.ok(elapsed < 60000, "The trial must not spend " + elapsed + " ms replaying a long Outputs history");
    const newOutput = await request(second, "GET", "kuvo/artifacts/" + artifact, undefined, headers);
    assert.equal(newOutput.status, 200, newOutput.text);
    assert.equal(newOutput.json.versions.length, longest);
    assert.equal(newOutput.json.versions[0].edits, 2);
    assert.equal(newOutput.json.versions.at(-1).n, longest);
    assert.equal(newOutput.json.updated, Date.parse(updated) / 1000);
    const milestone = fs.readFileSync(path.join(run, "update-startup-progress"), "utf8").trim().split("\n");
    assert.deepEqual(milestone, [String(second.pid), next, second.generation, "Serving local health requests"]);
    assert.deepEqual(await until(() => asks(second), () => "Both held turns must survive the switch\n" + log(), 30000), initialAsks);
    assert.deepEqual(holderRecords(home).map(row => row.pid).sort(), initialHolders);
    t.diagnostic("new resident confirmed in " + elapsed + " ms, PID " + second.pid + "\n" + log());
  } finally {
    control("off");
    await keeper.stop();
    await stopFixtureHolders(home);
  }
});
