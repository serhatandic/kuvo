// A scripted ACP agent that the resident runs, as Grok's CLI (`grok agent stdio`) and as
// Google's `agy` (`agy acp`), and the harness their cases share.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import {
  boxBinary, isolatedEnv, localRelay, privateHome, readJSON, releasedStart, request, scratch, startBox, until, write,
} from "./adapter.mjs";
import { headers, stopFixtureHolders, transcript } from "./claude.mjs";

export const providers = { grok: "grok-cli", agy: "antigravity" };

/**
 * The stand-in's program, by the name it runs as. A prompt plays `acp-script.json` (by a line its
 * words contain): each step a session update `{update}`, a notification of its own `{ext: [method,
 * params]}`, a request that waits for its answer `{ask: [method, params]}`, `{until: file}` (waits
 * for a file in its root), `"hang"` (until it's told to cancel), `{end: stopReason}`, `{error:
 * {code, message}}`, `{own: {until, steps}}` (what it says or asks by itself once its answer went: `update`, `ext`
 * and `ask` steps, and `until` to wait for a file between them),
 * `{mcp: {name, arguments}}` (calls Kuvo's tool `name` through the tool server this conversation
 * was given, as `agy` does: its stdio program kept open, or over HTTP; the answer is kept as
 * `{mcp: {session, name, isError, text}}`), `{spawn: file}` (a command it leaves running, a child
 * process of its own until `file` is there in its root, which then writes `<file>-ran`), `{opens: url}` (a command of its own opens a page: through `$BROWSER` where it's set, and
 * writing it to `$TMPDIR/url`), `{say: line}` (a line of its own on stdout, not ACP), `{wait:
 * ms}`, `{usage: {...}}` (what its answer says the prompt used, as `agy` 1.5 says it) or `{left: file}` (as `agy` waits on a command it left running, until `file` is there: a
 * prompt to the conversation meanwhile has this one answered at once, plays its own steps, then the
 * rest of this one's, and is answered after them). As `agy`, its models have a `<model>-<level>` entry for each thinking level, as agy's do.
 * What it reads it keeps in `acp-heard.jsonl`. `acp-capabilities.json` adds to what it says it can do
 * (`{ promptCapabilities: { image: true } }`).
 */
