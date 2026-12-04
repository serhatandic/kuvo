// OpenCode conversations as the app reaches them (`kuvo/sessions`, its asks, and the messages under
// the prefix `location` names), on the pinned OpenCode with a labelled stand-in model. The reference
// box runs them on its engine; the Rust box on the OpenCode agent (on `opencode serve`). Both must give
// the app the same: these cases assert only what it reads.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { after, before, beforeEach, describe, test } from "node:test";
import { startClaudeBridge, stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, launch, localRelay, privateHome, releasedStart, request, scratch, startBox, toldHeader, until, write, yourInstructions } from "./adapter.mjs";
import { feedOf, first, rest, wordsGrow } from "./agent-feed.mjs";
import { STAND_IN, standInModel, standInSettings, opencodePid, opencodeExitDump, keptOpenCode, assertOpenCodeStopped } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const version = "2.2.6";
const headers = { "x-kuvo-from": "app" };
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

describe("OpenCode conversations", { skip }, () => {
  const binary = boxBinary();
  let root, home, work, model, relay, box, listener, engine, worker;
  const script = [];

  before(async () => {
    if (skip) return;
    root = fs.realpathSync(scratch());
    home = path.join(root, "box");
    work = path.join(root, "work");
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const program = path.join(home, "engine", version, process.platform === "win32" ? "opencode.exe" : "opencode");
    fs.mkdirSync(path.dirname(program), { recursive: true });
    // (Windows links only with a privilege: a copy there.)
    if (process.platform === "win32") fs.copyFileSync(fs.realpathSync(pinned), program);
    else fs.symlinkSync(fs.realpathSync(pinned), program);
    model = await standInModel(script);
    write(path.join(home, "config", "opencode", "opencode.json"), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box", "opencode.json"), "{}\n");
    if (process.platform !== "win32") {
      fs.mkdirSync(path.join(home, "bin"), { recursive: true });
      fs.copyFileSync(new URL("../../box/src/keeper/kuvo-wake", import.meta.url), path.join(home, "bin", "kuvo-wake"));
      fs.chmodSync(path.join(home, "bin", "kuvo-wake"), 0o755);
    }
    const plain = { ...isolatedEnv(root), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    // The Rust box as a released one starts (the reference's engine, as its own start gives it).
    const env = binary.typescript || process.platform === "win32" ? plain : releasedStart(home, plain);
    relay = await localRelay();
    if (binary.typescript) {
      // The reference's engine, as its box runs it: the same program, settings and data.
      const reserve = net.createServer();
      await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
      const port = reserve.address().port;
      await new Promise(resolve => reserve.close(resolve));
      const password = "scratch-engine";
      const dirs = Object.fromEntries(["data", "config", "state", "cache"].map(sub => [`XDG_${sub.toUpperCase()}_HOME`, path.join(home, sub)]));
      for (const folder of [...Object.values(dirs), path.join(home, "workspace")]) fs.mkdirSync(folder, { recursive: true });
      worker = launch(program, ["serve", "--port", String(port), "--hostname", "127.0.0.1"],
        { ...env, ...dirs, OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password }, path.join(home, "workspace"));
      engine = { port, password };
      await until(async () => (await request(engine, "GET", "api/session?limit=1").catch(() => null))?.status === 200, "The reference's engine", 30000);
      write(path.join(home, "run", "engine.json"), JSON.stringify({ port, password, pid: worker.child.pid, version }));
    }
    box = process.platform === "win32" && !binary.typescript
      ? await keptOpenCode({ binary, home, env, relay })
      : startBox({ binary, home, env, relay });
    listener = await box.ready();
  });

  after(async () => {
    const pid = home && !binary.typescript ? opencodePid(home) : undefined;
    await box?.stop();
    const exits = root ? opencodeExitDump(root, pid) : "";
    if (home) await stopFixtureHolders(home);
    await worker?.stop?.();
    await relay?.close();
    await model?.close();
    if (process.platform === "win32" && exits) {
      console.log(exits);
      if (!binary.typescript) assertOpenCodeStopped(exits);
    }
    if (root) {
      try { fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }); }
      catch (error) {
        throw new Error(`${error.message}\n${exits}\n${box?.log() ?? ""}`, { cause: error });
      }
    }
  });

  // Each case plays its own steps only.
  beforeEach(() => { script.length = 0; delete script.title; });

  const call = (method, route, body, timeout = 30000) => request(listener, method, route, body, headers, timeout);

  /** A new conversation in the work folder on the stand-in, as the app starts one. */
  async function begin(fields = {}) {
    const started = await call("POST", "kuvo/sessions", { folder: work, model: STAND_IN, ...fields });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    assert.match(id ?? "", /^ses_/, started.text);
    return id;
  }

  /** The prefix the app reads the conversation's messages under. */
  async function prefix(id) {
    // (A conversation just made may not be on the list yet: it says so, and the app asks again.)
    let found;
    await until(async () => (found = await call("GET", `kuvo/sessions/${id}/location`)).status !== 503,
      () => `Its location never answered: ${found?.text}`, 30000, 200);
    assert.equal(found.status, 200, found.text);
    const where = found.json.where ?? found.json.place ?? found.json;
    return JSON.stringify(where).includes("agents") ? "kuvo/agents/" : "";
  }

  async function send(id, words, message = `msg_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`) {
    const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: message, words, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
  }

  async function messages(id) {
    const at = await prefix(id);
    const read = await call("GET", `${at}api/session/${id}/message?limit=50&order=asc`);
    assert.equal(read.status, 200, read.text);
    return read.json.data ?? read.json;
  }

  // (The engine's rows are `{ info, parts }`, the agents' `{ type, content }`: the app reads both.)
  const role = row => row.info?.role ?? row.role ?? row.type;
  const parts = row => row.parts ?? row.content ?? [];
  const said = rows => rows.filter(row => role(row) === "assistant")
    .flatMap(parts).filter(part => part.type === "text").map(part => part.text).join("");
  const tools = rows => rows.flatMap(parts).filter(part => part.type === "tool");

  async function answered(id, words) {
    let rows = [], asks;
    await until(async () => {
      rows = await messages(id);
      asks = (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks;
      return said(rows).includes(words);
    }, () => `It never said "${words}": ${JSON.stringify(rows).slice(-1500)}\nWaiting on: ${JSON.stringify(asks)}\nThe model was asked ${model.requests.length} times.\n${box.log?.() ?? ""}`, 60000, 250);
    return rows;
  }

  const offered = async () => {
    const read = await call("GET", "kuvo/models/offered");
    assert.equal(read.status, 200, read.text);
    return read.json;
  };
  const engineStarted = () => fs.existsSync(path.join(home, "run", "engine.json")) && !binary.typescript;

  test("where OpenCode never ran, the picker offers it as an agent not yet listed, and nothing starts it", {
    timeout: 60000, skip: binary.typescript && "The reference starts OpenCode to list its models.",
  }, async () => {
    const answer = await offered();
    const own = answer.models.filter(model => model.providerID === "opencode-agent");
    assert.deepEqual(own.map(model => [model.id, model.name]), [["default", "OpenCode (its default model)"]]);
    assert.ok(!engineStarted(), "Listing started OpenCode's server.");
    assert.ok(!fs.existsSync(path.join(home, "run", "engine", "catalog.json")), "A list was made from nothing.");
  });

  test("a new conversation's turn streams its words", { timeout: 90000 }, async () => {
    if (!binary.typescript) {
      const old = path.join(home, "config/opencode/opencode.json");
      const before = fs.readFileSync(old, "utf8");
      const changed = await call("PATCH", "kuvo/config", { changes: [
        { path: ["branch_prefix"], value: "kuvo-only/" },
        { path: ["permissions"], value: [{action:"shell", resource:"printf projection-marker", effect:"deny"}] },
        { path: ["mcp","servers","test-off"], value: {type:"local", command:["unused"], disabled:true} },
      ]});
      assert.equal(changed.status, 200, changed.text);
      assert.equal(fs.readFileSync(old, "utf8"), before, "Kuvo's edit must not touch OpenCode yet.");
    }
    script.push({ text: "Hello from the stand-in." });
    const id = await begin();
    await send(id, "Say hello.");
    const rows = await answered(id, "Hello from the stand-in.");
    const user = rows.find(row => role(row) === "user");
    assert.ok(user, "Its message isn't there.");
    if (!binary.typescript) {
      const projected = JSON.parse(fs.readFileSync(path.join(home, "config/opencode/opencode.json"), "utf8"));
      assert.equal(projected.branch_prefix, undefined);
      assert.deepEqual(projected.permissions, [{action:"shell", resource:"printf projection-marker", effect:"deny"}]);
      assert.deepEqual(projected.mcp.servers["test-off"], {type:"local", command:["unused"], disabled:true});
    }

  });

  test("OpenCode sees enabled Kuvo skills and not switched-off skills", {
    timeout: 90000, skip: binary.typescript && "The Rust box refreshes its native server.",
  }, async () => {
    const skills = path.join(home, "config/opencode/skills");
    const enabled = "kuvo-visible-fixture", disabled = "kuvo-hidden-fixture";
    const switchSkill = async (name, on) => {
      const answer = await call("POST", `kuvo/marketplace/skills/${name}/enabled`, {on});
      assert.equal(answer.status, 200, answer.text);
    };
    for (const name of [enabled, disabled])
      write(path.join(skills, name, "SKILL.md"), `---\nname: ${name}\ndescription: Description of ${name}.\n---\nSkill instructions.\n`);
    const turn = async (words, reply) => {
      const before = model.requests.length;
      script.push({text:reply});
      const id = await begin();
      await send(id, words);
      await answered(id, reply);
      await until(async () => (await messages(id)).some(row => row.type === "idle"), "OpenCode's turn didn't end.");
      return JSON.stringify(model.requests.slice(before).find(request => request.tools?.length));
    };
    try {
      await switchSkill(disabled, false);
      const first = await turn("First skill catalog.", "First catalog received.");
      assert.ok(first.includes(enabled), "Enabled skill did not reach OpenCode.");
      assert.ok(!first.includes(disabled), "Disabled skill reached OpenCode.");
      await switchSkill(enabled, false);
      await switchSkill(disabled, true);
      const second = await turn("Second skill catalog.", "Second catalog received.");
      assert.ok(!second.includes(enabled), "Newly disabled skill reached OpenCode.");
      assert.ok(second.includes(disabled), "Newly enabled skill did not reach OpenCode.");
    } finally {
      for (const name of [enabled, disabled]) {
        await switchSkill(name, true);
        fs.rmSync(path.join(skills, name), {recursive:true, force:true});
      }
    }
  });

  test("OpenCode receives Kuvo's subagents and a deleted one no longer appears", {
    timeout: 90000, skip: binary.typescript && "The Rust box owns subagents."
  }, async () => {
    const name = "review-fixture";
    const role = {mode:"subagent",description:"Review the result.",system:"Explain what changed.",model:"codex-cli/gpt-5"};
    const pick = async value => {
      const saved = await call("PATCH","kuvo/config",{changes:[{path:["agents",name],value}]});
      assert.equal(saved.status,200,saved.text);
    };
    const roles = async () => {
      const server = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
      const answer = await request({port:server.port,password:server.password},"GET","api/agent");
      assert.equal(answer.status,200,answer.text);
      return answer.json.data ?? answer.json;
    };
    const turn = async (words, reply) => {
      script.push({text:reply});
      const id = await begin();
      await send(id,words);
      await answered(id,reply);
      await until(async () => (await messages(id)).some(row=>row.type==="idle"), "OpenCode's turn didn't end.");
    };
    await pick(role);
    await turn("Use the settings", "Settings used.");
    const found = (await roles()).find(row=>row.id===name);
    assert.ok(found,JSON.stringify(await roles()));
    assert.equal(found.description,role.description);
    assert.doesNotMatch(JSON.stringify(found.model ?? {}),/codex-cli/);
    await pick(null);
    await turn("Use the changed settings", "Changed settings used.");
    assert.ok(!(await roles()).some(row=>row.id===name));
  });

  test("its words reach the app's feed as the model writes them, while it's still writing", { timeout: 90000 }, async () => {
    script.push({ text: [first, { wait: "opencode-rest" }, rest] });
    const id = await begin();
    const feed = await feedOf(listener, id, `${await prefix(id)}api/event`);
    try {
      await send(id, "Say hello slowly.");
      await wordsGrow(feed, () => model.open("opencode-rest"), { exact: !binary.typescript });
    } finally {
      feed.close();
    }
  });

  test("your instructions for every session are in what its model is asked", { timeout: 90000, skip: binary.typescript && "The Rust box keeps them." }, async () => {
    const remove = yourInstructions(home, "Answer in Turkish, always.");
    try {
      script.push({ text: "Tamam." });
      const id = await begin();
      await send(id, "Say hello in your language.");
      await answered(id, "Tamam.");
      const asked = JSON.stringify(model.requests.filter(request => request.tools?.length).at(-1)?.messages ?? []);
      assert.ok(asked.includes(toldHeader) && asked.includes("Answer in Turkish, always."), asked.slice(0, 2000));
    } finally {
      remove();
    }
  });

  test("once a conversation ran, the picker and its accounts list what OpenCode offered it, and still don't start it", {
    timeout: 60000, skip: binary.typescript && "The reference starts OpenCode to list its models.",
  }, async () => {
    const answer = await offered();
    const listed = answer.models.filter(model => model.side !== "agents").map(model => `${model.providerID}/${model.id}`);
    assert.ok(listed.includes("standin/scripted") && listed.includes("standin/other"), JSON.stringify(listed));
    assert.ok(!answer.models.some(model => model.providerID === "opencode-agent"), "Still offered as not yet listed.");
    // Its accounts too, as an older client lists them.
    const accounts = await call("GET", "api/integration");
    assert.equal(accounts.status, 200, accounts.text);
    assert.ok(accounts.json.data.some(account => account.id === "standin"), accounts.text);
    assert.ok(!engineStarted(), "Listing started OpenCode's server.");
  });

  // 11-29: Kuvo's tools failed for every agent on installs, while boxes started without a released
  // start's environment passed.
  test("its model's call to Kuvo's tools is answered, on a box started as a released one is", {
    timeout: 90000, skip: (binary.typescript || process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    script.push(
      { tools: [{ name: "kuvo-browser_list_wake_ups", args: {} }] },
      { tools: [{ name: "kuvo-browser_integration_list", args: {} }] },
      { text: "Listed them." },
    );
    const id = await begin();
    await send(id, "List my wake-ups.");
    const rows = await answered(id, "Listed them.");
    const listed = tools(rows).find(part => part.name === "kuvo-browser_list_wake_ups");
    const offered = (lastTurn()?.tools ?? []).map(tool => tool.function?.name ?? tool.name);
    assert.equal(listed?.state?.status, "completed", JSON.stringify({ offered, tools: tools(rows) }).slice(0, 2500));
    assert.ok(offered.includes("kuvo-browser_integration_list"), JSON.stringify(offered));
    assert.ok(offered.includes("kuvo-browser_integration_call"), JSON.stringify(offered));
    const integrations = tools(rows).find(part => part.name === "kuvo-browser_integration_list");
    assert.equal(integrations?.state?.status, "completed", JSON.stringify(integrations));
    assert.ok(integrations.state.content?.some(part => part.type === "text" && part.text === "[]"), JSON.stringify(integrations.state));
  });

  test("a command it asks to run waits on the app's asks; Allow Once runs it", { timeout: 90000 }, async () => {
    script.push({ tools: [{ name: "shell", args: { command: "echo made > made.txt", description: "Make a file" } }] }, { text: "Made it." });
    const id = await begin({ approval: "askFirst" });
    await send(id, "Make a file.");
    const ask = await until(async () => {
      const reply = await call("GET", `kuvo/sessions/${id}/asks`);
      assert.equal(reply.status, 200, reply.text);
      return reply.json.asks?.find(each => each.kind === "permission");
    }, "No permission ask for the command.", 60000, 250);
    const reply = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    assert.ok(reply.status < 300, reply.text);
    const rows = await answered(id, "Made it.");
    assert.ok(fs.existsSync(path.join(work, "made.txt")), "The command didn't run.");
    assert.ok(tools(rows).some(part => part.state?.status === "completed"), JSON.stringify(tools(rows)));
  });

  /** The stand-in's last request that came from the conversation (not a title's). */
  const lastTurn = () => model.requests.filter(asked => asked.tools?.length).at(-1);
  const lastUser = asked => asked.messages.filter(message => message.role === "user").at(-1);
  const words = message => typeof message.content === "string" ? message.content
    : (message.content ?? []).map(part => part.text ?? "").join("");

  test("Edit and resend: OpenCode sees only the kept history and the new words", {
    timeout: 120000, skip: binary.typescript,
  }, async () => {
    execFileSync("git", ["-C", work, "init", "-q"], { env: isolatedEnv(root) });
    const file = path.join(work, "edit-undo.txt");
    fs.writeFileSync(file, "before\n");
    const id = await begin();
    script.push({ text: ["Working on original.", { wait: "edit-undo-finish" }, "Original done."] });
    await send(id, "Original editable words", "msg_originalEdit");
    try {
      await answered(id, "Working on original.");
      fs.writeFileSync(file, "after\n");
    } finally { model.open("edit-undo-finish"); }
    const note = path.join(home, "agents/sessions", id, "agent.json");
    await until(() => {
      try { return Array.isArray(JSON.parse(fs.readFileSync(note, "utf8")).snapshots.msg_originalEdit.files); }
      catch { return false; }
    }, "OpenCode's snapshot did not finish.", 30000);
    assert.equal((await messages(id)).find(row => row.id === "msg_originalEdit").canEdit, true);
    script.push({ text: "Replacement done." });
    const response = await call("POST", `kuvo/agents/api/session/${id}/edit-resend`, {
      messageID: "msg_originalEdit", id: "msg_editedOpenCode", text: "Replacement editable words",
    });
    assert.equal(response.status, 200, response.text);
    const rows = await answered(id, "Replacement done.");
    assert.deepEqual(rows.filter(row => role(row) === "user").map(row => row.id), ["msg_editedOpenCode"]);
    assert.equal(fs.readFileSync(file, "utf8"), "before\n");
    const asked = JSON.stringify(lastTurn()?.messages);
    assert.ok(asked.includes("Replacement editable words"), asked);
    assert.ok(!asked.includes("Original editable words"), asked);
  });

  test("its question is the app's card; the answer chosen there is what it hears", { timeout: 90000 }, async () => {
    script.push(
      { tools: [{ name: "question", args: { questions: [{ question: "Which size?", header: "Size", options: [{ label: "Small", description: "A little" }, { label: "Large", description: "A lot" }] }] } }] },
      messages => ({ text: `You chose ${JSON.stringify(messages.at(-1)?.content ?? "").includes("Large") ? "Large" : "nothing"}.` }),
    );
    const id = await begin();
    await send(id, "Ask me a size.");
    const ask = await until(async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks?.find(each => each.kind === "question"),
      "No card for its question.", 60000, 250);
    assert.equal(ask.questions[0].question, "Which size?");
    assert.deepEqual(ask.questions[0].options.map(option => option.label), ["Small", "Large"]);
    const reply = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answers: { [ask.questions[0].key]: "Large" } });
    assert.ok(reply.status < 300, reply.text);
    await answered(id, "You chose Large.");
  });

  test("Stop ends the turn where it is, and the next message is answered", { timeout: 90000 }, async () => {
    script.push({ hang: true }, { text: "Back again." });
    const id = await begin();
    const stopped = model.stopped;
    await send(id, "Take your time.");
    await until(() => lastTurn() && words(lastUser(lastTurn())).includes("Take your time."), "It never asked the model.", 60000, 100);
    const stop = await call("POST", `kuvo/sessions/${id}/stop`, {});
    assert.ok(stop.status < 300, stop.text);
    await until(() => model.stopped > stopped, "The model's request was never stopped.", 30000, 100);
    // (Sent once the turn has ended, as the app shows it stopped: one sent while it stops waits.)
    const at = await prefix(id);
    await until(async () => !((await call("GET", `${at}api/session/active`)).json?.data ?? {})[id], "The turn never ended.", 30000, 100);
    await send(id, "Carry on.");
    await answered(id, "Back again.");
  });

  test("a message sent while it works reaches it before it's done", { timeout: 90000 }, async () => {
    script.push({ wait: "first", text: "First done." }, messages => ({
      text: JSON.stringify(messages).includes("Also this.") ? "Heard both." : "Heard one.",
    }));
    const id = await begin();
    await send(id, "Start.");
    await until(() => lastTurn() && words(lastUser(lastTurn())).includes("Start."), "It never asked the model.", 60000, 100);
    await send(id, "Also this.");
    model.open("first");
    await answered(id, "Heard both.");
  });

  test("a queued message edited in its place goes once, as edited", {
    timeout: 90000, skip: binary.typescript && "Edit in place (queue.edit) came after the TypeScript box was frozen.",
  }, async () => {
    script.push({ wait: "edit", text: "First done." }, { text: "Heard the edit." });
    const id = await begin();
    await send(id, "Start.");
    await until(() => lastTurn() && words(lastUser(lastTurn())).includes("Start."), "It never asked the model.", 60000, 100);
    const queued = await call("POST", `kuvo/sessions/${id}/send`, { id: "msg_openCodeEdit", words: "As first written", delivery: "queue" });
    assert.equal(queued.status, 200, queued.text);
    const saved = await call("POST", `kuvo/sessions/${id}/queue/msg_openCodeEdit/edit`, { words: "As edited in place", revision: 0 });
    assert.equal(saved.status, 200, saved.text);
    assert.equal(saved.json.edited.revision, 1);
    model.open("edit");
    await answered(id, "Heard the edit.");
    const asked = JSON.stringify(model.requests.map(request => request.messages));
    assert.ok(asked.includes("As edited in place"), "The edit never reached the model.");
    assert.ok(!asked.includes("As first written"), "It went as first written too.");
  });

  test("a letter to OpenCode reaches it at its next step, without stopping the one it's on", {
    timeout: 90000, skip: binary.typescript && "The reference delivers it the same way but doesn't say how (no delivery in its answer), and it's frozen.",
  }, async () => {
    script.push({ wait: "letter", text: "Still working." }, messages => ({
      text: JSON.stringify(messages).includes("A letter now.") ? "Heard letter." : "Missing letter.",
    }));
    const lead = await begin({ title: "Lead" });
    const id = await begin({ title: "Target" });
    const stopped = model.stopped;
    await send(id, "Stay working.");
    await until(() => lastTurn() && words(lastUser(lastTurn())).includes("Stay working."), "It never asked the model.", 60000);
    const letter = await call("POST", "kuvo/agent-tools", { name: "send_message", session: lead, arguments: { to: id, text: "A letter now." } });
    assert.equal(letter.status, 200, letter.text);
    assert.equal(letter.json.delivery, "steered", letter.text);
    model.open("letter");
    const rows = await answered(id, "Heard letter.");
    assert.ok(said(rows).includes("Still working."), "The step it was on was cut off.");
    assert.equal(model.stopped, stopped);
  });

  test("a next-step steer to OpenCode is delivered when its tool finishes, not at the end of its turn", {
    timeout: 90000, skip: binary.typescript && "The Rust box now handles the ACP tool boundary.",
  }, async () => {
    const afterTool = messages => JSON.stringify(messages).includes("Next step message.")
      ? { text: "Heard next step." } : { hang: true };
    script.push({ wait: "tool-step", tools: [{ name: "shell", args: { command: "echo done", description: "Print done" } }] }, afterTool, afterTool);
    const id = await begin({ approval: "askFirst" });
    await send(id, "Run first tool.");
    await until(() => lastTurn() && words(lastUser(lastTurn())).includes("Run first tool."), "It never asked the model.", 60000);
    await send(id, "Next step message.");
    assert.ok(!model.requests.some(asked => JSON.stringify(asked.messages).includes("Next step message.")), "Sent before the boundary");
    model.open("tool-step");
    const ask = await until(async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks?.find(each => each.kind === "permission"), "No tool permission ask");
    const allow = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    assert.ok(allow.status < 300, allow.text);
    await until(async () => tools(await messages(id)).some(part => part.state?.status === "completed"), "The tool didn't finish.");
    await answered(id, "Heard next step.");
  });

  test("another model picked goes with its next turn, with its effort", { timeout: 90000 }, async () => {
    script.push({ text: "On the first." }, { text: "On the other." });
    const id = await begin();
    await send(id, "One.");
    await answered(id, "On the first.");
    const at = await prefix(id);
    const picked = await call("POST", `${at}api/session/${id}/model`, { model: { providerID: STAND_IN.providerID, id: "other" } });
    assert.ok(picked.status < 300, picked.text);
    await send(id, "Two.");
    await answered(id, "On the other.");
    assert.equal(lastTurn().model, "other");
  });

  test("Custom Auto runs OpenCode's chosen native model while keeping the portable Auto selection",{timeout:120000},async()=>{
    const bridge=binary.typescript?await startClaudeBridge(binary,home,{...isolatedEnv(root),KUVO_SANDBOX:"off",OPENCODE_DISABLE_MODELS_FETCH:"1"},{engine}):undefined;
    try{
    // Once its actual provider-qualified catalog has been read, Auto must skip a model absent there.
    script.push({text:"Catalog ready."});const warm=await begin();await send(warm,"Warm OpenCode's catalog.");await answered(warm,"Catalog ready.");
    await until(async()=>(await offered()).models.some(model=>model.providerID===STAND_IN.providerID&&model.id==="other"),"OpenCode's catalog was not ready.",30000);
    const route="kuvo/agents/api/kuvo/auto";
    const kept=await call("GET",route);assert.equal(kept.status,200,kept.text);
    const list=kept.json.data.lists[0];const entries=[{providerID:STAND_IN.providerID,modelID:"not-a-listed-model"},{providerID:STAND_IN.providerID,modelID:"other"},{providerID:STAND_IN.providerID,modelID:"scripted"}];
    const set=await call("PUT",route+"/"+list.id,{revision:list.revision,entries});assert.equal(set.status,200,set.text);
    script.push({text:"OpenCode ran the chosen Auto model."});
    const started=await call("POST","kuvo/sessions",{folder:work,model:{providerID:"auto",id:list.id}});assert.equal(started.status,200,started.text);
    const id=started.json.session??started.json.info?.id??started.json.id;assert.match(id??"",/^ses_/);
    try{
      await send(id,"Use Custom Auto on OpenCode.");const rows=await answered(id,"OpenCode ran the chosen Auto model.");assert.equal(lastTurn().model,"other");
      assert.equal(rows.filter(row=>role(row)==="user").length,1);
      assert.ok(!rows.some(row=>row.type==="synthetic"&&row.text?.includes("not-a-listed-model")),JSON.stringify(rows));
      const at=await prefix(id),read=await call("GET",`${at}api/session/${id}?context=0`);assert.equal(read.status,200,read.text);assert.deepEqual((read.json.data??read.json).model,{providerID:"auto",id:list.id});
    }finally{
      const current=(await call("GET",route)).json.data.lists.find(each=>each.id===list.id);
      const reset=await call("PUT",route+"/"+list.id,{revision:current.revision,entries:list.entries});assert.equal(reset.status,200,reset.text);
    }
    }finally{await bridge?.stop();}
  });

  test("a picture sent goes to the model as a picture", { timeout: 90000 }, async () => {
    script.push({ text: "Nice picture." });
    const id = await begin();
    const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    const sent = await call("POST", `kuvo/sessions/${id}/send`, {
      id: `msg_${Date.now().toString(36)}pic`, words: "Look.", delivery: "steer",
      files: [{ uri: `data:image/png;base64,${pixel}`, name: "pixel.png" }],
    });
    assert.equal(sent.status, 200, sent.text);
    await answered(id, "Nice picture.");
    const parts = lastUser(lastTurn()).content;
    assert.ok(Array.isArray(parts) && parts.some(part => part.type === "image_url"), JSON.stringify(parts).slice(0, 400));
  });

  test("/compact summarizes the conversation with its model, and it goes on after", { timeout: 90000 }, async () => {
    // (Its summary requests, however many it makes, answered as such: the reply to "Go on." is "After.")
    const answer = messages => ({ text: JSON.stringify(messages.at(-1) ?? "").includes("Go on.") ? "After." : "The summary." });
    script.push({ text: "Before." }, answer, answer, answer, answer);
    const id = await begin();
    await send(id, "Before.");
    await answered(id, "Before.");
    const asked = model.requests.length;
    await send(id, "/compact");
    await until(() => model.requests.slice(asked).some(each => JSON.stringify(each.messages).toLowerCase().includes("summar")),
      "Its model was never asked for a summary.", 60000, 200);
    await send(id, "Go on.");
    await answered(id, "After.");
  });

  test("a subagent it starts runs, and its work shows on its step", { timeout: 90000 }, async () => {
    script.push(
      { tools: [{ name: "subagent", args: { agent: "general", description: "Look around", prompt: "Say what you see." } }] },
      { text: "I see a folder." },
      { text: "The subagent saw a folder." },
    );
    const id = await begin();
    await send(id, "Use a subagent.");
    const rows = await answered(id, "The subagent saw a folder.");
    const step = tools(rows).find(part => /subagent|task/.test(part.tool ?? part.name ?? ""));
    assert.ok(step, JSON.stringify(tools(rows)).slice(0, 800));
    assert.equal(step.state?.status, "completed");
    const child = step.state?.metadata?.sessionID ?? step.state?.metadata?.sessionId ?? step.metadata?.sessionID ?? step.metadata?.sessionId;
    assert.ok(child && child !== id, JSON.stringify(step));
    const childRows = await answered(child, "I see a folder.");
    assert.match(said(childRows), /I see a folder/);
    assert.doesNotMatch(said(rows), /I see a folder/);
  });

  // OpenCode has one MCP server key and supplies the native child session ID.
  // Unlike a per-conversation key, this must match the child's own live block.
  test("a native OpenCode subagent reads and changes the parent queue with its approval", {
    timeout:90000, skip: binary.typescript && "Rust native tool relay."
  }, async () => {
    const id = await begin({approval:"askFirst"});
    const made = await call("POST","kuvo/work-queue/items",{owner:id,title:"Parent queue work",operation:"opencode-child-queue"});
    assert.equal(made.status,200,made.text);
    const item = made.json.item.id;
    script.push(
      {tools:[{name:"subagent",args:{agent:"general",description:"Update queue",prompt:"Read and update the queue."}}]},
      {tools:[{name:"kuvo-browser_queue_show",args:{item}}]},
      {tools:[{name:"kuvo-browser_queue_update",args:{item,note:"From OpenCode child"}}]},
      {text:"Child finished."},
      {text:"Parent finished."},
    );
    await send(id,"Delegate queue work.");
    let parentRows, childRows, pending;
    const permission = await until(async()=>{
      const result = await call("GET",`kuvo/agents/api/session/${id}/permission`);
      pending = result.json?.data;
      parentRows = await messages(id);
      const child = tools(parentRows).find(part=>part.name==="subagent")?.state?.metadata?.sessionID;
      if (child) childRows = await messages(child);
      return pending?.find(row=>row.action==="kuvo-browser_queue_update");
    },()=>["The child did not ask the parent.",JSON.stringify({parentRows,childRows,pending}).slice(-6000),box.log()].join("\n"),30000);
    assert.deepEqual((await call("GET","kuvo/work-queue/items/"+item)).json.item.notes,[]);
    const reply = await call("POST",`kuvo/agents/api/session/${id}/permission/${permission.id}/reply`,{decision:"once"});
    assert.equal(reply.status,200,reply.text);
    const rows = await answered(id,"Parent finished.");
    const child = tools(rows).find(part=>part.name==="subagent")?.state?.metadata?.sessionID;
    assert.ok(child,JSON.stringify(tools(rows)));
    childRows = await messages(child);
    const read = tools(childRows).find(part=>part.name==="kuvo-browser_queue_show");
    assert.equal(read?.state?.status,"completed",JSON.stringify(read));
    assert.match(JSON.stringify(read.state),/Parent queue work/);
    const changed = (await call("GET","kuvo/work-queue/items/"+item)).json.item;
    assert.equal(changed.notes.at(-1).text,"From OpenCode child");
    assert.equal(changed.notes.at(-1).by.session,id);
  });

  test("Stop reaches an OpenCode child's native turn while its parent can continue",{timeout:120000},async()=>{
    const before=model.stopped;script.push({tools:[{name:"subagent",args:{agent:"general",description:"Look around",prompt:"Wait here."}}]},{hang:true},{text:"I continued after the child."});
    const id=await begin();
    let ended=false;
    try {
    await send(id,"Start a child and wait.");
    let lastList;
    const child=await until(async()=>{const list=await call("GET","kuvo/sessions/list");lastList=list.json;return Object.entries(list.json.sessions??{}).find(([,row])=>row.parent===id&&(binary.typescript||row.running))?.[0];},()=>["The active child was not on the list.",JSON.stringify({at:lastList?.at,pending:lastList?.pending,listed:Object.keys(lastList?.sessions??{}).length,parent:lastList?.sessions?.[id],children:Object.entries(lastList?.sessions??{}).filter(([,row])=>row.parent),modelRequests:model.requests.length,stopped:model.stopped}),box.log()].join("\n"),30000);
    await until(()=>model.requests.some(asked=>asked.tools?.length&&JSON.stringify(asked.messages).includes("Wait here.")),"The child's native request never arrived",30000);
    const listed=await call("GET","kuvo/sessions/list");
    assert.deepEqual(Object.entries(listed.json.sessions).filter(([,row])=>row.parent===id).map(([key])=>key),[child]);
    const stop=await call("POST",`kuvo/sessions/${child}/stop`);assert.equal(stop.status,200,stop.text);
    await until(()=>model.stopped>before,"The native child's request wasn't interrupted",30000);
    await answered(id,"I continued after the child.");
    const rows=await messages(child);if(!binary.typescript)assert.equal(rows.at(-1).outcome,"interrupted");
    ended=true;
    } catch(error) {
      // Only fixture data; never include the native server's credentials.
      const direct=await call("GET",`kuvo/agents/api/session/${id}/message?order=asc&limit=30`,undefined,2000).then(reply=>reply.json).catch(failure=>({error:failure.message}));
      let native;
      if(!binary.typescript) try {
        const record=JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
        const auth="Basic "+Buffer.from("opencode:"+record.password).toString("base64");
        const read=route=>fetch(`http://127.0.0.1:${record.port}/${route}`,{headers:{authorization:auth},signal:AbortSignal.timeout(2000)}).then(reply=>reply.json());
        native={children:await read(`api/session?parentID=${id}`),messages:await read(`api/session/${id}/message?order=asc&limit=30`)};
      } catch(failure) { native={error:failure.message}; }
      throw new Error(`${error.message}\nPortable parent: ${JSON.stringify(direct).slice(0,6000)}\nNative parent: ${JSON.stringify(native??null).slice(0,6000)}`,{cause:error});
    } finally {
      if(!ended) await call("POST",`kuvo/sessions/${id}/stop`,undefined,5000).catch(()=>{});
    }
  });

  test("its wake-ups are its own: set by its tools or from the app, and Wake Up Now reaches it", { timeout: 90000 }, async () => {
    script.push({ text: "Ready." });
    const id = await begin();
    await send(id, "Get ready.");
    await answered(id, "Ready.");
    const made = await call("POST", "kuvo/agent-tools", { name: "schedule_wake_up", arguments: { when: "+2h", note: "Look again." }, session: id });
    assert.equal(made.status, 200, made.text);
    assert.equal(made.json.isError, false, made.json.text);
    assert.match(made.json.text, /^Scheduled /);
    const added = await call("POST", `kuvo/wakes/${id}`, { due: Math.floor(Date.now() / 1000) + 3 * 3600, note: "From the app." });
    assert.equal(added.status, 200, added.text);
    const listed = (await call("GET", `kuvo/wakes/${id}`)).json;
    assert.deepEqual(listed.wakes.map(wake => wake.note), ["Look again.", "From the app."]);
    // (Kept as a coding agent's, so its round never starts OpenCode's server.)
    if (!binary.typescript) {
      assert.equal(fs.readFileSync(path.join(home, "wakes", id, "via"), "utf8").trim(), "bridge");
    }
    script.push({ text: "Woke up." });
    const now = await call("POST", `kuvo/wakes/${id}/now`, { wake: listed.wakes[0].id });
    assert.equal(now.status, 200, now.text);
    await answered(id, "Woke up.");
    assert.ok(JSON.stringify(model.requests.at(-1).messages).includes("Look again."), "It didn't hear its note.");
    assert.ok(!engineStarted(), "Its wake-ups started OpenCode's server.");
  });

  test("its usage is counted once", { timeout: 120000 }, async () => {
    // (Insights' totals over the last week, once it read what changed.)
    const totals = async () => {
      await call("POST", "kuvo/agents/api/kuvo/insights/refresh", {});
      const read = await until(async () => {
        const answer = await call("GET", "kuvo/agents/api/kuvo/insights?period=7");
        return answer.status === 200 && answer.json?.data && !answer.json.data.scanning && answer.json.data;
      }, "Insights never finished reading.", 60000, 500);
      return read.totals;
    };
    // (Once what earlier cases ran is all counted: two readings alike.)
    let before = await totals();
    await until(async () => {
      await new Promise(resolve => setTimeout(resolve, 1500));
      const again = await totals();
      const same = JSON.stringify(again) === JSON.stringify(before);
      before = again;
      return same;
    }, "Insights kept changing.", 30000, 0);
    script.push({ text: "Counted." });
    const id = await begin();
    await send(id, "Count me.");
    await answered(id, "Counted.");
    // (OpenCode keeps its turns; the agent's own record of them isn't counted again.)
    const grew = field => (after[field] ?? 0) - (before[field] ?? 0);
    const after = await until(async () => {
      const read = await totals();
      return read.calls > (before.calls ?? 0) && read;
    }, "Its turn was never counted.", 30000, 1000);
    assert.deepEqual({ sessions: grew("sessions"), calls: grew("calls"), input: grew("input"), output: grew("output") },
      { sessions: 1, calls: 1, input: 100, output: 10 }, JSON.stringify({ before, after }));
  });

  test("it's titled as OpenCode titles it, and its turn's tokens are what the model said", { timeout: 90000 }, async () => {
    const before = model.requests.length;
    script.push({ text: "Titled." });
    const id = await begin();
    await send(id, "Name this.");
    const rows = await answered(id, "Titled.");
    const reply = rows.filter(row => role(row) === "assistant").at(-1);
    const tokens = reply.info?.tokens ?? reply.tokens;
    assert.deepEqual({ input: tokens?.input, output: tokens?.output }, { input: 100, output: 10 }, JSON.stringify(reply).slice(0, 800));
    const at = await prefix(id);
    let latest;
    const titled = await until(async () => {
      const read = await call("GET", `${at}api/session/${id}`);
      const session = read.json?.data ?? read.json;
      latest = { status: read.status, title: session?.title ?? null, id: session?.id };
      return session?.title === "Scripted title" && session;
    }, () => `Never titled: ${JSON.stringify(latest)}\nModel requests for this case: ${JSON.stringify(model.requests.slice(before).map(asked=>({model:asked.model,tools:asked.tools?.length??0,roles:asked.messages?.map(message=>message.role)})))}\n${box.log()}`, 30000, 500);
    assert.equal(titled.title, "Scripted title");
  });

  test("a title OpenCode gives after its turn ended is the conversation's", { timeout: 90000 }, async () => {
    // (As on a slower computer: its title comes once the turn is over.)
    script.title = { text: "Late title", wait: "title" };
    script.push({ text: "Answered first." });
    const id = await begin();
    await send(id, "Name this later.");
    await answered(id, "Answered first.");
    const at = await prefix(id);
    const before = await call("GET", `${at}api/session/${id}`);
    assert.notEqual((before.json?.data ?? before.json)?.title, "Late title");
    model.open("title");
    let last = "";
    const titled = await until(async () => {
      const read = await call("GET", `${at}api/session/${id}`);
      last = read.text;
      const session = read.json?.data ?? read.json;
      return session?.title === "Late title" && session;
    }, () => `Never titled: ${last.slice(0, 600)}`, 30000, 500);
    assert.equal(titled.title, "Late title");
  });

  // COMPAT(0.7 engine-passthrough): a released Mac sends its prompt raw, under `api/…`, its
  // attachments inline; the box keeps them as files and passes the prompt on to OpenCode's server.
  test("a released Mac's raw prompt keeps its inline attachments as files, and is sent once", { timeout: 90000 }, async () => {
    script.push({ text: "Read them." });
    const mac = { "x-kuvo-from": "mac", "x-opencode-directory": encodeURIComponent(work) };
    const made = await request(listener, "POST", "api/session",
      { title: "Raw", location: { directory: work }, agent: "build", model: STAND_IN }, mac, 30000);
    assert.equal(made.status, 200, made.text);
    const session = (made.json.data ?? made.json).id;
    assert.match(session ?? "", /^ses_/, made.text);
    const files = [
      { name: "data.json", uri: "data:application/json;base64,e30=" },
      { name: "diagram.png", uri: "data:image/png;base64,cGljdHVyZQ==" },
    ];
    const prompt = { id: "msg_rawAttachments", text: "Check these", files };
    const result = await request(listener, "POST", `api/session/${session}/prompt`, prompt, mac, 30000);
    assert.equal(result.status, 200, result.text);
    // Kept as files of the conversation's own, as they came.
    const kept = path.join(home, "attachments", session);
    const saved = fs.readdirSync(kept, { recursive: true }).map(name => path.join(kept, name))
      .filter(file => fs.statSync(file).isFile()).sort((a, b) => path.basename(a).localeCompare(path.basename(b)));
    assert.deepEqual(saved.map(file => path.basename(file)), ["data.json", "diagram.png"]);
    assert.deepEqual(saved.map(file => fs.readFileSync(file, "utf8")), ["{}", "picture"]);
    // The model read the words, with where the files are.
    const reads = () => model.requests.find(each => JSON.stringify(each.messages ?? []).includes("Check these"));
    const asked = await until(reads, "The model never read it.", 30000, 200).catch(async error => {
      const there = await request(listener, "GET", `api/session/${session}/message?limit=50&order=asc`, undefined, mac);
      throw new Error(`${error.message} It answered ${result.text.slice(0, 800)}\nOpenCode keeps: ${there.text.slice(0, 2000)}`);
    });
    for (const file of saved) assert.ok(JSON.stringify(asked.messages).includes(JSON.stringify(file).slice(1, -1)), file);
    // The same message again isn't a second one.
    const again = await request(listener, "POST", `api/session/${session}/prompt`, prompt, mac, 30000);
    assert.deepEqual([again.status, again.json], [result.status, result.json]);
    const read = await request(listener, "GET", `api/session/${session}/message?limit=50&order=asc`, undefined, mac, 30000);
    assert.equal(read.status, 200, read.text);
    const users = (read.json.data ?? read.json).filter(row => role(row) === "user");
    assert.equal(users.length, 1, read.text.slice(0, 1500));
    // (Kept once, too.)
    assert.equal(fs.readdirSync(kept, { recursive: true }).filter(name => fs.statSync(path.join(kept, name)).isFile()).length, 2);
  });
});

