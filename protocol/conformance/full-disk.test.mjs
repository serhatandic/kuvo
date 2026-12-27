// The disk with everything Kuvo keeps, its logs too, is full: Kuvo goes on answering, says what couldn't
// be saved, loses nothing it said was saved, and works again once there's room, without a restart. An
// update that finds no room leaves the Kuvo that runs as it is.
//
// Real: the box, its keeper and the starter, each with its log where a computer has it, and a small disk
// that's really full. Stand-ins: the agent (`scriptedAcp`) and the relay. Linux only, where a test may
// mount a small disk in memory (`sudo -n mount`): elsewhere it's skipped, as the code is the same.
//
//   KUVO_BOX_BIN=… KUVO_CONFORMANCE_KEEPER_BIN=… KUVO_CONFORMANCE_APP_BIN=… node --test protocol/conformance/full-disk.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

import { providers, scriptedAcp } from "./acp.mjs";
import { readJSON, request, until, write } from "./adapter.mjs";
import { stopFixtureHolders } from "./claude.mjs";
import { computer } from "./installed-app.mjs";

const sudo = (...args) => execFileSync("sudo", ["-n", ...args], { stdio: "pipe" });
const mounts = process.platform === "linux" && (() => { try { sudo("true"); return true; } catch { return false; } })();
const skip = mounts ? false : "It needs a small disk of its own: Linux, with sudo that asks nothing.";
const app = { "x-kuvo-from": "app" };
const wait = time => new Promise(done => setTimeout(done, time));

/** `home`, with what's in it, on a disk of its own with `room` MB more than that takes. */
function smallDisk(home, room) {
  const before = `${home}.before`, filler = path.join(home, "filler");
  const size = room + Number(execFileSync("du", ["-sm", home], { encoding: "utf8" }).split("\t")[0]);
  fs.renameSync(home, before);
  fs.mkdirSync(home, { mode: 0o700 });
  sudo("mount", "-t", "tmpfs", "-o", `size=${size}m,mode=700,uid=${process.getuid()},gid=${process.getgid()}`, "tmpfs", home);
  execFileSync("cp", ["-a", `${before}/.`, home]);
  fs.rmSync(before, { recursive: true });
  const fill = (file, bytes) => {
    const open = fs.openSync(file, "a", 0o600);
    try { for (;;) fs.writeSync(open, bytes); } catch (error) { if (error.code !== "ENOSPC") throw error; } finally { fs.closeSync(open); }
  };
  return {
    /** Nothing more fits, and neither does a line in one of `logs`. */
    fill(...logs) {
      fill(filler, Buffer.alloc(65536, "x"));
      fill(filler, Buffer.alloc(1, "x"));
      for (const log of logs) fill(log, Buffer.from("\n"));
    },
    /** `size` MB of it again. */
    some: size => fs.truncateSync(filler, fs.statSync(filler).size - size * 1024 * 1024),
    room: () => fs.rmSync(filler, { force: true }),
    away: () => sudo("umount", "-l", home),
  };
}

