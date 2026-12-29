// Kuvo's settings for its own OpenCode server, however long: thousands of permission rules and long
// instructions for subagents, on the real OpenCode with a labelled stand-in model. It starts, a rule
// holds as Settings says it, and Kuvo's settings stand over a person's and a project's as before.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, boxCommand, isolatedEnv, localRelay, openLine, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { keptListener, stopFixtureHolders, stopPids, twoReleases } from "./claude.mjs";
import { installOpenCode, opencodePid, openCodeConfig, openCodeEnv, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";
import { saveSettings } from "./settings-store.mjs";

const headers = { "x-kuvo-from": "app" };
const releases = [["2.2.6", process.env.KUVO_CONFORMANCE_OPENCODE], ["2.4.4", process.env.KUVO_CONFORMANCE_OPENCODE_NEWEST]];

const allowed = Array.from({ length: 2000 }, (_, at) => ({ action: "shell", resource: `npm run build-part-${at} --workspace web *`, effect: "allow" }));
const instructions = name => `You are ${name}. `.padEnd(8000, `Say "what" you found in C:\\work, in {braces} and – on\nnew lines. `).trim();
const helpers = Array.from({ length: 40 }, (_, at) => `helper-${at}`);

const everything = [{ action: "*", resource: "*", effect: "allow" }];
const shell = command => ({ name: "shell", args: { command, description: "A command" } });
const needs = executable => !executable && "Set KUVO_CONFORMANCE_OPENCODE and KUVO_CONFORMANCE_OPENCODE_NEWEST to the pinned OpenCodes (used in place).";

/** Runs `check` with a conversation on the real OpenCode, Kuvo's settings being `settings` and the project's and the person's own files for OpenCode `project` and `person`. `kept`: by its keeper, so another release can take over. */
async function conversation(executable, { settings, project = {}, person = {}, kept = false }, check) {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  installOpenCode(root, home, executable);
  const script = [], model = await standInModel(script), relay = await localRelay(), theirs = path.join(root, "theirs.json");
  write(theirs, JSON.stringify(person));
  write(path.join(work, "opencode.json"), JSON.stringify(project));
  write(openCodeConfig(root), JSON.stringify(standInSettings(model.url)));
  saveSettings(home, settings);
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_CONFIG: theirs };
  const start = () => startBox({ binary: boxBinary(), home, env, relay });
  const two = kept && twoReleases(boxBinary(), home, env, relay), residents = [];
  if (kept) await two.control(["select", two.old]);
  let box = kept ? boxCommand(boxBinary(), home, env, relay, ["keep"]) : start(), listener, turns = 0;
  const next = async () => { listener = await keptListener(home, box, listener?.pid); residents.push(listener.pid); };
  try {
    if (kept) await next(); else listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, headers, 60000);
    const started = await call("POST", "kuvo/sessions", { folder: work, model: STAND_IN, approval: "askFirst" });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    const rows = async () => (await call("GET", `kuvo/agents/api/session/${id}/message?order=asc&limit=200`)).json?.data ?? [];
    const asks = async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
    const said = async () => `${JSON.stringify(await rows()).slice(-3000)}\n${box.log().slice(-3000)}`;
    const send = async () => {
      const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_turn${++turns}`, words: `Turn ${turns}`, delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
    };
    // Waits for the turns' ends and `done`, and gives how often you were asked till then. (Your no ends a turn.)
    const ends = async (answer, done = () => true, outcome) => {
      const asked = [];
      await until(async () => {
        for (const ask of await asks()) if (!asked.includes(ask.id)) {
          asked.push(ask.id);
          const taken = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: answer ?? "reject" });
          assert.equal(taken.status, 200, taken.text);
        }
        return done() && (await rows()).filter(row => row.type === "idle").length >= turns;
      }, async () => `Turn ${turns} did not end.\nOpen here: ${JSON.stringify(await asks())}\nLast heard by the model: ${JSON.stringify(model.requests.at(-1)?.messages?.slice(-2)).slice(-1500)}\n${await said()}`, 60000);
      assert.equal((await rows()).filter(row => row.type === "idle").at(-1).outcome, outcome ?? (asked.length && !answer ? "interrupted" : "succeeded"), await said());
      return asked.length;
    };
    // OpenCode asked itself, as in a terminal.
    const native = async (route, body) => {
      const { port, password } = readJSON(path.join(home, "run/agents/opencode/server.json"));
      const answer = await fetch(`http://127.0.0.1:${port}/${route}`, { method: body ? "POST" : "GET", body: body && JSON.stringify(body), headers: { authorization: `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`, "content-type": "application/json", "x-opencode-directory": encodeURIComponent(work) } });
      const text = await answer.text();
      assert.ok(answer.ok, `${route}: ${answer.status} ${text}`);
      return text && JSON.parse(text).data;
    };
    await check({
      native,
      /** Runs `command`, which OpenCode is told there to always allow (and all like it). */
      always: async command => {
        script.push({ tools: [shell(command)] });
        await send();
        await until(async () => (await asks()).length, said, 30000);
        const open = await Promise.all((await native("api/session")).map(async each => (await native(`api/session/${each.id}/permission`)).map(ask => [each.id, ask.id])));
        const [asked] = open.flat();
        await native(`api/session/${asked[0]}/permission/${asked[1]}/reply`, { decision: "always" });
        await until(async () => !(await asks()).length, said, 30000);
        await ends("once");
      },
      home, work, script, model, rows, said, send, ends, log: () => box.log(),
      get listener() { return listener; },
      made: name => fs.existsSync(path.join(work, name)),
      /** Sends a message whose answer uses `tool`. */
      runs: async (tool, answer, done) => { script.push({ tools: [tool].flat() }); await send(); return ends(answer, done); },
      stop: () => box.stop(),
      die: async () => { process.kill(listener.pid, "SIGKILL"); await box.stop(); },
      start: async () => { box = start(); listener = await box.ready(); },
      update: async () => { await two.control(["select", two.next]); await next(); },
      crash: async () => { process.kill(listener.pid, "SIGKILL"); await next(); },
    });
  } finally {
    const pid = opencodePid(home);
    if (kept) await two.control(["off"]);
    await box.stop();
    await stopPids([...residents, ...pid ? [pid] : []]);
    await stopFixtureHolders(home);
    await relay.close();
    await model.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

for (const [version, executable] of releases) for (const many of [false, true]) test(`OpenCode ${version} with ${many ? "2,000 rules and 40 long subagents" : "a few rules"}: it starts, and "never" holds`, {
  skip: needs(executable), timeout: 180000,
}, async () => {
  // The person's own file for OpenCode, and the project's: both know a subagent Kuvo has too.
  const other = (of, more) => ({ agents: { [helpers[0]]: { description: `${of} helper`, system: `${of} words`, mode: "subagent" }, [of]: { description: of, system: `${of} own words`, mode: "subagent" } }, ...more });
  // (The project allows everything: to all, to the agent Kuvo runs, to a subagent of its own and to one of Kuvo's.)
  const project = other("project", { permissions: everything });
  project.agents.build = { permissions: [{ action: "shell *", resource: "*", effect: "allow" }] };
  for (const name of ["project", helpers[0]]) project.agents[name].permissions = everything;
  // ("Never" beats what's allowed, whether it was said before it or after.)
  const permissions = [
    { action: "shell", resource: "touch never*", effect: "deny" },
    { action: "read", resource: "*.pem", effect: "deny" },
    ...(many ? allowed : []),
    { action: "shell", resource: "touch *", effect: "allow" },
    { action: "shell", resource: "mkdir *", effect: "allow" },
    { action: "shell", resource: "mkdir never*", effect: "deny" },
  ];
  const agents = Object.fromEntries((many ? helpers : helpers.slice(0, 2)).map(name => [name, { description: `${name} looks things up`, mode: "subagent", system: instructions(name) }]));
  // (One that may use everything, as its own rules say.)
  agents[helpers[1]].permissions = everything;
  agents[helpers[0]].permissions = [{ action: "shell", resource: "ls *", effect: "allow" }];
  await conversation(executable, { settings: { permissions, agents }, project, person: other("person") }, async ({ home, work, script, model, native, always, said, runs, made, log, stop, die, start }) => {
    const folder = path.join(home, "run/agents/opencode"), texts = path.join(folder, "texts");
    assert.equal(await runs(shell("touch fine")), 0, "a command that's never asked about was");
    assert.ok(made("fine"), await said());
    assert.equal(await runs(shell("touch never-this")), 0, "a command that's never allowed was asked about");
    assert.ok(!made("never-this"), "a command that's never allowed ran");
    assert.equal(await runs(shell("mkdir fine-too")), 0);
    assert.ok(made("fine-too"), await said());
    assert.equal(await runs(shell("mkdir never-that")), 0);
    assert.ok(!made("never-that"), "a command that's never allowed ran");
    // (The project allows every command: Kuvo asks all the same.)
    assert.equal(await runs(shell("cp opencode.json asked"), "once"), 1, "a command no rule is for wasn't asked about");
    assert.ok(made("asked"), await said());
    // (One hidden in another is Kuvo's to refuse. The agent hears why, and goes on.)
    assert.equal(await runs(shell("sh -c 'touch never-hidden'")), 0);
    assert.ok(JSON.stringify(model.requests.at(-1)).includes("settings don't allow this"), await said());
    assert.ok(!made("never-hidden"));
    write(path.join(work, "key.pem"), "THE KEY");
    assert.equal(await runs({ name: "read", args: { path: path.join(work, "key.pem") } }), 0);
    assert.ok(!JSON.stringify(model.requests).includes("THE KEY"), "a file that's never read was read");

    // What OpenCode was told there to always allow isn't more than Settings allows.
    await always("sh -c 'cp opencode.json always'");
    assert.ok(made("always"), await said());
    assert.equal(await runs(shell("sh -c 'touch never-after-always'")), 0);
    assert.ok(!made("never-after-always"), "a command that's never allowed ran after another like it was always allowed");
    // One that's refused takes nothing else with it that its step asks for.
    assert.equal(await runs([shell("sh -c 'touch never-beside'"), shell("cp opencode.json beside")], "once"), 1);
    assert.ok(made("beside") && !made("never-beside"), await said());

    // A subagent is allowed no more than Settings does, by its own rules or by the project's.
    let jobs = 0;
    const helped = async (agent, command, answer, more, wait) => {
      const job = `Do job ${++jobs}.`, at = messages => messages.findIndex(message => message.role === "user" && JSON.stringify(message.content).includes(job));
      script.push({ when: messages => at(messages) >= 0, wait, tools: [command.name ? command : shell(command)] });
      return runs({ name: "subagent", args: { agent, description: "A job", prompt: job, ...more } }, answer,
        () => model.requests.some(({ messages }) => at(messages) >= 0 && messages.slice(at(messages)).some(message => message.role === "tool")));
    };
    for (const [at, agent] of [helpers[1], "project", "general"].entries()) {
      await helped(agent, `touch never-by-${at}`);
      assert.ok(!made(`never-by-${at}`), `${agent} ran a command that's never allowed`);
      await helped(agent, `touch fine-by-${at}`);
      assert.ok(made(`fine-by-${at}`), await said());
    }
    // (One of yours that may use everything is asked about nothing, and Kuvo sees what's hidden in it.)
    assert.equal(await helped(helpers[1], "cp opencode.json own"), 0);
    assert.ok(made("own"), await said());
    assert.equal(await helped(helpers[1], "sh -c 'touch never-in-own'"), 0);
    assert.ok(!made("never-in-own"), "a subagent of yours ran a command that's never allowed");
    for (const [at, agent] of ["project", helpers[0]].entries()) {
      assert.equal(await helped(agent, `cp opencode.json asked-by-${at}`, "once"), 1, `the project allowed ${agent} what Kuvo asks about`);
      assert.ok(made(`asked-by-${at}`), await said());
    }

    // What you block counts from the next message, for a subagent that's told to go on too.
    await helped(helpers[1], "touch fine-again");
    const sessionID = (await native("api/session")).filter(each => each.parentID && each.agent === helpers[1]).sort((one, other) => one.time.created - other.time.created).at(-1).id;
    const settings = more => saveSettings(home, { permissions: [...permissions, ...more], agents, policies: ["shell:touch late*", "read:*.late"].map(resource => ({ action: "tool.use", resource, effect: "deny" })) });
    settings([]);
    await helped(helpers[1], "touch late-by-new", undefined, { sessionID });
    assert.ok(model.requests.some(each => /touch fine-again/.test(JSON.stringify(each.messages)) && /touch late-by-new/.test(JSON.stringify(each.messages))), "another subagent was started");
    assert.ok(!made("late-by-new"), "what was blocked meanwhile ran in a subagent");
    write(path.join(work, "key.late"), "THE LATE KEY");
    await helped(helpers[1], { name: "read", args: { path: path.join(work, "key.late") } }, undefined, { sessionID });
    assert.ok(!JSON.stringify(model.requests).includes("THE LATE KEY"), "a file that's never read from now on was read in a subagent");
    // So does a rule you add, and in a turn that runs.
    const soon = { action: "shell", resource: "touch soon*", effect: "deny" }, now = { action: "shell", resource: "touch now*", effect: "deny" };
    settings([soon]);
    await helped(helpers[1], "touch soon-by-new", undefined, { sessionID });
    assert.ok(!made("soon-by-new"), "what's never allowed from now on ran in a subagent");
    const before = model.requests.length, running = helped(helpers[1], "touch now-by-new", undefined, { sessionID }, "told");
    await until(() => model.requests.length > before + 1, said, 30000);
    settings([soon, now]);
    await until(async () => (await native("api/session")).some(each => !each.parentID && each.permissions?.some(rule => rule.resource === now.resource)), said, 30000);
    model.open("told");
    await running;
    assert.ok(!made("now-by-new"), "what's never allowed from now on ran in a subagent of a turn that ran");

    // What it made of all its settings, as it says itself.
    const listed = await native("api/agent");
    const agent = name => listed.find(each => each.id === name);
    for (const name of Object.keys(agents)) {
      assert.equal(agent(name)?.system, agents[name].system, name);
      assert.equal(agent(name).description, agents[name].description);
    }
    assert.equal(agent("person")?.system, "person own words");
    assert.equal(agent("project")?.system, "project own words");

    // Kept for this server alone, for nobody else to read.
    const kept = fs.readdirSync(texts);
    assert.ok(kept.length >= Object.keys(agents).length);
    assert.equal(fs.statSync(texts).mode & 0o77, 0);
    for (const name of kept) assert.equal(fs.statSync(path.join(texts, name)).mode & 0o77, 0, name);
    assert.ok(!log().includes("You are helper"));
    // They go once the server has ended: with its Kuvo, by itself, or while no Kuvo ran.
    await stop();
    assert.ok(!fs.existsSync(texts), "The files outlived the Kuvo that stopped.");
    await start();
    assert.equal(await runs(shell("touch fine-after")), 0);
    assert.deepEqual(fs.readdirSync(texts), kept);
    process.kill(readJSON(path.join(folder, "server.json")).pid, "SIGKILL");
    await until(() => !fs.existsSync(texts), "The files outlived their server.", 30000);
    assert.equal(await runs(shell("touch fine-at-last")), 0);
    assert.deepEqual(fs.readdirSync(texts), kept);
    await die();
    process.kill(readJSON(path.join(folder, "server.json")).pid, "SIGKILL");
    await start();
    await until(() => !fs.existsSync(texts), "The files of a server that ended meanwhile stayed.", 30000);
  });
});

for (const [version, executable] of releases) test(`OpenCode ${version} leaves exceptions and what else to ask about to Kuvo, whatever a project allows`, { skip: needs(executable), timeout: 180000 }, async () => {
  const settings = {
    permissions: [{ action: "shell", resource: "mkdir *", effect: "allow" }, { action: "glob", resource: "*", effect: "ask" }],
    policies: [{ action: "tool.use", resource: "shell:mkdir *", effect: "deny" }, { action: "tool.use", resource: "shell:mkdir fine*", effect: "allow" }],
  };
  const person = { permissions: [{ action: "edit", resource: "*", effect: "ask" }, { action: "shell", resource: "*", effect: "allow" }] };
  await conversation(executable, { settings, person, project: { permissions: everything, agents: { build: { permissions: everything } } } }, async ({ always, said, runs, made }) => {
    assert.equal(await runs(shell("mkdir fine-one")), 0);
    assert.ok(made("fine-one"), await said());
    assert.equal(await runs(shell("mkdir other")), 0);
    assert.ok(!made("other"), "a command that's never allowed ran");
    assert.equal(await runs(shell("cp opencode.json asked"), "once"), 1, "a command no rule is for wasn't asked about");
    assert.ok(made("asked"), await said());
    await always("sh -c 'cp opencode.json always'");
    assert.equal(await runs(shell("sh -c 'mkdir other'")), 0);
    assert.ok(!made("other"), "a command that's never allowed ran after another like it was always allowed");
    // (The project allows it too, and that alone asks you.)
    assert.equal(await runs(shell("sh -c 'mkdir fine-two'"), "once"), 1);
    assert.ok(made("fine-two"), await said());
    assert.equal(await runs({ name: "glob", args: { pattern: "*.json" } }, "once"), 1, "the project allowed what you're to be asked about");
  });
});

// What's allowed is asked of Kuvo, not of you: nothing of it is to be seen anywhere, and it goes on
// where Kuvo is updated or dies meanwhile.
for (const [version, executable] of releases) test(`OpenCode ${version} asks Kuvo about allowed commands, and you never notice`, { skip: needs(executable), timeout: 180000 }, async () => {
  const many = Number(process.env.KUVO_TEST_ALLOWED_COMMANDS ?? 10);
  await conversation(executable, { settings: { permissions: [{ action: "shell", resource: "touch *", effect: "allow" }] }, kept: true }, async box => {
    const { script, model, rows, said, send, ends, runs, made } = box;
    assert.equal(await runs(shell("touch first")), 0);
    assert.ok(made("first"), await said());
    const seen = [], feeds = await Promise.all(["kuvo/line", "kuvo/work/events", "kuvo/setup/sessions/list/events"].map(route => openLine(box.listener, "", route, headers, 170000)));
    for (const feed of feeds) {
      assert.equal(feed.status, 200);
      void (async () => { try { for await (const frame of feed.frames()) seen.push(JSON.stringify(frame)); } catch {} })();
    }
    const from = model.requests.length, times = [];
    for (let at = 0; at < many; at++) script.push(() => { times.push(performance.now()); return { tools: [shell(`touch allowed-${at}`)] }; });
    script.push(() => { times.push(performance.now()); return { text: "All made." }; });
    await send();
    assert.equal(await ends(), 0, "you were asked");
    assert.ok(model.requests.length > from + many, await said());
    for (let at = 0; at < many; at++) assert.ok(made(`allowed-${at}`), await said());
    const each = times.slice(1).map((time, at) => time - times[at]).sort((one, other) => one - other);
    if (process.env.KUVO_TEST_ALLOWED_COMMANDS) console.log(`# ${many} allowed commands, each: median ${each[many >> 1].toFixed(1)} ms, 95 of 100 within ${each[Math.floor(many * 0.95)].toFixed(1)} ms, all ${(times.at(-1) - times[0]).toFixed(0)} ms`);
    for (const feed of feeds) feed.close();
    assert.ok(seen.length, "nothing was heard at all");
    const shown = [...seen, ...(await rows()).map(row => JSON.stringify(row))].filter(each => /permission|"asks?"|needs.?you|waiting/i.test(each.replaceAll(/"(asks|waiting|asking|needsYou)":(\[\]|0|false|null)/g, "")));
    assert.deepEqual(shown.map(each => each.slice(0, 600)), []);

    // Another release of Kuvo takes over while the model writes the command.
    script.push({ wait: "updated", tools: [shell("touch while-updating")] }, { text: "Made." });
    const asked = async () => { const before = model.requests.length; await send(); await until(() => model.requests.length > before, said, 30000); };
    await asked();
    const updating = box.update();
    model.open("updated");
    await updating;
    assert.equal(await ends(), 0);
    assert.ok(made("while-updating"), await said());

    // The native server survives a crash. Recover its allowed command and
    // the outcome it reports, then accept another message.
    script.push({ wait: "gone", tools: [shell("touch while-away")] });
    await asked();
    const back = box.crash();
    model.open("gone");
    await back;
    assert.equal(await ends(), 0);
    assert.ok(made("while-away"), await said());
    const recovered = (await rows()).flatMap(row => row.content ?? [])
      .filter(part => part.type === "tool" && part.state?.input?.command === "touch while-away");
    assert.deepEqual(recovered.map(part => part.state.status), ["completed"]);
    assert.equal(await runs(shell("touch after-all")), 0);
    assert.ok(made("after-all"), await said());
  });
});
