// An OpenCode turn under way while the box is replaced, with OpenCode's server a stand-in: the box
// making way leaves the server running for the next one even when it can't finish making way in
// time (a turn slow to pause) or can't leave its turns' notes. A turn that can be taken up finishes
// on the next box and is shown once; one that can't be ends where it can be seen, never left
// running unseen: stopped on the server, or the server with it when even that can't be done in
// time. Turned off instead, nothing is left for a next box, and the next start shows it ended.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { keptListener, stopFixtureHolders, stopPids, twoReleases } from "./claude.mjs";
import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

// (Unix: the stand-in's launcher is a shell script, and the program it was started from is
// hard-linked to its runtime.)
const skip = process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

for (const mode of ["crash", "slow", "unsaved", "stuck", "quit"]) test({
  crash: "after a crash the next box follows the same OpenCode turn until its answer",
  slow: "an OpenCode turn whose pause outlasts the box's wait to make way finishes on the next box, on the same server",
  unsaved: "an OpenCode turn whose note can't be left for the next box ends as interrupted, not running unseen",
  stuck: "an OpenCode turn neither left for the next box nor stopped in time goes with its server, not running unseen",
  quit: "an OpenCode turn under way as the box is turned off shows as ended at the next start, not working forever",
}[mode], { skip, timeout: 120000 }, async () => {
  const binary = boxBinary();
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  const log = path.join(root, "heard.jsonl");
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1" };
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  // (Its turns stay under way until the test ends them.)
  write(log + ".hold", "");
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  const heard = kind => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [])
    .filter(row => !kind || row.kind === kind);
  const relay = await localRelay();
  const residents = [];
  let keeper, server;
  try {
    const { old, next, control } = twoReleases(binary, home, env, relay, { released: mode !== "crash" });
    try {
      await control(["select", old]);
      keeper = boxCommand(binary, home, env, relay, ["keep"]);
      const first = await keptListener(home, keeper);
      residents.push(first.pid);
      const call = (at, method, route, body) => request(at, method, route, body, { "x-kuvo-from": "app" }, 45000);
      const started = await call(first, "POST", "kuvo/sessions", { folder: work, model: { providerID: "opencode-agent", id: "default" }, approval: "askFirst" });
      assert.equal(started.status, 200, started.text);
      const session = started.json.info?.id ?? started.json.id;
      const rows = async at => (await call(at, "GET", `kuvo/agents/api/session/${session}/message?order=asc`)).json?.data ?? [];
      const working = async at => Boolean((await call(at, "GET", "kuvo/agents/api/session/active")).json?.data?.[session]);
      const said = async at => `${JSON.stringify(await rows(at))}\n${JSON.stringify(heard())}\n${keeper.log().slice(-6000)}`;
      const waits = async (at, ready, what, timeout = 30000) => {
        try { return await until(ready, what, timeout, 200); } catch (error) { throw new Error(`${error.message}\n${await said(at)}`, { cause: error }); }
      };
      const message = `msg_${Date.now().toString(36)}handover`;
      const sent = await call(first, "POST", `kuvo/sessions/${session}/send`, { id: message, words: "Work on it.", delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
      await waits(first, async () => heard("prompt").some(row => row.id === message) && await working(first), "The turn never began.");
      server = readJSON(path.join(home, "run/agents/opencode/server.json"));
      // A box takes up a running server only where its process runs the program it was started
      // from; this one's runs the script's runtime. So that program is that runtime, as the next
      // box looks.
      assert.ok(server.nativeExecutable, JSON.stringify(server));
      fs.rmSync(server.nativeExecutable);
      // Recovery compares canonical paths. On Linux a hard link still has a different path in /proc.
      fs.symlinkSync(fs.realpathSync(process.execPath), server.nativeExecutable);
      const native = heard("prompt").find(row => row.id === message).session;
      const fixtureRoute = async (what, body) => {
        const done = await fetch(`http://127.0.0.1:${server.port}/api/session/${native}/fixture-${what}`, {
          method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body),
        });
        assert.equal(done.status, 200);
      };
      const notes = path.join(home, "run/agents/opencode/turns.json");
      if (mode === "slow" || mode === "quit") {
        // Its thread waits on OpenCode for a subagent's session well past the box's two seconds
        // to make way, so it can't pause in time (nor hear its server stop).
        await fixtureRoute("slow-child", { child: "ses_slowchild", delay: 8000 });
        await waits(first, () => heard("child-read").length > 0, "The box never read the subagent's session.");
      } else if (mode !== "crash") {
        // Where its turns' note goes, something it can't write over.
        fs.mkdirSync(notes, { recursive: true });
        // (And OpenCode slow to stop the turn, past the box's wait to make way.)
        if (mode === "stuck") await fixtureRoute("slow-interrupt", { delay: 6000 });
      }
      if (mode === "quit") {
        await control(["off"]);
        await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
          () => "The keeper did not stop: " + keeper.log().slice(-4000), 30000, 200);
        await until(() => !alive(first.pid), "The box didn't stop.", 30000, 200);
        assert.ok(!alive(server.pid), "OpenCode's server went on with no box to follow it.");
        assert.ok(!fs.existsSync(notes), `Its turn was left for a next box that doesn't come.\n${keeper.log().slice(-6000)}`);
        // Turned on again.
        fs.rmSync(path.join(home, "run/off"), { force: true });
        keeper = boxCommand(binary, home, env, relay, ["keep"]);
        const again = await keptListener(home, keeper, first.pid);
        residents.push(again.pid);
        const all = await waits(again, async () => {
          const all = await rows(again);
          return all.some(row => row.type === "idle") && !(await working(again)) && all;
        }, "The turn never ended after the box started again.", 45000);
        assert.deepEqual(all.filter(row => row.type === "idle").map(row => row.outcome), ["interrupted"], await said(again));
        return;
      }
      if (mode === "crash") {
        await waits(first, async () => JSON.stringify(await rows(first)).includes("Working."), "No work before the crash.");
        process.kill(first.pid, "SIGKILL");
      } else {
        await control(["select", next]);
      }
      const second = await keptListener(home, keeper, first.pid);
      residents.push(second.pid);
      if (mode === "stuck") {
        // Its turn couldn't be stopped on it in time: the server went with the box.
        await until(() => !alive(server.pid), `OpenCode's server went on running a turn no box follows.\n${JSON.stringify(heard())}\n${keeper.log().slice(-6000)}`, 15000, 200);
      } else {
        assert.ok(alive(server.pid), `OpenCode's server was stopped as the box made way.\n${keeper.log().slice(-6000)}`);
        assert.equal(readJSON(path.join(home, "run/agents/opencode/server.json")).pid, server.pid, "The next box runs another server.");
      }
      const ended = at => waits(at, async () => {
        const all = await rows(at);
        return all.some(row => row.type === "idle") && !(await working(at)) && all;
      }, "The turn never ended on the next box.", 45000);
      if (mode === "slow" || mode === "crash") {
        // Taken up by the next box: it hears the turn end there.
        await waits(second, () => working(second), "The next box didn't take the turn up.");
        await fixtureRoute("end", { words: "Finished after the switch." });
        const all = await ended(second);
        assert.deepEqual(all.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded"], await said(second));
        const text = JSON.stringify(all.filter(row => row.type === "assistant"));
        assert.equal(text.split("Finished after the switch.").length - 1, 1, `Shown once.\n${await said(second)}`);
        assert.equal(heard("prompt").filter(row => row.id === message).length, 1, "Its message was sent again.");
      } else {
        // Nothing can take it up: it ends, said as interrupted, and OpenCode stops it too (or
        // stopped, it doesn't run it any more).
        const all = await ended(second);
        assert.deepEqual(all.filter(row => row.type === "idle").map(row => row.outcome), ["interrupted"], await said(second));
        if (mode === "unsaved") await waits(second, () => heard("interrupt").length > 0, "OpenCode was left running the turn.");
      }
    } finally {
      await control(["off"]);
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
        () => "The keeper did not stop: " + keeper.log().slice(-4000), 30000, 200).catch(() => {});
    }
  } finally {
    await keeper?.stop();
    await stopPids(residents);
    if (server) await stopPids([server.pid]);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
});
