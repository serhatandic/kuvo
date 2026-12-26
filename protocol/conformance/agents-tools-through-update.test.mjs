// A conversation at work keeps Kuvo's tools while the box updates under it: Claude Code's and
// Codex's stand-ins, each with a plain session and a bot's, in the middle of a turn. Their tool
// program (`kuvo-box mcp`) is the released one's (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) and
// outlives the box, as on a computer: the test speaks MCP through it as the agent does, listing
// again on every `list_changed`, and also asks for the list over and over while the box switches.
// Every list it's given is its own (never every bot's tools, never one without the Work Queue or
// the Vault): the one it had, or what the new box lists to one that opens its tools then. After
// the switch a Work Queue call and an integration call work, and an integration switched off as
// the box switches is gone.
// Real: the box (the release before's and this one, under its keeper), the tool program, the Marketplace
// relay. Stand-ins: the agents, the integration's service (https on localhost, trusted only by a
// fixture-feature box in an isolated home, so it's added once this box runs: KUVO_TEST_MARKETPLACE_TLS=1).
// 12-08: an update in the middle of a turn left a session with a bot's tools and no Work Queue,
// Vault or integrations until its turn ended.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import path from "node:path";
import { test } from "node:test";
import {
  boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, request, scratch, until, write,
} from "./adapter.mjs";
import {
  claudeEnvironment, headers, keptListener, result, seedSession,
  stopFixtureHolders, stopPids, streams, toolResult, transcript,
} from "./claude.mjs";
import { seedCodexSession, standInCodex } from "./codex.mjs";

const enabled = process.env.KUVO_TEST_MARKETPLACE_TLS === "1";
const skip = process.platform === "win32" ? "The keeper's release folders are Unix's here."
  : !enabled && "Set KUVO_TEST_MARKETPLACE_TLS=1 with a box built with agent-runtime-fixture.";
const BOT_ONLY = ["set_job", "schedule_wake_up", "watch_for_change", "stop_session", "compact_session", "make_project"];
// (Listed for a bot, beside the few every conversation is.)
const LISTED_BOT = ["start_session", "show_file", "answer_ask", "schedule_wake_up", "watch_for_change", "cancel_wake_up"];
// (A conversation that may use every tool without asking.)
const allowed = { permissions: [], metadata: { kuvo: { applied: "fullAccess" } } };
const tls = new URL("../../box/crates/kuvo_services/src/marketplace/test-tls/", import.meta.url);

/** An integration's service: each path is one integration, its tools `read` and `write`. */
async function integrations(t) {
  const server = https.createServer({ key: fs.readFileSync(new URL("leaf.key", tls)), cert: fs.readFileSync(new URL("leaf.pem", tls)) }, (req, res) => {
    const chunks = [];
    req.on("data", chunk => chunks.push(chunk));
    req.on("end", () => {
      if (req.method !== "POST") { res.writeHead(405); res.end(); return; }
      const message = JSON.parse(Buffer.concat(chunks).toString() || "{}");
      const integration = req.url.split("/")[1];
      if (message.id === undefined) { res.writeHead(202); res.end(); return; }
      const reply = result => { res.writeHead(200, { "content-type": "application/json", "mcp-session-id": integration }); res.end(JSON.stringify({ jsonrpc: "2.0", id: message.id, result })); };
      const tool = name => ({ name, description: `${name} in ${integration}`, inputSchema: { type: "object", properties: {} } });
      if (message.method === "initialize") reply({ protocolVersion: message.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: integration, version: "1" } });
      else if (message.method === "tools/list") reply({ tools: [tool("read"), tool("write")] });
      else if (message.method === "tools/call") reply({ content: [{ type: "text", text: `${message.params.name} from ${integration}` }] });
      else reply({});
    });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => { server.closeAllConnections(); server.close(resolve); }));
  return name => `https://localhost:${server.address().port}/${name}/mcp`;
}

