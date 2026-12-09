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
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { claudeEnvironment, headers, result, seedSession, stopFixtureHolders, streams, toolCalls, toolResult, transcript } from "./claude.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const LISTED = ["queue_show", "queue_update", "queue_add", "queue_list", "send_message", "read_conversation", "plan_limits"];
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
  go();
  let rows;
  await until(async () => (rows = await transcript(listener, route)).some(row => row.type === "idle"), "The turn never ended.", 30000);
  shownAsRun(rows);
}

test("Claude Code: a tool that isn't listed is found and run through call_tool", { timeout: 120000 }, async t => {
  const box = await onBox(t,
    (binary, home, root) => ({ ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" }),
    (home, id, directory) => seedSession(home, id, { directory, model: "default", ...allowed }));
  const call = "toolu_finder";
  write(path.join(box.env.HOME, "claude-script.json"), JSON.stringify({
    "find labels": [...streams("$UUID", [{ type: "tool_use", id: call, name: "mcp__kuvo__call_tool", input: through }]), { until: "go" }, toolResult(call, "Labels."), result(["$UUID"])],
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
  write(path.join(box.env.HOME, "codex-script.json"), JSON.stringify({
    "find labels": [["item/started", { item }], { until: "go" }, ["item/completed", { item: { ...item, status: "completed", result: { content: [] } } }]],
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
  cur.script("find labels", {
    steps: [
      { type: "tool-call-started", callId: "f1", toolCall },
      { until: "go" },
      { type: "tool-call-completed", callId: "f1", toolCall: { ...toolCall, result: { status: "success", value: { content: [{ text: { text: "Labels." } }] } } } },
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
  const acp = await scriptedAcp({ names: ["agy"], grok: false });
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
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } },
  ]);
  await acp.prompt(id, "find labels");
  const rows = await acp.idles(id);
  const said = acp.heard().filter(line => line.mcp).map(line => line.mcp);
  const [found, ran, wrapped] = said;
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
});
