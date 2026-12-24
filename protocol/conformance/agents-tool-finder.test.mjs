// Kuvo lists every agent a few of its tools; find_tools describes the rest and call_tool runs one
// (a tool's definition listed is sent with every step of an agent that doesn't defer them). For
// Claude Code, Codex, Cursor and Antigravity: a conversation's own tool server, spoken to as its
// agent was given it, lists the short set; a scripted turn finds a tool that isn't listed
// (queue_labels) and runs it through call_tool while its step runs, and the box answers it as the
// conversation's own call; its step is shown as the tool it ran. (OpenCode, on the real OpenCode:
// agents-opencode.test.mjs.)
// Real: the box, its tool program. Stand-ins: the agents.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { askFirst, canUse, claudeEnvironment, headers, result, seedSession, stopFixtureHolders, streams, toolCalls, toolResult, transcript } from "./claude.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { openApp } from "./app-settings.mjs";

const LISTED = ["queue_show", "queue_update", "queue_add", "queue_list", "send_message", "read_conversation", "plan_limits", "run_in_background"];
const PAIR = ["find_tools", "call_tool"];
const INTEGRATIONS = ["integration_list", "integration_call"];
// (A conversation that may use every tool without asking.)
const allowed = { permissions: [], metadata: { kuvo: { applied: "fullAccess" } } };
// (A tool that isn't listed, with an argument: a Work Queue label added.)
const through = { name: "queue_labels", arguments: { add: "Finder" } };

/** Kuvo's tool server as an agent was given it (a program, or an address), spoken to as it does. */
class Tools {
  constructor(given, env) {
    this.given = given;
    this.next = 1;
    if (given.url) {
      this.headers = { "content-type": "application/json", accept: "application/json, text/event-stream" };
      const pairs = Array.isArray(given.headers) ? given.headers.map(({ name, value }) => [name, value]) : Object.entries(given.headers ?? {});
      for (const [name, value] of pairs) this.headers[name] = value;
      return;
    }
    const pairs = Array.isArray(given.env) ? Object.fromEntries(given.env.map(({ name, value }) => [name, value])) : given.env ?? {};
    this.child = spawn(given.command, given.args ?? [], { env: { HOME: env.HOME, PATH: "/usr/bin:/bin", ...pairs }, stdio: ["pipe", "pipe", "pipe"] });
    this.waiting = new Map();
    this.err = "";
    let out = "";
    this.child.stderr.on("data", chunk => { this.err = (this.err + chunk).slice(-4000); });
    this.child.stdout.on("data", chunk => {
      out += chunk;
      for (let at = out.indexOf("\n"); at >= 0; at = out.indexOf("\n")) {
        const line = out.slice(0, at).trim();
        out = out.slice(at + 1);
        if (!line) continue;
        const message = JSON.parse(line);
        if (message.id === undefined) continue;
        const done = this.waiting.get(message.id);
        this.waiting.delete(message.id);
        done?.(message);
      }
    });
  }
  async ask(method, params = {}) {
    const id = this.next++;
    if (this.given.url) {
      const answer = await fetch(this.given.url, { method: "POST", headers: this.headers, body: JSON.stringify({ jsonrpc: "2.0", id, method, params }) });
      const session = answer.headers.get("mcp-session-id");
      if (session) this.headers["mcp-session-id"] = session;
      const text = await answer.text();
      const line = text.split("\n").find(each => each.startsWith("data:"));
      return JSON.parse(line ? line.slice(5) : text);
    }
    this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return new Promise(resolve => this.waiting.set(id, resolve));
  }
  async open() {
    const started = await this.ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "agent", version: "1" } });
    assert.ok(started.result, JSON.stringify(started) + (this.err ?? ""));
    if (this.child) this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    this.instructions = started.result.instructions;
    const listed = await this.ask("tools/list");
    this.listed = listed.result.tools;
    return this.listed.map(tool => tool.name).sort();
  }
  async call(name, args = {}) {
    const said = await this.ask("tools/call", { name, arguments: args });
    return { isError: Boolean(said.error || said.result?.isError), text: (said.result?.content ?? []).map(part => part.text ?? "").join("") || said.error?.message };
  }
  close() {
    if (!this.child) return;
    this.child.stdin.end();
    if (this.child.exitCode === null) this.child.kill();
  }
}