test("on a full disk Kuvo answers, says what it couldn't save, keeps what it had, and goes on once there's room", { skip, timeout: 240000 }, async () => {
  const agy = await scriptedAcp(), log = path.join(agy.home, "run/serve.log");
  const disk = smallDisk(agy.home, 40);
  try {
    // As its keeper starts it: what it says goes into its log.
    const logged = path.join(agy.root, "logged");
    write(logged, `#!/bin/sh\nmkdir -p "$KUVO_HOME/run"\nexec '${agy.binary.file}' "$@" >>"$KUVO_HOME/run/serve.log" 2>&1\n`, { mode: 0o700 });
    const session = "ses_fulldisk", damaged = "ses_damaged";
    agy.seed(session, providers.agy, {});
    agy.seed(damaged, providers.agy, {});
    write(path.join(agy.home, "agents/sessions", damaged, "messages-v1.sqlite"), "not a database, however long it is".repeat(100));
    for (const words of ["the first message", "while full 1", "while full 2", "while full 3", "the last message"]) {
      // (The stand-in goes by these words anywhere in what it's told, so nothing Kuvo adds may have them.)
      agy.script(words, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: `Answer ${words}.` } } }]);
    }
    await agy.start({ file: logged });
    const pid = agy.listener.pid;
    const ask = (method, route, body, time = 20000) => request(agy.listener, method, route, body, app, time);
    const send = (id, words) => ask("POST", `kuvo/sessions/${session}/send`, { id, words, delivery: "steer" }, 45000);
    const add = title => ask("POST", "kuvo/work-queue/items", { operation: title.replaceAll(" ", "-"), title });
    const opens = () => until(async () => (await ask("GET", "kuvo/work-queue?owner=all")).status === 200, "The queue never opened.");
    const instructions = async () => (await ask("GET", "kuvo/settings/instructions")).json.groups.flatMap(group => group.rows).find(row => row.id === "instructions");
    /** All that Kuvo said was saved: the items, and each message once, which its agent was told. */
    const titlesKept = ["Kept before"], said = ["the first message"];
    const holds = async () => {
      const list = await ask("GET", "kuvo/work-queue?owner=all");
      assert.equal(list.status, 200, list.text);
      for (const title of titlesKept) assert.ok(list.text.includes(title), `${title} is gone: ${list.text}`);
      const rows = await agy.rows(session);
      for (const words of said) {
        // (One taken as the disk filled up may have had no turn: the agent then hears it with the next one.)
        assert.equal(rows.filter(row => row.type === "user" && JSON.stringify(row).includes(`"${words}"`)).length, 1, `“${words}” is there once: ${JSON.stringify(rows)}`);
        assert.ok(agy.sent("session/prompt").some(({ params }) => params.prompt.some(part => part.text?.includes(words))), `the agent was told “${words}”`);
      }
    };
    await opens();
    assert.equal((await add("Kept before")).status, 200);
    assert.equal((await send("msg_before1", "the first message")).status, 200);
    await agy.idles(session);

    // Whatever is asked of it gets its answer. A change that can't be saved is refused, with why.
    const refused = new Set();
    disk.fill(log);
    // (It says in its log that this one can't be read.)
    const unreadable = async () => assert.equal((await ask("GET", `${agy.route(damaged)}/message`)).status, 503);
    for (let time = 0; time < 3; time += 1) { disk.fill(log); await unreadable(); }
    const page = await instructions();
    disk.fill(log);
    // (Kuvo tidies up meanwhile, so now and then a small one still fits. It then has to be there after.)
    const setting = await ask("PATCH", "kuvo/settings/instructions", { row: page.id, was: page.revision, value: "Answer in Turkish." });
    if (setting.status !== 200) assert.match(setting.text, /No space left/);
    for (const round of [1, 2, 3]) {
      disk.fill(log);
      const item = await add(`Added while full ${round}`);
      const sent = await send(`msg_full${round}`, `while full ${round}`);
      for (const answer of [item, sent]) if (answer.status !== 200) assert.match(answer.text, /disk is full/);
      if (sent.status !== 200) refused.add(round);
      if (item.status === 200) titlesKept.push(`Added while full ${round}`);
      for (const route of ["kuvo/info", "kuvo/settings/instructions", "kuvo/bots", "kuvo/work/background"]) {
        const read = await ask("GET", route);
        assert.equal(read.status, 200, `${route}: ${read.text}`);
      }
      await holds();
    }
    assert.ok(refused.size, "nothing was refused, so the disk wasn't full");

    // Once there's room it saves again, the same Kuvo.
    disk.room();
    await until(async () => (await add("Added after")).status === 200, "Nothing can be added once there's room.", 60000, 500);
    titlesKept.push("Added after");
    for (const round of refused) assert.equal((await send(`msg_full${round}`, `while full ${round}`)).status, 200, "the same message, sent again");
    assert.equal((await send("msg_after1", "the last message")).status, 200);
    said.push("the last message", ...[1, 2, 3].map(round => `while full ${round}`));
    await until(async () => {
      const rows = await agy.rows(session), last = rows.findIndex(row => row.id === "msg_after1");
      return last >= 0 && rows.slice(last).some(row => row.type === "idle" && row.outcome === "succeeded");
    }, "The agent didn't answer once there was room.", 45000, 250);
    let missing;
    await until(async () => { try { await holds(); return true; } catch (error) { missing = error.message; return false; } }, () => missing, 45000, 250);
    assert.equal(readJSON(path.join(agy.home, "run/serve.json")).pid, pid);
    assert.doesNotThrow(() => process.kill(pid, 0), "the same Kuvo all along");
    await unreadable();
    assert.match(fs.readFileSync(log, "utf8"), /Lines missing here, as the log couldn't be written: \d+/);

    // All of it was saved, so it's there after a restart too.
    await agy.stop();
    await agy.start({ file: logged });
    await opens();
    await holds();
    if (setting.status === 200) assert.equal((await instructions()).value, "Answer in Turkish.");
  } catch (error) {
    throw new Error([error.message, fs.readFileSync(log, "utf8").trim().slice(-6000)].join("\n"), { cause: error });
  } finally {
    disk.room();
    await agy.stop();
    await stopFixtureHolders(agy.home);
    disk.away();
    await agy.close();
  }
});