const PROGRAM = String.raw`
const fs = require("node:fs");
const path = require("node:path");
const root = process.env.KUVO_ACP_ROOT;
const name = path.basename(process.argv[1]).replace(/\.c?js$/, "");
const args = process.argv.slice(2);
const own = (file) => path.join(root, file);
const heard = (line) => fs.appendFileSync(own("acp-heard.jsonl"), JSON.stringify({ pid: process.pid, name, ...line }) + "\n");
const grokHome = process.env.GROK_HOME || path.join(process.env.HOME || process.env.USERPROFILE, ".grok");
const defaultModels = [{ modelId: "acp-test", name: "ACP Test", _meta: { reasoningEfforts: [{ value: "low" }, { value: "high", default: true }] } }, { modelId: "acp-fast", name: "ACP Fast" }];
const models = fs.existsSync(own("acp-models.json")) ? JSON.parse(fs.readFileSync(own("acp-models.json"), "utf8")) : defaultModels;
const thinking = [{ value: "low", name: "Low" }, { value: "high", name: "High" }, { value: "xhigh", name: "Extra" }];
const agyModels = fs.existsSync(own("agy-models.json")) ? JSON.parse(fs.readFileSync(own("agy-models.json"), "utf8")) : [...thinking.map((level) => ({ modelId: "acp-test-" + level.value, name: "ACP Test (" + level.name + ")" })), { modelId: "acp-fast", name: "ACP Fast" }];
const versionFile = own(name + "-version");
const currentVersion = () => fs.existsSync(versionFile) ? fs.readFileSync(versionFile, "utf8").trim() : "1.0.0";
if (args[0] === "--version") { process.stdout.write(name + " " + currentVersion() + "\n"); process.exit(0); }
if (args[0] === "update") {
  heard({ update: true });
  const toFile = own(name + "-update-to");
  if (fs.existsSync(toFile)) {
    fs.writeFileSync(versionFile, fs.readFileSync(toFile, "utf8").trim());
    const exe = path.join(path.dirname(process.argv[1]), process.platform === "win32" ? name + ".cmd" : name);
    fs.appendFileSync(exe, process.platform === "win32" ? "\r\n" : "\n");
  }
  process.exit(0);
}
if (name === "grok" && args[0] === "logout") { fs.rmSync(path.join(grokHome, "auth.json"), { force: true }); heard({ logout: true }); process.exit(0); }
// Only a fixture that expressly asks for this login uses a stand-in browser callback. The
// two computers share a test host: B listens on IPv6 and A on IPv4, at the same port.
if (name === "grok" && args[0] === "login" && !args.includes("--device-auth") && fs.existsSync(own("browser-sign-in"))) {
  const http = require("node:http");
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://localhost");
    if (url.pathname !== "/callback" || url.searchParams.get("state") !== "fixture-state" || url.searchParams.get("code") !== "fixture-code") {
      res.writeHead(400).end(); return;
    }
    fs.mkdirSync(grokHome, { recursive: true });
    fs.writeFileSync(path.join(grokHome, "auth.json"), JSON.stringify({ "https://grok.example.test": { key: "grok-fixture-key" } }));
    res.writeHead(200, { "Connection": "close" }).end("Signed in");
    server.close(() => process.exit(0));
  });
  server.listen({ host: "::1", port: 0, ipv6Only: true }, () => {
    const callback = "http://localhost:" + server.address().port + "/callback";
    const page = "https://auth.example.test/authorize?redirect_uri=" + encodeURIComponent(callback) + "&state=fixture-state";
    require("node:child_process").execFileSync(process.env.BROWSER, [page], { shell: process.platform === "win32" });
  });
  return;
}
if (name === "grok" && args[0] === "models") {
  heard({ argv: args });
  const signed = fs.existsSync(path.join(grokHome, "auth.json"));
  // Its maker's answer, as the test says (acp-published.json, a name by id): kept in its home and
  // listed. Without one it names the models built into it, and keeps nothing.
  if (signed && fs.existsSync(own("acp-published.json"))) {
    const published = JSON.parse(fs.readFileSync(own("acp-published.json"), "utf8"));
    fs.writeFileSync(path.join(grokHome, "models_cache.json"), JSON.stringify({ models: Object.fromEntries(Object.entries(published).map(([id, name]) => [id, { info: { id, name } }])) }));
    process.stdout.write("You are logged in.\n" + Object.keys(published).map((id, i) => (i ? "- " + id : "* " + id + " (default)")).join("\n") + "\n");
    process.exit(0);
  }
  process.stdout.write(signed ? "You are logged in.\n" + models.map((m, i) => "* " + m.modelId + (i ? "" : " (default)")).join("\n") + "\n" : "Not logged in: run grok login\n");
  process.exit(0);
}
if (name === "agy" && args.includes("--login")) {
  heard({ login: true });
  process.stdout.write("Open this page to sign in: https://accounts.example.test/o/oauth2?client=agy\nPaste the authorization code here and press Enter: ");
  let typed = "";
  process.stdin.on("data", (chunk) => {
    typed += chunk;
    if (!typed.includes("\n")) return;
    const good = typed.trim() === "good-code";
    if (good) fs.writeFileSync(path.join(process.env.GEMINI_HOME, "agy-signed-in"), "yes");
    process.exit(good ? 0 : 1);
  });
  return;
}
heard({ argv: args, script: process.argv[1], startedVersion: currentVersion(), env: { GROK_HOME: process.env.GROK_HOME ?? null, GEMINI_HOME: process.env.GEMINI_HOME ?? null, threshold: process.env.GROK_AUTO_COMPACT_THRESHOLD_PERCENT ?? null } });
const signedIn = () => name === "grok" ? fs.existsSync(path.join(grokHome, "auth.json")) || Boolean(process.env.XAI_API_KEY) : fs.existsSync(path.join(process.env.GEMINI_HOME, "agy-signed-in"));
const read = (file, fallback) => { try { return JSON.parse(fs.readFileSync(own(file), "utf8")); } catch { return fallback; } };
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
const waiting = new Map();
let asked = 0, made = 0;
const running = new Map();
// Kuvo's tool server each conversation was given, and the one open for it.
const toolServers = new Map(), toolClients = new Map();
const kuvoServer = (params) => (params.mcpServers ?? []).find((server) => server.name === "kuvo");
async function callKuvo(sessionId, name, args) {
  const server = toolServers.get(sessionId);
  if (!server) return { isError: true, text: "No kuvo server was given." };
  if (server.url) {
    const headers = { "content-type": "application/json", accept: "application/json, text/event-stream" };
    for (const { name, value } of server.headers ?? []) headers[name] = value;
    let next = 0;
    const post = async (method, params) => {
      const answer = await fetch(server.url, { method: "POST", headers, body: JSON.stringify({ jsonrpc: "2.0", id: ++next, method, params }) });
      const session = answer.headers.get("mcp-session-id");
      if (session) headers["mcp-session-id"] = session;
      const text = await answer.text();
      const line = text.split("\n").find((each) => each.startsWith("data:"));
      return JSON.parse(line ? line.slice(5) : text);
    };
    await post("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "antigravity-client", version: "1" } });
    const said = await post("tools/call", { name, arguments: args, _meta: { "antigravity.google/conversation_id": sessionId } });
    return { isError: Boolean(said.error || said.result?.isError), text: said.error?.message ?? (said.result?.content ?? []).map((part) => part.text ?? "").join("") };
  }
  let client = toolClients.get(sessionId);
  if (!client) {
    const env = { ...process.env };
    for (const { name, value } of Array.isArray(server.env) ? server.env : []) env[name] = value;
    const child = require("node:child_process").spawn(server.command, server.args ?? [], { env, stdio: ["pipe", "pipe", "ignore"] });
    const waiting = new Map();
    let out = "", next = 0;
    child.stdout.on("data", (chunk) => {
      out += chunk;
      for (let at = out.indexOf("\n"); at >= 0; at = out.indexOf("\n")) {
        const line = out.slice(0, at).trim(); out = out.slice(at + 1);
        if (!line) continue;
        const message = JSON.parse(line);
        waiting.get(message.id)?.(message); waiting.delete(message.id);
      }
    });
    const ask = (method, params) => new Promise((resolve) => { const id = ++next; waiting.set(id, resolve); child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n"); });
    client = { child, ask, ready: ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "antigravity-client", version: "1" } })
      .then(() => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n")) };
    toolClients.set(sessionId, client);
  }
  await client.ready;
  const said = await client.ask("tools/call", { name, arguments: args, _meta: { "antigravity.google/conversation_id": sessionId } });
  return { isError: Boolean(said.error || said.result?.isError), text: said.error?.message ?? (said.result?.content ?? []).map((part) => part.text ?? "").join("") };
}
process.stdin.on("end", () => { for (const client of toolClients.values()) client.child.kill(); });
// (agy, where KUVO_TEST_AGY_QUOTA_PORT says: a conversation it opens is kept as agy keeps one, and
// its own quota server comes up with it, as /proc shows it (KUVO_TEST_AG_PROC_ROOT), on that port,
// until the conversation is closed or agy ends.)
const quotaEntry = () => path.join(process.env.KUVO_TEST_AG_PROC_ROOT, String(process.pid));
function quotaServer(sessionId) {
  const acp = path.join(process.env.GEMINI_HOME, "antigravity-acp");
  fs.mkdirSync(path.join(acp, "conversations"), { recursive: true });
  fs.writeFileSync(path.join(acp, "conversations", sessionId + ".db"), "");
  fs.mkdirSync(path.join(acp, "brain", sessionId, "scratch"), { recursive: true });
  const entry = quotaEntry();
  fs.mkdirSync(path.join(entry, "fd"), { recursive: true });
  fs.mkdirSync(path.join(entry, "net"), { recursive: true });
  fs.writeFileSync(path.join(entry, "cmdline"), ["agy", "acp", "--gemini-dir", process.env.GEMINI_HOME, ""].join("\0"));
  fs.writeFileSync(path.join(entry, "environ"), "GEMINI_HOME=" + process.env.GEMINI_HOME + "\0");
  try { fs.symlinkSync("socket:[" + process.pid + "]", path.join(entry, "fd", "5")); } catch {}
  const port = Number(process.env.KUVO_TEST_AGY_QUOTA_PORT);
  fs.writeFileSync(path.join(entry, "net", "tcp"), "sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n0: 0100007F:" + port.toString(16).padStart(4, "0") + " 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 " + process.pid + "\n");
}
const quotaGone = () => { if (process.env.KUVO_TEST_AGY_QUOTA_PORT) fs.rmSync(quotaEntry(), { recursive: true, force: true }); };
process.on("exit", quotaGone);
const wait = (file) => new Promise((resolve) => { const look = () => fs.existsSync(own(file)) ? resolve() : setTimeout(look, 20); look(); });
// A request that waits for the box's answer, kept with it in acp-heard.jsonl.
async function askBox(sessionId, [method, params]) {
  const ask = "ask-" + ++asked;
  heard({ asked: { id: ask, method } });
  const answer = await new Promise((resolve) => { waiting.set(ask, resolve); send({ id: ask, method, params: { sessionId, ...params } }); });
  heard({ answer: { id: ask, ...answer } });
}
const setup = (sessionId) => ({
  sessionId,
  models: name === "agy" ? { availableModels: agyModels, currentModelId: "acp-test-high" } : { availableModels: models, currentModelId: "acp-test" },
  configOptions: name === "agy"
    ? [{ id: "model", category: "model", currentValue: "acp-test", options: models.map((m) => ({ value: m.modelId, name: m.name })) },
       { id: "thought_level", category: "thought_level", type: "select", currentValue: "high", options: thinking },
       { id: "mode", category: "mode", currentValue: "default", options: [{ value: "default" }, { value: "yolo" }, { value: "plan" }] }]
    : [{ id: "reasoning_effort", category: "thought_level", currentValue: "high", options: [] }],
});
// What an interjected message says at its next safe point: the script matching its words.
async function steeredSteps(sessionId, state) {
  const queued = (state.steers ?? []).splice(0);
  if (!queued.length) return;
  const scripts = read("acp-script.json", {});
  for (const steer of queued) {
    const steps = Object.entries(scripts).find(([key]) => steer.text.includes(key))?.[1] ?? [];
    for (const step of steps) {
      if (step.update) send({ method: "session/update", params: { sessionId, update: step.update } });
      else if (step.ext) send({ method: step.ext[0], params: { sessionId, ...step.ext[1] } });
    }
    heard({ steeredInto: { sessionId, interjectionId: steer.interjectionId, text: steer.text } });
  }
}
async function play(sessionId, id, steps, earlier) {
  const state = { stop: undefined, id, over: false };
  state.done = new Promise((resolve) => (state.ended = resolve));
  running.set(sessionId, state);
  let stopReason = "end_turn";
  let own;
  for (const step of steps) {
    if (state.steers?.length) await steeredSteps(sessionId, state);
    // {own: {until, steps}}: once this prompt is answered and the file is there, it goes on by itself.
    if (step.own) { own = step.own; continue; }
    if (state.cancelled) break;
    if (step === "hang") { await new Promise((resolve) => (state.stop = resolve)); break; }
    if (step.until) { await wait(step.until); continue; }
    if (step.left) { state.left = true; await wait(step.left); state.left = false; continue; }
    if (step.usage) { state.usage = step.usage; continue; }
    if (step.wait) { await new Promise((resolve) => setTimeout(resolve, step.wait)); continue; }
    if (step.say) { process.stdout.write(step.say + "\n"); continue; }
    if (step.spawn) {
      const done = path.join(root, step.spawn);
      const command = 'const fs = require("node:fs"); const look = () => fs.existsSync(process.argv[1]) ? fs.writeFileSync(process.argv[1] + "-ran", "") : setTimeout(look, 50); look();';
      const child = require("node:child_process").spawn(process.execPath, ["-e", command, done], { stdio: "ignore" });
      heard({ spawned: child.pid });
      continue;
    }
    if (step.mcp) { const said = await callKuvo(sessionId, step.mcp.name, step.mcp.arguments ?? {}); heard({ mcp: { session: sessionId, name: step.mcp.name, ...said } }); continue; }
    // {knows: fallback}: what this conversation of the agent knows (acp-knowledge.json, by its session), as a reply.
    if (step.knows !== undefined) { const known = read("acp-knowledge.json", {})[sessionId]; send({ method: "session/update", params: { sessionId, update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: known ?? step.knows } } } }); continue; }
    if (step.opens) {
      // (As a command it runs would: in a process of its own, with its environment.)
      const command = 'const fs = require("node:fs"), path = require("node:path"), os = require("node:os"); const url = process.argv[1];' +
        'if (process.env.BROWSER) { try { require("node:child_process").execFileSync(process.env.BROWSER, [url], { stdio: "ignore", shell: process.platform === "win32" }); } catch {} }' +
        'fs.writeFileSync(path.join(process.env.TMPDIR || os.tmpdir(), "url"), url + "\\n");';
      require("node:child_process").spawnSync(process.execPath, ["-e", command, step.opens], { stdio: "ignore", env: process.env });
      heard({ opened: { browser: Boolean(process.env.BROWSER) } });
      continue;
    }
    if (step.end) { stopReason = step.end; break; }
    if (step.error) { running.delete(sessionId); send({ id, error: step.error }); return; }
    if (step.update) { send({ method: "session/update", params: { sessionId: step.session ?? sessionId, update: step.update } }); continue; }
    if (step.ext) { send({ method: step.ext[0], params: { sessionId, ...step.ext[1] } }); continue; }
    if (step.ask) await askBox(sessionId, step.ask);
  }
  if (state.steers?.length) await steeredSteps(sessionId, state);
  // (What it left running ends within the newest prompt, answered after it.)
  if (earlier) { state.left = true; await earlier.done; state.left = false; }
  if (running.get(sessionId) === state) running.delete(sessionId);
  state.over = true;
  state.ended();
  if (state.id !== undefined) send({ id: state.id, result: { stopReason: state.cancelled ? "cancelled" : stopReason, ...(state.usage && { usage: state.usage }) } });
  if (own) {
    await wait(own.until);
    for (const step of own.steps) {
      if (step.until) await wait(step.until);
      if (step.update) send({ method: "session/update", params: { sessionId, update: step.update } });
      if (step.ext) send({ method: step.ext[0], params: { sessionId, ...step.ext[1] } });
      if (step.ask) await askBox(sessionId, step.ask);
    }
    heard({ownTurn:sessionId});
  }
}
let buffer = "";
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let at;
  while ((at = buffer.indexOf("\n")) >= 0) {
    const line = buffer.slice(0, at);
    buffer = buffer.slice(at + 1);
    if (!line.trim()) continue;
    const message = JSON.parse(line);
    heard({ message });
    const { id, method, params } = message;
    if (method === undefined) { waiting.get(id)?.(message); waiting.delete(id); continue; }
    const answer = (result) => send({ id, result });
    const refuse = (code, words) => send({ id, error: { code, message: words } });
    if (method === "initialize") answer({ protocolVersion: 1, authMethods: name === "grok" ? [{ id: "cached_token" }, { id: "xai.api_key" }] : [{ id: "oauth-personal" }], agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {} }, mcpCapabilities: { http: true }, auth: { logout: name === "agy" }, ...read("acp-capabilities.json", {}) } });
    else if (method === "authenticate") signedIn() ? answer({}) : refuse(-32000, "Authentication required");
    else if (method === "logout") { fs.rmSync(path.join(process.env.GEMINI_HOME, "agy-signed-in"), { force: true }); answer({}); }
    else if (method === "session/new") {
      const opened = () => {
        if (!signedIn()) return refuse(-32000, "Authentication required");
        if (fs.existsSync(own("agy-open-fails"))) return refuse(-32603, "Antigravity couldn't open a conversation.");
        const sessionId = "acp-" + process.pid + "-" + ++made;
        if (name === "agy" && process.env.KUVO_TEST_AGY_QUOTA_PORT) quotaServer(sessionId);
        toolServers.set(sessionId, kuvoServer(params));
        answer(setup(sessionId));
      };
      if (fs.existsSync(own("hold-session-new"))) wait("finish-session-new").then(opened);
      else opened();
    }
    // (With own-sessions-only, as the real agy: a conversation another program kept isn't found.)
    else if ((method === "session/load" || method === "session/resume") && fs.existsSync(own("own-sessions-only")) && !String(params.sessionId).startsWith("acp-")) refuse(-32603, "Conversation not found.");
    else if (method === "session/load" || method === "session/resume") {
      toolServers.set(params.sessionId, kuvoServer(params));
      for (const update of read("acp-replay.json", [])) send({ method: "session/update", params: { sessionId: params.sessionId, update, _meta: { isReplay: true } } });
      answer(setup(params.sessionId));
    }
    else if (name === "agy" && method === "session/set_config_option" && params.configId === "model" && fs.existsSync(own("agy-model-defaults.json"))) {
      const defaults = read("agy-model-defaults.json", {});
      const options = setup(params.sessionId).configOptions;
      options.find(option => option.id === "model").currentValue = params.value;
      options.find(option => option.id === "thought_level").currentValue = defaults[params.value] ?? "high";
      answer({ configOptions: options });
    }
    else if (method === "session/close") { quotaGone(); answer({}); }
    else if (method === "session/set_model" || method === "session/set_config_option") answer({});
    else if (method === "session/cancel") { const state = running.get(params.sessionId); if (state) { state.cancelled = true; state.stop?.(); } }
    else if (name === "grok" && method === "_x.ai/interject") {
      const state = running.get(params.sessionId);
      if (!state || state.over) refuse(-32602, "session not found: " + params.sessionId);
      else {
        state.steers = state.steers ?? [];
        state.steers.push({ text: params.text, interjectionId: params.interjectionId, content: params.content });
        heard({ interjected: { sessionId: params.sessionId, text: params.text, interjectionId: params.interjectionId } });
        answer({ result: { status: "queued" } });
      }
    }
    else if (method === "session/prompt") {
      const text = params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n");
      const queue = read("acp-observe-queue.json", null);
      if (queue) {
        const items = fs.readdirSync(queue).filter(file => file.endsWith(".json")).flatMap(file => {
          try { return JSON.parse(fs.readFileSync(path.join(queue, file), "utf8")).items ?? []; }
          catch (error) { if (error.code === "ENOENT") return []; throw error; }
        }).map(({ id, sessions }) => ({ id, sessions }));
        heard({ queueAtPrompt: { text, items } });
      }
      const scripts = read("acp-script.json", {});
      const steps = Object.entries(scripts).find(([key]) => text.includes(key))?.[1] ?? [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } }];
      // As agy: a prompt while it waits on what it left running has the earlier one answered now.
      const earlier = name === "agy" ? running.get(params.sessionId) : undefined;
      if (earlier?.left && earlier.id !== undefined) {
        send({ id: earlier.id, result: { stopReason: "end_turn" } });
        heard({ answeredEarly: earlier.id });
        earlier.id = undefined;
        play(params.sessionId, id, steps, earlier);
      } else play(params.sessionId, id, steps);
    }
    else if (id !== undefined) answer({});
  }
});
`;

