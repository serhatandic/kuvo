// Local clients discover and authenticate to a resident, follow its line, and reattach on restart.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { launch, openLine, request, scratch, until, write } from "./adapter.mjs";
import { bench, previousDebugBox } from "./bench.mjs";
import { runningFolder, saveRunning } from "./running-work.mjs";
import { parkedTimers } from "./idle-counter.mjs";

test("a pristine resident parks its idle services and creates the artifact store on use", { timeout: 95000 }, async t => {
  const fixture = await parkedTimers(t, ["bots.held", "peers.waiting", "engine.lifetime", "agents.sign-in-expiry", "backup.daily", "engine.queue-limit", "work.late-answer", "agents.tool-expiry"], 65000);
  if (!fixture) return;
  const { home, record } = fixture;
  assert.equal(fs.existsSync(path.join(home, "artifacts")), false);
  assert.deepEqual(fs.readdirSync(runningFolder(home)), []);
  const artifacts = await request(record, "GET", "kuvo/artifacts/storage", undefined, { "x-kuvo-from": "app" });
  assert.equal(artifacts.status, 200, artifacts.text);
  assert.ok(fs.existsSync(path.join(home, "artifacts/key")));
});

test("idle followed lists wait for changes instead of periodic reads", { timeout: 30000 }, async t => {
  await parkedTimers(t, ["agents.background", "bots.follow", "work.follow", "work.at-work-follow", "engine.waiting-follow", "wakes.follow", "work.asks-follow", "artifacts.follow"], 6500, {
    bots: "kuvo/bots/events", work: "kuvo/work/events", background: "kuvo/work/background/events",
    waiting: "kuvo/waiting/events", wakes: "kuvo/wakes/events", asks: "kuvo/asks/events", menu: "kuvo/box/at-work/events",
    library: "kuvo/setup/library/events",
  });
});

test("followed work and background answer external records and the actual mark expiry", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("Followed records");
  const record = await here.start().ready();
  const topics = { background: "kuvo/work/background/events", marks: "kuvo/work/oversight/events" };
  const watch = Buffer.from(JSON.stringify(topics)).toString("base64url");
  const line = await openLine(record, "?watch=" + watch, "kuvo/line", { "x-kuvo-from": "app" }, 40000);
  t.after(() => line.close());
  assert.equal(line.status, 200);
  const frames = line.frames();
  const seen = new Map();
  const expect = async (topic, state, matches) => {
    while (!matches(seen.get(topic))) {
      const { value, done } = await frames.next().catch(async error => {
        const current = await request(record, "GET", topics[topic].replace(/\/events$/, ""));
        throw new Error(`follow timed out waiting for ${topic}: ${state}; last value ${JSON.stringify(seen.get(topic))}; current ${current.text}`, { cause: error });
      });
      assert.ok(!done, `follow stopped before ${topic}: ${state}`);
      if (value?.t) seen.set(value.t, value.d);
    }
  };
  await expect("background", "empty", row => row?.sessions && !Object.keys(row.sessions).length);
  await expect("marks", "empty", row => row?.marks?.length === 0);
  const work = path.join(here.home, "run/work");
  saveRunning(here.home, { ses_followed: {
    commands: [{ id: "shl_followed", command: "build", started: Date.now() }],
  } });
  await expect("background", "added command", row => row?.sessions?.ses_followed?.commands === 1);
  saveRunning(here.home, {});
  await expect("background", "removed command", row => row?.sessions && !Object.keys(row.sessions).length);
  write(path.join(work, "oversight.json"), JSON.stringify([{
    id: "oversight-followed", bot: "bot_followed", session: "ses_followed", kind: "started", at: Date.now() - 54000,
  }]));
  await expect("marks", "added mark", row => row?.marks?.some(mark => mark.id === "oversight-followed"));
  await expect("marks", "expired mark", row => row?.marks?.length === 0);
});

