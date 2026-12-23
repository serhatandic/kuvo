// The updater on Windows, replaced by the next release's (docs/architecture/updates-unstoppable.md, "The
// updater replaces itself").
//
// Real: the starter the tasks run, the updaters, the box, their signed releases, and a web server in place of
// GitHub. Stand-ins: the app (`kuvo-app-stand-in`), and an updater that's broken (`kuvo-updater-stand-in`).
// The tasks themselves are the test's: it runs the starter as each does. It runs on every system, in a home
// that says so (KUVO_TEST_STARTER): elsewhere than on Windows an updater is replaced in another way.
// For the first updater handover, supply the stored beta.62 executable in KUVO_CONFORMANCE_BETA62_BOX_BIN;
// the ordinary predecessor (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) can already replace itself.
//
//   KUVO_BOX_BIN=… KUVO_CONFORMANCE_KEEPER_BIN=… KUVO_CONFORMANCE_APP_BIN=… node --test protocol/conformance/updater-itself.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { boxBinary, readJSON, request, until } from "./adapter.mjs";
import { digest } from "./install-media.mjs";
import { computer, exe, settled, starter, updaterFiles } from "./installed-app.mjs";

const skip = process.env.KUVO_CONFORMANCE_KEEPER_BIN ? false : "Supply the keeper in KUVO_CONFORMANCE_KEEPER_BIN.";
const state = pc => { try { return readJSON(path.join(pc.home, "updater/state.json")); } catch { return {}; } };
const sum = (...parts) => { const file = path.join(...parts); return fs.existsSync(file) ? digest(fs.readFileSync(file)) : undefined; };
const says = (pc, why) => () => `${why}\n${JSON.stringify(state(pc))}\n${pc.log()}\n${fs.readFileSync(path.join(pc.run, "keeper.log"), "utf8").slice(-3000)}`;
/** The updater in charge is `version`'s, and stays. */
const updates = (pc, version) => until(() => {
  const { current, trial } = state(pc);
  return current && !trial && sum(pc.home, "updater", current, `kuvo-keeper${exe}`) === digest(updaterFiles(version, "works")[`bin/kuvo-keeper${exe}`]) && current;
}, says(pc, `the updater should be ${version}'s`), 150000, 50); // (Its first start alone may take a minute.)

/** The updaters that were gone back from, on a Mac and Linux. */
const refused = pc => { try { return readJSON(path.join(pc.home, "rescue/keeper.json")).refused ?? []; } catch { return []; } };

/** The sign-in task (or the rescue task, with `--rescue`) from here on: its starter, run again whenever it ended. */
function tasks(pc, folder, ...args) {
  const tick = () => {
    if (pc.closing() || fs.existsSync(path.join(pc.run, "off"))) return;
    pc.start(folder, ...args).exited.then(() => setTimeout(tick, 1000).unref());
  };
  tick();
}

test("the updater, the box and the app are all the new release's, in this order, and the box goes on while the updater is replaced", { skip, timeout: 300000 }, async t => {
  const pc = await computer(t, { starts: true });
  const before = readJSON(path.join(pc.run, "serve.json")).pid, old = pc.updater();
  // (Its time hasn't come: only the updater is new so far.)
  pc.offer("0.8.1", { updater: "works", switchAt: new Date(Date.now() + 3_600_000).toISOString() });
  pc.look();
  await updates(pc, "0.8.1");
  assert.notEqual(pc.updater(), old);
  assert.equal(readJSON(path.join(pc.run, "serve.json")).pid, before, "the same box");
  assert.equal((await request(await pc.on("0.8.0"), "GET", "kuvo/update")).json.version, "0.8.0");
  // Both tasks run the new starter.
  const own = digest(updaterFiles("0.8.1", "works")[`bin/kuvo-starter${exe}`]);
  for (const folder of ["bin", "rescue"]) await until(() => sum(pc.home, folder, starter) === own, says(pc, `${folder}'s starter should be the new one`), 20000);
  // Each task's next time finds it at work, and does nothing.
  const running = pc.updater();
  for (const args of [[], ["--rescue"]]) assert.equal((await pc.start("bin", ...args).exited).code, 0);
  assert.equal(pc.updater(), running);
  // The next release comes before that time, with everything new.
  pc.offer("0.8.2", { updater: "works" });
  pc.look();
  await updates(pc, "0.8.2");
  await pc.on("0.8.2");
  await pc.becomes("0.8.2");
  const opened = pc.open();
  await opened.began();
  pc.say(opened);
  await settled(pc, "the app opened");
  const kept = fs.readdirSync(path.join(pc.home, "updater")).filter(name => !name.endsWith(".json"));
  assert.equal(kept.length, 2, `it and the one before: ${kept}`);
});