/** Puts the stand-in `grok` and `agy` in `root`'s `.local/bin` (or `binDir`). */
export function standInAcp(root, names = ["grok", "agy"], binDir = path.join(root, ".local", "bin")) {
  fs.mkdirSync(binDir, { recursive: true });
  for (const name of names) {
    if (process.platform === "win32") {
      fs.writeFileSync(path.join(binDir, `${name}.cjs`), `(async () => {${PROGRAM}})()`);
      fs.writeFileSync(path.join(binDir, `${name}.cmd`), `@"${process.execPath}" "%~dp0${name}.cjs" %*\r\n`);
    } else {
      fs.writeFileSync(path.join(binDir, name), `#!${process.execPath}\n(async () => {${PROGRAM}})()`, { mode: 0o755 });
    }
  }
  return binDir;
}

/** Grok signed in, as `grok login` keeps it. */
export function seedGrokAuth(grokHome) {
  write(path.join(grokHome, "auth.json"), JSON.stringify({ "https://grok.example.test": { key: "grok-fixture-key" } }));
}

/** Antigravity's home in the box signed in with `agy`, with the models it listed. */
export function seedAgyAuth(home, { listed = true } = {}) {
  const profile = path.join(home, "agents", "antigravity", "profile");
  write(path.join(profile, "agy-signed-in"), "yes");
  write(path.join(profile, "antigravity-acp", "kuvo-sign-in.json"), JSON.stringify({ id: "agy_fixture", at: 1 }));
  if (listed) {
    // (The sign-in's fingerprint, as the box keeps it.)
    const credential = createHash("sha256").update("agy_fixture").digest("hex").slice(0, 16);
    write(path.join(profile, "kuvo-models.json"), JSON.stringify({ credential, current: "acp-test", models: [{ value: "acp-test", name: "ACP Test" }, { value: "acp-claude", name: "Claude Fixture" }] }));
  }
}