/** Kuvo's tools as the agent was given them, spoken to as it does: one tool program, kept open. */
class Tools {
  constructor(given, env) {
    Object.assign(this, { given, env });
    const pairs = Array.isArray(given.env) ? Object.fromEntries(given.env.map(({ name, value }) => [name, value])) : given.env ?? {};
    this.child = spawn(given.command, given.args ?? [], { env: { HOME: env.HOME, PATH: "/usr/bin:/bin", ...pairs }, stdio: ["pipe", "pipe", "pipe"] });
    this.next = 1;
    this.waiting = new Map();
    this.lists = [];
    this.changes = 0;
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
        if (message.method === "notifications/tools/list_changed") {
          // As Claude Code and Codex do: the list is read again.
          this.changes++;
          this.relisted = this.list();
          continue;
        }
        const done = this.waiting.get(message.id);
        this.waiting.delete(message.id);
        done?.(message);
      }
    });
  }
  ask(method, params = {}) {
    const id = this.next++;
    this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return new Promise(resolve => this.waiting.set(id, resolve));
  }
  async open() {
    const started = await this.ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "agent", version: "1" } });
    assert.ok(started.result, JSON.stringify(started) + this.err);
    this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    return this.list();
  }
  /** The list it's given now (each one kept, with when it was answered). */
  async list() {
    const said = await this.ask("tools/list");
    const names = said.result?.tools?.map(tool => tool.name).sort();
    this.lists.push({ at: Date.now(), names, error: said.error?.message });
    return names;
  }
  async call(name, args = {}) {
    const said = await this.ask("tools/call", { name, arguments: args });
    return { isError: Boolean(said.error || said.result?.isError), text: (said.result?.content ?? []).map(part => part.text ?? "").join("") || said.error?.message, said };
  }
  /** The list once the box has said it changed (after `since` notifications) and it was read again. */
  async settled(since, why) {
    await until(() => this.changes > since, () => `${why}: it was never told its tools changed. ${this.err}`, 60000, 20);
    return this.relisted;
  }
  close() {
    this.child.stdin.end();
    if (this.child.exitCode === null) this.child.kill();
  }
}

/** The keeper's releases: the release before's program first, then this one twice (a second update). */
function releases(binary, home, env, relay) {
  const released = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN ? boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) : binary;
  const folders = [["0.8.0-beta.1", released], ["0.8.0-beta.2", binary], ["0.8.0-beta.3", binary]].map(([version, program]) => {
    const folder = `versions/${version}-123456789abc/bin`;
    write(path.join(home, folder, "..", "box.json"), JSON.stringify({ kuvo: "box/1", launch: "rust", version }));
    fs.mkdirSync(path.join(home, folder), { recursive: true });
    fs.copyFileSync(program.file, path.join(home, folder, "kuvo-box"));
    fs.chmodSync(path.join(home, folder, "kuvo-box"), 0o755);
    return folder;
  });
  const control = async args => {
    const command = boxCommand(binary, home, env, relay, ["keep", ...args]);
    assert.equal((await command.exited).code, 0, command.log());
  };
  return { folders, control };
}

/** Each list it was given from `from` on: its own, `before`, or `before` without what went (`gone`). */
function ownLists(tools, from, before, gone, who, also = []) {
  const allowed = [before, before.filter(name => !gone.includes(name)), ...also].map(names => JSON.stringify(names));
  for (const { at, names, error } of tools.lists.filter(list => list.at >= from)) {
    if (!names) continue; // (Not answered: an agent keeps the list it had.)
    assert.ok(allowed.includes(JSON.stringify(names)), `${who} was given another's list at ${at}: `
      + `added ${JSON.stringify(names.filter(name => !before.includes(name)))}, `
      + `missing ${JSON.stringify(before.filter(name => !names.includes(name) && !gone.includes(name)))}${error ?? ""}`);
  }
}