test("a release that no longer counts once it's downloaded replaces nothing", { skip, timeout: 300000 }, async t => {
  const pc = await computer(t, { starts: true });
  const downloads = Promise.withResolvers();
  t.after(downloads.resolve);
  pc.feed.faults.set("/box-0.8.1.tar.gz", { until: downloads.promise });
  pc.offer("0.8.1", { updater: "works", switchAt: new Date(Date.now() + 3_600_000).toISOString() });
  pc.look();
  await until(() => pc.feed.times("/box-0.8.1.tar.gz"), says(pc, "0.8.1 should be downloading"), 60000);
  // Another takes its place meanwhile, as when betas are turned off.
  const looks = pc.feed.times("/boxes.json");
  pc.offer("0.8.2", { updater: "works", switchAt: new Date(Date.now() + 3_600_000).toISOString() });
  pc.look();
  await until(() => pc.feed.times("/boxes.json") > looks, says(pc, "it should have looked again"), 60000);
  downloads.resolve();
  await updates(pc, "0.8.2");
  const dropped = digest(updaterFiles("0.8.1", "works")[`bin/kuvo-keeper${exe}`]);
  const had = fs.readdirSync(path.join(pc.home, "updater")).filter(name => sum(pc.home, "updater", name, `kuvo-keeper${exe}`) === dropped);
  assert.deepEqual(had, [], "0.8.1's updater never took over");
});

for (const [how, what] of [["crashes", "crashes"], ["blind", "can't read the release feed"]]) {
  test(`an updater that ${what} goes back alone, isn't tried again, and the box and the app are updated all the same`, { skip, timeout: 300000 }, async t => {
    const pc = await computer(t, { starts: true, env: { KUVO_TEST_UPDATER_PROVES: "3000", KUVO_TEST_UPDATER_LAST_CHANCE: "3000" } });
    pc.offer("0.8.1", { updater: how });
    pc.look();
    if (how === "blind") {
      await until(() => state(pc).trial && sum(pc.home, "updater", state(pc).current, `kuvo-keeper${exe}`), says(pc, "the new one is tried"), 60000);
      // The sign-in task's minutes: one that finds it overdue asks the updater before, which can read the feed.
      // It goes back then, and that starter stays with it.
      let tick = { exited: Promise.resolve() };
      await until(async () => {
        const ended = await Promise.race([tick.exited.then(() => true), new Promise(resolve => setTimeout(resolve, 1000))]);
        if (state(pc).refused?.length) return true;
        if (ended) tick = pc.start();
        return false;
      }, says(pc, "it goes back"), 60000);
    }
    await until(() => state(pc).refused?.length === 1 && !state(pc).trial, says(pc, "it goes back"), 60000);
    assert.equal(state(pc).current, null);
    await pc.on("0.8.1");
    await pc.becomes("0.8.1");
    // Not again, also after a restart; a newer one is.
    const { refused } = state(pc);
    await pc.powerGoes();
    tasks(pc);
    await pc.on("0.8.1");
    assert.deepEqual([state(pc).current, state(pc).refused], [null, refused]);
    pc.offer("0.8.2", { updater: "works" });
    pc.look();
    await updates(pc, "0.8.2");
    await pc.on("0.8.2");
  });
}

for (const step of ["copied", "in its place", "its old starter aside", "its starter in its place", "named", "proved"]) {
  test(`the power goes as the updater is replaced (${step}): the next start goes on, and everything is new in the end`, { skip, timeout: 300000 }, async t => {
    const pc = await computer(t, { starts: true });
    fs.writeFileSync(path.join(pc.run, "test-updater-cut"), step);
    pc.offer("0.8.1", { updater: "works" });
    pc.look();
    await until(() => !fs.existsSync(path.join(pc.run, "test-updater-cut")), says(pc, `it should come to: ${step}`), 90000);
    await pc.powerGoes();
    // (Where the sign-in task's starter is missing just then, the rescue task has its own.)
    const there = fs.existsSync(path.join(pc.home, "bin", starter));
    assert.equal(there, step !== "its old starter aside");
    if (there) tasks(pc); else tasks(pc, "rescue", "--rescue");
    await updates(pc, "0.8.1");
    await pc.on("0.8.1");
    await pc.becomes("0.8.1");
    assert.ok(fs.existsSync(path.join(pc.home, "bin", starter)));
  });
}

