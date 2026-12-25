// What you never allow holds in Codex whatever its own rules files allow, a project's or your own,
// and for what it never asks about: on the real Codex, with a labelled stand-in model and no sign-in.
// Set KUVO_CONFORMANCE_CODEX to its program (0.173.0 or newer).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { boxBinary, boxCommand, isolatedEnv, localRelay, openLine, privateHome, request, scratch, until, write } from "./adapter.mjs";
import { answerSessionAsk, headers, keptListener, sessionAsks, stopFixtureHolders, stopPids, twoReleases } from "./claude.mjs";
import { provider } from "./codex.mjs";
import { saveSettings } from "./settings-store.mjs";

const program = process.env.KUVO_CONFORMANCE_CODEX;
const skip = !program && "Set KUVO_CONFORMANCE_CODEX.";
const rule = (resource, effect, action = "shell") => ({ action, resource, effect });

/** The Responses API: each answer is the next of `script`, a command or a patch to run, a subagent to
    start, or words. A subagent's come from `script.child`. */
async function standInModel(script) {
  const requests = [], times = [];
  const server = http.createServer(async (req, res) => {
    let body = "";
    for await (const part of req) body += part;
    if (req.method !== "POST" || !req.url.endsWith("/responses")) return res.writeHead(404).end();
    const asked = JSON.parse(body);
    requests.push(asked);
    times.push(performance.now());
    const child = asked.input.some(item => item.role === "user" && JSON.stringify(item.content).includes(CHILD));
    let step = (child ? script.child : script).shift() ?? "Done.";
    if (step.wait) { await step.wait; step = step.then; }
    const id = `${requests.length}`, send = value => res.write(`event: ${value.type}\ndata: ${JSON.stringify(value)}\n\n`);
    res.writeHead(200, { "content-type": "text/event-stream" });
    send({ type: "response.created", response: { id: `r${id}` } });
    send({ type: "response.output_item.done", item: typeof step === "string"
      ? { type: "message", role: "assistant", id: `m${id}`, content: [{ type: "output_text", text: step }] }
      : step.child ? { type: "function_call", id: `f${id}`, call_id: `c${id}`, namespace: "multi_agent_v1", name: "spawn_agent", arguments: JSON.stringify({ message: CHILD }) }
      : step.patch ? { type: "custom_tool_call", id: `f${id}`, call_id: `c${id}`, name: "apply_patch", input: step.patch }
        : { type: "function_call", id: `f${id}`, call_id: `c${id}`, name: "exec_command", arguments: JSON.stringify({ cmd: step.run }) } });
    send({ type: "response.completed", response: { id: `r${id}`, usage: { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 } } });
    res.end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  return { requests, times, url: `http://127.0.0.1:${server.address().port}/v1`, close: () => { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)); } };
}

/** Has Codex trust the hooks in the person's folder, as they do in Codex: by the hash it says itself. */
async function trustHooks(codex, folder, env) {
  const server = spawn(program, ["app-server"], { env, cwd: folder, stdio: ["pipe", "pipe", "ignore"] });
  try {
    const say = message => server.stdin.write(JSON.stringify(message) + "\n");
    say({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "1" }, capabilities: { experimentalApi: true } } });
    say({ method: "initialized" });
    say({ id: 2, method: "hooks/list", params: { cwds: [folder] } });
    for await (const line of createInterface({ input: server.stdout })) {
      const { id, result } = JSON.parse(line);
      if (id !== 2) continue;
      const hooks = result.data.flatMap(each => each.hooks);
      assert.ok(hooks.length, "Codex knows no hook of theirs");
      fs.appendFileSync(path.join(codex, "config.toml"), hooks.map(hook => `[hooks.state.${JSON.stringify(hook.key)}]\ntrusted_hash = ${JSON.stringify(hook.currentHash)}\n`).join(""));
      return;
    }
  } finally {
    server.kill();
  }
}

/** Runs `check` with a conversation on the real Codex, `rules` in the project's or the person's rules
    file, a `hook` of the person's own before each step, and Codex saying it's `version`. */
