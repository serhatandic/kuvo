// Keep the resident (and an older release's bridge) on the same private, local CLI fixture.
import { releasedFixture } from "./released-pack.mjs";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { standInClaude } from "./stand-ins/claude-stand-in.mjs";
import assert from "node:assert/strict";
import {
  boxBinary, boxCommand, isolatedEnv, keptRows, launch, localRelay, privateHome, readJSON, request, scratch,
  releasedStart, startBox, typescriptRuntime, until, write,
} from "./adapter.mjs";

export const headers = { "x-kuvo-from": "app" };
export const provider = "claude-code";

export function claudeEnvironment(binary, home, env, fixture) {
  const bin = standInClaude({
    root: env.HOME,
    agents: binary.typescript ? path.join(home, "agents") : undefined,
    ...fixture,
  });
  const system = process.platform === "win32" ? [path.join(env.SystemRoot, "System32"), path.dirname(binary.file)].join(path.delimiter) : "/usr/bin:/bin";
  return { ...env, KUVO_TEST_PATH_ONLY: "1", PATH: [bin, system].join(path.delimiter) };
}

export async function startClaudeBridge(binary, home, env, { engine, bundle = binary.typescript && releasedFixture("kuvo-agents.js") } = {}) {
  if (!binary.typescript) return undefined;
  fs.rmSync(path.join(home, "run", "bridge.json"), { force: true });
  assert.ok(bundle, "Set KUVO_CONFORMANCE_BRIDGE to the stored release.");
  const bridge = launch(typescriptRuntime(), ["--config=/dev/null", "--no-env-file", bundle], {
    ...env, KUVO_HOME: home, KUVO_AGENTS_REMOTE: "1", KUVO_AGENTS_PORT: String(await freePort()),
    KUVO_AGENTS_HOME: path.join(home, "agents"), KUVO_AGENTS_PASSWORD: "fixture",
    KUVO_SANDBOX: "off", BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0",
    ...(engine && { KUVO_ENGINE_PORT: String(engine.port), OPENCODE_PASSWORD: "fixture-engine" }),
  }, home);
  try {
    await until(() => fs.existsSync(path.join(home, "run", "bridge.json")),
      () => "The TypeScript bridge never published its fixture listener. " + bridge.log());
    return bridge;
  } catch (error) {
    await bridge.stop();
    throw error;
  }
}

export async function keptListener(home, keeper, previous) {
  return until(async () => {
    const file = path.join(home, "run", "serve.json");
    let listener;
    try { listener = readJSON(file); }
    catch (error) {
      // During a release switch the old listener's record can disappear between reads.
      if (error.code === "ENOENT") return;
      throw error;
    }
    if (listener.pid === previous) return;
    try {
      const info = await request(listener, "GET", "kuvo/info", undefined, headers, 1000);
      return info.status === 200 && listener;
    } catch {
      return;
    }
  }, () => "The keeper did not publish a ready resident. " + keeper.log(), 25000);
}

export async function transcript(listener, route) {
  const answer = await request(listener, "GET", route + "/message?order=asc", undefined, headers);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.data;
}

// The completed parent in the child-continuity cases has a plain prompt, one
// subagent step and a successful end. Its saved conversation must stay the
// same, even if the successor knows how to describe it in more detail.
export function assertPreservedParentTranscript(after, before, sameProgram) {
  if (sameProgram) {
    assert.deepEqual(after, before);
    return;
  }
  const expected = structuredClone(before);
  for (const [index, row] of expected.entries()) {
    const current = after[index] ?? {};
    if (row.type === "user") {
      // Older releases didn't offer Edit in a non-Git conversation. The
      // successor can edit its text without taking any files back.
      if (row.canEdit === false) row.canEdit = true;
      if (!Object.hasOwn(row, "attachments") && Object.hasOwn(current, "attachments")) {
        row.attachments = [];
      }
    }
    if (row.type === "assistant" && row.content?.length === 1
        && row.content[0].type === "tool" && row.content[0].name === "subagent"
        && row.metadata?.kuvo?.stepGroups === undefined
        && current.metadata?.kuvo?.stepGroups !== undefined) {
      row.metadata ??= {};
      row.metadata.kuvo ??= {};
      row.metadata.kuvo.stepGroups = [{ key: row.id, parts: [0] }];
    }
    if (row.type === "idle" && row.outcome === "succeeded") {
      for (const field of ["line", "tone"]) {
        if (!Object.hasOwn(row, field) && Object.hasOwn(current, field)) {
          row[field] = null;
        }
      }
    }
  }
  // All other fields (including display fields the predecessor already knew)
  // must match: IDs, ordering, words, tool calls, outcomes, times, metadata.
  assert.deepEqual(after, expected);
}