/**
 * A conversation on `provider`'s agent, as the box keeps it: its header and, with `messages`, its
 * rows (`{ type: "user", text }`, `{ type: "assistant", content }`; IDs are given where missing).
 */
export function seedAcpSession(home, id, provider, { directory = home, model = "acp-test", variant, permissions, state, title = "ACP fixture", parent, metadata, created = 1, updated = 1, messages, agent = "build" } = {}) {
  const folder = path.join(home, "agents/sessions", id);
  write(path.join(folder, "session.json"), JSON.stringify({
    id, title, projectID: "fixture", agent, ...(permissions && { permissions }),
    ...(parent && { parentID: parent }), ...(metadata && { metadata }),
    location: { directory }, model: { providerID: provider, id: model, ...(variant && { variant }) },
    time: { created, updated }, cost: 0,
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  }));
  if (messages) {
    // (An agent's reply names the model and agent it ran on.)
    const rows = messages.map((row, at) => ({
      id: `msg_${id.replace(/^ses_/, "")}${String(at).padStart(4, "0")}`, time: { created: at + 1 },
      ...(row.type === "assistant" && { agent: "build", model: { providerID: provider, id: model } }), ...row,
    }));
    write(path.join(folder, "messages.json"), JSON.stringify(rows));
  }
  if (state) write(path.join(home, "agents/sessions", id, "agent.json"), JSON.stringify({ threads: { [provider]: { state } } }));
}