test("resident publishes usable credentials for kuvo/info", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("info");
  const record = await here.start().ready();
  const denied = await request({ ...record, password: "bad password" }, "GET", "kuvo/info");
  assert.equal(denied.status, 401);
  const info = await request(record, "GET", "kuvo/info");
  assert.equal(info.status, 200);
  assert.equal(info.json.kind, "machine");
  assert.equal(info.json.chats, path.join(here.home, "chats"));
  assert.ok(info.json.features.includes("info"));
});

// An older resident left only its number in the marker's name. Another program
// can get that number at the next login, before Kuvo starts.
for (const who of ["nobody", "another program", "a system program", "the shell keeper"]) {
  test("a resident starts after a cut when its old number belongs to " + who, { timeout: 60000 }, async t => {
    if (who === "the shell keeper" && process.platform === "win32") return t.skip("Unix launcher");
    const { computer } = await bench(t);
    const here = await computer("stale-marker");
    const first = here.start();
    let { pid } = await first.ready();
    await first.stop();
    let keeper;
    if (who === "another program") {
      const other = spawn(process.execPath, ["-e", "process.stdin.resume()"], { stdio: ["pipe", "ignore", "ignore"] });
      t.after(() => other.stdin.end());
      pid = other.pid;
    } else if (who === "a system program") {
      pid = process.platform === "win32" ? 4 : 1;
    } else if (who === "the shell keeper") {
      // Keep the real login launcher running without starting a second resident.
      const root = path.join(here.env.HOME, ".kuvo-code");
      const script = path.join(root, "bin/kuvo-start");
      write(script, fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url)));
      write(path.join(root, "box.json"), '{"launch":"rust"}');
      write(path.join(root, "run/off"), "");
      write(path.join(root, "run/wsl-task"), "");
      keeper = launch("/bin/sh", [script, "keep"], { ...here.env, KUVO_HOME: root, KUVO_TEST_KEEP_ROUND: "1" }, root);
      t.after(() => keeper.stop());
      const file = path.join(root, "run/box.pid");
      pid = keeper.child.pid;
      await until(() => fs.existsSync(file) && Number(fs.readFileSync(file)) === pid, keeper.log);
    }
    const lock = path.join(here.home, "run", ".client-owner");
    fs.rmSync(lock, { recursive: true, force: true });
    fs.mkdirSync(lock, { mode: 0o700 });
    fs.writeFileSync(path.join(lock, `owner-${pid}-0123456789abcdef`), "");
    const again = here.start();
    const record = await again.ready();
    assert.equal(record.pid, again.child.pid);
    if (keeper) assert.equal(keeper.child.exitCode, null, keeper.log());
  });
}

test("a live resident excludes the previous version in either order", { timeout: 90000 }, async t => {
  const file = process.env.KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN;
  if (!file) return t.skip("Supply the previous debug build for mixed resident ownership.");
  const previous = await previousDebugBox(file);
  const { computer } = await bench(t);
  for (const olderFirst of [true, false]) {
    const here = await computer(olderFirst ? "older-first" : "newer-first");
    const owner = here.start(olderFirst ? previous : undefined);
    const record = await owner.ready();
    const duplicate = here.start(olderFirst ? undefined : previous);
    assert.equal((await duplicate.exited).code, 1, duplicate.log());
    assert.match(duplicate.log(), /already runs/);
    assert.equal((await request(record, "GET", "kuvo/info")).status, 200);
    await owner.stop();
  }
});