export function holderRecords(home) {
  const folder = path.join(home, "run", "agents", "hold");
  if (!fs.existsSync(folder)) return [];
  // A holder removes its own record as it exits, so one listed may be gone when read.
  return fs.readdirSync(folder).filter(name => /^[a-f\d]{12}\.json$/.test(name)).flatMap(name => {
    try { return [readJSON(path.join(folder, name))]; }
    catch (error) { if (error.code === "ENOENT") return []; throw error; }
  });
}

export function heldClaude(home, session) {
  return holderRecords(home).find(record => record.meta?.provider === provider && record.meta?.session === session);
}

// Stops the holders this case started and waits for them to exit, so the scratch home can go.
export async function stopFixtureHolders(home) {
  const folder = path.join(home, "run", "agents", "hold");
  const journals = () => fs.existsSync(folder) ? fs.readdirSync(folder).filter(name => /^[a-f\d]{12}\.journal$/.test(name)) : [];
  const stopped = new Set();
  // (Stopped outright on Windows, a holder leaves its journal: one with a record is known gone.)
  const known = new Set();
  const stopNew = async () => {
    const records = holderRecords(home).filter(record => !stopped.has(record.pid));
    for (const record of records) {
      stopped.add(record.pid);
      known.add(`${record.id}.journal`);
    }
    await stopPids(records.map(record => record.pid));
  };
  await stopNew();
  // A holder still starting as its resident went (on Windows, ended outright) has no record yet:
  // it's stopped once it has one, or ends by itself, its journal with it.
  const deadline = Date.now() + 10000;
  while (journals().some(name => !known.has(name)) && Date.now() < deadline) {
    await stopNew();
    await new Promise(done => setTimeout(done, 50));
  }
}

export async function stopPids(pids) {
  pids = pids.filter(pid => Number.isInteger(pid) && pid > 1);
  const alive = pid => {
    try { process.kill(pid, 0); return true; }
    catch (error) { if (error.code === "ESRCH") return false; throw error; }
  };
  for (const pid of pids) {
    try { process.kill(pid, "SIGTERM"); }
    catch (error) { if (error.code !== "ESRCH") throw error; }
  }
  const deadline = Date.now() + 10000;
  while (pids.some(alive) && Date.now() < deadline) await new Promise(done => setTimeout(done, 50));
}

export function seedSession(home, id, { directory = home, model = "opus", permissions, agent = "build", metadata } = {}) {
  write(path.join(home, "agents/sessions", id, "session.json"), JSON.stringify({
    id, title: "Claude fixture", projectID: "fixture", agent, ...(permissions && { permissions }), ...(metadata && { metadata }),
    location: { directory }, model: { providerID: provider, id: model },
    time: { created: 1, updated: 1 }, cost: 0,
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  }));
}

// Two Rust releases in a scratch home, and the keeper command that picks one.
// The release-continuity cases can run against an actual earlier executable, not
// only two installations of the current build.
export function twoReleases(binary, home, env, relay, options) {
  const old = "versions/0.8.0-beta.1-123456789abc/bin";
  const next = "versions/0.8.0-beta.2-123456789abc/bin";
  const previous = options === null || options?.released === false ? null : process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  const predecessor = previous ? boxBinary(previous) : binary;
  assert.equal(predecessor.typescript, false, "Holder continuity is Rust-to-Rust.");
  // The keeper looks up this installed name even when the runner renamed its build.
  const executable = process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box";
  for (const [folder, version, program] of [[old, "0.8.0-beta.1", predecessor], [next, "0.8.0-beta.2", binary]]) {
    const installed = path.join(home, folder, executable);
    write(path.join(home, folder, "..", "box.json"), JSON.stringify({ kuvo: "box/1", launch: "rust", version }));
    fs.mkdirSync(path.dirname(installed), { recursive: true });
    try { fs.linkSync(program.file, installed); }
    catch { fs.copyFileSync(program.file, installed); }
    if (process.platform === "win32") {
      const dll = path.join(path.dirname(program.file), "libunwind.dll");
      if (fs.existsSync(dll)) fs.copyFileSync(dll, path.join(path.dirname(installed), "libunwind.dll"));
    }
  }
  const control = async args => {
    const command = boxCommand(binary, home, env, relay, ["keep", ...args]);
    assert.equal((await command.exited).code, 0, command.log());
  };
  return { old, next, control, sameProgram: predecessor.file === binary.file };
}