/** The short list, and what find_tools says of queue_labels, through the conversation's own tool server. */
async function listsAndFinds(tools) {
  const names = await tools.open();
  assert.deepEqual(names, [...LISTED, ...PAIR, ...INTEGRATIONS].sort(), "A plain session is listed only the short set.");
  assert.match(tools.instructions, /find_tools describes it, call_tool runs it/);
  const found = await tools.call("find_tools", { query: "queue_labels" });
  assert.equal(found.isError, false, found.text);
  const described = JSON.parse(found.text.split("\n")[0]);
  assert.equal(described[0].name, "queue_labels", found.text);
  assert.equal(described[0].inputSchema?.type, "object", found.text);
  const many = await tools.call("find_tools", { query: "queue" });
  assert.equal(many.isError, false);
  assert.ok(Buffer.byteLength(many.text) < 6000);
  const first = JSON.parse(many.text.split("\n")[0]);
  assert.ok(first.some(tool => tool.name === "queue_list"));
  const complete = fs.readFileSync(many.text.split("\n").at(-1), "utf8");
  assert.ok(JSON.parse(complete.split("\n")[0]).some(tool => tool.name === "queue_update"));
}

const adding = { name: "service_add", arguments: { from: "notes-mcp --stdio", name: "notes" } };
// (A row's revision is its id's and value's, as settings_read says it: the step is written before that.)
const was = createHash("sha256").update(JSON.stringify(["text-size", "default"])).digest("hex").slice(0, 12);
const reading = { name: "settings_read", arguments: { page: "app" } };
const changing = { name: "settings_change", arguments: { page: "app", row: "text-size", value: "large", was } };

/** Adding a service through this agent's own tools asks the person on the same card, whoever's agent it is. */
async function asksToAdd(tools, listener, session) {
  await hasTheCard(await tools.call("call_tool", adding), listener, session);
}

/** The app's own settings, changed through this agent's own tools, whoever's agent it is. */
async function changesTheApp(t, tools, listener) {
  const window = await openApp(t, listener);
  let read;
  await until(async () => { read = await tools.call("call_tool", reading); return !read.isError; }, () => `The app's settings were never read: ${read?.text}`, 20000);
  assert.ok(read.text.includes(`was=${was}`), read.text);
  hasChanged(await tools.call("call_tool", changing), window);
}

function hasChanged(said, window) {
  assert.equal(said.isError, false, said.text);
  assert.match(said.text, /^General › Text size on .+: it was "?default"? .*is now "?large"?/);
  assert.equal(window.row("text-size").value, "large");
}

/** The change's line in the chat, on the step that made it. */
function hasTheLine(rows) {
  const [line] = toolCalls(rows).flatMap(call => call.changed ?? []);
  assert.deepEqual([line?.title, line?.undo], ["General › Text size", "Undo"], JSON.stringify(toolCalls(rows)));
  assert.match(line.words, /^Changed to Large on /);
}

async function hasTheCard(asked, listener, session) {
  assert.equal(asked.isError, false, asked.text);
  assert.match(asked.text, /^Asked the user, on a card in this conversation/);
  const { asks } = (await request(listener, "GET", `kuvo/sessions/${session}/asks`, undefined, headers)).json;
  const card = asks.find(ask => ask.proposal?.kind === "service");
  assert.deepEqual([card?.shown.title, card?.proposal.changes.map(change => change.now)], ["Add notes?", ["notes-mcp --stdio"]], JSON.stringify(asks));
}

/** The conversation's call_tool step, shown as the tool it ran with that tool's arguments. */
function shownAsRun(rows) {
  const calls = toolCalls(rows);
  const step = calls.find(call => call.name === "kuvo_queue_labels");
  assert.ok(step, JSON.stringify(calls));
  assert.deepEqual(step.state.input, through.arguments, JSON.stringify(step));
  assert.ok(!calls.some(call => /call_tool$/.test(call.name)), JSON.stringify(calls));
}

/** A box on a stand-in agent's environment, and a plain session on it. */
async function onBox(t, environment, seed) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  privateHome(home);
  const env = environment(binary, home, root);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  const directory = path.join(root, "work");
  write(path.join(directory, ".keep"), "");
  seed(home, "ses_finder", directory);
  const box = startBox({ binary, home, env, relay });
  t.after(async () => {
    await box.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  });
  const listener = await box.ready();
  return { env, home, listener, box, route: "kuvo/agents/api/session/ses_finder" };
}

const heard = file => fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [];