test("resident has one owner, streams numbered changes and publishes new credentials after restart", { timeout: 90000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("resident");
  const first = here.start();
  const record = await first.ready();
  const duplicate = here.start();
  const refused = await duplicate.exited;
  assert.equal(refused.code, 1, duplicate.log());
  const route = "kuvo/work/background";
  const watch = Buffer.from(JSON.stringify({ example: route + "/events" })).toString("base64url");
  const line = await openLine(record, "?watch=" + watch);
  try {
    assert.equal(line.status, 200);
    assert.match(line.type, /ndjson/);
    assert.equal(Number(fs.readFileSync(path.join(here.home, "run", "link.pid"), "utf8")), record.pid);
    const frames = line.frames();
    const { value: { hello } } = await frames.next();
    assert.equal(hello.fresh, true);
    assert.equal(typeof hello.line, "string");
    const { value: initial } = await frames.next();
    const empty = await request(record, "GET", route);
    assert.equal(empty.status, 200, empty.text);
    assert.deepEqual(empty.json.sessions, {});
    assert.deepEqual(initial, { t: "example", d: empty.json, n: 1 });
    saveRunning(here.home, { ses_followed: {
      commands: [{ id: "shl_followed", command: "build", started: Date.now() }],
    } });
    const { value: changed } = await frames.next();
    assert.equal(changed.t, "example");
    assert.equal(changed.n, 2);
    assert.equal(changed.d.sessions.ses_followed.commands, 1);
    const current = await request(record, "GET", route);
    assert.equal(current.status, 200, current.text);
    assert.deepEqual(changed.d, current.json);
    const resumed = await openLine(record, `?watch=${watch}&line=${hello.line}&after=1`);
    try {
      const replay = resumed.frames();
      assert.deepEqual((await replay.next()).value.hello, { ...hello, fresh: false });
      assert.deepEqual((await replay.next()).value, changed);
    } finally {
      resumed.close();
    }
  } finally {
    line.close();
  }
  const stopped = await first.stop();
  if (process.platform === "win32") {
    // Node's Windows SIGTERM forcibly terminates the child; unlike a Unix
    // signal it cannot run the resident's shutdown handler. Reopening a home
    // with that stale discovery record is the Windows restart case here.
    assert.equal(stopped.signal, "SIGTERM", first.log());
  } else {
    assert.equal(stopped.code, 0, first.log());
    assert.equal(fs.existsSync(path.join(here.home, "run", "serve.json")), false);
  }
  const restarted = await here.start().ready();
  assert.notEqual(restarted.password, record.password);
  assert.equal((await request(restarted, "GET", "kuvo/info")).status, 200);
});

// (#5235: two boxes a script started in scratch homes ran on for 33 hours after it was gone.)
test("a box a test or script starts goes with its starter, even one killed with -9", { timeout: 120000, skip: process.platform === "win32" && "On Windows the runner's Job Object stops them." }, async t => {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const adapter = new URL("./adapter.mjs", import.meta.url).href;
  const started = path.join(root, "box.pid");
  // The starter, as a session's live check is: a script that starts a box through these helpers.
  const program = `
    import fs from "node:fs"; import path from "node:path";
    import { boxBinary, isolatedEnv, localRelay, privateHome, startBox } from ${JSON.stringify(adapter)};
    const root = process.argv[1], home = path.join(root, "box");
    privateHome(home);
    const box = startBox({ binary: boxBinary(), home, env: isolatedEnv(root), relay: await localRelay() });
    await box.ready(60000);
    fs.writeFileSync(path.join(root, "box.pid"), String(box.child.pid));
    setInterval(() => {}, 60000);`;
  const { NODE_TEST_CONTEXT, ...env } = process.env;
  const starter = spawn(process.execPath, ["--input-type=module", "-e", program, root], { env, stdio: ["ignore", "ignore", "pipe"] });
  let said = "";
  starter.stderr.on("data", chunk => { said = (said + chunk).slice(-8000); });
  const alive = pid => { try { process.kill(pid, 0); return true; } catch (error) { return error.code === "EPERM"; } };
  let box;
  t.after(() => {
    // Only what this case started, by pid.
    if (starter.exitCode === null && starter.signalCode === null) starter.kill("SIGKILL");
    if (box && alive(box)) process.kill(box, "SIGKILL");
  });
  await until(() => fs.existsSync(started), () => `The box never started.\n${said}`, 90000);
  box = Number(fs.readFileSync(started, "utf8"));
  assert.ok(alive(box));
  starter.kill("SIGKILL");
  await until(() => !alive(box), "The box outlived its starter by a minute.", 60000, 100);
});
