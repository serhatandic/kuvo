// An OpenCode turn through a box update: the box being replaced leaves OpenCode's server running,
// and the next one takes the turn up on it, its words and its asks, as the app shows it. Rust to
// Rust only: the reference runs OpenCode as its engine, whose turns its own updates carry.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { keptListener, stopFixtureHolders, stopPids, twoReleases } from "./claude.mjs";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, until, write } from "./adapter.mjs";
import { STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const version = "2.2.6";
const headers = { "x-kuvo-from": "app" };
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

const role = row => row.role ?? row.type;
const parts = row => row.content ?? row.parts ?? [];

for (const asking of [false, true]) test(asking
  ? "an OpenCode turn waiting on its ask through a box update is asked once more, and answered once"
  : "an OpenCode turn mid-tool while the box is replaced finishes on the next one and is shown once",
{ skip, timeout: 120000 }, async t => {
  const binary = boxBinary();
  if (binary.typescript) {
    t.skip("A Rust-to-Rust release switch uses the Rust resident.");
    return;
  }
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
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const program = path.join(home, "engine", version, process.platform === "win32" ? "opencode.exe" : "opencode");
    fs.mkdirSync(path.dirname(program), { recursive: true });
    if (process.platform === "win32") fs.copyFileSync(fs.realpathSync(pinned), program);
    else fs.symlinkSync(fs.realpathSync(pinned), program);
    write(path.join(home, "config", "opencode", "opencode.json"), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box", "opencode.json"), "{}\n");
    write(path.join(home, "box", "approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
    const env = { ...isolatedEnv(root), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    // (Asked about first, or run at once with full access and long enough that the box is
    // replaced while it runs, with Full Access: it says when it began.)
    const command = asking ? "echo made > made.txt" : process.platform === "win32"
      ? "echo began > began.txt && ping -n 9 127.0.0.1 > nul && echo made"
      : "echo began > began.txt && sleep 8 && echo made";
    script.push(
      { tools: [{ name: "shell", args: { command, description: "Make a file slowly" } }] },
      { text: "After the switch." },
    );
    const { old, next, control } = twoReleases(binary, home, env, relay);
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
      server = readJSON(path.join(home, "run", "agents", "opencode", "server.json"));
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
      }
      // The same server carried it, the one OpenCode process there is.
      assert.equal(readJSON(path.join(home, "run", "agents", "opencode", "server.json")).pid, server.pid);
    } finally {
      await control(["off"]);
    }
  } finally {
    await keeper?.stop();
    await stopPids(residents);
    if (server) await stopPids([server.pid]);
    await stopFixtureHolders(home);
    await relay.close();
    await model.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});