/** While the step that runs call_tool is running, its call through the given server is the conversation's own. */
async function runsWhileItsStepRuns(t, { env, listener, route, box }, given, go) {
  const sent = await request(listener, "POST", route + "/prompt", { id: "msg_finder_go", text: "find labels" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const server = await until(() => given(env), () => `The agent was never given Kuvo's tools. ${box.log().slice(-3000)}`, 30000);
  const tools = new Tools(server, env);
  t.after(() => tools.close());
  await listsAndFinds(tools);
  await until(async () => toolCalls(await transcript(listener, route)).some(call => call.name === "kuvo_queue_labels" && call.state?.status === "running"),
    async () => "The call_tool step never ran as queue_labels: " + JSON.stringify(toolCalls(await transcript(listener, route))), 30000);
  const ran = await tools.call("call_tool", through);
  assert.equal(ran.isError, false, ran.text);
  assert.match(ran.text, /Finder/);
  await asksToAdd(tools, listener, "ses_finder");
  await changesTheApp(t, tools, listener);
  go();
  let rows;
  await until(async () => (rows = await transcript(listener, route)).some(row => row.type === "idle"), "The turn never ended.", 30000);
  shownAsRun(rows);
  hasTheLine(rows);
}

test("Claude Code: a tool that isn't listed is found and run through call_tool", { timeout: 120000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => seedSession(home, id, { directory, model: "default", ...allowed }));
  const call = "toolu_finder";
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    "find labels": [...streams("$UUID", [{ type: "tool_use", id: call, name: "mcp__kuvo__call_tool", input: through }, { type: "tool_use", id: call + "_add", name: "mcp__kuvo__call_tool", input: adding },
      { type: "tool_use", id: call + "_read", name: "mcp__kuvo__call_tool", input: reading }, { type: "tool_use", id: call + "_change", name: "mcp__kuvo__call_tool", input: changing }]),
      { until: "go" }, toolResult(call, "Labels."), toolResult(call + "_add", "Asked."), toolResult(call + "_read", "Read."), toolResult(call + "_change", "Changed."), result(["$UUID"])],
  }));
  const given = env => [...heard(path.join(env.HOME, "claude-heard.jsonl"))].reverse().find(line => line.request?.subtype === "mcp_set_servers" && line.request.servers?.kuvo)?.request.servers.kuvo;
  await runsWhileItsStepRuns(t, box, given, () => write(path.join(box.env.HOME, "go"), ""));
});

test("Codex: a tool that isn't listed is found and run through call_tool", { timeout: 120000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => {
      const base = isolatedEnv(root);
      const bin = standInCodex(base.HOME);
      return { ...base, CODEX_HOME: path.join(base.HOME, ".codex"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
    },
    (home, id, directory) => seedCodexSession(home, id, { directory, ...allowed }));
  const item = { type: "mcpToolCall", id: "call_finder", server: "kuvo", tool: "call_tool", arguments: through, status: "inProgress" };
  const items = [item, ...[adding, reading, changing].map((given, at) => ({ ...item, id: `call_more_${at}`, arguments: given }))];
  const over = { status: "completed", result: { content: [] } };
  write(path.join(box.env.HOME, "codex-script.json"), JSON.stringify({
    "find labels": [...items.map(item => ["item/started", { item }]), { until: "go" }, ...items.map(item => ["item/completed", { item: { ...item, ...over } }])],
  }));
  const given = env => heard(path.join(env.HOME, "codex-heard.jsonl")).filter(line => ["thread/start", "thread/resume"].includes(line.message?.method))
    .map(line => line.message.params.config?.["mcp_servers.kuvo"]).filter(Boolean).at(-1);
  await runsWhileItsStepRuns(t, box, given, () => write(path.join(box.env.HOME, "go"), ""));
});

test("Cursor: a tool that isn't listed is found and run through call_tool", { timeout: 120000 }, async t => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  await cur.start();
  const id = "ses_finder";
  cur.seed(id, { directory: cur.home, ...allowed });
  const toolCall = { type: "mcp", args: { providerIdentifier: "kuvo", toolName: "call_tool", args: through } };
  const calls = [through, adding, reading, changing].map(args => ({ type: "mcp", args: { ...toolCall.args, args } }));
  cur.script("find labels", {
    steps: [
      ...calls.map((toolCall, at) => ({ type: "tool-call-started", callId: `f${at}`, toolCall })),
      { until: "go" },
      ...calls.map((toolCall, at) => ({ type: "tool-call-completed", callId: `f${at}`, toolCall: { ...toolCall, result: { status: "success", value: { content: [{ text: { text: "Said." } }] } } } })),
      { type: "text-delta", text: "Done." },
      { type: "turn-ended", usage: { inputTokens: 10, outputTokens: 2, reasoningTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0 } },
    ],
    result: { status: "finished" },
  });
  const given = () => {
    const made = cur.heard().filter(line => ["create", "resume"].includes(line.op) && line.mcpServers).at(-1)?.mcpServers;
    return Array.isArray(made) ? made.find(server => server.name === "kuvo") : made?.kuvo;
  };
  await runsWhileItsStepRuns(t, { env: { HOME: cur.root }, listener: cur.listener, route: cur.route(id), box: { log: cur.log } }, given, () => cur.go("go"));
});

