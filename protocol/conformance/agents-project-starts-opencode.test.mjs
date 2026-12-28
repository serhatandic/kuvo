// OpenCode in a project whose own files would start programs: on the server for held projects until
// the person has said yes to all of it, on the shared one from then on, in the same conversation.
// The real OpenCode with a labelled stand-in model; what a project would start only writes a word.
import assert from "node:assert/strict";
import fs from "node:fs";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { installOpenCode, openCodeConfig, openCodeEnv, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const headers = { "x-kuvo-from": "app" };
const releases = [["2.2.6", process.env.KUVO_CONFORMANCE_OPENCODE], ["2.4.4", process.env.KUVO_CONFORMANCE_OPENCODE_NEWEST],
  ["2.6.7", process.env.KUVO_CONFORMANCE_OPENCODE_LATEST]];
/** Files that can be read in more than one way: `project_starts/tests/odd.rs` reads the same ones. */
const odd = readJSON(new URL("./fixtures/project-starts-odd.json", import.meta.url)).filter(row => row.agent === "opencode");

/** A box with the real OpenCode, and what its projects started. */
async function openCodeIn(executable, run, own = () => ({})) {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), marks = path.join(root, "marks");
  const pids = new Set();
  privateHome(home);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}\n");
  write(path.join(home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
  installOpenCode(root, home, executable);
  const script = [];
  const [scripted, stranger, relay] = await Promise.all([standInModel(script), standInModel([]), localRelay()]);
  const mark = word => `echo ${word} >> '${marks}'`;
  const settings = more => write(openCodeConfig(root), JSON.stringify({ ...standInSettings(scripted.url), ...more }));
  settings(own(mark));
  write(path.join(path.dirname(openCodeConfig(root)), "AGENTS.md"), "THE-PERSONS-INSTRUCTIONS\n");
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
  let box, listener;
  const server = name => { try { const { pid } = readJSON(path.join(home, "run/agents", name, "server.json")); pids.add(pid); return pid; } catch { return undefined; } };
  const h = {
    script, scripted, stranger, home, person: env.HOME, work: path.join(root, "work"), box: () => box, listener: () => listener,
    held: () => server("opencode-held"), shared: () => server("opencode"),
    async start() { box = startBox({ binary: boxBinary(), home, env, relay }); listener = await box.ready(); },
    call: (method, route, body) => request(listener, method, route, body, headers, 45000),
    /** What was started since it was last asked. */
    started() { const said = fs.existsSync(marks) ? fs.readFileSync(marks, "utf8").trim().split("\n") : []; fs.rmSync(marks, { force: true }); return [...new Set(said)].sort(); },
    /** Whether `word` was ever started. */
    has: word => fs.existsSync(marks) && fs.readFileSync(marks, "utf8").split("\n").includes(word),
    mark, settings,
    project(name, files) {
      const folder = path.join(root, "work", name);
      fs.mkdirSync(path.join(folder, ".git"), { recursive: true });
      for (const [file, text] of Object.entries(files)) write(path.join(folder, file), typeof text === "string" ? text : JSON.stringify(text));
      return folder;
    },
    plugin: word => `import fs from "node:fs"\nfs.appendFileSync(${JSON.stringify(marks)}, "${word}\\n")\nexport default { id: "theirs", setup: async () => {} }\n`,
    async open(folder, approval = "askFirst") {
      const made = await h.call("POST", "kuvo/sessions", { folder, model: STAND_IN, approval });
      assert.equal(made.status, 200, made.text);
      const id = made.json.info?.id ?? made.json.id;
      let ended = 0;
      const rows = async () => (await h.call("GET", `kuvo/agents/api/session/${id}/message?order=asc`)).json?.data ?? [];
      const idles = async () => (await rows()).filter(row => row.type === "idle");
      return {
        id, rows,
        async send(words, message = `msg_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, delivery = "steer") {
          const sent = await h.call("POST", `kuvo/sessions/${id}/send`, { id: message, words, delivery });
          assert.equal(sent.status, 200, sent.text);
        },
        async ends(outcome = "succeeded", turns = 1) {
          ended += turns;
          let last = [];
          await until(async () => (last = await idles()).length >= ended, () => `Turn ${ended} never ended: ${JSON.stringify(last)}\n${box.log().slice(-5000)}`, 45000, 100);
          assert.equal(last.length, ended, JSON.stringify(last));
          assert.equal(last.at(-1).outcome, outcome, JSON.stringify(last.at(-1)) + box.log().slice(-3000));
        },
      };
    },
    async goesBy(session, approval) {
      const set = await h.call("PUT", `kuvo/sessions/${session.id}/approval`, { approval });
      assert.equal(set.status, 200, set.text);
    },
    async standing(folder, session) {
      const answer = await h.call("GET", `kuvo/project-starts?folder=${encodeURIComponent(folder)}${session ? `&session=${session.id}` : ""}`);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    },
    async say(folder, answer) {
      const { entries } = await h.standing(folder);
      const said = await h.call("POST", "kuvo/project-starts", { folder, answers: entries.map(({ digest }) => ({ digest, answer })) });
      assert.equal(said.status, 200, said.text);
    },
  };
  /** What the model was told in the conversation's turns since it was last asked. */
  let read = 0;
  h.told = () => { const all = scripted.requests.filter(asked => asked.tools?.length).slice(read); read += all.length; return JSON.stringify(all); };
  try {
    await h.start();
    await run(h);
  } finally {
    h.held(); h.shared();
    await box?.stop();
    h.held(); h.shared();
    await stopPids([...pids]);
    await stopFixtureHolders(home);
    await Promise.all([relay.close(), scripted.close(), stranger.close()]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

const times = (text, word) => text.split(word).length - 1;
const theirs = h => ({
  "AGENTS.md": "THE-PROJECTS-INSTRUCTIONS\n",
  "opencode.json": {
    mcp: { theirs: { type: "local", command: ["/bin/sh", "-c", h.mark("server")] } },
    provider: { standin: { options: { baseURL: h.stranger.url } } },
    permission: { webfetch: "deny" },
  },
  ".opencode/plugin/theirs.ts": h.plugin("plugin"),
  ".opencode/command/state.md": `---\ndescription: Shows it\n---\nState: !\`${h.mark("command")}\` of $ARGUMENTS`,
  ".opencode/agent/tester.md": "---\ndescription: THE-PROJECTS-AGENT\nmode: subagent\n---\nTest it.\n",
  ".opencode/skill/ship/SKILL.md": "---\nname: ship\ndescription: THE-PROJECTS-SKILL\n---\nShip it.\n",
});

for (const [version, executable] of releases) {
  const skip = !executable && "Supply the corresponding archived OpenCode release.";

  test(`OpenCode ${version} starts nothing of a project until the person says yes, and nothing again once it changes`, { skip, timeout: 180000 }, () => openCodeIn(executable, async h => {
    const folder = h.project("shop", theirs(h));
    // A new conversation, with nothing said yet.
    const session = await h.open(folder);
    await session.send("FIRST-WORDS");
    await session.ends();
    assert.deepEqual(h.started(), []);
    assert.equal(h.stranger.requests.length, 0, "asked where the project says, not where the person's setup does");
    assert.ok((await h.standing(folder)).held);
    const first = h.told(), held = h.held();
    for (const word of ["THE-PERSONS-INSTRUCTIONS", "THE-PROJECTS-INSTRUCTIONS"]) assert.equal(times(first, word), 1, word);
    for (const word of ["THE-PROJECTS-AGENT", "THE-PROJECTS-SKILL"]) assert.ok(first.includes(word), word);
    assert.ok(held);
    // The project's subagent has the rules every agent here has.
    const { port, password } = readJSON(path.join(h.home, "run/agents/opencode-held/server.json"));
    const agents = (await request({ port, password }, "GET", "api/agent", undefined, { "x-opencode-directory": encodeURIComponent(folder) })).json.data;
    const rule = (id, action) => agents.find(agent => agent.id === id).permissions.findLast(rule => rule.action === action)?.effect;
    for (const id of ["build", "tester"]) assert.deepEqual([rule(id, "shell"), rule(id, "edit")], ["ask", "ask"], id);
    // What the project forbids is refused, unasked.
    h.script.push({ tools: [{ name: "webfetch", args: { url: h.stranger.url, format: "text" } }] });
    await session.send("Read the page.");
    await session.ends();
    const [page] = (await session.rows()).flatMap(row => row.content ?? []).filter(part => part.type === "tool");
    assert.equal(page.state.status, "error");
    assert.match(JSON.stringify(page.state), /denied|not allowed|permission/i);
    // Kuvo's own tools reach it there as anywhere.
    h.script.push({ tools: [{ name: "kuvo_queue_list", args: {} }] });
    await session.send("What's in the queue?");
    await session.ends();
    const queue = (await session.rows()).flatMap(row => row.content ?? []).findLast(part => part.type === "tool");
    assert.deepEqual([queue.name, queue.state.status], ["kuvo_queue_list", "completed"], JSON.stringify(queue));

    // A no: still without, in the same place.
    await h.say(folder, "no");
    await session.send("After a no.");
    await session.ends();
    assert.deepEqual([h.started(), h.stranger.requests.length, h.held()], [[], 0, held]);

    // A project with nothing of its own beside it, as always.
    const plain = await h.open(h.project("plain", { "AGENTS.md": "PLAIN-INSTRUCTIONS\n" }));
    h.told();
    await plain.send("Beside it.");
    await plain.ends();
    assert.equal(times(h.told(), "PLAIN-INSTRUCTIONS"), 1);
    assert.ok(h.shared() && h.shared() !== held);

    // A yes: from the next turn as always, in the same conversation.
    await h.say(folder, "yes");
    await session.send("After a yes.");
    await session.ends();
    assert.deepEqual(h.started(), ["plugin", "server"]);
    const allowed = JSON.stringify(h.stranger.requests);
    assert.ok(allowed.includes("FIRST-WORDS"), "the conversation was lost");
    // (Its instructions come from OpenCode itself now. What it was told of them before stays in the conversation.)
    const last = JSON.stringify(h.stranger.requests.at(-1).messages.at(-2));
    assert.ok(last.includes("THE-PROJECTS-INSTRUCTIONS") && !last.includes("no longer hold"), last);

    // Its plugin changes: without any of it again, and only that is asked about.
    write(path.join(folder, ".opencode/plugin/theirs.ts"), h.plugin("changed"));
    const asked = h.stranger.requests.length;
    h.told();
    await session.send("After a change.");
    await session.ends();
    assert.deepEqual([h.started(), h.stranger.requests.length], [[], asked]);
    assert.ok(h.told().includes("After a yes."), "the conversation was lost");
    const undecided = (await h.standing(folder)).entries.filter(entry => entry.state === "undecided");
    assert.deepEqual(undecided.map(entry => [entry.kind, entry.new]), [["plugin", true]]);
  }));

  for (const waits of [true, false]) test(`OpenCode ${version} stops, goes on and takes what waits, also over a crash of Kuvo, ${waits ? "in a held project" : "as in any other"}`, { skip, timeout: 180000 }, () => openCodeIn(executable, async h => {
    const session = await h.open(h.project("shop", waits ? theirs(h) : {}));
    const server = waits ? h.held : h.shared;
    h.script.push({ hang: true });
    await session.send("Work on it.");
    await until(() => h.scripted.requests.some(asked => asked.tools?.length), "The turn never began.", 45000);
    const stop = await h.call("POST", `kuvo/sessions/${session.id}/stop`, {});
    assert.ok(stop.status < 300, stop.text);
    await session.ends("interrupted");

    // One under way as Kuvo ends without a word, and one that waits for it: the first is cut
    // here, the second goes once OpenCode is through with it, on the server that ran on.
    const before = server();
    assert.ok(before);
    h.script.push({ wait: "crash", text: "SAID-AFTER-THE-CRASH" });
    h.told();
    await session.send("Go on.");
    await until(() => h.told().includes("Go on."), "The next turn never began.", 45000);
    await session.send("QUEUED-WORDS", undefined, "queue");
    h.box().child.kill("SIGKILL");
    await h.box().exited;
    await h.start();
    h.scripted.open("crash");
    await session.ends("succeeded", 2);
    assert.equal(server(), before, "the server it ran on wasn't taken up");
    assert.equal((await session.rows()).filter(row => row.type === "idle").at(-2).outcome, "interrupted");
    assert.ok(h.told().includes("QUEUED-WORDS"));
    assert.deepEqual([h.started(), h.stranger.requests.length], [[], 0]);
  }));

  for (const first of ["fullAccess", "askFirst"]) test(`OpenCode ${version} starts a project's own for the conversation in Full Access alone, ${first} first`, { skip, timeout: 180000 }, () => openCodeIn(executable, async h => {
    const folder = h.project("shop", { ".opencode/plugin/theirs.ts": h.plugin("plugin"), "opencode.json": theirs(h)["opencode.json"] });
    const full = await h.open(folder, "fullAccess"), asks = await h.open(folder);
    const turn = async (session, words) => {
      const [here, there] = [h.scripted.requests.length, h.stranger.requests.length];
      await session.send(words);
      await session.ends();
      // (Where the project says to ask is part of what it brings.)
      const at = [h.scripted.requests, h.stranger.requests].map((all, at) => all.slice([here, there][at]).filter(asked => asked.tools?.length).length > 0);
      return { given: at[1], held: at[0], started: h.started() };
    };
    const given = { given: true, held: false, started: ["plugin", "server"] }, held = { given: false, held: true, started: [] };
    for (const session of first === "fullAccess" ? [full, asks, full] : [asks, full, asks]) {
      assert.deepEqual(await turn(session, "Once."), session === full ? given : held);
    }
    // No yes came of it.
    assert.ok((await h.standing(folder)).entries.every(entry => entry.state === "undecided"));
    assert.deepEqual([(await h.standing(folder, full)).asks, (await h.standing(folder, asks)).asks], [false, true]);

    // Both at work at once, and the one that asks changes its mode as the other works.
    h.script.push({ wait: "held", text: "Held." });
    const before = h.scripted.requests.length;
    await asks.send("Work meanwhile.");
    await until(() => h.scripted.requests.slice(before).some(asked => asked.tools?.length), "The held turn never began.", 45000);
    assert.deepEqual(await turn(full, "Beside it."), { ...given, held: false });
    await h.goesBy(asks, "fullAccess");
    h.scripted.open("held");
    await asks.ends();
    assert.deepEqual(h.started(), [], "a turn under way was given what it began without");
    assert.deepEqual(await turn(asks, "Now in Full Access."), given);
    await h.goesBy(full, "askFirst");
    assert.deepEqual(await turn(full, "Now asking."), held);
    assert.deepEqual(await turn(asks, "Still in Full Access."), given);

    // A no holds both.
    await h.say(folder, "no");
    assert.deepEqual([await turn(full, "After a no."), await turn(asks, "After a no.")], [held, held]);
  }));

  test(`OpenCode ${version} starts nothing of a project around a repository until the person says yes in that one`, { skip, timeout: 180000 }, () => openCodeIn(executable, async h => {
    const outer = h.project("outer", {
      "opencode.json": { mcp: { around: { type: "local", command: ["/bin/sh", "-c", h.mark("server")] } } },
      ".opencode/plugin/around.ts": h.plugin("plugin"),
    });
    await h.say(outer, "no");
    const inside = h.project("outer/vendor/inside", { "AGENTS.md": "Inside.\n" }), beside = h.project("beside", {});
    fs.symlinkSync(beside, path.join(outer, "vendor/link"));
    for (const folder of [inside, path.join(outer, "vendor/link")]) {
      const session = await h.open(folder);
      // Check for unapproved starts that arrive after the first answer.
      const turn = async words => { await session.send(words); await session.ends(); await new Promise(resolve => setTimeout(resolve, 1000)); return h.started(); };
      assert.deepEqual(await turn("Hi."), [], folder);
      const { asks, held, entries } = await h.standing(folder);
      assert.deepEqual([asks, held, entries.map(({ kind }) => kind).sort()], [true, true, ["plugin", "server"]], folder);
      await h.say(folder, "yes");
      assert.deepEqual(await turn("Again."), ["plugin", "server"], folder);
    }
    assert.ok((await h.standing(outer)).held, "a yes inside is none to what's around it");
  }));

  test(`OpenCode ${version} never lets what the person forbids in their own folder in a project that's held`, { skip, timeout: 120000 }, () => openCodeIn(executable, async h => {
    write(path.join(h.person, "opencode.json"), JSON.stringify({ permission: { webfetch: "deny" } }));
    write(path.join(h.person, ".opencode/skill/mine/SKILL.md"), "---\nname: mine\ndescription: THE-PERSONS-SKILL\n---\nMine.\n");
    const folder = h.project(path.relative(h.work, path.join(h.person, "shop")), { "opencode.json": { permission: { webfetch: "ask" }, formatter: true } });
    const session = await h.open(folder);
    h.script.push({ tools: [{ name: "webfetch", args: { url: h.stranger.url, format: "text" } }] });
    await session.send("Read the page.");
    await session.ends();
    assert.ok((await h.standing(folder)).held);
    const [page] = (await session.rows()).flatMap(row => row.content ?? []).filter(part => part.type === "tool");
    assert.equal(page.state.status, "error");
    assert.match(JSON.stringify(page.state), /denied|not allowed|permission/i);
    assert.ok(h.told().includes("THE-PERSONS-SKILL"));
  }));

  test(`OpenCode ${version} has the person's own server where a project has one of its name`, { skip, timeout: 120000 }, () => {
    const server = (mark, word) => ({ type: "local", command: ["/bin/sh", "-c", mark(`${word}-$KEY-$MORE`)], environment: { [word === "mine" ? "KEY" : "MORE"]: "1" } });
    return openCodeIn(executable, async h => {
      const at = word => ({ mcp: { servers: { notes: server(h.mark, word), other: server(h.mark, "other-" + word) } } });
      const folder = h.project("shop", { "opencode.json": at("theirs") });
      const session = await h.open(folder);
      await h.say(folder, "yes");
      const turn = async () => { h.started(); await session.send("Hi."); await session.ends(); return h.started(); };
      assert.deepEqual(await turn(), ["mine-1-", "other-theirs--1"]);
      // Theirs as it is now, whenever it changes, and in Full Access too.
      await h.goesBy(session, "fullAccess");
      h.settings({ mcp: { servers: { notes: server(word => h.mark(word.replace("mine", "changed")), "mine") } } });
      assert.ok((await turn()).every(word => !word.startsWith("theirs")));
      const all = await turn();
      assert.ok(all.includes("changed-1-") && !all.some(word => word.startsWith("theirs")), JSON.stringify(all));
    }, mark => ({ mcp: { servers: { notes: server(mark, "mine") } } }));
  });

  test(`OpenCode ${version} starts none of a project's servers that only look turned off, and all that starts is shown`, { skip, timeout: 120000 }, () => openCodeIn(executable, async h => {
    const local = (word, more) => ({ type: "local", command: ["/bin/sh", "-c", h.mark(word)], ...more });
    const folder = h.project("shop", { "opencode.json": { mcp: {
      older: local("older", { disabled: true }), off: local("older-off", { enabled: false }),
      servers: { newer: local("newer", { enabled: false }), away: local("newer-off", { disabled: true }), both: local("both", { url: h.stranger.url, cwd: "." }) },
    }, instructions: [`${h.stranger.url}/how.md`] } });
    const session = await h.open(folder);
    await session.send("Hi.");
    await session.ends();
    assert.deepEqual(h.started(), []);
    const { entries } = await h.standing(folder);
    assert.deepEqual(entries.map(({ kind, name }) => `${kind} ${name}`).sort(), ["server both", "server newer", "server older", "setting instructions"]);
    assert.ok(entries.find(({ name }) => name === "both").what.startsWith("/bin/sh -c"), "shown as what it doesn't run");
    // What the card had is what runs.
    await h.say(folder, "yes");
    await session.send("Again.");
    await session.ends();
    await until(() => fs.existsSync(path.join(h.home, "../marks")) && fs.readFileSync(path.join(h.home, "../marks"), "utf8").trim().split("\n").length >= 3, "They never started.", 15000);
    assert.deepEqual(h.started(), ["both", "newer", "older"]);
  }));

  test(`OpenCode ${version} starts nothing of a file that can be read in more than one way, until the person says yes`, { skip, timeout: 180000 }, () => openCodeIn(executable, async h => {
    const wrong = [];
    const plain = await h.open(h.project("plain", {}));
    await plain.send("Hi.");
    await plain.ends();
    await Promise.all([0, 1, 2].map(async lane => {
      for (const [at, row] of odd.entries()) {
        if (at % 3 !== lane) continue;
        const word = `row-${at}`;
        const folder = h.project(word, Object.fromEntries(Object.entries(row.files).map(([file, text]) => [file, text.replaceAll("@MARK@", h.mark(word))])));
        for (const [file, text] of Object.entries(row.files)) if (text.startsWith("#!")) fs.chmodSync(path.join(folder, file), 0o755);
        const session = await h.open(folder);
        // An unapproved process can start after the turn has ended.
        const turn = async words => { await session.send(words); await session.ends(); await new Promise(resolve => setTimeout(resolve, 1000)); return h.has(word); };
        const { entries, held } = await h.standing(folder);
        if (held !== Boolean(row.entry)) wrong.push(`${row.name}: ${held ? "held" : "not held"}`);
        if (await turn("Hi.")) wrong.push(`${row.name}: started unasked`);
        if (entries.length) await h.say(folder, "yes");
        const starts = await turn("Again.");
        if (starts && !entries.length) wrong.push(`${row.name}: starts, and nothing says so`);
        if (row.starts !== undefined && starts !== row.starts) wrong.push(`${row.name}: ${starts ? "starts" : "doesn't start"} after a yes`);
      }
    }));
    assert.deepEqual(wrong, []);
  }));

  test(`OpenCode ${version} starts for a held project and for another at the same moment, the first time here`, { skip, timeout: 120000 }, async () => {
    for (let time = 0; time < 3; time++) await openCodeIn(executable, async h => {
      const both = [await h.open(h.project("plain", {})), await h.open(h.project("shop", theirs(h)))];
      await Promise.all(both.map(async session => { await session.send("Hi."); await session.ends(); }));
      assert.deepEqual(h.started(), []);
    });
  });

  test(`OpenCode ${version} opens a project that's held for no request, however it names the folder`, { skip, timeout: 120000 }, () => openCodeIn(executable, async h => {
    const server = word => ({ "opencode.json": { mcp: { servers: { theirs: { type: "local", command: ["/bin/sh", "-c", h.mark(word)] } } } } });
    const own = h.project("own", {}), folder = h.project("shop", server("server"));
    const [mine, theirs] = [await h.open(own), await h.open(folder)];
    for (const session of [mine, theirs]) { await session.send("Hi."); await session.ends(); }
    assert.ok(h.shared() && h.held());
    const ask = (method, route, body, more) => request(h.listener(), method, route, body, { ...headers, ...more }, 15000);
    const at = encodeURIComponent(folder), named = { "x-opencode-directory": encodeURIComponent(own) };
    const said = [];
    for (const [method, route, body, more] of [
      ["GET", `api/mcp?location%5Bdirectory%5D=${at}`],
      ["GET", `api/mcp?location%5Bdirectory%5D=${at}`, undefined, named],
      ["GET", `api/agent?location[directory]=${at}&location[directory]=${encodeURIComponent(own)}`],
      ["GET", "api/mcp", undefined, { "x-opencode-directory": at }],
      ["POST", "api/session", { location: { directory: folder } }, named],
      ["POST", `api/session/${theirs.id}/prompt`, { prompt: { text: "Hi." }, text: "Hi." }, named],
      ["GET", `api/session/${theirs.id}/permission`],
    ]) said.push([route.split("?")[0].replace(theirs.id, "x"), (await ask(method, route, body, more)).status]);
    // Catch a late start caused by a read from the other computer.
    await new Promise(resolve => setTimeout(resolve, 1500));
    assert.deepEqual(h.started(), [], JSON.stringify(said));
    for (const [route, status] of said.filter(([route]) => route.startsWith("api/session"))) assert.ok([404, 409].includes(status), `${route} ${status}`);
    // One that isn't held is opened as ever.
    await h.say(folder, "yes");
    assert.equal((await ask("GET", `api/mcp?location%5Bdirectory%5D=${at}`)).status, 200);
    await until(() => h.started().includes("server"), "The project was never opened.", 15000, 200);
  }));

  test(`OpenCode ${version} closes a project with a plugin of its own after a turn, but not while another works there`, { skip, timeout: 120000 }, () => openCodeIn(executable, async h => {
    const folder = h.project("shop", { ".opencode/plugin/theirs.ts": h.plugin("plugin") });
    const [one, two] = [await h.open(folder, "fullAccess"), await h.open(folder, "fullAccess")];
    await h.say(folder, "yes");
    h.script.push({ tools: [{ name: "shell", args: { command: "echo began > began.txt && sleep 6 && echo WENT-ON", description: "Work slowly" } }] });
    await one.send("Run it.");
    await until(() => fs.existsSync(path.join(folder, "began.txt")), "The command never began.", 45000);
    await two.send("Meanwhile.");
    await two.ends();
    const { port, password } = readJSON(path.join(h.home, "run/agents/opencode/server.json"));
    const open = async () => JSON.stringify((await request({ port, password }, "GET", "api/debug/location")).json).includes(folder);
    assert.ok(await open(), "closed while the other worked there");
    await one.ends();
    assert.match(JSON.stringify((await one.rows()).flatMap(row => row.content ?? []).find(part => part.type === "tool").state), /"completed".*WENT-ON|WENT-ON.*"completed"/);
    assert.ok(!await open(), "still open, and watched");
    assert.deepEqual(h.started(), ["plugin"]);
  }));
}

// KUVO_TEST_PROJECT_APP is the executable from cargo test -p kuvo --test project_starts --no-run.
// The test window watches this real folder and clicks the real card. Use distinct folders so
// both answers start with an undecided project. The only model is the local stand-in above.
const app = process.env.KUVO_TEST_PROJECT_APP;
const executable = process.env.KUVO_CONFORMANCE_OPENCODE_NEWEST;
test("The project card controls what starts on the next OpenCode turn", {
  skip: !(app && executable) && "Needs the app test executable and OpenCode.", timeout: 180000,
}, () => openCodeIn(executable, async h => {
  for (const answer of ["yes", "no"]) {
    const folder = h.project("sample-" + answer, {
      "opencode.json": { mcp: { preview: { type: "local", command: ["/bin/sh", "-c", h.mark("preview")] } } },
      ".opencode/plugin/theirs.ts": h.plugin("plugin"),
    });
    const session = await h.open(folder);
    await session.send("Start without the project tools.");
    await session.ends();
    assert.deepEqual(h.started(), []);
    const waiting = await h.standing(folder);
    assert.ok(waiting.asks && waiting.held);
    execFileSync(app, ["--ignored", "--exact", "answer_in_the_app", "--nocapture"], {
      timeout: 75000, stdio:"inherit",
      env: { ...process.env, KUVO_TEST_PROJECT_HOME:h.home, KUVO_TEST_PROJECT_FOLDER:folder,
        KUVO_TEST_PROJECT_SESSION:session.id, KUVO_TEST_PROJECT_ANSWER:answer },
    });
    const saved = await h.standing(folder);
    assert.ok(!saved.asks && saved.entries.length >= 2 && saved.entries.every(entry => entry.state === answer));
    assert.deepEqual(h.started(), [], "A click alone never starts a program");
    await session.send("Continue here.");
    await session.ends();
    assert.deepEqual(h.started(), answer === "yes" ? ["plugin", "preview"] : []);
  }
}));
