// A session another started leaves a command running with Kuvo's run_in_background tool and ends its
// turn. The command's end wakes it only a while later: its lead hears nothing in between, and then
// once, with what the session said before and after (#6642). So too for its lead's next request, with
// the lead in a turn of its own as the report comes. The same whichever agent works on it.
import { savedTold } from "./work-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import * as claude from "./claude.mjs";
import * as codex from "./codex.mjs";
import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

// (Longer than Kuvo gives what's over to go on by itself.)
const env = { KUVO_TEST_ROUTINE_GATHER_MS: "25000" };
const TASK = "Build the parts.", NEXT = "Now test them.", BUSY = "Look at the plan.", WOKEN = "[Wake-up] Background command ended.";
const confirmFullAccess = home => write(path.join(home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
const model = (providerID, id) => ({ providerID, id });

/** A box on Claude Code's or Codex's stand-in. `end` ends the turn that `task` began. */
async function scripted(kit, start, id, says) {
  const lab = await start;
  lab.script(TASK, [{ until: TASK }, ...says("Building.", 1)]);
  lab.script(NEXT, [{ until: NEXT }, ...says("Testing.", 3)]);
  lab.script(BUSY, [{ until: BUSY }, ...says("Looked.", 5)]);
  lab.script(WOKEN, says("Built.", 2));
  confirmFullAccess(lab.home);
  Object.assign(lab.env, env);
  await lab.start();
  return { ...lab, listener: () => lab.listener, model: model(kit.provider, id), holds() {}, end: async task => lab.go(task),
    said: ["Building.", "Built."], next: ["Testing.", "Tested."], goesOn: () => lab.script(WOKEN, says("Tested.", 4)) };
}

/** One on OpenCode's, whose turns are under way until they're ended. */
async function openCode() {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), log = path.join(root, "heard.jsonl");
  privateHome(home);
  const own = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", ...env };
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  confirmFullAccess(home);
  const relay = await localRelay();
  const box = startBox({ binary: boxBinary(), home, env: own, relay });
  const listener = await box.ready();
  const server = () => JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
  const heard = () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [];
  const holds = () => write(log + ".hold", "");
  holds();
  return {
    home, listener: () => listener, model: model("opencode-agent", "default"), log: box.log,
    // Each text block gets its own line, with a blank line between turns.
    said: ["Working.\nBuilding.", "Answered."], next: ["Working.\nTesting.", "Answered."], begun: "Working.",
    holds, goesOn() {},
    async end(task) {
      const { session } = await until(() => heard().find(row => row.kind === "prompt" && row.text.includes(task)), "OpenCode never heard the task.", 20000);
      fs.rmSync(log + ".hold", { force: true });
      const ended = await fetch(`http://127.0.0.1:${server().port}/api/session/${session}/fixture-end`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ words: { [TASK]: "Building.", [NEXT]: "Testing." }[task] ?? "Looked." }) });
      assert.equal(ended.status, 200);
    },
    async close() {
      let pid;
      try { pid = server().pid; } catch {}
      await box.stop();
      if (pid) await claude.stopPids([pid]);
      await claude.stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}

const agents = {
  "Claude Code": () => scripted(claude, claude.scriptedClaude(), "opus", (text, n) => [
    { type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: `said_${n}`, role: "assistant", content: [{ type: "text", text }] } },
    claude.result(["$UUID"]),
  ]),
  Codex: () => scripted(codex, codex.scriptedCodex(), "gpt-test", (text, n) =>
    [["item/completed", { item: { type: "agentMessage", id: `said_${n}`, text } }]]),
  OpenCode: openCode,
};

async function conversation(lab) {
  const ask = (method, route, body) => request(lab.listener(), method, route, body, claude.headers, 45000);
  let calls = 0;
  const tool = async (session, name, args, tries = 1) => {
    const answer = await ask("POST", "kuvo/agent-tools", { name, arguments: args, session, operation: `${session}-${name}-${++calls}` });
    assert.equal(answer.status, 200, answer.text);
    if (answer.json.isError && tries > 1) {
      // The tool can refuse while the session settles, and nothing tells when: asked again.
      await new Promise(resolve => setTimeout(resolve, 500));
      return tool(session, name, args, tries - 1);
    }
    assert.ok(!answer.json.isError, answer.text);
    return answer.json.text;
  };
  const made = await ask("POST", "kuvo/sessions", { folder: lab.home, model: lab.model, approval: "fullAccess" });
  assert.equal(made.status, 200, made.text);
  return { ask, tool, session: made.json.info?.id ?? made.json.id };
}

