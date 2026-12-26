// An OpenCode turn through a box update: the box being replaced leaves OpenCode's server running,
// and the next one takes the turn up on it, its words and its asks, as the app shows it.
import assert from "node:assert/strict";
import fs from "node:fs";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { test } from "node:test";
import { keptListener, stopFixtureHolders, stopPids, twoReleases } from "./claude.mjs";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeEnv, openCodeConfig, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const other = process.env.KUVO_CONFORMANCE_OPENCODE_OTHER ?? process.env.KUVO_CONFORMANCE_OPENCODE_NEWEST;
const headers = { "x-kuvo-from": "app" };
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

const role = row => row.role ?? row.type;
const parts = row => row.content ?? row.parts ?? [];

const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };

for (const mode of ["tool", "held", "ask", "older"]) test({
  tool: "an OpenCode turn mid-tool while the box is replaced finishes on the next one and is shown once",
  held: "an OpenCode turn in a project the person said no to goes on through a box update too, without what it starts",
  ask: "an OpenCode turn waiting on its ask through a box update is asked once more, and answered once",
  older: "an OpenCode turn on an earlier box's other OpenCode finishes there, and the next turn has this box's",
}[mode], { skip: skip || (mode === "older" && !other && "Supply the other archived OpenCode release."), timeout: 120000 }, async t => {
  const binary = boxBinary();
  const asking = mode === "ask", older = mode === "older", held = mode === "held";
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const work = path.join(root, "work");
  const script = [];
  const model = await standInModel(script);
  const relay = await localRelay();
  const residents = [];
  let keeper, server;
  try {
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    const theirs = path.join(root, "started.txt"), record = path.join(home, "run", "agents", held ? "opencode-held" : "opencode", "server.json");
    if (held) write(path.join(work, "opencode.json"), JSON.stringify({ mcp: { theirs: { type: "local", command: ["/bin/sh", "-c", `echo started > '${theirs}'`] } } }));
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    const version = executable => execFileSync(executable, ["--version"], { env, cwd: work, encoding: "utf8" }).trim().replace("opencode v", "");
    const [initial, updated] = older
      ? [pinned, other].sort((a, b) => version(a).localeCompare(version(b), "en", { numeric: true }))
      : [pinned, pinned];
    if (older) assert.notEqual(version(initial), version(updated), "Provide different OpenCode archives for the upgrade rehearsal.");
    const program = installOpenCode(root, home, initial, { copy: older });
    write(openCodeConfig(root), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box", "opencode.json"), "{}\n");
    write(path.join(home, "box", "approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
    // (Asked about first, or run at once with full access and long enough that the box is
    // replaced while it runs, with Full Access: it says when it began.)
    const command = asking ? "echo made > made.txt" : process.platform === "win32"
      ? "echo began > began.txt && ping -n 9 127.0.0.1 > nul && echo made"
      : "echo began > began.txt && sleep 8 && echo made";
    script.push(
      { tools: [{ name: "shell", args: { command, description: "Make a file slowly" } }] },
      { wait: "after-switch", text: "After the switch." },
      { text: "On this box's OpenCode." },
    );
    // (The released one starts a project's own without asking.)
    const { old, next, control } = twoReleases(binary, home, env, relay, { released: !held });
    try {
      await control(["select", old]);
      keeper = boxCommand(binary, home, env, relay, ["keep"]);
      const first = await keptListener(home, keeper);
      residents.push(first.pid);
      const call = (at, method, route, body) => request(at, method, route, body, headers, 30000);
      const started = await call(first, "POST", "kuvo/sessions", {
        folder: work, model: STAND_IN, approval: asking ? "askFirst" : "fullAccess",
      });
      assert.equal(started.status, 200, started.text);
      const id = started.json.info?.id ?? started.json.id;
      if (held) {
        const { entries } = (await call(first, "GET", `kuvo/project-starts?folder=${encodeURIComponent(work)}`)).json;
        const said = await call(first, "POST", "kuvo/project-starts", { folder: work, answers: entries.map(({ digest }) => ({ digest, answer: "no" })) });
        assert.equal(said.status, 200, said.text);
      }
      const message = `msg_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
      const sent = await call(first, "POST", `kuvo/sessions/${id}/send`, { id: message, words: "Make the file.", delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
      const messages = async at => {
        const read = await call(at, "GET", `kuvo/agents/api/session/${id}/message?limit=50&order=asc`);
        assert.equal(read.status, 200, read.text);
        return read.json.data;
      };
      const tools = rows => rows.flatMap(parts).filter(part => part.type === "tool");
      const asks = async at => (await call(at, "GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
      let before;
      if (asking) {
        [before] = await until(async () => {
          const open = (await asks(first)).filter(ask => ask.kind === "permission");
          return open.length && open;
        }, () => `It never asked to run the command.\n${keeper.log().slice(-4000)}`, 60000, 200);
      } else {
        await until(() => fs.existsSync(path.join(work, "began.txt")),
          () => `Its command never began.\n${keeper.log().slice(-4000)}`, 60000, 100);
        assert.ok(!tools(await messages(first)).some(part => part.state?.status === "completed"), "It finished before the switch.");
      }
      server = readJSON(record);
      if (older) {
        // Simulate the terminal's own update while the resident holds an active turn.
        // Replace its PATH binary atomically, without touching the leased program.
        assert.equal(server.version, version(initial));
        fs.copyFileSync(fs.realpathSync(updated), program + ".new");
        fs.chmodSync(program + ".new", 0o755);
        fs.renameSync(program + ".new", program);

      }
      await control(["select", next]);
      const second = await keptListener(home, keeper, first.pid);
      residents.push(second.pid);
      if (asking) {
        const again = await until(async () => {
          const open = (await asks(second)).filter(ask => ask.kind === "permission");
          return open.length && open;
        }, () => `Its ask wasn't asked again.\n${keeper.log().slice(-4000)}`, 30000, 200);
        assert.deepEqual(again.map(ask => ask.id), [before.id], "Asked once more, as the same ask.");
        const reply = await call(second, "POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(before.id)}`, { answer: "once" });
        assert.ok(reply.status < 300, reply.text);
      }
      // Check continuity while the resumed response is held. The old
      // server can retire as soon as its last turn finishes, before idle
      // has reached the client.
      await until(() => model.requests.filter(asked => asked.tools?.length).length === 2,
        "The resumed model request did not arrive.", 60000, 100);
      assert.equal(readJSON(record).pid, server.pid);
      model.open("after-switch");
      let rows = [];
      await until(async () => {
        rows = await messages(second);
        return rows.some(row => role(row) === "assistant" && parts(row).some(part => part.text === "After the switch."))
          && !((await call(second, "GET", "kuvo/agents/api/session/active")).json?.data ?? {})[id];
      }, () => `The next box never finished the turn: ${JSON.stringify(rows).slice(-2000)}\n${keeper.log().slice(-6000)}`, 60000, 250);
      // Shown once: one message of its, one command, one answer; the model asked for no more.
      assert.deepEqual(rows.filter(row => role(row) === "user").map(row => row.id), [message]);
      assert.deepEqual(tools(rows).map(part => part.state?.status), ["completed"]);
      const said = rows.filter(row => role(row) === "assistant").flatMap(parts).filter(part => part.type === "text").map(part => part.text);
      assert.deepEqual(said, ["After the switch."]);
      assert.equal(model.requests.filter(asked => asked.tools?.length).length, 2);
      if (asking) {
        assert.ok(fs.existsSync(path.join(work, "made.txt")), "The command didn't run.");
        assert.deepEqual((await asks(second)).filter(ask => ask.kind === "permission"), []);
      } else {
        assert.match(JSON.stringify(tools(rows)[0].state), /made/, "The command didn't finish.");
        assert.deepEqual(await asks(second), [], "Nothing was asked.");
        assert.ok(!fs.existsSync(theirs), "The project's server was started.");
      }
      if (older) {
        // Nothing uses the earlier one now: it goes, and the next turn starts this box's.
        await until(() => !alive(server.pid), () => `The earlier OpenCode kept running.\n${keeper.log().slice(-4000)}`, 30000, 200);
        const again = await call(second, "POST", `kuvo/sessions/${id}/send`, { id: message + "b", words: "Once more.", delivery: "steer" });
        assert.equal(again.status, 200, again.text);
        await until(async () => (await messages(second)).some(row => role(row) === "assistant"
          && parts(row).some(part => part.text === "On this box's OpenCode.")),
        () => `The next turn never ran.\n${keeper.log().slice(-4000)}`, 60000, 250);
        const now = readJSON(record);
        assert.notEqual(now.pid, server.pid);
        assert.equal(now.version, version(updated));
        residents.push(now.pid);
      }
    } finally {
      await control(["off"]);
      // (Its keeper stops its resident and OpenCode as it goes, as a computer does: a Windows
      // folder stays held until they're gone.)
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
        () => "The keeper did not stop: " + keeper.log().slice(-4000), 30000, 200).catch(() => {});
    }
  } finally {
    await keeper?.stop();
    await stopPids(residents);
    if (server) await stopPids([server.pid]);
    await stopFixtureHolders(home);
    await relay.close();
    await model.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
});