/**
 * The engine as far as an older release's bridge asks it here: the computer's settings (`/api/config`),
 * with the policies (Settings › Permissions' Blocks) the Rust resident reads from the same
 * `box/opencode.json`. Nothing else.
 */
export async function settingsEngine(home) {
  const server = http.createServer((incoming, reply) => {
    const url = new URL(incoming.url, "http://engine");
    if (incoming.method === "GET" && ["/api/config", "/api/agent"].includes(url.pathname)) {
      let settings = {};
      try { settings = readJSON(path.join(home, "box", "opencode.json")); } catch {}
      // The real engine always lists its built-in agents, even with no custom roles.
      // An empty list means the folder has not loaded yet, not that its roles were removed.
      // They come with the engine's own rules: reading a .env file asks, and so does working
      // outside the project (Kuvo's plugin), as a real engine says them.
      const own = [
        { action: "*", resource: "*", effect: "allow" },
        { action: "read", resource: "*.env", effect: "ask" },
        { action: "read", resource: "*.env.*", effect: "ask" },
        { action: "read", resource: "*.env.example", effect: "allow" },
        { action: "external_directory", resource: "*", effect: "ask" },
      ];
      const listed = Object.entries({ build: { mode: "primary", permissions: own }, plan: { mode: "primary", permissions: own }, ...settings.agents }).map(([id, entry]) => {
        const model = typeof entry.model === "string" && entry.model.includes("/") ? {
          providerID: entry.model.slice(0, entry.model.indexOf("/")), id: entry.model.slice(entry.model.indexOf("/") + 1),
        } : entry.model;
        return { ...entry, id, ...(model ? { model } : {}) };
      });
      reply.writeHead(200, { "content-type": "application/json" });
      reply.end(JSON.stringify({ data: url.pathname === "/api/agent" ? listed : settings }));
      return;
    }
    reply.writeHead(404, { "content-type": "application/json" });
    reply.end("{}");
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  return { port: server.address().port, close: () => new Promise(resolve => server.close(resolve)) };
}

export async function freePort() {
  const server = net.createServer();
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return port;
}

// One resident on a scripted Claude stand-in, shared by a file's cases: each case seeds its own
// session and scripts its own prompts.
export async function scriptedClaude(fixture = {}) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  privateHome(home);
  const { env: given = {}, released = false, ...standIn } = fixture;
  // (`env`: what the resident is started with besides, as a released launcher sets it;
  // `released`: as a released box's start runs it, whole.)
  const plain = { ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true, ...standIn }), KUVO_SANDBOX: "off", ...given };
  const env = released ? releasedStart(home, plain) : plain;
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  let resident, listener;
  const scripts = {};
  const heardFile = path.join(env.HOME, "claude-heard.jsonl");
  const claude = {
    binary, home, env,
    get listener() { return listener; },
    async start(version = binary) {
      resident = startBox({ binary: version, home, env, relay });
      listener = await resident.ready();
      return listener;
    },
    async stop() {
      await resident?.stop();
      resident = undefined;
    },
    async crash() {
      resident.child.kill("SIGKILL");
      await resident.exited;
      resident = undefined;
    },
    async close() {
      await claude.stop();
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
    log: () => resident?.log() ?? "",
    /** What the prompt whose first line is `text` makes the stand-in do. */
    script(text, steps) {
      scripts[text] = steps;
      write(path.join(env.HOME, "claude-script.json"), JSON.stringify(scripts));
    },
    /** The next Claude Code started for a conversation says `stderr` and stops with `exit`, before it
     * reads anything (once `until` is there, leaving `linger` running: see the stand-in). Set
     * `repeat` to make every retry fail until the scenario removes claude-start.json. */
    stopsAsItStarts(stderr, more = {}) {
      write(path.join(env.HOME, "claude-start.json"), JSON.stringify({ stderr, exit: 1, ...more }));
    },
    /** What the stand-in read: its arguments and every line, from each Claude Code it ran. (What
     * follows the last line's end is still being written.) */
    heard: () => fs.existsSync(heardFile)
      ? fs.readFileSync(heardFile, "utf8").split("\n").slice(0, -1).filter(Boolean).map(line => JSON.parse(line)) : [],
    seed: (id, options) => seedSession(home, id, options),
    /** What a command Claude Code left running (its task `task`) has printed so far. */
    printed(task, text) {
      const file = path.join(env.HOME, "claude-task-output.json");
      const outputs = fs.existsSync(file) ? readJSON(file) : {};
      if (text === undefined) delete outputs[task];
      else outputs[task] = text;
      write(file, JSON.stringify(outputs));
    },
    /** What the box says runs besides the session's turn (`kuvo/work/background…`). */
    async work(suffix = "") {
      const answer = await request(listener, "GET", `kuvo/work/background${suffix}`, undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    },
    /** Lets a script waiting `{until: name}` go on. */
    go: name => write(path.join(env.HOME, name), ""),
    /** The session as it's saved (its totals, once a turn ends). */
    saved: id => readJSON(path.join(home, "agents/sessions", id, "session.json")),
    route: id => `kuvo/agents/api/session/${id}`,
    async prompt(id, text, more = {}) {
      const answer = await request(listener, "POST", claude.route(id) + "/prompt", {
        id: `msg_${id.replace(/^ses_/, "")}_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
        text, ...more,
      }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
    },
    rows: id => transcript(listener, claude.route(id)),
    kept: id => keptRows(home, id),
    async idles(id, count = 1, why = "The Claude turn never ended.") {
      let rows = [];
      return until(async () => {
        rows = await claude.rows(id);
        return rows.filter(row => row.type === "idle").length >= count && rows;
      }, () => [why, JSON.stringify(rows.slice(-4)), JSON.stringify(claude.heard().slice(-6)), claude.log()].join("\n"), 20000);
    },

    /** Asks for a summary now: its state, or the refusal. */
    async compact(id) {
      return request(listener, "POST", claude.route(id) + "/compact", {}, headers, 20000);
    },
    /** Stop on what the session left running besides its turn. */
    async stopBackground(id) {
      const answer = await request(listener, "DELETE", claude.route(id) + "/background", undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
    },
    async interrupt(id) {
      const answer = await request(listener, "POST", claude.route(id) + "/interrupt", {}, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    },
    /** The box's answer to `request`, from the Claude Code that took the session's first message. */
    answered: (session, request_) => until(() => {
      const heard = claude.heard();
      const pid = heard.find(line => line.type === "user" && line.message?.content?.some?.(part =>
        part.type === "text" && part.text.startsWith(`go ${session}`)))?.pid;
      return heard.find(line => line.pid === pid && line.type === "control_response"
        && line.response?.request_id === request_)?.response;
    }, `The box never answered ${request_} in ${session}.`),
    async permissions(id) {
      const answer = await request(listener, "GET", claude.route(id) + "/permission", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async replyPermission(id, request_, decision, message) {
      const body = message === undefined ? { decision } : { decision, message };
      const answer = await request(listener, "POST", `${claude.route(id)}/permission/${request_}/reply`, body, headers);
      assert.ok(answer.status < 300, answer.text);
    },
    async forms(id) {
      const answer = await request(listener, "GET", claude.route(id) + "/form", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async replyForm(id, form, answers) {
      return request(listener, "POST", `${claude.route(id)}/form/${form}/reply`, { answer: answers }, headers);
    },
    async dismissForm(id, form, message) {
      const words = message === undefined ? "" : `?message=${encodeURIComponent(message)}`;
      return request(listener, "DELETE", `${claude.route(id)}/form/${form}${words}`, undefined, headers);
    },
    async selectAgent(id, agent) {
      return request(listener, "POST", `${claude.route(id)}/agent`, { agent }, headers);
    },
    async session(id) {
      const answer = await request(listener, "GET", `kuvo/agents/api/session/${id}`, undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data;
    },
  };
  return claude;
}

/** A request's reply as Claude Code streams it: each block whole as it ends, with its usage. */
export function streams(uuid, blocks, usage = { input: 10, read: 0, write: 0, output: 5 }) {
  const id = `msg_${Math.random().toString(36).slice(2)}`;
  const event = event => ({ type: "stream_event", event, parent_tool_use_id: null, session_id: "$SESSION" });
  const frames = [event({ type: "message_start", message: { id, usage: { input_tokens: usage.input, cache_read_input_tokens: usage.read, cache_creation_input_tokens: usage.write, output_tokens: 1 } } })];
  blocks.forEach((block, index) => {
    if (block.type === "text") {
      frames.push(event({ type: "content_block_start", index, content_block: { type: "text", text: "" } }));
      frames.push(event({ type: "content_block_delta", index, delta: { type: "text_delta", text: block.text } }));
    } else if (block.type === "thinking") {
      frames.push(event({ type: "content_block_start", index, content_block: { type: "thinking", thinking: "", signature: "" } }));
      frames.push(event({ type: "content_block_delta", index, delta: { type: "thinking_delta", thinking: block.thinking } }));
    } else {
      frames.push(event({ type: "content_block_start", index, content_block: { ...block, input: {} } }));
      frames.push(event({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: JSON.stringify(block.input) } }));
    }
    frames.push(event({ type: "content_block_stop", index }));
    frames.push({ type: "assistant", message: { id, role: "assistant", content: [block] }, parent_tool_use_id: null, session_id: "$SESSION", user_message_uuids: [uuid] });
  });
  frames.push(event({ type: "message_delta", delta: { stop_reason: blocks.some(block => block.type === "tool_use") ? "tool_use" : "end_turn" }, usage: { output_tokens: usage.output } }));
  frames.push(event({ type: "message_stop" }));
  return frames;
}

/** It says `text` and runs a command until `until`: what changes in its folder meanwhile, it changed. */
export function changesFiles(text, until, then = []) {
  return [...streams("$UUID", [{ type: "text", text }, { type: "tool_use", id: "toolu_" + until, name: "Bash", input: { command: "make files" } }]),
    { until }, toolResult("toolu_" + until, "ok"), ...then, result(["$UUID"])];
}

/** What a tool came back with, and Claude Code's own account of it. */
export function toolResult(id, content, { error, structured } = {}) {
  return { type: "user", message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content, is_error: error }] }, parent_tool_use_id: null, session_id: "$SESSION", tool_use_result: structured };
}

export function result(uuids, subtype = "success", more = {}) {
  return { type: "result", subtype, is_error: subtype !== "success", result: "", session_id: "$SESSION", user_message_uuids: uuids, ...more };
}

/** Claude Code asking whether it may use a tool, as `request` (the box answers it). */
export function canUse(request_id, tool_name, input, tool_use_id, more = {}) {
  return { type: "control_request", request_id, request: { subtype: "can_use_tool", tool_name, input, tool_use_id, ...more } };
}

/** Claude Code running the box's PreToolUse hook before a tool, as `request` (the box answers it). */
export function hook(request_id, tool_name, tool_input, tool_use_id) {
  return { type: "control_request", request_id, request: { subtype: "hook_callback", callback_id: "$HOOK", tool_use_id, input: { hook_event_name: "PreToolUse", tool_name, tool_input, tool_use_id } } };
}

/** Like Bun's `toMatchObject`: objects in part, lists whole. */
export function assertMatch(actual, expected, at = "value") {
  if (expected === null || typeof expected !== "object") {
    assert.deepEqual(actual, expected, `${at}: ${JSON.stringify(actual)}`);
    return;
  }
  if (Array.isArray(expected)) {
    assert.ok(Array.isArray(actual), `${at} should be a list: ${JSON.stringify(actual)}`);
    assert.equal(actual.length, expected.length, `${at} should have ${expected.length}: ${JSON.stringify(actual)}`);
    expected.forEach((each, index) => assertMatch(actual[index], each, `${at}[${index}]`));
    return;
  }
  assert.ok(actual && typeof actual === "object", `${at} should be an object: ${JSON.stringify(actual)}`);
  for (const [key, each] of Object.entries(expected)) assertMatch(actual[key], each, `${at}.${key}`);
}

export const askFirst = ["edit", "write", "patch", "shell", "webfetch", "external_directory"]
  .map(action => ({ action, resource: "*", effect: "ask" }));
export const steps = rows => rows.filter(row => row.type === "assistant");
export const texts = rows => steps(rows).flatMap(row => row.content.flatMap(part => part.type === "text" ? [part.text] : []));
export const toolCalls = rows => steps(rows).flatMap(row => row.content.filter(part => part.type === "tool"));
export const idles = rows => rows.filter(row => row.type === "idle");

/** What a conversation waits on you for, as the app reads it from its box (`kuvo/sessions/:id/asks`). */
export async function sessionAsks(listener, id) {
  const answer = await request(listener, "GET", `kuvo/sessions/${id}/asks`, undefined, headers, 20000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.asks;
}

/** One of them answered as the app answers it. */
export async function answerSessionAsk(listener, id, ask, body) {
  const answer = await request(listener, "POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask)}`, body, headers, 20000);
  assert.ok(answer.status < 300, answer.text);
}

/** The app's card for a command it asks to run, with Always for this conversation. */
export function assertCommandCard(card, command) {
  assertMatch(card, { kind: "permission", title: "Run this command?", resources: [command] });
  assert.deepEqual(card.choices.map(choice => choice.answer), ["once", "always", "reject", "instead"]);
  assert.match(card.choices[1].help, /in this conversation$/, JSON.stringify(card.choices[1]));
}