test("on a Mac and Linux the updater is replaced once the box is confirmed, and one that crashes or can't read the feed makes way again", { skip: skip || process.platform === "win32" && "Windows has the starter", timeout: 300000 }, async t => {
  const pc = await computer(t, { rescues: true, env: { KUVO_TEST_UPDATER_PROVES: "3000", KUVO_TEST_UPDATER_LAST_CHANCE: "3000" } });
  const inCharge = version => until(() => sum(pc.home, "rescue/kuvo-box") === digest(updaterFiles(version, "works")["bin/kuvo-keeper"]), () => `the updater should be ${version}'s\n${pc.log()}`, 90000, 50);
  pc.offer("0.8.1", { updater: "works" });
  pc.look();
  await pc.on("0.8.1");
  await inCharge("0.8.1");
  await pc.becomes("0.8.1");
  let times = 0;
  for (const [version, how] of [["0.8.2", "crashes"], ["0.8.3", "blind"]]) {
    pc.offer(version, { updater: how });
    pc.look();
    await pc.on(version);
    times += 1;
    await until(() => refused(pc).length === times, () => `${version}'s updater is gone back from: ${refused(pc)}\n${pc.log()}`, 90000);
    await inCharge("0.8.1");
    await pc.becomes(version);
  }
  pc.offer("0.8.4", { updater: "works" });
  pc.look();
  await pc.on("0.8.4");
  await inCharge("0.8.4");
});

// (On a Linux server both start with the computer, and either may be the one that has the updates.)
for (const first of ["rescue", "version"]) {
  test(`from a keeper people run now, where ${first === "rescue" ? "the rescue job's updater" : "the version's own updater"} has the updates, everything is replaced, and the next release arrives`, { timeout: 300000 }, async t => {
    const released = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
    if (!released || skip || process.platform === "win32") return t.skip("Not on Windows; elsewhere supply the released executable people run now in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.");
    const pc = await computer(t, { binary: boxBinary(released), rescues: true, first });
    let before = pc.first.child.pid;
    assert.equal(pc.updater(), before);
    for (const version of ["0.8.1", "0.8.2"]) {
      pc.offer(version, { updater: "works" });
      pc.look();
      await pc.on(version);
      const now = await until(() => sum(pc.home, "rescue/kuvo-box") === digest(updaterFiles(version, "works")["bin/kuvo-keeper"]) && pc.updater() !== before && pc.updater(), () => `the updater should be ${version}'s\n${pc.log()}`, 150000, 50);
      assert.match(execFileSync("ps", ["-o", "args=", "-p", String(now)], { encoding: "utf8" }), /rescue\/kuvo-box keep updates/);
      await until(() => { try { process.kill(before, 0); return false; } catch { return true; } }, () => `the one before is gone\n${pc.log()}`, 30000);
      await pc.becomes(version);
      before = now;
    }
  });
}

for (const how of ["starts", "rescues"]) {
  test(`a box that crashes goes back alone, and the next release arrives (${how === "starts" ? "as on Windows" : "as on a Mac and Linux"})`, { skip: skip || how === "rescues" && process.platform === "win32" && "Windows has the starter", timeout: 300000 }, async t => {
    const pc = await computer(t, { [how]: true });
    // (The release before brought an updater that crashes: the one that went on still goes back from a box.)
    pc.offer("0.8.1", { updater: "crashes" });
    pc.look();
    const before = (await pc.on("0.8.1")).pid;
    await pc.becomes("0.8.1");
    if (how === "rescues") await until(() => refused(pc).length === 1, () => `its updater is gone back from\n${pc.log()}`, 60000);
    pc.offer("0.8.2", { updater: "works", broken: true });
    pc.look();
    const tried = () => { try { return readJSON(path.join(pc.run, "update.json")).last; } catch { return undefined; } };
    await until(() => tried()?.result === "failed", () => `it's tried: ${JSON.stringify(tried())}\n${pc.log()}`, 200000);
    const box = await pc.on("0.8.1");
    assert.notEqual(box.pid, before);
    assert.equal(pc.app.current(), "v_0.8.1");
    if (how === "starts") await updates(pc, "0.8.2");
    pc.offer("0.8.3", { updater: "works" });
    pc.look();
    await pc.on("0.8.3");
    await pc.becomes("0.8.3");
  });
}

test("from a keeper before self-replacement, a first updater that can't read the feed makes way again, and the next release arrives", { timeout: 300000 }, async t => {
  // The first released updater that could replace itself and judge its successor
  // was beta.63. This case requires the older protocol, not just any previous release.
  const released = process.env.KUVO_CONFORMANCE_BETA62_BOX_BIN;
  if (!released || skip) return t.skip("Supply the released pre-self-replacement executable in KUVO_CONFORMANCE_BETA62_BOX_BIN.");
  // (That one can't be asked whether it can read the feed: it's gone back to after a longer while.)
  const pc = await computer(t, { binary: boxBinary(released), starts: true, env: { KUVO_TEST_UPDATER_PROVES: "3000", KUVO_TEST_UPDATER_LAST_CHANCE: "3000" } });
  pc.offer("0.8.1", { updater: "blind" });
  pc.look();
  await pc.on("0.8.1");
  const blind = await until(() => state(pc).trial && pc.updater(), says(pc, "the new one is tried"), 60000);
  await until(() => { try { return readJSON(path.join(pc.home, "updater/runs.json")).process.pid === pc.updater(); } catch { return false; } }, says(pc, "it took over"), 60000);
  tasks(pc);
  await until(() => !state(pc).trial && pc.updater() && pc.updater() !== blind && !fs.existsSync(path.join(pc.run, "keeper-handover")), says(pc, "the one before goes on"), 120000);
  assert.deepEqual([state(pc).current, state(pc).refused], [null, []]);
  pc.offer("0.8.2", { updater: "works" });
  pc.look();
  await pc.on("0.8.2");
  await updates(pc, "0.8.2");
});