for (const [name, open] of Object.entries(agents)) {
  test(`${name}: a command's end that wakes its session late is told its lead once, with what it says then`, {
    timeout: 300000, skip: process.platform === "win32" && "The command is a POSIX one.",
  }, async t => {
    const lab = await open();
    t.after(() => lab.close());
    const { ask, tool, session: lead } = await conversation(lab);
    const rows = async session => (await ask("GET", `kuvo/agents/api/session/${session}/message?order=asc`)).json?.data ?? [];
    const started = await tool(lead, "start_session", { task: TASK, title: "Parts", chat: true, wake: "both" });
    const session = /\(address (ses_\w+)\)/.exec(started)[1];
    const told = async () => (await rows(lead)).filter(row => row.type === "user" && row.text?.includes(`(address ${session})`)).map(row => row.text);
    const kept = () => JSON.stringify(savedTold(lab.home));
    const why = async () => `${JSON.stringify(await rows(session))}\n${JSON.stringify(await rows(lead))}\n${kept()}\n${lab.log()}`;
    const waits = async (ready, what, timeout) => {
      try { return await until(ready, what, timeout); } catch (error) { throw new Error(`${error.message}\n${await why()}`, { cause: error }); }
    };
    const has = async (id, words) => (await rows(id)).some(row => row.type === "user" && row.text?.includes(words));
    const idles = async count => (await rows(session)).filter(row => row.type === "idle").length >= count;
    /** The turn `task` began leaves a command running, whose end wakes the session late. */
    const round = async (task, turns) => {
      await waits(() => has(session, task), "It never got its task.", 30000);
      const over = path.join(lab.home, `over-${turns}`);
      // (Refused, with nothing run, until its agent has begun the turn.)
      await tool(session, "run_in_background", { command: `while [ ! -e '${over}' ]; do sleep 0.1; done`, note: "Build" }, 40);
      // (Held by its agent by now, so it's this that ends it.)
      if (lab.begun) await waits(async () => JSON.stringify((await rows(session)).at(-1)?.content ?? "").includes(lab.begun), "Its turn never began.", 30000);
      await lab.end(task);
      await waits(() => idles(turns + 1), "Its turn never ended.", 30000);
      // Keep the command running past idle so an early report would reach the lead.
      await new Promise(resolve => setTimeout(resolve, 6000));
      const before = (await told()).length;
      write(over, "");
      // (Its wake-up is still to come.)
      await new Promise(resolve => setTimeout(resolve, 18000));
      assert.equal(await idles(turns + 2), false, "woken sooner than the test waits for");
      assert.equal((await told()).length, before, "told before the command's end woke it");
      await waits(() => idles(turns + 2), "The command's end never woke it.", 45000);
    };
    await round(TASK, 0);
    await waits(async () => (await told()).length, "Its report never came.", 45000);
    // The first report can be followed by a late duplicate.
    await new Promise(resolve => setTimeout(resolve, 8000));
    let heard = await told();
    assert.equal(heard.length, 1, heard.join("\n---\n"));
    assert.ok(heard[0].endsWith(`:\n${lab.said.join("\n\n")}`), `${heard[0]}\n${await why()}`);

    lab.goesOn();
    lab.holds();
    await tool(lead, "send_message", { to: session, text: NEXT });
    const sent = await ask("POST", `kuvo/sessions/${lead}/send`, { id: "msg_busy", words: BUSY, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    await waits(() => has(lead, BUSY), "The lead never began a turn of its own.", 30000);
    await round(NEXT, 2);
    // Keep the lead busy while the completed command is reported.
    await new Promise(resolve => setTimeout(resolve, 12000));
    await lab.end(BUSY);
    await waits(async () => (await told()).length > 1, "Its second report never came.", 45000);
    // Count repeats even after the lead has finished its own turn.
    await new Promise(resolve => setTimeout(resolve, 8000));
    heard = (await told()).slice(1);
    assert.equal(heard.length, 1, heard.join("\n---\n"));
    assert.ok(heard[0].endsWith(`:\n${lab.next.join("\n\n")}`), `${heard[0]}\n${await why()}`);
  });
}

test("a session stopping its last command wakes once with the two successes and the stop", {
  timeout: 90000, skip: process.platform === "win32" && "The commands are POSIX ones.",
}, async t => {
  const lab = await agents["Claude Code"]();
  t.after(() => lab.close());
  const { session, tool } = await conversation(lab);
  const heading = "[Wake-up] 3 background commands ended";
  lab.script(heading, [claude.result(["$UUID"])]);
  await lab.prompt(session, TASK);
  const run = async (note, command) => {
    const started = await tool(session, "run_in_background", { note, command }, 40);
    return /bg_[0-9a-f]+/.exec(started)[0];
  };
  const gate = path.join(lab.home, "finish");
  const success = `while [ ! -e '${gate}' ]; do sleep 0.1; done`;
  const first = await run("Compile", success);
  const second = await run("Check", success);
  const last = await run("Preview", "sleep 120");
  await lab.end(TASK);
  await lab.idles(session);

  // Both results are in the idle session's inbox before it stops the remaining command.
  write(gate, "");
  const record = id => readJSON(path.join(lab.home, "run/background-commands", id + ".json"));
  await until(() => record(first).woken && record(second).woken, "The two results never reached the inbox.");
  await tool(session, "stop_command", { session, command: last });
  const rows = await lab.idles(session, 2);
  const wakes = rows.filter(row => row.type === "user" && row.text?.startsWith("[Wake-up]"));
  assert.equal(wakes.length, 1);
  const text = wakes[0].text;
  assert.ok(text.startsWith(heading), text);
  for (const note of ["Compile", "Check"]) assert.ok(text.includes(`Background command ended.\nNote: ${note}\nCommand: ${success}\nExit status: 0`), text);
  assert.ok(text.includes("Background command stopped.\nNote: Preview"), text);
  for (const id of [first, second, last]) assert.equal(text.split(id).length, 2, text);
});