test("Antigravity: a tool that isn't listed is found and run through call_tool, as agy calls a tool", { timeout: 120000 }, async t => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  const id = "ses_finder";
  acp.seed(id, providers.agy, { directory: acp.home, ...allowed });
  await acp.start();
  // (agy names a tool `mcp_kuvo_…`, or calls it through its own `call_mcp_tool`.)
  const kuvo = (call, name, args, wrapped) => [
    { update: { sessionUpdate: "tool_call", toolCallId: call, status: "in_progress", ...(wrapped
      ? { name: "call_mcp_tool", kind: "execute", title: `MCP Tool ${name}`, rawInput: { Arguments: args, ServerName: "kuvo", ToolName: name } }
      : { name: `mcp_kuvo_${name}`, kind: "other", title: `Run mcp_kuvo_${name}`, rawInput: { ...args, toolSummary: "Find the labels" } }) } },
    { mcp: { name, arguments: args } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: call, status: "completed", content: [{ type: "content", content: { type: "text", text: "(said)" } }] } },
  ];
  acp.script("find labels", [
    ...kuvo("f1", "find_tools", { query: "queue_labels" }, true),
    ...kuvo("f2", "call_tool", through, false),
    ...kuvo("f3", "call_tool", { name: "queue_labels", arguments: { add: "Wrapped" } }, true),
    ...kuvo("f4", "call_tool", adding, false),
    ...kuvo("f5", "call_tool", changing, false),
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } },
  ]);
  const window = await openApp(t, acp.listener);
  await acp.prompt(id, "find labels");
  const rows = await acp.idles(id);
  const said = acp.heard().filter(line => line.mcp).map(line => line.mcp);
  const [found, ran, wrapped, asked, changed] = said;
  assert.equal(found?.name, "find_tools", JSON.stringify(said));
  assert.equal(found.isError, false, found.text);
  assert.equal(JSON.parse(found.text.split("\n")[0])[0].name, "queue_labels", found.text);
  for (const each of [ran, wrapped]) assert.equal(each?.isError, false, JSON.stringify(each) + JSON.stringify(toolCalls(rows)));
  assert.match(ran.text, /Finder/);
  assert.match(wrapped.text, /Wrapped/);
  const calls = toolCalls(rows).filter(call => call.name === "kuvo_queue_labels");
  assert.deepEqual(calls.map(call => call.state.input), [{ add: "Finder" }, { add: "Wrapped" }], JSON.stringify(toolCalls(rows)));
  // Its tool server lists the short set.
  const server = acp.sent("session/new").at(-1).params.mcpServers.find(each => each.name === "kuvo");
  const tools = new Tools(server, acp.env);
  t.after(() => tools.close());
  await listsAndFinds(tools);
  await hasTheCard(asked, acp.listener, id);
  hasChanged(changed, window);
  hasTheLine(rows);
});