// Task Scheduler's own processes: what the one it started began goes on once that one ended.
test("run by a real scheduled task, the new updater and the box outlive the task's own run", { skip: skip || process.platform !== "win32" && "Windows' Task Scheduler" || !process.env.KUVO_TEST_DISPOSABLE_ACCOUNT && "It registers a task: say so in KUVO_TEST_DISPOSABLE_ACCOUNT.", timeout: 300000 }, async t => {
  const name = `Kuvo test ${process.pid}`;
  const powershell = (script, env = {}) => execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", `$ErrorActionPreference = 'Stop'; ${script}`], { encoding: "utf8", env: { ...process.env, ...env } }).trim();
  const ready = () => powershell(`(Get-ScheduledTask -TaskName '${name}' -ErrorAction SilentlyContinue).State`) !== "Running";
  const unregister = () => powershell(`Unregister-ScheduledTask -TaskName '${name}' -Confirm:$false -ErrorAction SilentlyContinue`);
  const runs = (file, args, env, cwd) => {
    const script = path.join(cwd, "run-starter.ps1");
    const quoted = text => `'${String(text).replaceAll("'", "''")}'`;
    fs.writeFileSync(script, "\ufeff" + [...Object.entries(env).filter(([name]) => name.startsWith("KUVO_") || ["HOME", "USERPROFILE"].includes(name)).map(([name, value]) => `[Environment]::SetEnvironmentVariable(${quoted(name)}, ${quoted(value)}, 'Process')`),
      `$i = New-Object Diagnostics.ProcessStartInfo ${quoted(file)}, ${quoted(args.join(" "))}`, "$i.UseShellExecute = $false", `$i.WorkingDirectory = ${quoted(cwd)}`, "[Diagnostics.Process]::Start($i).WaitForExit()"].join("\r\n"));
    powershell(`$a = New-ScheduledTaskAction -Execute powershell.exe -Argument ('-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File "' + $env:ITS_SCRIPT + '"'); Register-ScheduledTask -TaskName '${name}' -Action $a -Principal (New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive) -Force | Out-Null; Start-ScheduledTask -TaskName '${name}'`, { ITS_SCRIPT: script });
    const exited = until(ready, "the task's run ends", 280000, 1000);
    exited.catch(() => {});
    return { child: {}, exited, log: () => "", stop: () => until(ready, "the task's run ends", 60000, 1000) };
  };
  // (The computer's own end waits for the task's run: the task goes after it.)
  const pc = await computer(t, { starts: true, runs }).catch(error => { unregister(); throw error; });
  t.after(unregister);
  const box = readJSON(path.join(pc.run, "serve.json")).pid, old = pc.updater();
  pc.offer("0.8.1", { updater: "works", switchAt: new Date(Date.now() + 3_600_000).toISOString() });
  pc.look();
  await updates(pc, "0.8.1");
  await until(ready, "the old starter's run ends", 60000, 1000);
  await new Promise(resolve => setTimeout(resolve, 5000));
  const now = pc.updater();
  assert.notEqual(now, old);
  for (const pid of [now, box]) process.kill(pid, 0);
  assert.equal(readJSON(path.join(pc.run, "serve.json")).pid, box);
});

test("a keeper before self-replacement, which can't replace itself, is replaced by the new box", { timeout: 300000 }, async t => {
  const released = process.env.KUVO_CONFORMANCE_BETA62_BOX_BIN;
  if (!released || skip) return t.skip("Supply the released pre-self-replacement executable in KUVO_CONFORMANCE_BETA62_BOX_BIN.");
  const pc = await computer(t, { binary: boxBinary(released), starts: true });
  const old = pc.updater();
  pc.offer("0.8.1", { updater: "works" });
  pc.look();
  const box = await pc.on("0.8.1");
  await updates(pc, "0.8.1");
  assert.notEqual(pc.updater(), old);
  assert.equal(readJSON(path.join(pc.run, "serve.json")).pid, box.pid, "the same box");
  await pc.becomes("0.8.1");
  // From here it replaces itself.
  pc.offer("0.8.2", { updater: "works" });
  pc.look();
  await updates(pc, "0.8.2");
  await pc.on("0.8.2");
  await pc.becomes("0.8.2");
});