async function conversation({ permissions, rules, whose = "project", approval = "askFirst", hook, version }, check) {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work"), script = Object.assign([], { child: [] }), residents = [];
  privateHome(home);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  fs.mkdirSync(path.join(work, ".git"), { recursive: true });
  const base = isolatedEnv(root), codex = path.join(base.HOME, ".codex"), bin = path.join(base.HOME, ".local/bin");
  const model = await standInModel(script), relay = await localRelay();
  const config = `model = "gpt-5.5"\nmodel_provider = "standin"\n[model_providers.standin]\nname = "standin"\nbase_url = "${model.url}"\nwire_api = "responses"\n[projects.${JSON.stringify(work)}]\ntrust_level = "trusted"\n`;
  write(path.join(codex, "config.toml"), config);
  write(path.join(codex, "auth.json"), JSON.stringify({ auth_mode: "apikey", OPENAI_API_KEY: "sk-fixture" }));
  if (rules) write(path.join(whose === "project" ? path.join(work, ".codex") : codex, "rules/default.rules"), rules);
  const started = path.join(root, "started");
  write(path.join(bin, "codex"), `#!/bin/sh\n${version ? `[ "$1" = --version ] && { echo "codex-cli ${version}"; exit; }\n` : ""}echo "$@" >> "${started}"\nexec "${program}" "$@"\n`, { mode: 0o755 });
  const settings = (permissions, more) => saveSettings(home, { permissions, ...more });
  settings(permissions);
  write(path.join(home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
  const env = { ...base, CODEX_HOME: codex, KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
  if (hook) {
    fs.appendFileSync(path.join(codex, "config.toml"), `[[hooks.PreToolUse]]\nmatcher = "*"\n[[hooks.PreToolUse.hooks]]\ntype = "command"\ncommand = ${JSON.stringify(hook)}\n`);
    await trustHooks(codex, work, env);
  }
  const two = twoReleases(boxBinary(), home, env, relay);
  await two.control(["select", two.old]);
  const keeper = boxCommand(boxBinary(), home, env, relay, ["keep"]);
  let listener, turns = 0;
  const next = async () => { listener = await keptListener(home, keeper, listener?.pid); residents.push(listener.pid); };
  try {
    await next();
    const call = (method, route, body) => request(listener, method, route, body, headers, 60000);
    const made = await call("POST", "kuvo/sessions", { folder: work, model: { providerID: provider, id: "gpt-5.5" }, approval });
    assert.equal(made.status, 200, made.text);
    const id = made.json.info?.id ?? made.json.id;
    const rows = async () => (await call("GET", `kuvo/agents/api/session/${id}/message?order=asc&limit=500`)).json?.data ?? [];
    const said = async () => `${JSON.stringify(model.requests.at(-1)?.input?.slice(-2)).slice(0, 1500)}\n${JSON.stringify(await rows()).slice(-1500)}\n${keeper.log().slice(-3000)}`;
    const send = async () => { const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${++turns}`, words: `Turn ${turns}`, delivery: "steer" }); assert.equal(sent.status, 200, sent.text); };
    let asked = [];
    const ends = async (answer = "reject") => {
      asked = [];
      await until(async () => {
        for (const ask of await sessionAsks(listener, id)) if (!asked.some(each => each.id === ask.id)) { asked.push(ask); await answerSessionAsk(listener, id, ask.id, { answer }); }
        return (await rows()).filter(row => row.type === "idle").length >= turns;
      }, said, 60000);
      return asked.length;
    };
    await check({
      home, work, codex, config, script, model, id, settings, rows, said, send, ends,
      get listener() { return listener; },
      /** What you were asked in the last turn. */
      cards: () => JSON.stringify(asked),
      /** The steps it shows, each with how it went. */
      steps: async () => (await rows()).flatMap(row => row.content ?? []).filter(part => part.type === "tool").map(part => [part.name, part.state.input.command ?? part.state.input.files, part.state.status]),
      started: () => fs.readFileSync(started, "utf8"),
      made: name => fs.existsSync(path.join(work, name)),
      /** Sends a message whose answer does `steps`, and gives how often you were asked. */
      runs: async (steps, answer) => { script.push(...[steps].flat()); await send(); return ends(answer); },
      heard: () => JSON.stringify(model.requests.at(-1).input.at(-1)),
      update: async () => { await two.control(["select", two.next]); await next(); },
    });
  } finally {
    await two.control(["off"]);
    await keeper.stop();
    await stopPids(residents);
    await stopFixtureHolders(home);
    await relay.close();
    await model.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

const CHILD = "Do the child's work.";
const everything = ["touch", "unlink", "ls"].map(name => `prefix_rule(pattern=["${name}"], decision="allow")\n`).join("");
const permissions = [rule("touch never*", "deny"), rule("ls never*", "deny"), rule("unlink *", "ask"), rule("*.lock", "deny", "edit")];
const patch = file => `*** Begin Patch\n*** Add File: ${file}\n+words\n*** End Patch`;

for (const whose of ["project", "person"]) test(`Codex is refused what you never allow, whatever the ${whose}'s rules file allows`, { skip, timeout: 180000 }, async () => {
  await conversation({ permissions, rules: everything, whose }, async ({ work, codex, config, runs, made, said, heard, cards, steps }) => {
    assert.equal(await runs({ run: "touch never-this" }), 0);
    assert.ok(!made("never-this"), "a command that's never allowed ran");
    assert.ok(heard().includes("settings don't allow this"), await said());
    assert.equal(await runs({ run: "touch fine" }), 0, "what its rules file allows was asked about");
    assert.ok(made("fine"), await said());
    assert.equal(await runs({ run: "ls never-that" }), 0);
    assert.ok(heard().includes("settings don't allow this"), "what it never asks about ran though it's never allowed");
    assert.equal(await runs({ run: "ls fine" }), 0, "what it never asks about was asked about");
    // What you want to be asked about is, once, and your no holds.
    assert.equal(await runs({ run: "unlink fine" }, "reject"), 1, cards());
    assert.ok(made("fine"), "it ran though you said no");
    assert.equal(await runs({ run: "unlink fine" }, "once"), 1, cards());
    assert.ok(!made("fine"), await said());
    assert.equal(await runs({ patch: patch("a.lock") }), 0);
    assert.ok(!made("a.lock"), "a file that's never changed was");
    // Asked by both: one card.
    assert.equal(await runs({ patch: patch("a.txt") }, "once"), 1, cards());
    assert.ok(made("a.txt"), await said());
    // Each step is in the conversation, the refused ones too.
    assert.deepEqual((await steps()).map(([name, what, how]) => `${name} ${[what].flat().map(each => path.basename(each)).join()}: ${how}`), [
      "shell touch never-this: error", "shell touch fine: completed", "shell ls never-that: error", "shell ls fine: completed",
      "shell unlink fine: error", "shell unlink fine: completed", "patch a.lock: error", "patch a.txt: completed",
    ]);
    assert.equal(fs.readFileSync(path.join(codex, "config.toml"), "utf8"), config);
    const theirs = path.join(work, ".codex");
    assert.deepEqual(fs.existsSync(theirs) ? fs.readdirSync(theirs, { recursive: true }).sort() : [], whose === "project" ? ["rules", "rules/default.rules"] : []);
  });
});

test("Codex goes by a rule you make while its conversation is open, and asks nothing of Kuvo before", { skip, timeout: 180000 }, async () => {
  await conversation({ permissions: [], rules: everything }, async ({ settings, runs, made, said, heard, script, send, ends, home }) => {
    assert.equal(await runs({ run: "touch never-one" }), 0);
    assert.ok(made("never-one"), await said());
    settings(permissions);
    assert.equal(await runs({ run: "touch never-two" }), 0);
    assert.ok(!made("never-two"), "a rule made meanwhile didn't hold in the next turn");
    // From then on one made in the middle of a turn holds from the next step.
    let open;
    script.push({ run: "touch late-one" }, { wait: new Promise(resolve => { open = resolve; }), then: { run: "touch late-two" } });
    await send();
    await until(() => made("late-one"), said, 30000);
    settings([...permissions, rule("touch late*", "deny")]);
    open();
    assert.equal(await ends(), 0);
    assert.ok(!made("late-two") && heard(), "a rule made in the middle of a turn didn't hold from its next step");
    settings([]);
    assert.equal(await runs({ run: "touch never-three" }), 0);
    assert.ok(made("never-three"), await said());
  });
});

test("a subagent of Codex's is held to it too, and a hook of the person's own runs beside it", { skip, timeout: 180000 }, async () => {
  await conversation({ permissions, rules: everything, hook: "echo ran >> theirs" }, async ({ script, runs, made, said, work, started }) => {
    assert.equal(await runs({ run: "touch fine" }), 0);
    assert.ok(made("fine") && made("theirs"), await said());
    assert.match(started(), /weigh_step/);
    script.child.push({ run: "touch never-by-child" }, { run: "touch by-child" }, "The child is done.");
    assert.equal(await runs([{ child: true }, "Started it."]), 0, await said());
    await until(() => made("by-child"), said, 30000);
    assert.ok(!made("never-by-child"), "a subagent ran a command that's never allowed");
    assert.ok(fs.readFileSync(path.join(work, "theirs"), "utf8").split("\n").length > 3, "their hook didn't run each time");
  });
});

test("an older Codex, which can't refuse a step where a hook fails, starts and goes on as before", { skip, timeout: 180000 }, async () => {
  await conversation({ permissions, rules: everything, version: "0.172.0" }, async ({ runs, made, said, started }) => {
    assert.equal(await runs({ run: "touch never-this" }), 0);
    assert.ok(made("never-this"), await said());
    assert.doesNotMatch(started(), /weigh_step/);
  });
});

test("a step of Codex's waits for a Kuvo that's being updated, and a question for its answer", { skip, timeout: 180000 }, async () => {
  await conversation({ permissions, rules: everything }, async box => {
    const { script, send, ends, made, said, id, update } = box;
    let open;
    script.push({ wait: new Promise(resolve => { open = resolve; }), then: { run: "touch while-updating" } }, { run: "touch never-then" });
    await send();
    const updated = update();
    open();
    await updated;
    assert.equal(await ends(), 0, await said());
    assert.ok(made("while-updating"), await said());
    assert.ok(!made("never-then"), "a command that's never allowed ran");
  });
});

// (KUVO_TEST_WEIGHED_STEPS=100 says how long a step takes with rules and without.)
test("weighing Codex's steps shows nowhere", { skip, timeout: 300000 }, async () => {
  const many = Number(process.env.KUVO_TEST_WEIGHED_STEPS ?? 10);
  for (const [name, permissions] of [["no rules", []], ["a rule", [rule("touch never*", "deny")]], ["2,000 rules", [...Array.from({ length: 2000 }, (_, at) => rule(`npm run part-${at} *`, "allow")), rule("touch never*", "deny")]]]) {
    await conversation({ permissions, rules: everything }, async ({ listener, script, model, rows, runs, made, said }) => {
      await runs({ run: "touch first" });
      const seen = [], feeds = await Promise.all(["kuvo/line", "kuvo/work/events", "kuvo/setup/sessions/list/events"].map(route => openLine(listener, "", route, headers, 170000)));
      for (const feed of feeds) void (async () => { try { for await (const frame of feed.frames()) seen.push(JSON.stringify(frame)); } catch {} })();
      const from = model.times.length;
      assert.equal(await runs(Array.from({ length: many }, (_, at) => ({ run: `touch allowed-${at}` }))), 0, "you were asked");
      for (let at = 0; at < many; at++) assert.ok(made(`allowed-${at}`), await said());
      const times = model.times.slice(from), each = times.slice(1).map((time, at) => time - times[at]).sort((one, other) => one - other);
      if (process.env.KUVO_TEST_WEIGHED_STEPS) console.log(`# ${name}, ${many} steps, each: median ${each[many >> 1].toFixed(1)} ms, 95 of 100 within ${each[Math.floor(many * 0.95)].toFixed(1)} ms`);
      for (const feed of feeds) feed.close();
      assert.ok(seen.length, "nothing was heard at all");
      const shown = [...seen, ...(await rows()).map(row => JSON.stringify(row))].filter(each => /weigh|hook/i.test(each));
      assert.deepEqual(shown.map(each => each.slice(0, 600)), []);
      assert.ok(!/weigh/.test(JSON.stringify(model.requests.at(-1).tools)), "its model is offered it");
    });
  }
});