/**
 * The scripted Grok on a computer whose `env` and `home` a harness of its own makes (`bench.mjs`):
 * what to add to its environment, and its script, gates and what it heard.
 */
export function agentsOn(home, env) {
  const root = env.HOME;
  const bin = standInAcp(root, ["grok"]);
  const grokHome = path.join(root, ".grok");
  seedGrokAuth(grokHome);
  const system = process.platform === "win32" ? path.join(env.SystemRoot, "System32") : "/usr/bin:/bin";
  const heardFile = path.join(root, "acp-heard.jsonl");
  const scripts = {};
  let turnNumber = 0;
  const turns = new Map();
  const agents = {
    root,
    browserSignIn() {
      fs.rmSync(path.join(grokHome, "auth.json"), { force: true });
      write(path.join(root, "browser-sign-in"), "yes");
    },
    // (The scripted Grok's update checks ask a registry that isn't there, not npm's: a new Grok
    // release would add "Grok … is available" to the bell of every scenario that runs it.)
    env: { GROK_HOME: grokHome, KUVO_ACP_ROOT: root, KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1", PATH: [bin, system].join(path.delimiter) },
    /** A conversation on Grok, in `directory`. */
    seed: (id, options) => seedAcpSession(home, id, providers.grok, options),
    script(text, steps) {
      scripts[text] = steps;
      write(path.join(root, "acp-script.json"), JSON.stringify(scripts));
    },
    /** Its script for `text` dropped, so a later prompt with those words plays its own. */
    forget(text) {
      delete scripts[text];
      write(path.join(root, "acp-script.json"), JSON.stringify(scripts));
    },
    go: (name) => write(path.join(root, name), ""),
    /** What its conversation `session` (the agent's own session ID) knows, said by a `{knows}` step. */
    know(session, fact) {
      const file = path.join(root, "acp-knowledge.json");
      write(file, JSON.stringify({ ...(fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {}), [session]: fact }));
    },
    /** What it says it can do besides, from its next start (`{ promptCapabilities: { image: true } }`). */
    can: (capabilities) => write(path.join(root, "acp-capabilities.json"), JSON.stringify(capabilities)),
    heard: () => fs.existsSync(heardFile)
      ? fs.readFileSync(heardFile, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line)) : [],
    sent: (method) => agents.heard().filter((line) => line.message?.method === method).map((line) => line.message),
    /** The words of each prompt the agent was handed, in order. */
    prompts: () => agents.sent("session/prompt").map((message) => message.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")),
    /** New input in acceptance order. A prompt can quote earlier messages before its own.
     * Count accepted interjections once, excluding refused attempts and their later playback. */
    inputs: () => agents.heard().flatMap(({ message, interjected }) => {
      if (interjected) return [interjected.text];
      if (message?.method !== "session/prompt") return [];
      const text = message.params.prompt.filter(part => part.type === "text").map(part => part.text).join("\n");
      return [text.split("\n\nUser message:\n").at(-1)];
    }),
    /** Record the queue links exactly when a prompt reaches the agent, before it does any work. */
    observeQueuePrompts: folder => write(path.join(root, "acp-observe-queue.json"), JSON.stringify(folder)),
    // A real turn on the stand-in agent, held at a tool call until the test releases it.
    // Use the resident's public transcript to wait for the tool before invoking its route.
    async holdTurn(id, tool) {
      await agents.finishTurn(id);
      const token = "fixture-turn-" + String(++turnNumber).padStart(6, "0");
      const gate = token + "-done";
      const listener = readJSON(path.join(home, "run", "serve.json"));
      const route = `kuvo/agents/api/session/${id}`;
      const callId = tool?.callId ?? token;
      const steps = tool ? [{
        update: { sessionUpdate: "tool_call", toolCallId: callId, kind: "other",
          title: "mcp__kuvo__" + tool.name, status: tool.status === "pending" ? "pending" : "in_progress", rawInput: tool.args },
      }] : [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working." } } }];
      steps.push({ until: gate });
      if (tool) steps.push({ update: { sessionUpdate: "tool_call_update", toolCallId: callId, status: "completed", rawOutput: tool.output } });
      agents.script(token, steps);
      const response = await request(listener, "POST", route + "/prompt", { id: "msg_" + token, text: token }, headers, 45000);
      assert.equal(response.status, 200, response.text);
      turns.set(id, { gate, token });
      await until(async () => {
        const rows = await agents.rows(listener, id);
        const start = rows.findIndex(row => row.type === "user" && row.text?.includes(token));
        return start >= 0 && rows.slice(start + 1).some(row => row.type === "assistant" &&
          row.content?.some(block => tool
            ? block.type === "tool" && block.name === "kuvo_" + tool.name && ["running", "pending"].includes(block.state?.status)
            : block.type === "text" && block.text === "Working."));
      }, `The agent's held turn ${token} did not appear.`, 20000);
    },
    async finishTurn(id) {
      const turn = turns.get(id);
      if (!turn) return;
      agents.go(turn.gate);
      const listener = readJSON(path.join(home, "run", "serve.json"));
      await until(async () => {
        const rows = await agents.rows(listener, id);
        const start = rows.findIndex(row => row.type === "user" && row.text?.includes(turn.token));
        if (start < 0 || !rows.slice(start + 1).some(row => row.type === "idle")) return false;
        // (The idle row is saved before the turn's header and active state settle: wait for it.)
        const active = await request(listener, "GET", "kuvo/agents/api/session/active", undefined, headers);
        const busy = active.json?.data?.[id];
        return !busy || busy.turn !== "msg_" + turn.token;
      }, `The agent's held turn ${turn.token} did not finish.`, 20000);
      turns.delete(id);
    },
    /** Whether the agent was told to stop the turn held on conversation `id`. */
    cancelled(id) {
      const turn = turns.get(id);
      const prompt = turn && agents.sent("session/prompt").find((message) => message.params.prompt.some((part) => part.text?.includes(turn.token)));
      return Boolean(prompt) && agents.sent("session/cancel").some((message) => message.params.sessionId === prompt.params.sessionId);
    },
    /** How many times `id`'s held turn was told to stop. */
    cancels(id) {
      const turn = turns.get(id);
      const prompt = turn && agents.sent("session/prompt").find((message) => message.params.prompt.some((part) => part.text?.includes(turn.token)));
      return prompt ? agents.sent("session/cancel").filter((message) => message.params.sessionId === prompt.params.sessionId).length : 0;
    },
    started: () => agents.heard().filter((line) => line.argv && line.argv[0] !== "models"),
    /** The conversation's rows as `listener` shows them, oldest first. */
    rows: (listener, id) => transcript(listener, `kuvo/agents/api/session/${id}`),
    /** The IDs of its messages from the user, in order. */
    async users(listener, id) {
      return (await agents.rows(listener, id)).filter((row) => row.type === "user").map((row) => row.id);
    },
  };
  return agents;
}

/** One resident on the scripted ACP agents. */
export async function scriptedAcp({ names = ["grok", "agy"], grok = true, agy = true, grokNative = false, released = false, env: extra = () => ({}) } = {}) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  privateHome(home);
  const base = isolatedEnv(root);
  const bin = grokNative
    ? [
        ...(names.includes("grok") ? [standInAcp(base.HOME, ["grok"], path.join(base.HOME, ".grok", "bin"))] : []),
        ...(names.filter((each) => each !== "grok").length ? [standInAcp(base.HOME, names.filter((each) => each !== "grok"))] : []),
      ].join(path.delimiter)
    : standInAcp(base.HOME, names);
  const grokHome = path.join(base.HOME, ".grok");
  if (grok) seedGrokAuth(grokHome);
  if (agy) seedAgyAuth(home);
  const system = process.platform === "win32" ? path.join(base.SystemRoot, "System32") : "/usr/bin:/bin";
  const given = { ...base, CODEX_HOME: path.join(base.HOME, ".codex"), GROK_HOME: grokHome, CLAUDE_CONFIG_DIR: path.join(base.HOME, ".claude"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_ACP_ROOT: base.HOME, PATH: [bin, system].join(path.delimiter), ...extra(base.HOME) };
  // (`released`: as a released box's start runs it.)
  const env = released ? releasedStart(home, given) : given;
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const heardFile = path.join(base.HOME, "acp-heard.jsonl");
  const scripts = {};
  let resident, listener;
  const acp = {
    binary, home, env, root: base.HOME, grokHome,
    get listener() { return listener; },
    async start() {
      resident = startBox({ binary, home, env, relay });
      listener = await resident.ready();
      return listener;
    },
    async stop() {
      await resident?.stop();
      resident = undefined;
    },
    async close() {
      await acp.stop();
      await stopFixtureHolders(home);
      await relay.close();
      const alive = (pid) => {
        try { process.kill(pid, 0); return true; } catch { return false; }
      };
      const started = [...new Set(acp.heard().filter((line) => line.argv).map((line) => line.pid))];
      const deadline = Date.now() + 10000;
      while (started.some(alive) && Date.now() < deadline) await new Promise((done) => setTimeout(done, 50));
      const left = started.filter(alive);
      if (left.length) throw new Error(`An agent the box started was left running after it stopped: ${left.join(", ")}`);
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
    log: () => resident?.log() ?? "",
    script(text, steps) {
      scripts[text] = steps;
      write(path.join(base.HOME, "acp-script.json"), JSON.stringify(scripts));
    },
    go: (name) => write(path.join(base.HOME, name), ""),
    heard: () => fs.existsSync(heardFile)
      ? fs.readFileSync(heardFile, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line)) : [],
    /** The agent processes started, by the name they ran as. */
    started: (name) => acp.heard().filter((line) => line.name === name && line.argv && line.argv[0] !== "models"),
    sent: (method) => acp.heard().filter((line) => line.message?.method === method).map((line) => line.message),
    seed: (id, provider, options) => seedAcpSession(home, id, provider, options),
    route: (id) => `kuvo/agents/api/session/${id}`,
    async prompt(id, text) {
      const answer = await request(listener, "POST", acp.route(id) + "/prompt", {
        id: `msg_${id.replace(/^ses_/, "")}_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, text,
      }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
    },
    rows: (id) => transcript(listener, acp.route(id)),
    async idles(id, count = 1, why = "The turn never ended.") {
      let rows = [];
      return until(async () => {
        rows = await acp.rows(id);
        return rows.filter((row) => row.type === "idle").length >= count && rows;
      }, () => [why, JSON.stringify(rows.slice(-4)), JSON.stringify(acp.heard().slice(-6)), acp.log()].join("\n"), 20000);
    },
    async interrupt(id) {
      const answer = await request(listener, "POST", acp.route(id) + "/interrupt", {}, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
    },
    async permissions(id) {
      const answer = await request(listener, "GET", acp.route(id) + "/permission", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async replyPermission(id, ask, decision) {
      const answer = await request(listener, "POST", `${acp.route(id)}/permission/${ask}/reply`, { decision }, headers);
      assert.ok(answer.status < 300, answer.text);
    },
    async forms(id) {
      const answer = await request(listener, "GET", acp.route(id) + "/form", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async replyForm(id, form, answers) {
      return request(listener, "POST", `${acp.route(id)}/form/${form}/reply`, { answer: answers }, headers);
    },
    /** The box's answer to the stand-in's ask, by its method. With `after`, the answer to the ask after the first `after` asks of that method. */
    answered: (method, after) => until(() => {
      const heard = acp.heard();
      const asks = heard.filter((line) => line.asked?.method === method);
      const asked = after === undefined ? asks.at(-1) : asks[after];
      return asked && heard.find((line) => line.pid === asked.pid && line.answer?.id === asked.asked.id)?.answer;
    }, `The box never answered ${method}.`),
    async work() {
      const answer = await request(listener, "GET", "kuvo/work/background", undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    },
    saved: (id) => readJSON(path.join(home, "agents/sessions", id, "session.json")),
  };
  return acp;
}