const keeperSkip = skip || (!process.env.KUVO_CONFORMANCE_KEEPER_BIN && "Supply the keeper in KUVO_CONFORMANCE_KEEPER_BIN.");
/** A computer whose Kuvo, with its keeper, is on a small disk, for `scenario`. */
async function onSmallDisk(t, room, scenario) {
  const pc = await computer(t, { starts: true, deferStart: true });
  const disk = smallDisk(pc.home, room);
  try {
    pc.start();
    await scenario(pc, disk, await pc.on("0.8.0"));
  } finally {
    disk.room();
    await pc.powerGoes();
    await stopFixtureHolders(pc.home);
    disk.away();
    // (The bench stops what's left of its computer in there.)
    fs.mkdirSync(pc.run, { recursive: true });
  }
}

test("on a full disk the keeper stays, and starts Kuvo again once there's room", { skip: keeperSkip, timeout: 240000 }, t => onSmallDisk(t, 100, async (pc, disk, before) => {
  const keeper = pc.updater();
  const lives = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
  disk.fill(path.join(pc.run, "keeper.log"), path.join(pc.run, "serve.log"));
  process.kill(before.pid, "SIGKILL");
  for (let second = 0; second < 15; second += 1) {
    await wait(1000);
    assert.ok(lives(keeper), `the keeper ended after ${second} s on a full disk\n${pc.log()}`);
  }
  disk.room();
  const after = await pc.on("0.8.0");
  assert.notEqual(after.pid, before.pid);
  assert.equal(pc.updater(), keeper, "the same keeper");
}));

for (const where of ["is downloaded", "is unpacked"]) {
  test(`a disk that fills up while an update ${where} leaves the Kuvo that runs as it is, and the update goes on once there's room`, { skip: keeperSkip, timeout: 300000 }, t => onSmallDisk(t, 700, async (pc, disk, before) => {
    const active = () => fs.readFileSync(path.join(pc.home, "active-release"), "utf8"), was = active();
    disk.fill(path.join(pc.run, "keeper.log"), path.join(pc.run, "serve.log"));
    pc.offer("0.8.1");
    // Room for part of the download, or for all of it and part of what's in it.
    const pack = Math.ceil(pc.feed.files.get("/box-0.8.1.tar.gz").length / 1024 / 1024);
    disk.some(where === "is unpacked" ? pack + 40 : 40);
    let unpacks = false;
    const watched = fs.watch(path.join(pc.home, "versions"), (_, name) => { unpacks ||= name?.startsWith(".staging-") ?? false; });
    pc.look();
    for (let second = 0; second < 20; second += 1) {
      await wait(1000);
      const answer = await request(before, "GET", "kuvo/update");
      assert.deepEqual([answer.status, answer.json.version, active()], [200, "0.8.0", was]);
    }
    watched.close();
    assert.equal(unpacks, where === "is unpacked", "how far it came");
    assert.match(readJSON(path.join(pc.run, "update.json")).last.message, /No space left/);
    assert.deepEqual(fs.readdirSync(path.join(pc.home, "versions")).filter(name => name.startsWith("0.8.1") || name.startsWith(".staging-")), [], "nothing of it is left");
    disk.room();
    // (Asked again, as Check Now does.)
    const asks = setInterval(() => pc.look(), 5000);
    try { await pc.on("0.8.1"); } finally { clearInterval(asks); }
  }));
}