test("a Rust keeper keeps an OpenCode Auto parent and its live native child through replacement",{timeout:150000,skip:boxBinary().typescript?"Rust-to-Rust recovery only.":skip},async()=>{
 const binary=boxBinary(),root=fs.realpathSync(scratch()),home=path.join(root,"box"),work=path.join(root,"work"),script=[
  {tools:[{name:"subagent",args:{agent:"general",description:"Look around",prompt:"Wait in the child."}}]},
  {wait:"child-after-replacement",text:"The child saw a folder."},
  {text:"The parent heard the child."},
 ];
 const relay=await localRelay(),model=await standInModel(script);let keeper,server,failure;const residents=[];
 const {boxCommand}=await import("./adapter.mjs");const {twoReleases,keptListener,stopPids,transcript,texts}=await import("./claude.mjs");
 try{
  privateHome(home);fs.mkdirSync(work,{recursive:true});write(path.join(home,"folder-version.json"),'{"version":23}\n');
  const program=path.join(home,"engine",version,process.platform==="win32"?"opencode.exe":"opencode");fs.mkdirSync(path.dirname(program),{recursive:true});
  if(process.platform==="win32")fs.copyFileSync(fs.realpathSync(pinned),program);else fs.symlinkSync(fs.realpathSync(pinned),program);
  write(path.join(home,"config/opencode/opencode.json"),JSON.stringify(standInSettings(model.url)));write(path.join(home,"box/opencode.json"),"{}\n");
  write(path.join(home,"agents/auto.json"),JSON.stringify({lists:[{id:"work",name:"Work",entries:[{providerID:STAND_IN.providerID,modelID:STAND_IN.id}]}],limits:[]}));
  const env={...isolatedEnv(root),KUVO_SANDBOX:"off",OPENCODE_DISABLE_MODELS_FETCH:"1"};
  const {old,next,control}=twoReleases(binary,home,env,relay);
  try{
   await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);const first=await keptListener(home,keeper);residents.push(first.pid);
   const create=await request(first,"POST","kuvo/sessions",{folder:work,model:{providerID:"auto",id:"work"}},headers,45000);assert.equal(create.status,200,create.text);const parent=create.json.session??create.json.id??create.json.info?.id;assert.match(parent??"",/^ses_/);
   const route=id=>`kuvo/agents/api/session/${id}`;
   const sent=await request(first,"POST",route(parent)+"/prompt",{id:"msg_opencodeHeldChild",text:"Start a child and wait."},headers,45000);assert.equal(sent.status,200,sent.text);
   let lastList;
   const child=await until(async()=>{const list=await request(first,"GET","kuvo/sessions/list",undefined,headers);lastList=list.json;return Object.entries(list.json.sessions??{}).find(([,row])=>row.parent===parent&&row.running)?.[0];},()=>["The live child never appeared before replacement.",JSON.stringify({at:lastList?.at,pending:lastList?.pending,listed:Object.keys(lastList?.sessions??{}).length,parent:lastList?.sessions?.[parent],children:Object.entries(lastList?.sessions??{}).filter(([,row])=>row.parent),modelRequests:model.requests.length,stopped:model.stopped}),keeper.log()].join("\n"),30000);
   await until(()=>model.requests.some(asked=>asked.tools?.length&&JSON.stringify(asked.messages).includes("Wait in the child.")),()=>keeper.log(),30000);
   await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
   await until(async()=>{const list=await request(second,"GET","kuvo/sessions/list",undefined,headers);return list.json.sessions?.[child]?.parent===parent&&list.json.sessions?.[child]?.running&&list.json.sessions?.[parent]?.running;},()=>["The same child wasn't taken up.",keeper.log()].join("\n"),30000);
   model.open("child-after-replacement");
   const childRows=await until(async()=>{const rows=await transcript(second,route(child));return rows.at(-1)?.type==="idle"&&rows;},()=>keeper.log(),30000);
   const parentRows=await until(async()=>{const rows=await transcript(second,route(parent));return rows.at(-1)?.type==="idle"&&rows;},()=>keeper.log(),30000);
   assert.equal(childRows.at(-1).outcome,"succeeded",JSON.stringify(childRows));assert.equal(parentRows.at(-1).outcome,"succeeded",JSON.stringify(parentRows));
   assert.deepEqual(texts(childRows),["The child saw a folder."]);assert.deepEqual(texts(parentRows),["The parent heard the child."]);
   for(const rows of [childRows,parentRows]){assert.equal(rows.filter(row=>row.type==="user").length,1);assert.equal(rows.filter(row=>row.type==="idle").length,1);}
   assert.ok(parentRows.some(row=>row.content?.some(part=>part.state?.metadata?.sessionID===child)));assert.equal(model.stopped,0);assert.equal(model.requests.filter(asked=>asked.tools?.length).length,3);
   const saved=JSON.parse(fs.readFileSync(path.join(home,"agents/sessions",parent,"session.json"),"utf8"));assert.equal(saved.model.providerID,"auto");
  }finally{
   // Let the actual keeper finish its normal shutdown, not a Windows TerminateProcess crash.
   model.open("child-after-replacement");server=opencodePid(home);
   await control(["off"]);
   if(keeper) await until(()=>keeper.child.exitCode!==null||keeper.child.signalCode!==null,()=>"Keeper did not stop its resident: "+keeper.log(),30000);
  }
 }catch(error){failure=error;throw error;}
 finally{
  await keeper?.stop();await stopPids(residents);if(server)await stopPids([server]);await stopFixtureHolders(home);await relay.close();await model.close();
  const exits=opencodeExitDump(root,server);
  try{assertOpenCodeStopped(exits);fs.rmSync(root,{recursive:true,force:true,maxRetries:5});}
  catch(error){throw new Error(`${failure?.message??""}\nCleanup: ${error.message}\n${exits}\n${keeper?.log()??""}`,{cause:failure??error});}
 }
});
