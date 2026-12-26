// OpenCode conversations as the app reaches them (`kuvo/sessions`, its asks, and the messages under
// the prefix `location` names), on the pinned OpenCode with a labelled stand-in model. The box runs
// them on the OpenCode agent (on `opencode serve`); these cases assert only what the app reads.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { after, before, beforeEach, describe, test } from "node:test";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { boxBinary, isolatedEnv, localRelay, privateHome, releasedStart, request, scratch, startBox, toldHeader, until, write, yourInstructions } from "./adapter.mjs";
import { openApp } from "./app-settings.mjs";
import { saveSettings, settingsOf } from "./settings-store.mjs";
import { feedOf, first, rest, wordsGrow } from "./agent-feed.mjs";
import { installOpenCode, openCodeEnv, openCodeConfig, STAND_IN, standInModel, standInSettings, opencodePid, opencodeExitDump, keptOpenCode, assertOpenCodeStopped } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const headers = { "x-kuvo-from": "app" };
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

describe("OpenCode conversations", { skip }, () => {
  const binary = boxBinary();
  let root, home, work, model, relay, box, listener, nativeVersion;
  const script = [];

  before(async () => {
    if (skip) return;
    root = fs.realpathSync(scratch());
    home = path.join(root, "box");
    work = path.join(root, "work");
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const program = installOpenCode(root, home, pinned);
    model = await standInModel(script);
    write(openCodeConfig(root), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box", "opencode.json"), "{}\n");
    const plain = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    nativeVersion = execFileSync(program, ["--version"], { env: plain, cwd: root, encoding: "utf8" }).trim();
    // The box as a released one starts.
    const env = process.platform === "win32" ? plain : releasedStart(home, plain);
    relay = await localRelay();
    box = process.platform === "win32"
      ? await keptOpenCode({ binary, home, env, relay })
      : startBox({ binary, home, env, relay });
    listener = await box.ready();
  });

  after(async () => {
    const pid = home ? opencodePid(home) : undefined;
    await box?.stop();
    const exits = root ? opencodeExitDump(root, pid) : "";
    if (home) await stopFixtureHolders(home);
    await relay?.close();
    await model?.close();
    if (process.platform === "win32" && exits) {
      console.log(exits);
      assertOpenCodeStopped(exits);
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
  const engineStarted = () => fs.existsSync(path.join(home, "run", "engine.json"));

  test("where OpenCode never ran, the picker offers it as an agent not yet listed, and nothing starts it", {
    timeout: 60000,
  }, async () => {
    const answer = await offered();
    const own = answer.models.filter(model => model.providerID === "opencode-agent");
    assert.deepEqual(own.map(model => [model.id, model.name]), [["default", "OpenCode (its default model)"]]);
    assert.ok(!engineStarted(), "Listing started OpenCode's server.");
    assert.ok(!fs.existsSync(path.join(home, "run", "engine", "catalog.json")), "A list was made from nothing.");
  });

  test("a new conversation's turn streams its words", { timeout: 90000 }, async () => {
    const old = openCodeConfig(root);
    const before = fs.readFileSync(old, "utf8");
    const changed = await call("PATCH", "kuvo/config", { changes: [
      { path: ["branch_prefix"], value: "kuvo-only/" },
      { path: ["permissions"], value: [{action:"shell", resource:"printf projection-marker", effect:"deny"}] },
      { path: ["mcp","servers","test-off"], value: {type:"local", command:["unused"], disabled:true} },
    ]});
    assert.equal(changed.status, 200, changed.text);
    assert.equal(fs.readFileSync(old, "utf8"), before, "Kuvo's edit must not touch OpenCode yet.");
    // Retain the native file to check that even launch cannot write it.
    write(path.join(root, "native-config-before.json"), before);
    script.push({ text: "Hello from the stand-in." });
    const id = await begin();
    await send(id, "Say hello.");
    const rows = await answered(id, "Hello from the stand-in.");
    const running = JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
    assert.equal(running.version, nativeVersion.replace("opencode v", ""));
    assert.ok(!fs.existsSync(path.join(home, "engine")), "A native install must not need a pinned copy.");
    assert.ok(fs.existsSync(path.join(home, "run/agents/programs/opencode")), "OpenCode should use the common program store.");
    const user = rows.find(row => role(row) === "user");
    assert.ok(user, "Its message isn't there.");
    const projected = JSON.parse(fs.readFileSync(path.join(home, "config/opencode/opencode.json"), "utf8"));
    assert.equal(fs.readFileSync(openCodeConfig(root), "utf8"), fs.readFileSync(path.join(root, "native-config-before.json"), "utf8"), "Launching Kuvo must not modify native settings.");
    assert.equal(projected.branch_prefix, undefined);
    assert.deepEqual(projected.permissions, [{action:"shell", resource:"printf projection-marker", effect:"deny"}]);
    assert.deepEqual(projected.mcp.servers["test-off"], {type:"local", command:["unused"], disabled:true});

  });

  test("OpenCode sees enabled Kuvo skills and not switched-off skills", {
    timeout: 90000,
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
    timeout: 90000
  }, async () => {
    const name = "review-fixture";
    const role = {mode:"subagent",description:"Review the result.",system:"Explain what changed.",model:"codex-cli/gpt-5"};
    const pick = async value => {
      const saved = await call("PATCH","kuvo/config",{changes:[{path:["agents",name],value}]});
      assert.equal(saved.status,200,saved.text);
    };
    const roles = async () => {
      const server = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
      // On 2.4.4 a cold location's agent inventory is not initialized.
      // Query the conversation's already initialized location (not the
      // server's unrelated default workspace).
      const answer = await request({port:server.port,password:server.password},"GET","api/agent",undefined,
        {"x-opencode-directory":encodeURIComponent(work)});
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
      await wordsGrow(feed, () => model.open("opencode-rest"), { exact: true });
    } finally {
      feed.close();
    }
  });

  test("your instructions for every session are in what its model is asked", { timeout: 90000 }, async () => {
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
    timeout: 60000,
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
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    script.push(
      { tools: [{ name: "kuvo_queue_list", args: {} }] },
      { tools: [{ name: "kuvo_integration_list", args: {} }] },
      { text: "Listed them." },
    );
    const id = await begin();
    await send(id, "List my items.");
    const rows = await answered(id, "Listed them.");
    const listed = tools(rows).find(part => part.name === "kuvo_queue_list");
    const offered = (lastTurn()?.tools ?? []).map(tool => tool.function?.name ?? tool.name);
    assert.equal(listed?.state?.status, "completed", JSON.stringify({ offered, tools: tools(rows) }).slice(0, 2500));
    assert.ok(offered.includes("kuvo_integration_list"), JSON.stringify(offered));
    assert.ok(offered.includes("kuvo_integration_call"), JSON.stringify(offered));
    const integrations = tools(rows).find(part => part.name === "kuvo_integration_list");
    assert.equal(integrations?.state?.status, "completed", JSON.stringify(integrations));
    assert.ok(integrations.state.content?.some(part => part.type === "text" && part.text === "[]"), JSON.stringify(integrations.state));
  });

  // Kuvo lists a few of its tools (each listed definition goes with every step); find_tools
  // describes the rest and call_tool runs one. OpenCode refuses a name it wasn't given.
  test("its model finds a tool of Kuvo's that isn't listed and runs it through call_tool", {
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    script.push(
      { tools: [{ name: "kuvo_queue_labels", args: { add: "Direct" } }] },
      { tools: [{ name: "kuvo_find_tools", args: { query: "queue_labels" } }] },
      { tools: [{ name: "kuvo_call_tool", args: { name: "queue_labels", arguments: { add: "Finder" } } }] },
      { text: "Added it." },
    );
    const id = await begin();
    await send(id, "Add a label.");
    // (A Work Queue change asks first in a conversation that asks first.)
    const allowing = setInterval(async () => {
      const asks = (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
      for (const ask of asks.filter(each => each.kind === "permission")) await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    }, 250);
    let rows;
    try { rows = await answered(id, "Added it."); } finally { clearInterval(allowing); }
    const offered = (lastTurn()?.tools ?? []).map(tool => tool.function?.name ?? tool.name);
    for (const name of ["kuvo_find_tools", "kuvo_call_tool", "kuvo_queue_show", "kuvo_queue_update", "kuvo_run_in_background"]) assert.ok(offered.includes(name), JSON.stringify(offered));
    // (A plain session's are those of any agent: no bot's tools either.)
    for (const name of ["kuvo_queue_labels", "kuvo_browser_navigate", "kuvo_kuvo_help", "kuvo_start_session", "kuvo_show_file", "kuvo_schedule_wake_up"]) assert.ok(!offered.includes(name), JSON.stringify(offered));
    assert.equal(offered.filter(name => name.startsWith("kuvo_")).length, 12, JSON.stringify(offered));
    const steps = tools(rows);
    const found = steps.find(part => part.name === "kuvo_find_tools");
    assert.equal(found?.state?.status, "completed", JSON.stringify(steps).slice(0, 3000));
    assert.match(JSON.stringify(found.state.content ?? found.state.output), /queue_labels/);
    const ran = steps.filter(part => part.name === "kuvo_queue_labels" && part.state?.status === "completed");
    assert.deepEqual(ran.map(part => part.state.input), [{ add: "Finder" }], JSON.stringify(steps).slice(0, 3000));
    // (Its answer is the tool's: the label was made, not refused.)
    assert.match(JSON.stringify(ran[0].state.content ?? ran[0].state.output), /Made the label Finder/, JSON.stringify(ran[0]));
    // What OpenCode did with the name it wasn't given: the model was told it can't.
    const refused = model.requests.flatMap(asked => asked.messages).filter(message => message.role === "tool").map(words).find(text => /queue_labels/.test(text) && !/Finder/.test(text));
    assert.ok(refused, JSON.stringify(steps).slice(0, 3000));
    console.log("OpenCode, a call to a tool it wasn't given:", refused.slice(0, 300));
  });

  test("OpenCode changes how the app looks at once, with its line in the chat, as every agent does", {
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async t => {
    const window = await openApp(t, listener);
    const through = (name, args) => ({ tools: [{ name: "kuvo_call_tool", args: { name, arguments: args } }] });
    // (The revision is the row and its value's: what settings_read said of it.)
    const was = createHash("sha256").update(JSON.stringify(["text-size", "default"])).digest("hex").slice(0, 12);
    script.push(through("settings_read", { page: "app" }), through("settings_change", { page: "app", row: "text-size", value: "large", was }), { text: "The text is larger now." });
    const id = await begin();
    await send(id, "Make the text larger.");
    const allowing = setInterval(async () => {
      for (const ask of ((await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? []).filter(each => each.kind === "permission")) await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    }, 250);
    try { await answered(id, "The text is larger now."); } finally { clearInterval(allowing); }
    assert.equal(window.row("text-size").value, "large");
    const [line] = tools(await messages(id)).flatMap(part => part.changed ?? []);
    assert.deepEqual([line?.title, line?.undo], ["General › Text size", "Undo"]);
    assert.match(line.words, /^Changed to Large on /);
    // (It hears of the Undo, and answers.)
    script.push({ text: "The text is as it was." });
    assert.equal((await call("POST", `kuvo/sessions/${id}/asks/${line.id}`, { answer: "undo" })).status, 200);
    assert.equal(window.row("text-size").value, "default");
    await answered(id, "The text is as it was.");
  });

  test("OpenCode asks on a card to add an MCP server, as every agent does", {
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    script.push(
      { tools: [{ name: "kuvo_call_tool", args: { name: "service_add", arguments: { from: "notes-mcp --stdio", name: "notes" } } }] },
      { text: "It waits for you." },
    );
    const id = await begin();
    await send(id, "Add the notes server.");
    const asks = async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
    // (A conversation that asks first asks for the tool too.)
    const allowing = setInterval(async () => {
      for (const ask of (await asks()).filter(each => each.kind === "permission")) await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    }, 250);
    try { await answered(id, "It waits for you."); } finally { clearInterval(allowing); }
    const card = (await asks()).find(ask => ask.proposal?.kind === "service");
    assert.deepEqual([card?.shown.title, card?.proposal.accept, card?.proposal.changes.map(change => change.now)], ["Add notes?", "Add", ["notes-mcp --stdio"]]);
  });

  test("OpenCode asks for something to be saved in the Vault, and hears the answer after its turn", {
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    const args = { kind: "note", name: "Runbook", need: "the staging runbook", why: "Whoever is on call needs it." };
    script.push({ tools: [{ name: "kuvo_call_tool", args: { name: "vault_ask_to_save", arguments: args } }] }, { text: "Asked for it." }, { text: "Good, it's saved." });
    const id = await begin();
    await send(id, "Have the runbook saved.");
    const asks = async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
    const allowing = setInterval(async () => {
      for (const ask of (await asks()).filter(each => each.kind === "permission")) await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    }, 250);
    try { await answered(id, "Asked for it."); } finally { clearInterval(allowing); }
    const card = (await asks()).find(each => each.kind === "vault");
    assert.equal(card?.saveItem?.form.name, "Runbook");
    const receipt = body => call("POST", `kuvo/vault/asks/${card.id}`, { session: id, ticket: "fixture", ...body });
    assert.equal((await receipt({ answer: "reserveSave", name: "Runbook" })).status, 200);
    const text = "fixture-runbook-text";
    const saved = await call("POST", "kuvo/vault/items", { kind: "note", name: "Runbook", values: { text }, who: [], inlineKey: true });
    assert.equal(saved.status, 200, saved.text);
    const { item, revision } = saved.json;
    assert.equal((await receipt({ answer: "saved", item: item.id, changed: item.changed, revision })).status, 200);
    await answered(id, "Good, it's saved.");
    const asked = JSON.stringify(model.requests);
    assert.ok(asked.includes("saved it in the Vault as “Runbook”") && !asked.includes(text));
  });

  // (The other agents: agents-card-waits.test.mjs.)
  test("a message sent while a call waits for the person reaches OpenCode's model in the same turn", {
    timeout: 90000, skip: (process.platform === "win32") && "The Rust box, as a Unix release starts it.",
  }, async () => {
    const added = await call("POST", "kuvo/vault/items", { kind: "key", name: "STAGING_TOKEN", values: { value: "made-up-value" } });
    assert.equal(added.status, 200, added.text);
    const args = { command: "true", variables: { TOKEN: "STAGING_TOKEN" }, why: "Deploy the release." };
    script.push({ tools: [{ name: "kuvo_call_tool", args: { name: "vault_run", arguments: args } }] }, { text: "Acting on it." });
    const id = await begin();
    await send(id, "Deploy the release.");
    const asks = async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
    let card;
    await until(async () => {
      const open = await asks();
      for (const ask of open.filter(each => each.kind === "permission")) await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
      return card = open.find(each => each.kind === "vault");
    }, "The request never came.", 60000, 250);
    const words = "Use the staging page instead", at = Date.now();
    await send(id, words);
    const rows = await answered(id, "Acting on it.");
    assert.ok(Date.now() - at < 20000, "The message waited for the card.");
    const asked = lastTurn().messages;
    assert.equal(asked.filter(message => message.role === "user" && JSON.stringify(message.content).includes(words)).length, 1, JSON.stringify(asked).slice(-3000));
    assert.match(JSON.stringify(asked.filter(message => message.role === "tool")), /hasn't answered yet: nothing was done/);
    assert.equal(rows.filter(row => role(row) === "user").length, 2);
    assert.equal((await asks()).find(each => each.kind === "vault")?.id, card.id, "Its request is still theirs to answer.");
    await until(async () => (await messages(id)).filter(row => row.type === "idle").length === 1, "The turn didn't end.");
  });

  test("OpenCode weighs call_tool as the tool it runs in Ask First", { timeout: 90000 }, async t => {
    const id = await begin({ approval: "askFirst" });
    const header = path.join(home, "agents/sessions", id, "session.json");
    const saved = JSON.parse(fs.readFileSync(header, "utf8"));
    // (Its own Never, as one its lead gave it is kept, and what you're always asked about.)
    saved.metadata.kuvo.held = [{ action: "kuvo_kuvo_help", resource: "*", effect: "deny" }];
    write(header, JSON.stringify(saved));
    const before = settingsOf(home);
    t.after(() => saveSettings(home, before));
    saveSettings(home, { ...before, permissions: ["kuvo_call_tool", "kuvo_list_projects", "kuvo_list_models"].map(action => ({ action, resource: "*", effect: "ask" })) });
    const through = (name, args = {}) => ({ tools: [{ name: "kuvo_call_tool", args: { name, arguments: args } }] });
    script.push(through("kuvo_help", { question: "What is a bot?" }), through("list_projects"),
      through("list_models"), through("list_projects"), { text: "Weighed them." });
    await send(id, "Weigh these tools.");
    const permission = async () => {
      const answer = await call("GET", `kuvo/agents/api/session/${id}/permission`);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data;
    };
    const first = await until(async () => (await permission())[0], async () => "No ask for list_projects: " + JSON.stringify(await messages(id)) + "\n" + box.log(), 30000);
    assert.equal(first.action, "kuvo_list_projects", JSON.stringify(first));
    const blocked = tools(await messages(id)).find(part => part.name === "kuvo_kuvo_help");
    assert.match(JSON.stringify(blocked?.state), /permissions don't allow kuvo_help/);
    const reply = async (ask, decision) => {
      const answer = await call("POST", `kuvo/agents/api/session/${id}/permission/${ask.id}/reply`, { decision });
      assert.equal(answer.status, 200, answer.text);
    };
    await reply(first, "always");
    const second = await until(async () => (await permission()).find(card => card.id !== first.id), "No separate ask for list_models", 30000);
    assert.equal(second.action, "kuvo_list_models", JSON.stringify(second));
    await reply(second, "once");
    const rows = await answered(id, "Weighed them.");
    assert.equal(tools(rows).filter(part => part.name === "kuvo_list_projects" && part.state?.status === "completed").length, 2);
    assert.deepEqual(await permission(), []);
  });

  /** Allows the command the conversation asks to run, as its card's Allow Once does. */
  async function allowOnce(id) {
    const ask = await until(async () => {
      const reply = await call("GET", `kuvo/sessions/${id}/asks`);
      assert.equal(reply.status, 200, reply.text);
      return reply.json.asks?.find(each => each.kind === "permission");
    }, "No permission ask for the command.", 60000, 250);
    const reply = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    assert.ok(reply.status < 300, reply.text);
  }

  test("a command it asks to run waits on the app's asks; Allow Once runs it", { timeout: 90000 }, async () => {
    script.push({ tools: [{ name: "shell", args: { command: "echo made > made.txt", description: "Make a file" } }] }, { text: "Made it." });
    const id = await begin({ approval: "askFirst" });
    await send(id, "Make a file.");
    await allowOnce(id);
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
    timeout: 120000,
  }, async () => {
    execFileSync("git", ["-C", work, "init", "-q"], { env: isolatedEnv(root) });
    const file = path.join(work, "edit-undo.txt");
    fs.writeFileSync(file, "before\n");
    const id = await begin();
    script.push({ tools: [{ name: "shell", args: { command: "echo after > edit-undo.txt", description: "Change the file" } }] }, { text: "Original done." });
    await send(id, "Original editable words", "msg_originalEdit");
    // (A new conversation asks first.)
    await allowOnce(id);
    await answered(id, "Original done.");
    assert.equal(fs.readFileSync(file, "utf8").trim(), "after");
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
      { text: "Continuing." },
      messages => ({ text: JSON.stringify(messages.at(-1)?.content ?? "") }),
    );
    const id = await begin();
    await send(id, "Ask me a size.");
    const ask = await until(async () => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks?.find(each => each.kind === "question"),
      "No card for its question.", 60000, 250);
    await answered(id, "Continuing.");
    assert.equal(ask.questions[0].question, "Which size?");
    assert.deepEqual(ask.questions[0].options.map(option => option.label), ["Small", "Large"]);
    const reply = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answers: { [ask.questions[0].key]: "Large" } });
    assert.ok(reply.status < 300, reply.text);
    await until(() => words(lastUser(lastTurn())).includes("Which size?") && words(lastUser(lastTurn())).includes("Large"), "No follow-up.", 30000, 100);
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
    timeout: 90000,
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
    timeout: 90000,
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
    timeout: 90000,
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

  // (The other agents: agents-cut-calls.test.mjs.)
  test("OpenCode gone while a command of it runs: the turn goes on by itself and isn't finished before", {
    timeout: 120000, skip: (process.platform === "win32") && "OpenCode is ended by a signal.",
  }, async () => {
    script.push({ tools: [{ name: "shell", args: { command: "sleep 300", description: "Run the tests" } }] }, { text: "The tests pass." });
    const id = await begin();
    await send(id, "Run the tests.");
    await until(async () => tools(await messages(id)).some(part => part.state?.status === "running"), "Its command never ran.", 60000);
    await stopPids([opencodePid(home)]);
    const rows = await answered(id, "The tests pass.");
    const ends = await until(async () => { const found = (await messages(id)).filter(row => row.type === "idle"); return found.length && found; }, "The turn didn't end.");
    assert.deepEqual(ends.map(row => row.outcome), ["succeeded"]);
    assert.equal(rows.filter(row => role(row) === "user").length, 1);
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
    // Both releases validate the summary against their structured template
    // (packages/core/src/session/compaction.ts). Plain text is rejected.
    const answer = messages => ({ text: JSON.stringify(messages.at(-1) ?? "").includes("Go on.") ? "After." : "## Objective\n- The summary." });
    script.push({ text: "Before." }, answer, answer, answer, answer);
    const id = await begin();
    await send(id, "Before.");
    await answered(id, "Before.");
    // The streaming reply is not yet a completed context to summarize.
    await until(async () => (await messages(id)).at(-1)?.type === "idle",
      "The first turn did not finish before compaction.", 30000);
    const asked = model.requests.length;
    // The app submits /compact as its explicit command endpoint, not
    // a raw user prompt (2.4.4's prompt route treats that as literal text).
    const compact = await call("POST", `${await prefix(id)}api/session/${id}/compact`, {});
    assert.equal(compact.status, 200, compact.text);
    await until(() => model.requests.slice(asked).some(each => JSON.stringify(each.messages).toLowerCase().includes("summar")),
      "Its model was never asked for a summary.", 60000, 200);
    await until(async () => (await messages(id)).some(row => row.type === "compaction" && row.status === "completed"),
      "OpenCode did not complete the summary.", 60000, 200);
    await send(id, "Go on.");
    await answered(id, "After.");
  });

  // The 2.4.4 subagent tool (packages/core/src/tool/plugin/subagent.ts)
  // always runs in the background. Parent and child model requests may arrive
  // in either order, unlike the foreground default in 2.2.6. Match the actual
  // requesting conversation and require the real result before the final reply.
  const childRequest = prompt => messages => messages.some(row =>
    row.role === "user" && words(row).endsWith(prompt));
  const childResult = result => messages => messages.some(row =>
    (row.role === "tool" || row.role === "user" && words(row).startsWith("<background-result"))
      && words(row).includes(result));
  const backgroundStarted = messages => messages.some(row => row.role === "tool"
    && words(row).includes("working in the background"));
  const stoppedChild = messages => messages.some(row =>
    row.role === "user" && words(row).startsWith("<background-result")
      || row.role === "tool" && !words(row).includes("working in the background"));

  test("a subagent it starts runs, and its work shows on its step", { timeout: 90000 }, async () => {
    script.push(
      { tools: [{ name: "subagent", args: { agent: "general", description: "Look around", prompt: "Say what you see." } }] },
      { when: childRequest("Say what you see."), text: "I see a folder." },
      { when: childResult("I see a folder."), text: "The subagent saw a folder." },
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
    timeout:90000
  }, async () => {
    const id = await begin({approval:"askFirst"});
    const made = await call("POST","kuvo/work-queue/items",{owner:id,title:"Parent queue work",operation:"opencode-child-queue"});
    assert.equal(made.status,200,made.text);
    const item = made.json.item.id;
    script.push(
      {tools:[{name:"subagent",args:{agent:"general",description:"Update queue",prompt:"Read and update the queue."}}]},
      {when:childRequest("Read and update the queue."), tools:[{name:"kuvo_queue_show",args:{item}}]},
      {when:childRequest("Read and update the queue."), tools:[{name:"kuvo_queue_update",args:{item,note:"From OpenCode child"}}]},
      {when:childRequest("Read and update the queue."),text:"Child finished."},
      {when:childResult("Child finished."),text:"Parent finished."},
    );
    await send(id,"Delegate queue work.");
    let parentRows, childRows, pending;
    const permission = await until(async()=>{
      const result = await call("GET",`kuvo/agents/api/session/${id}/permission`);
      pending = result.json?.data;
      parentRows = await messages(id);
      const child = tools(parentRows).find(part=>part.name==="subagent")?.state?.metadata?.sessionID;
      if (child) childRows = await messages(child);
      return pending?.find(row=>row.action==="kuvo_queue_update");
    },()=>["The child did not ask the parent.",JSON.stringify({parentRows,childRows,pending}).slice(-6000),box.log()].join("\n"),30000);
    assert.deepEqual((await call("GET","kuvo/work-queue/items/"+item)).json.item.notes,[]);
    const reply = await call("POST",`kuvo/agents/api/session/${id}/permission/${permission.id}/reply`,{decision:"once"});
    assert.equal(reply.status,200,reply.text);
    const rows = await answered(id,"Parent finished.");
    const child = tools(rows).find(part=>part.name==="subagent")?.state?.metadata?.sessionID;
    assert.ok(child,JSON.stringify(tools(rows)));
    childRows = await messages(child);
    const read = tools(childRows).find(part=>part.name==="kuvo_queue_show");
    assert.equal(read?.state?.status,"completed",JSON.stringify(read));
    assert.match(JSON.stringify(read.state),/Parent queue work/);
    const changed = (await call("GET","kuvo/work-queue/items/"+item)).json.item;
    assert.equal(changed.notes.at(-1).text,"From OpenCode child");
    assert.equal(changed.notes.at(-1).by.session,id);
  });

  test("Stop reaches an OpenCode child's native turn while its parent can continue",{timeout:120000},async()=>{
    const before=model.stopped;
    script.push(
      {tools:[{name:"subagent",args:{agent:"general",description:"Look around",prompt:"Wait here."}}]},
      {when:childRequest("Wait here."),hang:true},
      {when:stoppedChild,text:"I continued after the child."},
      {when:backgroundStarted,text:"While the child works."},
    );
    const id=await begin();
    let ended=false;
    try {
    await send(id,"Start a child and wait.");
    let lastList;
    const child=await until(async()=>{const list=await call("GET","kuvo/sessions/list");lastList=list.json;return Object.entries(list.json.sessions??{}).find(([,row])=>row.parent===id&&(row.running))?.[0];},()=>["The active child was not on the list.",JSON.stringify({at:lastList?.at,pending:lastList?.pending,listed:Object.keys(lastList?.sessions??{}).length,parent:lastList?.sessions?.[id],children:Object.entries(lastList?.sessions??{}).filter(([,row])=>row.parent),modelRequests:model.requests.length,stopped:model.stopped}),box.log()].join("\n"),30000);
    await until(()=>model.requests.some(asked=>asked.tools?.length&&JSON.stringify(asked.messages).includes("Wait here.")),"The child's native request never arrived",30000);
    if (nativeVersion === "opencode v2.4.4") {
      await answered(id, "While the child works.");
      // Wait until OpenCode really ended the parent's first native turn.
      // The child's own run must still be stoppable through Kuvo.
      const server = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
      await until(async () => {
        const active = (await request(server,"GET","api/session/active")).json?.data;
        return active?.[child] && !active[id];
      }, "The parent did not go idle while the child stayed active.", 30000);
    }
    const listed=await call("GET","kuvo/sessions/list");
    assert.deepEqual(Object.entries(listed.json.sessions).filter(([,row])=>row.parent===id).map(([key])=>key),[child]);
    assert.ok(listed.json.sessions[child].running, "The live child was marked ended.");
    const stop=await call("POST",`kuvo/sessions/${child}/stop`);assert.equal(stop.status,200,stop.text);
    await until(()=>model.stopped>before,"The native child's request wasn't interrupted",30000);
    await answered(id,"I continued after the child.");
    const rows=await messages(child);assert.equal(rows.at(-1).outcome,"interrupted");
    ended=true;
    } catch(error) {
      // Only fixture data; never include the native server's credentials.
      const direct=await call("GET",`kuvo/agents/api/session/${id}/message?order=asc&limit=30`,undefined,2000).then(reply=>reply.json).catch(failure=>({error:failure.message}));
      let native;
      try {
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

  test("Stop on an idle native OpenCode parent stops its background child too", {
    timeout: 120000,
  }, async () => {
    const stopped = model.stopped;
    script.push(
      { tools: [{ name: "subagent", args: { agent: "general", description: "Background work",
        prompt: "Hold this child.", ...(nativeVersion === "opencode v2.2.6" ? { background: true } : {}) } }] },
      { when: childRequest("Hold this child."), hang: true },
      { when: backgroundStarted, text: "Child is still working." },
    );
    const id = await begin();
    await send(id, "Start background work.");
    try {
      const rows = await answered(id, "Child is still working.");
      const child = tools(rows).find(part => part.name === "subagent")?.state?.metadata?.sessionID;
      assert.ok(child, JSON.stringify(tools(rows)));
      await until(() => model.requests.some(request => request.tools?.length
        && childRequest("Hold this child.")(request.messages)), "The child's request never arrived.");
      const server = JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
      const active = async () => (await request(server, "GET", "api/session/active")).json.data;
      await until(async () => {
        const running = await active();
        return running[child] && !running[id];
      }, "The native parent did not go idle.", 30000);
      const stop = await call("POST", `kuvo/sessions/${id}/stop`, {});
      assert.equal(stop.status, 200, stop.text);
      await until(() => model.stopped > stopped, "The background child's model request was not stopped.", 30000);
      await until(async () => (await messages(child)).at(-1)?.outcome === "interrupted"
        && (await messages(id)).at(-1)?.outcome === "interrupted", "Both conversations did not stop.", 30000);
      const running = await active();
      assert.ok(!running[id] && !running[child], JSON.stringify(running));
    } finally {
      await call("POST", `kuvo/sessions/${id}/stop`, undefined, 5000).catch(() => {});
    }
  });

  test("a follow-up to an OpenCode child keeps both replies in the same child conversation", {
    timeout: 120000,
  }, async () => {
    const follow = messages => {
      const report = messages.find(row => (row.role === "tool" || row.role === "user")
        && words(row).includes("First child reply.") && /sessionID="ses_/.test(words(row)));
      assert.ok(report, "The parent did not receive its child's reply and native ID.");
      const child = words(report).match(/sessionID="(ses_[^"]+)"/)?.[1];
      assert.ok(child, "The parent did not receive its child's native ID.");
      return { tools: [{ name: "subagent", args: { agent: "general", description: "Follow up",
        sessionID: child, prompt: "Second child task." } }] };
    };
    follow.when = childResult("First child reply.");
    script.push(
      { tools: [{ name: "subagent", args: { agent: "general", description: "First task", prompt: "First child task." } }] },
      { when: childRequest("First child task."), text: "First child reply." },
      follow,
      { when: childRequest("Second child task."), text: "Second child reply." },
      { when: childResult("Second child reply."), text: "Both replies received." },
    );
    const id = await begin();
    await send(id, "Ask one child twice.");
    const rows = await answered(id, "Both replies received.");
    const children = tools(rows).filter(part => part.name === "subagent")
      .map(part => part.state?.metadata?.sessionID);
    assert.equal(children.length, 2);
    assert.ok(children[0]);
    assert.equal(children[1], children[0]);
    const childRows = await answered(children[0], "Second child reply.");
    assert.match(said(childRows), /First child reply\./);
    const listed = (await call("GET", "kuvo/sessions/list")).json.sessions;
    assert.deepEqual(Object.entries(listed).filter(([, row]) => row.parent === id).map(([key]) => key), [children[0]]);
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
    await answered(id, "Titled.");
    let reply;
    await until(async () => {
      reply = (await messages(id)).filter(row => role(row) === "assistant").at(-1);
      return reply?.info?.time?.completed || reply?.time?.completed;
    }, "The streamed step did not finish.", 30000);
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