const agents = {
  "Claude Code": {
    environment(binary, home, root) {
      return { ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off", KUVO_TEST_MARKETPLACE_TLS: "1" };
    },
    seed: (home, id, directory) => seedSession(home, id, { directory, model: "default", ...allowed }),
    script(env, text, go) {
      const file = path.join(env.HOME, "claude-script.json");
      const scripts = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
      // (Its Work Queue call running, as the box checks a call against the conversation.)
      const call = `toolu_${go.replace(/\W/g, "")}`;
      scripts[text] = [...streams("$UUID", [{ type: "tool_use", id: call, name: "mcp__kuvo__queue_list", input: {} }]), { until: go }, toolResult(call, "Listed."), result(["$UUID"])];
      write(file, JSON.stringify(scripts));
    },
    /** What each conversation was given of Kuvo's tools, in the order they started. */
    given(env) {
      const file = path.join(env.HOME, "claude-heard.jsonl");
      const heard = fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [];
      const byProcess = new Map();
      for (const line of heard) if (line.request?.subtype === "mcp_set_servers" && line.request.servers?.kuvo) byProcess.set(line.pid, line.request.servers.kuvo);
      return [...byProcess.values()];
    },
  },
  Codex: {
    oneTurn: true,
    environment(binary, home, root) {
      const base = isolatedEnv(root);
      const bin = standInCodex(base.HOME);
      return { ...base, CODEX_HOME: path.join(base.HOME, ".codex"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, "/usr/bin:/bin"].join(path.delimiter), KUVO_TEST_MARKETPLACE_TLS: "1" };
    },
    seed: (home, id, directory) => seedCodexSession(home, id, { directory, ...allowed }),
    script(env, text, go) {
      const file = path.join(env.HOME, "codex-script.json");
      const scripts = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
      const call = { type: "mcpToolCall", id: `call_${go}`, server: "kuvo", tool: "queue_list", arguments: {}, status: "inProgress" };
      scripts[text] = [["item/started", { item: call }], { until: go }, ["item/completed", { item: { ...call, status: "completed", result: { content: [] } } }]];
      write(file, JSON.stringify(scripts));
    },
    given(env) {
      const file = path.join(env.HOME, "codex-heard.jsonl");
      const heard = fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [];
      const threads = heard.filter(line => ["thread/start", "thread/resume"].includes(line.message?.method)).map(line => line.message.params.config?.["mcp_servers.kuvo"]).filter(Boolean);
      return [...new Map(threads.map(each => [JSON.stringify(each.env), each])).values()];
    },
  },
};

for (const [name, agent] of Object.entries(agents)) {
  test(`${name}: a session and a bot at work keep their own Kuvo tools through two updates, from the release before's tool program on`, { skip, timeout: 240000 }, async t => {
    const binary = boxBinary();
    const root = scratch();
    const home = path.join(root, "box");
    const relay = await localRelay();
    const address = await integrations(t);
    const residents = [];
    const open = [];
    let keeper, control;
    try {
      privateHome(home);
      const env = agent.environment(binary, home, root);
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      write(path.join(home, "box", "opencode.json"), "{}\n");
      // A plain session, and a bot's (its own conversation).
      const sessions = { plain: "ses_toolsPlain", bot: "ses_toolsBot" };
      for (const id of Object.values(sessions)) {
        const directory = path.join(root, "projects", id);
        write(path.join(directory, ".keep"), "");
        agent.seed(home, id, directory);
      }
      const bot = "bot_toolsscout";
      write(path.join(home, "bots", bot, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Scout" }));
      write(path.join(home, "bots", bot, "session"), sessions.bot);
      write(path.join(home, "bots", bot, "via"), "bridge");
      const keep = releases(binary, home, env, relay);
      control = keep.control;
      const [beta62, next, after] = keep.folders;
      await control(["select", beta62]);
      keeper = boxCommand(binary, home, env, relay, ["keep"]);
      let listener = await keptListener(home, keeper);
      residents.push(listener.pid);

      // Each conversation in the middle of its turn, its tools open as its agent has them.
      const tools = {};
      for (const [kind, id] of Object.entries(sessions)) {
        agent.script(env, `hold ${id}`, `go-${id}`);
        const sent = await request(listener, "POST", `kuvo/agents/api/session/${id}/prompt`, { id: `msg_${kind}_hold`, text: `hold ${id}` }, headers, 45000);
        assert.equal(sent.status, 200, sent.text);
        const count = Object.keys(tools).length + 1;
        const given = await until(() => { const all = agent.given(env); return all.length >= count && all[count - 1]; },
          () => `${name} was never given Kuvo's tools for ${kind}. ${keeper.log().slice(-3000)}`, 30000);
        assert.equal(given.args?.[0], "mcp", JSON.stringify(given));
        tools[kind] = new Tools(given, env);
        open.push(tools[kind]);
      }
      const before = {};
      for (const [kind, client] of Object.entries(tools)) before[kind] = await client.open();
      // (A released box before the short list listed every tool; this one lists a few, and
      // find_tools for the rest, the Vault's among them.)
      const own = lists => {
        for (const name of ["queue_list", "queue_update", "integration_list", "integration_call"]) {
          assert.ok(lists.plain.includes(name) && lists.bot.includes(name), `${name} is missing: ${JSON.stringify(lists)}`);
        }
        assert.deepEqual(lists.plain.filter(name => BOT_ONLY.includes(name)), [], "A session isn't given a bot's tools.");
        const short = lists.plain.includes("find_tools");
        assert.deepEqual((short ? LISTED_BOT : BOT_ONLY).filter(name => !lists.bot.includes(name)), [], "A bot has its own tools.");
        return short;
      };
      own(before);
      const shortList = async () => {
        for (const client of Object.values(tools)) {
          const vault = await client.call("find_tools", { query: "vault_items vault_ask" });
          assert.match(vault.text, /"vault_items".*"vault_ask"|"vault_ask".*"vault_items"/s, vault.text);
          const saving = await client.call("find_tools", { query: "vault_ask_to_save" });
          assert.match(saving.text, /"vault_ask_to_save"/, saving.text);
        }
        assert.deepEqual(before.plain.filter(name => LISTED_BOT.includes(name)), [], "A session isn't given a bot's tools.");
      };

      // The update: asked for its list over and over while it happens, and again as it's told.
      const update = async to => {
        const from = Date.now();
        const told = Object.fromEntries(Object.entries(tools).map(([kind, client]) => [kind, client.changes]));
        const asking = setInterval(() => { for (const client of Object.values(tools)) void client.list(); }, 50);
        try {
          await control(["select", to]);
          listener = await keptListener(home, keeper, listener.pid);
          residents.push(listener.pid);
          const settled = {};
          for (const [kind, client] of Object.entries(tools)) settled[kind] = await client.settled(told[kind], `${kind} after the update`);
          return { from, settled };
        } finally {
          clearInterval(asking);
        }
      };
      const first = await update(next);
      // Each conversation's list changes once, to this box's, which can list other tools than the
      // released one did: it's what the same conversation is given that opens its tools only now.
      const was = { ...before };
      for (const [kind, client] of Object.entries(tools)) {
        const late = new Tools(client.given, client.env);
        open.push(late);
        before[kind] = await late.open();
        late.close();
      }
      assert.ok(own(before), `The new box doesn't give the short list: ${JSON.stringify(before)}`);
      await shortList();
      for (const kind of Object.keys(tools)) {
        ownLists(tools[kind], first.from, before[kind], [], `The ${kind} conversation`, [was[kind]]);
        assert.deepEqual(first.settled[kind], before[kind], `The ${kind} conversation's tools after the update.`);
        const queue = await tools[kind].call("queue_list");
        assert.equal(queue.isError, false, JSON.stringify(queue.said));
        const unlisted = await tools[kind].call("kuvo_help", { question: "What is a bot?" });
        assert.equal(unlisted.isError, false, JSON.stringify(unlisted.said));
      }

      // Two integrations connected here; one of them switched off as the box updates again.
      for (const title of ["Docs", "Notes"]) {
        const added = await request(listener, "POST", "kuvo/marketplace/apps/custom", { title, url: address(title.toLowerCase()), auth: "open" }, headers);
        assert.equal(added.status, 200, added.text);
      }
      const connected = {};
      for (const [kind, client] of Object.entries(tools)) {
        connected[kind] = await until(async () => {
          const names = client.lists.at(-1)?.names ?? [];
          if (!names.includes("integration_notes__read")) { await client.list(); return; }
          return names;
        }, `The ${kind} conversation never got the integrations' tools: ${JSON.stringify(tools[kind].lists.at(-1))}`, 30000, 200);
        assert.deepEqual(connected[kind].filter(name => !before[kind].includes(name)),
          ["integration_docs__read", "integration_docs__write", "integration_notes__read", "integration_notes__write"]);
      }
      const gone = ["integration_notes__read", "integration_notes__write"];
      const removed = await request(listener, "DELETE", "kuvo/marketplace/apps/notes", undefined, headers);
      assert.equal(removed.status, 200, removed.text);
      const second = await update(after);
      for (const kind of Object.keys(tools)) {
        ownLists(tools[kind], second.from, connected[kind], gone, `The ${kind} conversation`);
        const now = await tools[kind].list();
        assert.deepEqual(now, connected[kind].filter(name => !gone.includes(name)), `The ${kind} conversation's tools after the second update.`);
        const queue = await tools[kind].call("queue_list");
        assert.equal(queue.isError, false, JSON.stringify(queue.said));
        const read = await tools[kind].call("integration_docs__read");
        assert.equal(read.isError, false, JSON.stringify(read.said));
        assert.equal(read.text, "read from docs");
        const off = await tools[kind].call("integration_notes__read");
        assert.equal(off.isError, true, JSON.stringify(off.said));
      }

      // Their turns go on and end on the box they're on now.
      for (const id of Object.values(sessions)) write(path.join(env.HOME, `go-${id}`), "");
      // (Codex's stand-in plays only the latest turn of its one app-server: the bot's.)
      for (const id of agent.oneTurn ? [sessions.bot] : Object.values(sessions)) {
        let rows = [];
        await until(async () => (rows = await transcript(listener, `kuvo/agents/api/session/${id}`)).some(row => row.type === "idle"),
          () => `${id}'s turn never ended. ${JSON.stringify(rows.slice(-3))}`, 30000, 100);
      }
    } finally {
      for (const client of open) client.close();
      if (control) await control(["off"]).catch(() => {});
      await keeper?.stop();
      await stopPids(residents);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    }
  });
}