// A tool run through call_tool is weighed on the box as a direct call to it is, whatever the agent
// asked about call_tool itself: a Block on it holds, an ask names it and shows its step, and an
// Always answered for one tool covers only that one. Codex in Ask First, whose own ask names only
// call_tool (12-09: one Always there would have let every tool behind it run).
const rules = [...askFirst,
  { action: "kuvo_kuvo_help", resource: "*", effect: "deny" },
  { action: "kuvo_call_tool", resource: "*", effect: "ask" },
  ...["kuvo_list_projects", "kuvo_list_models"].map(action => ({ action, resource: "*", effect: "ask" })),
];
const callsToWeigh = [
  ["help", "kuvo_help", { question: "What is a bot?" }],
  ["projects", "list_projects", {}],
  ["models", "list_models", {}],
  ["again", "list_projects", {}],
];
test("Codex in Ask First: a tool run through call_tool is weighed as that tool, a Block holds and an Always covers only it", { timeout: 150000 }, async t => {
  const codexEnvironment = (binary, home, root) => {
    const base = isolatedEnv(root);
    const bin = standInCodex(base.HOME);
    return { ...base, CODEX_HOME: path.join(base.HOME, ".codex"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, "/usr/bin:/bin"].join(path.delimiter) };
  };
  // The person's rules: kuvo_help blocked on this computer; listing projects and models asked about.
  const box = await onBox(t, codexEnvironment, (home, id, directory) => {
    seedCodexSession(home, id, { directory, permissions: rules.filter(rule => rule.effect !== "deny") });
    write(path.join(home, "box", "kuvo-settings-v1.json"), JSON.stringify({ policies: [{ action: "tool.use", resource: "kuvo_kuvo_help", effect: "deny" }] }));
  });
  const { env, listener, route } = box;
  const through = (id, name, args) => {
    const item = { type: "mcpToolCall", id, server: "kuvo", tool: "call_tool", arguments: { name, arguments: args }, status: "inProgress" };
    return [["item/started", { item }], { until: `go-${id}` }, ["item/completed", { item: { ...item, status: "completed", result: { content: [] } } }]];
  };
  const asked = { ask: ["mcpServer/elicitation/request", { itemId: "own", serverName: "kuvo", message: 'Allow the kuvo MCP server to run tool "call_tool"?', mode: "form", requestedSchema: { type: "object", properties: {} }, _meta: { codex_approval_kind: "mcp_tool_call", tool_name: "call_tool" } }] };
  write(path.join(env.HOME, "codex-script.json"), JSON.stringify({
    "weigh tools": [asked, ...callsToWeigh.flatMap(args => through(...args))],
  }));
  const sent = await request(listener, "POST", route + "/prompt", { id: "msg_finder_weigh", text: "weigh tools" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const codexHeard = () => heard(path.join(env.HOME, "codex-heard.jsonl"));
  const given = await until(() => codexHeard().filter(line => ["thread/start", "thread/resume"].includes(line.message?.method))
    .map(line => line.message.params.config?.["mcp_servers.kuvo"]).filter(Boolean).at(-1), "Codex was never given Kuvo's tools.", 30000);
  const tools = new Tools(given, env);
  t.after(() => tools.close());
  await tools.open();
  // Codex's own ask names only call_tool: it isn't put to the person.
  const own = await until(() => {
    const ask = codexHeard().find(line => line.asked?.params.itemId === "own")?.asked;
    return ask && codexHeard().find(line => line.message?.id === ask.id && line.message.method === undefined)?.message;
  }, "Codex's ask about call_tool was never answered.", 30000);
  assert.equal(own.result?.action, "accept", JSON.stringify(own));
  await checkWeighedTools(box, tools);
});

async function checkWeighedTools({ env, listener, route, go = name => write(path.join(env.HOME, name), "") }, tools) {
  const cards = async () => {
    const answer = await request(listener, "GET", route + "/permission", undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    return answer.json.data ?? answer.json;
  };
  const reply = async (card, decision) => {
    const answer = await request(listener, "POST", `${route}/permission/${card.id}/reply`, { decision }, headers);
    assert.ok(answer.status < 300, answer.text);
  };
  const running = async name => until(async () => toolCalls(await transcript(listener, route)).find(call => call.name === `kuvo_${name}` && call.state?.status === "running"),
    async () => `${name} never ran: ${JSON.stringify(toolCalls(await transcript(listener, route)))}`, 30000);
  assert.deepEqual(await cards(), [], "The person was asked about call_tool itself.");
  // A Block on the tool holds through call_tool.
  await running("kuvo_help");
  const blocked = await tools.call("call_tool", { name: "kuvo_help", arguments: { question: "What is a bot?" } });
  assert.equal(blocked.isError, true, blocked.text);
  assert.match(blocked.text, /permissions don't allow kuvo_help/);
  go("go-help");
  // An ask names the tool it runs, on its step; Always covers that tool only.
  const projects = await running("list_projects");
  const listing = tools.call("call_tool", { name: "list_projects", arguments: {} });
  const first = await until(async () => (await cards())[0], "Nothing asked about list_projects.", 30000);
  assert.equal(first.action, "kuvo_list_projects", JSON.stringify(first));
  assert.equal(first.source?.id, projects.id, JSON.stringify(first));
  await reply(first, "always");
  assert.equal((await listing).isError, false, (await listing).text);
  go("go-projects");
  await running("list_models");
  const models = tools.call("call_tool", { name: "list_models", arguments: {} });
  const second = await until(async () => (await cards())[0], "Always for list_projects let list_models run without asking.", 30000);
  assert.equal(second.action, "kuvo_list_models", JSON.stringify(second));
  await reply(second, "once");
  assert.equal((await models).isError, false, (await models).text);
  go("go-models");
  // The tool answered Always for runs again without asking.
  await until(async () => toolCalls(await transcript(listener, route)).filter(call => call.name === "kuvo_list_projects" && call.state?.status === "running").length === 1
    && toolCalls(await transcript(listener, route)).filter(call => call.name === "kuvo_list_projects").length === 2, "list_projects never ran again.", 30000);
  const again = await tools.call("call_tool", { name: "list_projects", arguments: {} });
  assert.equal(again.isError, false, again.text);
  assert.deepEqual(await cards(), []);
  go("go-again");
  let rows;
  await until(async () => (rows = await transcript(listener, route)).some(row => row.type === "idle"), "The turn never ended.", 30000);
}


test("Claude Code in Ask First weighs an indirect tool by its own name", { timeout: 150000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => seedSession(home, id, { directory, model: "default", permissions: rules }));
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    "weigh tools": [...callsToWeigh.flatMap(([id, name, args]) => [
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_" + id, name: "mcp__kuvo__call_tool", input: { name, arguments: args } }]),
      canUse("ask-" + id, "mcp__kuvo__call_tool", { name, arguments: args }, "toolu_" + id), { reply: "ask-" + id },
      { until: "go-" + id }, toolResult("toolu_" + id, "Tool result."),
    ]), result(["$UUID"])],
  }));
  const sent = await request(box.listener, "POST", box.route + "/prompt", { id: "msg_finder_weigh", text: "weigh tools" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const given = await until(() => [...heard(path.join(box.env.HOME, "claude-heard.jsonl"))].reverse().find(line => line.request?.subtype === "mcp_set_servers" && line.request.servers?.kuvo)?.request.servers.kuvo,
    "Claude Code was never given Kuvo's tools.", 30000);
  const tools = new Tools(given, box.env);
  t.after(() => tools.close());
  await tools.open();
  await checkWeighedTools(box, tools);
});

for (const agent of ["agy"]) {
  test(`${agent} in Ask First weighs an indirect tool by its own name`, { timeout: 150000 }, async t => {
    const acp = await scriptedAcp();
    t.after(() => acp.close());
    const id = "ses_finder";
    acp.seed(id, providers[agent], { directory: acp.home, permissions: rules });
    await acp.start();
    acp.script("weigh tools", [
      ...callsToWeigh.flatMap(([call, name, args]) => [
        { update: { sessionUpdate: "tool_call", toolCallId: call, status: "in_progress",
          name: "call_mcp_tool", kind: "execute", title: "MCP Tool call_tool",
          rawInput: { Arguments: { name, arguments: args }, ServerName: "kuvo", ToolName: "call_tool" } } },
        { ask: ["session/request_permission", { toolCall: { toolCallId: call }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
        { until: "go-" + call },
        { update: { sessionUpdate: "tool_call_update", toolCallId: call, status: "completed" } },
      ]),
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } },
    ]);
    await acp.prompt(id, "weigh tools");
    const given = await until(() => acp.sent("session/new").at(-1)?.params.mcpServers.find(each => each.name === "kuvo"),
      "ACP was never given Kuvo's tools.", 30000);
    const tools = new Tools(given, acp.env);
    t.after(() => tools.close());
    await tools.open();
    await checkWeighedTools({ env: acp.env, listener: acp.listener, route: acp.route(id) }, tools);
  });
}

test("Cursor in Ask First weighs an indirect tool by its own name", { timeout: 150000 }, async t => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  await cur.start();
  const id = "ses_finder";
  cur.seed(id, { directory: cur.home, permissions: rules });
  cur.script("weigh tools", {
    steps: [...callsToWeigh.flatMap(([callId, name, args]) => {
      const toolCall = { type: "mcp", args: { providerIdentifier: "kuvo", toolName: "call_tool", args: { name, arguments: args } } };
      return [
        { type: "tool-call-started", callId, toolCall },
        { until: "go-" + callId },
        { type: "tool-call-completed", callId, toolCall: { ...toolCall, result: { status: "success", value: { content: [{ text: { text: "Tool result." } }] } } } },
      ];
    }), { type: "text-delta", text: "Done." }, { type: "turn-ended", usage: { inputTokens: 10, outputTokens: 2, reasoningTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0 } }],
    result: { status: "finished" },
  });
  const route = cur.route(id);
  const sent = await request(cur.listener, "POST", route + "/prompt", { id: "msg_finder_weigh", text: "weigh tools" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const given = await until(() => {
    const made = cur.heard().filter(line => ["create", "resume"].includes(line.op) && line.mcpServers).at(-1)?.mcpServers;
    return Array.isArray(made) ? made.find(server => server.name === "kuvo") : made?.kuvo;
  }, "Cursor was never given Kuvo's tools.", 30000);
  const env = { HOME: cur.root };
  const tools = new Tools(given, env);
  t.after(() => tools.close());
  await tools.open();
  await checkWeighedTools({ env, listener: cur.listener, route, go: cur.go }, tools);
});

test("Claude Code's native child keeps its own role's permission on an indirect tool", { timeout: 120000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => {
      seedSession(home, id, { directory, model: "default", ...allowed });
      write(path.join(home, "box", "kuvo-settings-v1.json"), JSON.stringify({
        agents: { reviewer: { mode: "subagent", description: "Review", system: "Review.", permissions: [
          { action: "kuvo_kuvo_help", resource: "*", effect: "deny" },
        ] } },
      }));
    });
  const parent = "toolu_review", child = "toolu_help";
  const input = { name: "kuvo_help", arguments: { question: "What is a bot?" } };
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    "review": [
      ...streams("$UUID", [{ type: "tool_use", id: parent, name: "Agent", input: { subagent_type: "reviewer", description: "Review", prompt: "Review." } }]),
      ...streams("$UUID", [{ type: "tool_use", id: child, name: "mcp__kuvo__call_tool", input }]).map(frame => ({ ...frame, parent_tool_use_id: parent })),
      { until: "go-child" },
      { ...toolResult(child, "Refused."), parent_tool_use_id: parent },
      toolResult(parent, "Done."), result(["$UUID"]),
    ],
  }));
  const sent = await request(box.listener, "POST", box.route + "/prompt", { id: "msg_finder_child", text: "review" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const given = await until(() => [...heard(path.join(box.env.HOME, "claude-heard.jsonl"))].reverse().find(line => line.request?.subtype === "mcp_set_servers" && line.request.servers?.kuvo)?.request.servers.kuvo,
    "Claude Code was never given Kuvo's tools.", 30000);
  const tools = new Tools(given, box.env);
  t.after(() => tools.close());
  await tools.open();
  const childId = await until(async () => toolCalls(await transcript(box.listener, box.route)).find(call => call.name === "subagent")?.state?.metadata?.sessionID,
    "No native child was recorded.", 30000);
  await until(async () => toolCalls(await transcript(box.listener, `kuvo/agents/api/session/${childId}`)).some(call => call.name === "kuvo_kuvo_help" && call.state?.status === "running"),
    "The child's indirect call did not run.", 30000);
  const blocked = await tools.call("call_tool", input);
  assert.equal(blocked.isError, true, blocked.text);
  assert.match(blocked.text, /permissions don't allow kuvo_help/);
  write(path.join(box.env.HOME, "go-child"), "");
  await until(async () => (await transcript(box.listener, box.route)).some(row => row.type === "idle"), "The turn never ended.", 30000);
});

test("a background child can ask for an indirect tool after the parent goes idle", { timeout: 90000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => {
      seedSession(home, id, { directory, model: "default", ...allowed });
      write(path.join(home, "box", "kuvo-settings-v1.json"), JSON.stringify({
        agents: { reviewer: { mode: "subagent", description: "Review", system: "Review.", permissions: [
          { action: "kuvo_list_projects", resource: "*", effect: "ask" },
        ] } },
      }));
    });
  const parent = "toolu_review", child = "toolu_list";
  const input = { name: "list_projects", arguments: {} };
  const task = { type: "system", task_id: "bg-review", tool_use_id: parent };
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    review: [
      ...streams("$UUID", [{ type: "tool_use", id: parent, name: "Agent", input: {
        subagent_type: "reviewer", description: "Review", prompt: "Review.", run_in_background: true,
      } }]),
      { ...task, subtype: "task_started", task_type: "local_agent", is_backgrounded: true },
      toolResult(parent, "Async agent launched successfully."),
      { afterFile: "ask-after-idle", background: streams("$UUID", [
        { type: "tool_use", id: child, name: "mcp__kuvo__call_tool", input },
      ]).map(frame => ({ ...frame, parent_tool_use_id: parent })) },
      { afterFile: "end-child", background: [
        { ...toolResult(child, "Done."), parent_tool_use_id: parent },
        { ...task, subtype: "task_notification", status: "completed" },
      ] },
      result(["$UUID"]),
    ],
  }));
  const sent = await request(box.listener, "POST", box.route + "/prompt", { id: "msg_bg_review", text: "review" }, headers, 45000);
  assert.equal(sent.status, 200, sent.text);
  const childId = await until(async () => {
    const rows = await transcript(box.listener, box.route);
    return rows.at(-1)?.outcome === "succeeded" && toolCalls(rows).find(call => call.name === "subagent")?.state?.metadata?.sessionID;
  }, () => box.box.log(), 30000);
  const server = heard(path.join(box.env.HOME, "claude-heard.jsonl")).findLast(line => line.request?.servers?.kuvo).request.servers.kuvo;
  const tools = new Tools(server, box.env);
  t.after(() => tools.close());
  await tools.open();
  write(path.join(box.env.HOME, "ask-after-idle"), "");
  const childRoute = `kuvo/agents/api/session/${childId}`;
  await until(async () => toolCalls(await transcript(box.listener, childRoute)).some(call =>
    call.name === "kuvo_list_projects" && call.state?.status === "running"), () => box.box.log(), 30000);
  const pending = tools.call("call_tool", input);
  const card = await Promise.race([pending, until(async () => {
    const response = await request(box.listener, "GET", box.route + "/permission", undefined, headers);
    return (response.json.data ?? response.json)[0];
  }, () => box.box.log(), 30000)]);
  assert.equal(card.action, "kuvo_list_projects", JSON.stringify(card));
  const reply = await request(box.listener, "POST", `${box.route}/permission/${card.id}/reply`, { decision: "once" }, headers);
  assert.ok(reply.status < 300, reply.text);
  assert.equal((await pending).isError, false);
  write(path.join(box.env.HOME, "end-child"), "");
  await until(async () => (await transcript(box.listener, childRoute)).at(-1)?.outcome === "succeeded", () => box.box.log(), 30000);
});

