// Two of your computers, joined as a real setup joins (bench.mjs: the relay and its lease stand-ins,
// an invitation code from the first, `install --join` on the second), for a client's own tests to
// meet: the desktop app's, in Rust (`gpui/kuvo_box/tests/two_computers/harness.rs`).
//
// It prints one line, `{relay, A: {home, key}, B: {home, key}}`, once each lists the other as
// connected. Then it takes one command a line, `{id, on, call, args}`, `call` being a method of that
// computer's scripted agent (`agents.script`, `agents.go`, `agents.seed`: acp.mjs `agentsOn`) or of
// its box (`box.stop`, `box.start`: that computer gone and back, in the same home) or its saved Work
// Queue (`queue.saveItems`, `queue.savedItem`: queue-store.mjs) or its saved list of
// agents' files (`artifacts.seedMade`: artifacts-db.mjs), and answers each with `{id, ok}` or `{id, error}`. When its input ends, at any point, or it's
// interrupted, it stops what it started and removes its folders; killed outright, what it started
// goes with it all the same (adapter.mjs `tied`), and only its folder under /tmp stays.
//
// KUVO_BOX_BIN: the box both run; KUVO_TEST_BOX_A or KUVO_TEST_BOX_B (optional): another for that
// one (an earlier release's, to see the two work together: both then start joined already, as a
// released box waits for a person to let another in). `relay.carried` answers what `on` has
// sent over the relay so far, `{frames, bytes}`. KUVO_TEST_CHROME_BUILD (optional): a Chrome for Testing build, as
// a box keeps one (its `chromium-version` beside it), given to B as its browser, read only.
// KUVO_TEST_ANALYTICS_URL (optional): a test's own capture server on this computer, where both
// send their anonymous usage (in batches every 100 ms). Another release's box sends there only if it's
// a development build: any other is told not to track.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { createInterface } from "node:readline";
import { boxBinary, relayAddress, readJSON, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { browserMcp, said } from "./browser-mcp.mjs";
import { claudeEnvironment, seedSession, streams, result, toolResult, stopPids } from "./claude.mjs";
import { standInCodex, seedCodexSession } from "./codex.mjs";
import { seedLongConversation } from "./long-conversation.mjs";
import { seedAcpSession } from "./acp.mjs";
import { openCodeEnv, openCodeProgram, opencodePid } from "./opencode-model.mjs";
import { fileURLToPath } from "node:url";
import { slowBun, writeStandInCursorSdk } from "./cursor.mjs";
import * as artifacts from "./artifacts-db.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import * as queue from "./queue-store.mjs";
import { readSetup } from "./setup-store.mjs";

const cleanups = [];
let ending;
const end = (code) => ending ??= (async () => {
  for (const cleanup of cleanups.reverse()) await Promise.resolve().then(cleanup).catch((error) => console.error(error));
  process.exit(code);
})();
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => end(130));
// (Whoever reads its output gone: the test is over.)
process.stdout.on("error", () => end(1));
// Commands, kept until it's ready for them; its input's end ends it, even while it's starting.
const commands = [];
let heard;
createInterface({ input: process.stdin })
  .on("line", (line) => {
    if (!line.trim()) return;
    try { commands.push(JSON.parse(line)); } catch { console.error(`Not a command: ${line}`); end(1); return; }
    heard?.();
  })
  .on("close", () => end(0));
const starting = setTimeout(() => { console.error("The two computers didn't start within 3 minutes."); end(1); }, 180_000);