test("a long conversation gives its latest message and a file with the middle too", { timeout: 90000 }, async t => {
  const of = "ses_history";
  const messages = Array.from({ length: 180 }, (_, i) => ({
    id: "msg_" + i, type: "user", text: `record-${1000+i} ` + "Check the project on São Paulo’s computer. ".repeat(5),
  }));
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => {
      seedSession(home, id, { directory, model: "default", ...allowed });
      seedSession(home, of, { directory });
      write(path.join(home, "agents/sessions", of, "messages.json"), JSON.stringify(messages));
    });
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    "read": [{ until: "go" }, result(["$UUID"])],
  }));
  const sent = await request(box.listener, "POST", box.route + "/prompt", { id: "msg_read", text: "read" }, headers, 45000);
  assert.equal(sent.status, 200);
  const server = await until(() => heard(path.join(box.env.HOME, "claude-heard.jsonl"))
    .find(line => line.request?.servers?.kuvo)?.request.servers.kuvo, "No tool connection", 30000);
  const tools = new Tools(server, box.env);
  t.after(() => tools.close());
  await tools.open();
  const answer = await tools.call("read_conversation", { of });
  write(path.join(box.env.HOME, "go"), "");
  assert.equal(answer.isError, false, answer.text?.slice(0, 300));
  assert.ok(answer.text.includes("record-1179"), answer.text.slice(-300));
  assert.ok(Buffer.byteLength(answer.text) < 6000, Buffer.byteLength(answer.text));
  const file = answer.text.split("\n").at(-1);
  assert.ok(fs.realpathSync(file).startsWith(fs.realpathSync(box.home) + path.sep));
  const full = fs.readFileSync(file, "utf8");
  for (const row of messages) assert.ok(full.includes(row.text.trim()), row.id);
});