try {
  // As on the real relay, a restart tells the app to drop its session with the old process.
  const { computer, leases, relay } = await bench({ after: (cleanup) => cleanups.push(cleanup) }, { agents: true, presenceEvents: true });
  const chrome = process.env.KUVO_TEST_CHROME_BUILD;
  // (A shell with no profile to ask questions, whoever runs the tests.)
  const capture = process.env.KUVO_TEST_ANALYTICS_URL;
  const shell = { SHELL: "/bin/bash", BASH_SILENCE_DEPRECATION_WARNING: "1",
    ...(capture ? { KUVO_TEST_ANALYTICS_URL: capture, KUVO_TEST_ANALYTICS_BATCH_MS: "100" } : {}) };
  const [boxA, boxB] = [process.env.KUVO_TEST_BOX_A, process.env.KUVO_TEST_BOX_B].map(file => file ? boxBinary(file) : undefined);
  // (Only a development build reads the address above: a released one would reach ours.)
  const untracked = box => box && !box.file.split(path.sep).includes("debug") ? { DO_NOT_TRACK: "1" } : {};
  const a = await computer("A", boxA, () => ({ ...shell, ...untracked(boxA) }));
  const search = process.env.KUVO_TEST_BROWSER_SEARCH;
  const b = await computer("B", boxB, () => ({ ...shell, ...untracked(boxB), ...(chrome ? { KUVO_BROWSER_IDLE: "60", KUVO_BROWSER_TAB_IDLE: "3600", ...(search ? { KUVO_SEARCH: search } : {}) } : {}) }));
  for (const { env, agents, home } of [a, b]) {
    env.KUVO_CODEX_ROOT = agents.root;
    // Codex, signed out, whose browser sign-in returns to a page of its own on that computer.
    agents.browserSignIn = () => {
      standInCodex(agents.root, { signedIn: null });
      fs.writeFileSync(path.join(agents.root, "browser-sign-in"), "yes");
    };
    // Grok Build not used yet, on a connection that takes `lasts` seconds for what it needs first,
    // and a person who takes `person` on its page. From the box's next start.
    agents.grokBuild = async (lasts, person) => {
      const control = path.join(agents.root, "grok");
      fs.mkdirSync(control, { recursive: true });
      writeStandInCursorSdk(home, control);
      fs.writeFileSync(path.join(control, "login-takes.json"), String(person));
      const bun = await slowBun(control, { lasts });
      cleanups.unshift(() => bun.close());
      Object.assign(env, bun.env);
    };
  }
  const agent = process.env.KUVO_TEST_AGENT_ON_B;
  if (agent === "claude" || process.env.KUVO_TEST_CLAUDE_ON_B === "1") {
    b.env.PATH = claudeEnvironment(boxB ?? boxBinary(), b.home, b.env, { turns: true }).PATH;
    b.agents.seed = (id, options) => seedSession(b.home, id, options);
    b.agents.go = (name) => fs.writeFileSync(path.join(b.env.HOME, name), "");
    const scripts = {};
    b.agents.script = (text, steps) => {
      scripts[text] = steps;
      fs.writeFileSync(path.join(b.env.HOME, "claude-script.json"), JSON.stringify(scripts));
    };
  }
  // The same turn, held after its last result, through each agent's native interface.
  if (agent === "claude") {
    b.agents.commands = (prompt, commands) => b.agents.script(prompt, [
      ...commands.flatMap(({ id, command, text, output }) => [
        ...streams("$UUID", [{ type: "text", text }, { type: "tool_use", id, name: "Bash", input: { command } }]),
        toolResult(id, output),
      ]),
      { until: prompt }, ...streams("$UUID", [{ type: "text", text: "Done." }]), result(["$UUID"]),
    ]);
  } else if (agent === "codex") {
    const bin = standInCodex(b.env.HOME);
    b.env.PATH = bin + path.delimiter + b.env.PATH;
    b.agents.seed = id => seedCodexSession(b.home, id);
    b.agents.commands = (prompt, commands) => {
      const steps = commands.flatMap(({ id, command, text, output }) => [
        ["item/completed", { item: { type: "agentMessage", id: "msg_" + id, text } }],
        ["item/started", { item: { type: "commandExecution", id, command, status: "inProgress" } }],
        ["item/completed", { item: { type: "commandExecution", id, command, status: "completed", exitCode: 0, aggregatedOutput: output } }],
      ]);
      steps.push({ until: prompt }, ["item/completed", { item: { type: "agentMessage", id: "last", text: "Done." } }]);
      fs.writeFileSync(path.join(b.env.HOME, "codex-script.json"), JSON.stringify({ [prompt]: steps }));
    };
  } else if (agent === "opencode") {
    const root = path.dirname(b.env.HOME), log = path.join(root, "heard.jsonl");
    const program = openCodeProgram(root, b.home);
    const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
    fs.mkdirSync(path.dirname(program), { recursive: true });
    const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
    fs.writeFileSync(program, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, { mode: 0o755 });
    Object.assign(b.env, openCodeEnv(root, b.env));
    b.agents.seed = id => seedAcpSession(b.home, id, "opencode-agent", { model: "default" });
    b.agents.commands = (_, commands) => fs.writeFileSync(log + ".commands", JSON.stringify(commands));
    b.agents.go = async () => {
      const { port } = readJSON(path.join(b.home, "run/agents/opencode/server.json"));
      const native = fs.readFileSync(log, "utf8").trim().split("\n").map(line => JSON.parse(line)).findLast(row => row.kind === "prompt").session;
      const done = await fetch(`http://127.0.0.1:${port}/api/session/${native}/fixture-end`,
        { method: "POST", body: JSON.stringify({ words: "Done." }) });
      assert.equal(done.status, 200);
    };
    cleanups.push(() => stopPids([opencodePid(b.home)]));
  }
  if (process.env.KUVO_TEST_AGENT_UPDATE === "1") {
    // Both computers only consult a local registry. Only B has a newer Codex release.
    const registry = http.createServer((ask, answer) => {
      const found = ask.url === "/b/@openai%2Fcodex/latest";
      answer.writeHead(found ? 200 : 404, { "content-type": "application/json" });
      answer.end(found ? JSON.stringify({ version: "2.0.0" }) : "{}");
    });
    await new Promise(resolve => registry.listen(0, "127.0.0.1", resolve));
    cleanups.unshift(() => new Promise(resolve => registry.close(resolve)));
    for (const [computer, prefix] of [[a, "a"], [b, "b"]]) {
      const root = computer.agents.root;
      const bin = standInCodex(root);
      computer.env.PATH = bin + path.delimiter + computer.env.PATH;
      computer.env.KUVO_TEST_NPM_REGISTRY = `http://127.0.0.1:${registry.address().port}/${prefix}`;
      fs.writeFileSync(path.join(root, "codex-version"), "1.0.0");
      fs.writeFileSync(path.join(root, "codex-update-to"), "2.0.0");
    }
  }
  if (chrome) {
    fs.mkdirSync(path.join(b.home, "browser"), { recursive: true });
    fs.symlinkSync(fs.realpathSync(chrome), path.join(b.home, "browser", "current"));
  }
  const running = {};
  let ask;
  if (boxA || boxB) {
    // (An earlier release can't run on what a newer one saved: both start joined, on a setup either reads.)
    const [seeded] = [a, b].map((each, index) => seedPeerSetup(each.home, relay.url, index + 1));
    const { setup } = readSetup(path.join(a.home, "run/link.json"));
    leases.seed({ id: setup.id, primary: seeded.main.key, sign: seeded.main.sign }, Object.fromEntries(seeded.rows.map(row => [row.key, row.sign])), 1);
    running.A = a.start();
    ask = a.connect(await running.A.ready());
    running.B = b.start();
  } else {
    running.A = a.start();
    ask = a.connect(await running.A.ready());
    const setup = (await ask("GET", "kuvo/setup")).json;
    const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.setup), "A never claimed its setup on the relay.");
    const joined = await b.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    running.B = b.start();
  }
  const theirs = b.connect(await running.B.ready());
  const key = { A: (await ask("GET", "kuvo/setup")).json.you.key, B: (await theirs("GET", "kuvo/setup")).json.you.key };
  const connected = async (...both) => {
    for (const [here, there] of both) {
      await until(async () => (await here("GET", "kuvo/computers")).json?.computers?.some((row) => row.key === there && row.reach === "connected"),
        "The two computers never listed each other as connected.", 30000);
    }
  };
  await connected([ask, key.B], [theirs, key.A]);
  clearTimeout(starting);
  const computers = { A: a, B: b };
  const address = computer => relayAddress(Buffer.from(readJSON(path.join(computer.home, "run/link.json")).secret, "base64url"));
  const held = [];
  let resume;
  const answers = new Map();
  const count = line => {
    // A panic in a detached writer must fail the scenario as well.
    if (/Relay answer .* bytes=/.test(line)) throw new Error(line);
    const match = line.match(/relay-answer (\S+) (\d+)$/);
    if (match) {
      const [, route, bytes] = match;
      answers.set(route, (answers.get(route) ?? 0) + Number(bytes));
    }
  };
  console.log(JSON.stringify({ relay: relay.url, A: { home: a.home, key: key.A }, B: { home: b.home, key: key.B } }));
  for (;;) {
    if (!commands.length) await new Promise((resolve) => { heard = resolve; });
    const { id, on, call, args = [] } = commands.shift();
    let result;
    try {
      const [object, method] = call.split(".");
      assert.ok(computers[on], `There's no computer ${on}.`);
      if (object === "relay") {
        // Only B's mail to A. The app on A can still reach B over its own paired connection.
        if (method === "answers") {
          result = Object.fromEntries(answers);
          answers.clear();
        } else if (method === "restart") {
          relay.drop();
        } else if (method === "carried") {
          result = relay.carried(address(computers[on]));
        } else if (method === "pause") {
          resume = relay.intercept(address(b), address(a), packet => { held.push(packet); return true; });
        } else {
          assert.equal(method, "resume");
          resume();
          for (const packet of held.splice(0)) relay.replay(packet);
        }
      } else if (call === "box.paired") {
        let grant;
        await until(async () => {
          grant ??= (await ask("GET", "kuvo/phones")).json.phones.find(phone => phone.name === "Kuvo test on A");
          return grant && (await theirs("GET", "kuvo/phones")).json.phones.some(phone =>
            phone.key === grant.key && phone.pairing === grant.pairing);
        }, "The app's pairing never appeared on both computers.", 25000);
      } else if (object === "box") {
        assert.ok(["stop", "start"].includes(method), `A box only stops and starts, not ${call}.`);
        if (method === "stop") { await running[on]?.stop(); running[on] = null; }
        else {
          assert.equal(running[on], null, `${on}'s box is running already.`);
          const countAnswers = args[0] === "count";
          running[on] = computers[on].start(undefined, countAnswers ? { KUVO_TEST_ANSWERS: "1" } : {});
          if (countAnswers) createInterface({ input: running[on].child.stderr }).on("line", count);
          await running[on].ready();
        }
      } else if (call === "agents.browser") {
        const [session, name, input] = args;
        const tools = await browserMcp(computers[on], session);
        try {
          const reply = await tools.call(name, input);
          result = said(reply);
          if (name === "browser_screenshot") {
            assert.ok(reply.content.some(part => part.type === "image" && part.data));
          }
        } finally {
          await tools.close();
        }
      } else if (call === "agents.archive") {
        assert.equal(running[on], null);
        const { home, agents } = computers[on];
        const [session, bot, others = 0] = args;
        for (let i = 0; i < others; i++) agents.seed(`ses_previous${i}`, { title: `Earlier conversation ${i}` });
        result = seedLongConversation(home, session, { bot, rows: 100_000, bytes: 240_000_000 }).bytes;
      } else if (object === "artifacts") {
        assert.ok(typeof artifacts[method] === "function", `There's no ${call}.`);
        result = artifacts[method](computers[on].home, ...args);
      } else if (object === "queue") {
        assert.ok(typeof queue[method] === "function", `There's no ${call}.`);
        result = queue[method](path.join(computers[on].home, "run/work-queue"), ...args);
      } else {
        assert.equal(object, "agents", `Only the scripted agents and the boxes take commands, not ${call}.`);
        const agents = computers[on].agents;
        assert.ok(typeof agents[method] === "function", `${on} has no ${call}.`);
        result = await agents[method](...args);
      }
      console.log(JSON.stringify({ id, ok: true, ...(result === undefined ? {} : { result }) }));
    } catch (error) {
      console.log(JSON.stringify({ id, error: String(error?.message ?? error) }));
    }
  }
} catch (error) {
  console.error(error);
  await end(1);
}
