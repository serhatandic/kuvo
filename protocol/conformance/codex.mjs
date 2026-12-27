import { coldStart, slowStart } from "./stand-ins/slow-start.mjs";
// A scripted `codex app-server` (JSON-RPC on its pipes, as Codex 0.17x speaks it) that the
// resident runs, and the harness its cases share.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {
  boxBinary, isolatedEnv, localRelay, privateHome, readJSON, releasedStart, request, scratch, serving, startBox, until, write,
} from "./adapter.mjs";
import { headers, stopFixtureHolders, transcript } from "./claude.mjs";

export const provider = "codex-cli";

/**
 * The stand-in's program. Its turns play `codex-script.json` (by a line their words contain): each
 * step a notification `[method, params]` (its thread and turn filled in), `{ask: [method, params]}`
 * (a request that waits for its answer), `{until: file}` (waits for a file in its home), `"stop"`
 * (works until stopped) or `{end: {status, error}}`. What it reads it keeps in `codex-heard.jsonl`.
 */
const PROGRAM = String.raw`
const fs = require("node:fs");
const path = require("node:path");
const root = process.env.KUVO_CODEX_ROOT;
const home = process.env.CODEX_HOME || path.join(process.env.HOME || process.env.USERPROFILE, ".codex");
const auth = path.join(home, "fixture-auth.json");
const nativeAuth = path.join(home, "auth.json");
// (Its key in two parts: Kuvo keeps a copy of this program, which isn't a kept key.)
function signIn(account) {
  fs.writeFileSync(auth, JSON.stringify(account));
  const claims = Buffer.from(JSON.stringify({ email: account.email, "https://api.openai.com/auth": { chatgpt_plan_type: account.planType, chatgpt_account_id: account.email } })).toString("base64url");
  const token = "e30." + claims + ".fixture";
  fs.writeFileSync(nativeAuth, JSON.stringify(account.type === "apiKey" ? {auth_mode:"apikey",OPENAI_API_KEY:"sk-" + "fixture"} : {auth_mode:"chatgpt",tokens:{access_token:token,id_token:token,account_id:account.email}}));
}
const heard = (line) => fs.appendFileSync(path.join(root, "codex-heard.jsonl"), JSON.stringify({ pid: process.pid, ...line }) + "\n");
const args = process.argv.slice(2);
if (args[0] === "logout") {
  fs.rmSync(auth, { force: true });
  fs.rmSync(nativeAuth, { force: true });
  heard({ logout: true, home });
  process.exit(0);
}
// Its version (\`codex-version\` in its root), and its own updater: \`update\` waits while
// \`codex-update-waits\` is there until \`codex-update-go\` is, then fails (\`codex-update-fails\`,
// printing what it holds before "no network") or moves its version to \`codex-update-to\`.
const own = (name) => path.join(root, name);
if (args[0] === "--version") {
  heard({ version: true });
  process.stdout.write("codex-cli " + (fs.existsSync(own("codex-version")) ? fs.readFileSync(own("codex-version"), "utf8").trim() : "0.1.0") + "\n");
  process.exit(0);
}
if (args[0] === "update") {
  heard({ update: true });
  const pause = new Int32Array(new SharedArrayBuffer(4));
  while (fs.existsSync(own("codex-update-waits")) && !fs.existsSync(own("codex-update-go"))) Atomics.wait(pause, 0, 0, 50);
  if (fs.existsSync(own("codex-update-fails"))) {
    process.stderr.write(fs.readFileSync(own("codex-update-fails"), "utf8") + "no network\n");
    process.exit(1);
  }
  if (fs.existsSync(own("codex-update-to"))) {
    fs.writeFileSync(own("codex-version"), fs.readFileSync(own("codex-update-to"), "utf8").trim());
    const executable=path.join(root,".local","bin",process.platform==="win32"?"codex.cmd":"codex");
    fs.appendFileSync(executable, process.platform==="win32"?"\r\n":"\n");
  }
  process.exit(0);
}
if (args[0] === "debug" && args[1] === "models") {
  const catalog = path.join(home, "fixture-catalog.json");
  if (fs.existsSync(catalog)) {
    fs.copyFileSync(catalog, path.join(home, "models_cache.json"));
    process.stdout.write(fs.readFileSync(catalog));
  }
  process.exit(0);
}
if (args[0] !== "app-server") process.exit(2);
const startedVersion = fs.existsSync(own("codex-version")) ? fs.readFileSync(own("codex-version"), "utf8").trim() : "0.1.0";
heard({ argv: args, script: process.argv[1], startedVersion, env: { CODEX_HOME: process.env.CODEX_HOME ?? null, originator: process.env.CODEX_INTERNAL_ORIGINATOR_OVERRIDE ?? null } });
// Opt-in: a maker whose usage follows the sign-in loaded at app-server startup,
// even if another CLI replaces auth.json while this process is running.
let startedAccount;
try { startedAccount = JSON.parse(fs.readFileSync(nativeAuth, "utf8")).tokens?.account_id; } catch {}
const read = (file, fallback) => { try { return JSON.parse(fs.readFileSync(path.join(root, file), "utf8")); } catch { return fallback; } };
// In catalog scenarios the app-server keeps the list it loaded at launch.
const catalog = fs.existsSync(path.join(home, "fixture-catalog.json"))
  ? JSON.parse(fs.readFileSync(path.join(home, "models_cache.json"))).models : null;
const catalogSignIn = catalog && fs.readFileSync(nativeAuth, "utf8");
const send = (message) => process.stdout.write(JSON.stringify(message) + "\n");
const waiting = new Map();
const threads = new Map();
// As Codex keeps them: a thread stays loaded (its rollout file, its MCP children) until it is
// unsubscribed and its \`thread_unload_delay_secs\` (30 minutes unless it is launched with another)
// has passed. Then it unloads: \`thread/closed\`, and \`unloaded\` in what it heard.
const unloadAfter = (() => {
  const at = args.findIndex((arg) => arg.startsWith("thread_unload_delay_secs="));
  return at < 0 ? 1800 : Number(args[at].split("=")[1]);
})();
const loaded = new Set();
// Closing takes a moment (long enough here for a next message to meet it): resuming the thread
// then is refused until it is closed, as Codex does.
const closing = new Set();
// Only rewind cases need durable native history and explicit history modes.
const rewindMode = fs.existsSync(own("codex-rewind-mode")) ? fs.readFileSync(own("codex-rewind-mode"), "utf8") : null;
const historyFile = thread => own("codex-history-" + thread + ".json");
const saveHistory = thread => { if (rewindMode) fs.writeFileSync(historyFile(thread), JSON.stringify(threads.get(thread))); };
const historyMode = rewindMode === "paginated" ? { historyMode: "paginated" } : {};
const recordedContext = thread => (threads.get(thread) ?? []).map(turn => turn.items.filter(item => item.type === "userMessage").map(item => item.clientId)).flat();
const recordedOutputs = thread => (threads.get(thread) ?? []).flatMap(turn => turn.items.filter(item => item.type === "commandExecution").map(item => item.aggregatedOutput));
/** What each thread left running in background terminals, as a script step set it. */
const terminals = new Map();
let asked = 0, turns = 0, made = 0, sleeps = 0;
/** The turn each thread is in: Codex runs several at once. */
const running = new Map();
// A turn can keep its actual MCP process open across a resident restart.
// In this scenario keep its configuration only in this process.
const keepsTools = fs.existsSync(path.join(root, "keep-tools"));
let tools;
function openTools(given) {
  const child = require("node:child_process").spawn(given.command, given.args, {
    env: { HOME: process.env.HOME, PATH: process.env.PATH, ...given.env }, stdio: ["pipe", "pipe", "ignore"]
  });
  const pending = new Map();
  let next = 0;
  require("node:readline").createInterface({ input: child.stdout }).on("line", line => {
    const answer = JSON.parse(line);
    pending.get(answer.id)?.(answer);
    pending.delete(answer.id);
  });
  function ask(method, params) {
    const id = ++next;
    return new Promise(resolve => {
      pending.set(id, resolve);
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  }
  const ready = ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "fixture", version: "1" } })
    .then(() => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n"));
  const call = async label => {
    await ready;
    const reply = label === "closed" ? await ask("tools/list", {})
      : await ask("tools/call", { name: "queue_list", arguments: {} });
    const error = reply.error?.message ?? (reply.result?.isError ? reply.result.content?.[0]?.text : "");
    heard({ queue: label, tools: child.pid, ok: Boolean(reply.result && !reply.result.isError),
      status: error?.match(/HTTP [0-9]{3}|still starting/)?.[0] });
  };
  call.pid = child.pid;
  call.close = () => child.stdin.end();
  return call;
}
/** The turn each subagent is in, as its spawn step said. */
const childTurns = new Map();
/** How each thread's turn takes what's steered into it, as its script's steps set it. */
const quirks = new Map();
const quirk = (thread) => {
  if (!quirks.has(thread)) quirks.set(thread, { steers: 0 });
  return quirks.get(thread);
};
const sleepItem = () => ({ type: "sleep", id: "sleep" + ++sleeps, durationMs: 43200000 });
const wait = (file) => new Promise((resolve) => {
  const look = () => fs.existsSync(path.join(root, file)) ? resolve() : setTimeout(look, 20);
  look();
});
async function play(threadId, turnId, steps) {
  const fill = (params) => ({ threadId, turnId, ...params });
  send({ method: "turn/started", params: { threadId, turn: { id: turnId } } });
  // As Codex's own installer lays it out, it runs a command through the host beside it.
  if (typeof PACKAGED !== "undefined") {
    // (Where it really is, as a program finds itself: not a link to it.)
    const host = path.join(path.dirname(fs.realpathSync(process.argv[1])), "codex-code-mode-host");
    heard({ host, hostFound: fs.existsSync(host) });
    if (!fs.existsSync(host)) {
      running.delete(threadId);
      const message = "The execution tool cannot start because its codex-code-mode-host executable is missing at the configured path: " + host;
      send({ method: "turn/completed", params: { threadId, turn: { id: turnId, status: "failed", error: { message } } } });
      return;
    }
  }
  let end = { status: "completed" };
  for (const step of steps) {
    if (running.get(threadId)?.turnId !== turnId) return;
    if (step === "stop") { await new Promise((resolve) => (running.get(threadId).stop = resolve)); return; }
    if (step.until) { await wait(step.until); continue; }
    if (step.checkpoint) { heard({ checkpoint: step.checkpoint, tools: tools.pid }); continue; }
    if (step.queue) {
      await tools(step.queue);
      if (step.checkRelease) {
        // Hold the same client through deletion to check that access ends.
        const previous = tools;
        previous.checkingRelease = true;
        void wait("deleted").then(() => previous("closed")).finally(previous.close);
      }
      continue;
    }
    if (step.end) { end = step.end; break; }
    if (step.spawn) {
      // {turn}: the turn it's in, which takes what's steered into it.
      if (step.turn) childTurns.set(step.spawn, step.turn);
      send({ method: "thread/started", params: { thread: { id: step.spawn, source: { subAgent: { thread_spawn: { parent_thread_id: threadId, depth: 1 } } }, ...(step.omitDirect ? {} : {canAcceptDirectInput: step.direct === true}) } } });
      continue;
    }
    if (step.backgroundAsk) {
      void wait(step.afterFile).then(async () => {
        const [method, params] = step.backgroundAsk;
        const id = "ask-" + ++asked;
        send({ id, method, params: fill(params) });
        heard({ asked: { id, method, params: fill(params) } });
        await new Promise(resolve => waiting.set(id, resolve));
        for (const [method, params] of step.then ?? []) send({ method, params: fill(params) });
      });
      continue;
    }
    if (step.background) {
      // The spawned thread can keep reporting after the parent's turn completes.
      void wait(step.afterFile).then(() => {
        for (const [method, params] of step.background) send({ method, params: fill(params) });
      });
      continue;
    }
    // {terminals: [...], failsUntil?: file, endsWith?: file}: listed while the turn goes on and after.
    if (step.terminals) { terminals.set(threadId, step); continue; }
    const q = quirk(threadId);
    // {refuses}: what's steered is turned down from here on; {refusesNext}: the next one only;
    // {refusesAsItSleeps}: the next one, saying a sleep's started in the same breath.
    if (step.refuses) { q.refusing = true; continue; }
    // {losesSteerAck}: takes the next thing steered without saying so (it's in its history).
    if (step.losesSteerAck) { q.losingAck = true; continue; }
    if (step.refusesNext) { q.refusingNext = true; continue; }
    if (step.refusesAsItSleeps) { q.refusingAsItSleeps = true; continue; }
    // {endsAsTold}: takes what's steered and says its turn is over in the same breath;
    // {takesAsItSleeps}: takes it as a sleep starts, which ends, and so does its turn.
    if (step.endsAsTold) { q.endsAsTold = true; return; }
    if (step.takesAsItSleeps) { q.takesAsItSleeps = true; return; }
    // {names}: from here on it says each message it reads by the ID it was sent with, as current
    // versions do: this turn's own now, what's steered in at {reads}.
    if (step.names) {
      q.unread = [];
      send({ method: "item/started", params: fill({ item: { type: "userMessage", id: "own", clientId: running.get(threadId).client, content: running.get(threadId).input } }) });
      continue;
    }
    if (step.reads) {
      for (const item of q.unread.splice(0)) {
        send({ method: "item/started", params: fill({ item }) });
        send({ method: "item/completed", params: fill({ item }) });
      }
      continue;
    }
    // {untilTold}: works until something's steered in.
    if (step.untilTold) {
      if (!q.steers) await new Promise((resolve) => (q.wake = resolve));
      q.steers = 0;
      continue;
    }
    // {sleeps}: sleeps for hours until something new is steered in (one before it doesn't count).
    if (step.sleeps) {
      const sleep = q.sleptInBreath ?? sleepItem();
      if (!q.sleptInBreath) send({ method: "item/started", params: fill({ item: sleep }) });
      q.sleptInBreath = undefined;
      await new Promise((resolve) => (q.asleep = resolve));
      if (running.get(threadId)?.turnId !== turnId) return;
      send({ method: "item/completed", params: fill({ item: sleep }) });
      continue;
    }
    // {sleepsAgainOnceRefused}: sleeps until it turns one down; a moment later that sleep ends and
    // another starts in the same breath, until told.
    if (step.sleepsAgainOnceRefused) {
      const first = q.sleptInBreath ?? sleepItem();
      if (!q.sleptInBreath) send({ method: "item/started", params: fill({ item: first }) });
      q.sleptInBreath = undefined;
      await new Promise((resolve) => (q.refusedOne = resolve));
      await new Promise((resolve) => setTimeout(resolve, 100));
      const next = sleepItem();
      process.stdout.write(JSON.stringify({ method: "item/completed", params: fill({ item: first }) }) + "\n" + JSON.stringify({ method: "item/started", params: fill({ item: next }) }) + "\n");
      await new Promise((resolve) => (q.asleep = resolve));
      if (running.get(threadId)?.turnId !== turnId) return;
      send({ method: "item/completed", params: fill({ item: next }) });
      continue;
    }
    if (step.ask) {
      const id = "ask-" + ++asked;
      send({ id, method: step.ask[0], params: fill(step.ask[1]) });
      heard({ asked: { id, method: step.ask[0], params: fill(step.ask[1]) } });
      await new Promise((resolve) => waiting.set(id, resolve));
      continue;
    }
    if (rewindMode && step[0] === "item/completed" && step[1].item?.type === "commandExecution") {
      threads.get(threadId)?.find(turn => turn.id === turnId)?.items.push(step[1].item);
      saveHistory(threadId);
    }
    send({ method: step[0], params: fill(step[1]) });
  }
  if (running.get(threadId)?.turnId !== turnId) return;
  running.delete(threadId);
  send({ method: "turn/completed", params: { threadId, turn: { id: turnId, status: end.status, ...(end.error ? { error: end.error } : {}) } } });
}
(${coldStart})(own("cold-start"), fs);
let buffer = "";
process.stdin.on("end", () => process.exit(0));
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  for (let at = buffer.indexOf("\n"); at >= 0; at = buffer.indexOf("\n")) {
    const line = buffer.slice(0, at);
    buffer = buffer.slice(at + 1);
    if (!line.trim()) continue;
    const message = JSON.parse(line);
    if (keepsTools) {
      // A resume of a loaded thread can keep its first MCP configuration.
      const given = message.params?.config?.["mcp_servers.kuvo"];
      if (given && !closing.has(message.params.threadId)) tools ??= openTools(given);
      heard({ message: { method: message.method } });
    } else heard({ message });
    const { id, method, params = {} } = message;
    const answer = (result) => send({ id, result });
    const refuse = (code, words) => send({ id, error: { code, message: words } });
    if (method === undefined) { waiting.get(id)?.(); waiting.delete(id); continue; }
    if (method === "initialize") {
      // (An older or newer Codex turns it down; one stuck never answers.)
      if (fs.existsSync(path.join(root, "codex-refuses-initialize"))) refuse(-32601, "Unknown method");
      else if (fs.existsSync(own("slow-start"))) (${slowStart})(own("slow-start"), fs).then(() => answer({ userAgent: "codex-stand-in/1" }));
      else if (!fs.existsSync(path.join(root, "codex-never-initializes"))) answer({ userAgent: "codex-stand-in/1" });
    }
    else if (method === "initialized") {}
    else if (method === "account/rateLimits/read") {
      const reply = () => {
        if (params.excludeResetCreditDetails && fs.existsSync(path.join(root,"codex-hold-reset-check"))) {
          setTimeout(reply,20);
          return;
        }
        const own = path.join(home, "codex-limits.json");
        // A server kept across renewal can still be using the expired sign-in.
        if (catalogSignIn && catalogSignIn !== fs.readFileSync(nativeAuth, "utf8")) {
          refuse(-32000, "The previous sign-in expired");
          return;
        }
        if (fs.existsSync(path.join(home, "codex-limits-refused"))) refuse(-32000, "Fixture maker unavailable");
        else {
          const byAccount = read("codex-limits-by-account.json", null);
          answer(byAccount ? byAccount[startedAccount] ?? {} : fs.existsSync(own) ? JSON.parse(fs.readFileSync(own,"utf8")) : read("codex-limits.json", {}));
        }
      };
      // Hold the maker answer while the resident processes an outside sign-in.
      if (fs.existsSync(path.join(home, "codex-limits-held")))
        wait(path.relative(root, path.join(home, "codex-limits-release"))).then(reply);
      else reply();
    }
    else if (method === "account/rateLimitResetCredit/consume") {
      const journal=read("../box/agents/limits-resets.json", {});
      const kept=journal.spends?.find(s=>s.request===params.idempotencyKey && s.target===params.creditId && s.state==="sending");
      if (!kept) {refuse(-32000,"Reset request was not journaled."); continue;}
      const prior=read("codex-consumed.json", []);
      const outcome=read("codex-reset-answer.json", {outcome:"reset"});
      if (prior.includes(params.idempotencyKey)) answer({outcome:"alreadyRedeemed"});
      else {
        prior.push(params.idempotencyKey);
        fs.writeFileSync(path.join(root,"codex-consumed.json"), JSON.stringify(prior));
        answer(outcome);
      }
    }
    else if (method === "account/read") {
      const saved = fs.existsSync(auth) ? JSON.parse(fs.readFileSync(auth, "utf8")) : null;
      answer({ account: saved, requiresOpenaiAuth: true });
    } else if (method === "account/login/start") {
      fs.mkdirSync(home, { recursive: true });
      if (params.type === "apiKey") {
        signIn({ type: "apiKey" });
        answer({ type: "apiKey" });
        continue;
      }
      if (params.type === "chatgpt" && fs.existsSync(own("codex-refuses-browser"))) {
        refuse(-32603, "Browser sign-in unavailable");
        continue;
      }
      const loginId = "login-" + Date.now();
      // Only a fixture that expressly asks for it answers a browser. The two computers share a test
      // host: B listens on IPv6 and A on IPv4, at the same port.
      if (params.type === "chatgpt" && fs.existsSync(own("browser-sign-in"))) {
        const server = require("node:http").createServer((req, res) => {
          const url = new URL(req.url, "http://localhost");
          if (url.pathname !== "/callback" || url.searchParams.get("state") !== "fixture-state" || url.searchParams.get("code") !== "fixture-code") {
            res.writeHead(400).end(); return;
          }
          signIn({ type: "chatgpt", email: "you@example.test", planType: "plus" });
          res.writeHead(200, { "Connection": "close" }).end("Signed in");
          server.close();
          send({ method: "account/login/completed", params: { loginId, success: true, error: null } });
        });
        server.listen({ host: "::1", port: 0, ipv6Only: true }, () => {
          const callback = "http://localhost:" + server.address().port + "/callback";
          answer({ type: "chatgpt", loginId, authUrl: "https://auth.example.test/authorize?redirect_uri=" + encodeURIComponent(callback) + "&state=fixture-state" });
        });
        continue;
      }
      if (params.type === "chatgptDeviceCode") answer({ type: "chatgptDeviceCode", loginId, verificationUrl: "https://auth.example.test/device", userCode: "ABCD-1234" });
      else answer({ type: "chatgpt", loginId, authUrl: "https://auth.example.test/codex" });
      wait("codex-login-complete").then(() => {
        signIn({ type: "chatgpt", email: "you@example.test", planType: "plus" });
        send({ method: "account/login/completed", params: { loginId, success: true, error: null } });
      });
    } else if (method === "model/list") {
      if (fs.existsSync(own("codex-refuses-models"))) { refuse(-32603, "Models temporarily unavailable"); continue; }
      if (catalog) {
        answer({data: catalog.map(m => ({model:m.slug, displayName:m.display_name}))});
        continue;
      }
      const pages = read("codex-models.json", [[
        { id: "gpt-test", model: "gpt-test", displayName: "GPT Test", isDefault: true, hidden: false,
          supportedReasoningEfforts: [{ reasoningEffort: "low" }, { reasoningEffort: "high" }],
          serviceTiers: [{ id: "priority", name: "Fast", description: "1.5x speed" }] },
        { id: "gpt-mini", model: "gpt-mini", displayName: "GPT Mini", hidden: true, supportedReasoningEfforts: [] },
      ]]);
      const page = Number(params.cursor ?? 0);
      const data = pages[page].filter((model) => params.includeHidden || !model.hidden);
      answer({ data, nextCursor: page + 1 < pages.length ? String(page + 1) : null });
    } else if (method === "config/read") {
      answer({config:{skills:{config:read("codex-skill-settings.json", [])}}});
    } else if (method === "thread/start") {
      const thread = "0199a000-0000-7000-8000-" + String(process.pid % 100000).padStart(6, "0") + String(++made).padStart(6, "0");
      threads.set(thread, []);
      loaded.add(thread);
      saveHistory(thread);
      answer({ thread: { id: thread, ...historyMode }, ...read("codex-thread-effort.json", {}) });
    } else if (method === "thread/resume") {
      if (closing.has(params.threadId)) refuse(-32600, "thread " + params.threadId + " is closing; retry thread/resume after the thread is closed");
      else if (read("codex-gone.json", []).includes(params.threadId)) refuse(-32600, "no rollout found for thread id " + params.threadId);
      else {
        if (!threads.has(params.threadId)) threads.set(params.threadId, rewindMode ? read("codex-history-" + params.threadId + ".json", []) : []);
        loaded.add(params.threadId);
        answer({ thread: { id: params.threadId, ...historyMode }, ...read("codex-thread-effort.json", {}) });
      }
    } else if (method === "thread/loaded/list") {
      answer({ data: [...loaded], nextCursor: null });
    } else if (method === "thread/unsubscribe") {
      const there = loaded.has(params.threadId);
      answer({ status: there ? "unsubscribed" : "notLoaded" });
      if (there) {
        const closeNow = () => {
          closing.delete(params.threadId);
          if (!loaded.delete(params.threadId)) return;
          if (!tools?.checkingRelease) tools?.close();
          tools = undefined;
          heard({ unloaded: params.threadId });
          send({ method: "thread/closed", params: { threadId: params.threadId } });
        };
        if (unloadAfter > 0) setTimeout(closeNow, unloadAfter * 1000).unref();
        else {
          closing.add(params.threadId);
          setTimeout(closeNow, 1500).unref();
        }
      }
    } else if (method === "thread/turns/list") {
      if (rewindMode !== "paginated") refuse(-32601, "Unknown method");
      else {
        const kept = threads.get(params.threadId) ?? [];
        // A page at a time, even when Kuvo requests a larger page.
        const cursor = Number(params.cursor ?? 0);
        const sorted = params.sortDirection === "asc" ? kept : [...kept].reverse();
        answer({ data: sorted.slice(cursor, cursor + 1).map(turn => ({ ...turn, itemsView: "full" })), nextCursor: cursor + 1 < sorted.length ? String(cursor + 1) : null });
      }
    } else if (method === "thread/revert" || method === "thread/rollback") {
      if ((method === "thread/revert" && rewindMode !== "paginated") || (method === "thread/rollback" && rewindMode !== "legacy")) {
        refuse(-32601, "Unknown method"); continue;
      }
      const kept = threads.get(params.threadId) ?? [];
      const at = method === "thread/revert" ? kept.findIndex(turn => turn.id === params.beforeTurnId) : kept.length - params.numTurns;
      if (at < 0 || at >= kept.length) { refuse(-32600, "No such turn"); continue; }
      threads.set(params.threadId, kept.slice(0, at)); saveHistory(params.threadId);
      heard({ rewound: params.threadId, context: recordedContext(params.threadId) });
      const result = { thread: { id: params.threadId, ...historyMode } };
      if (fs.existsSync(own("codex-rewind-hold-ack"))) void wait("codex-rewind-release-ack").then(() => answer(result));
      else answer(result);
    } else if (method === "turn/start") {
      // A model that refuses before accepting a user message, unlike one that starts and later fails.
      const refusal = read("codex-turn-refusals.json", {})[params.model];
      if (typeof refusal === "string") { refuse(-32600, refusal); continue; }

      const turnId = "u" + ++turns + "-" + process.pid;
      const text = params.input?.[0]?.text ?? "";
      if (rewindMode) heard({ incoming: params.clientUserMessageId, context: recordedContext(params.threadId), outputs: recordedOutputs(params.threadId), threadId: params.threadId, turnId });
      // (A subagent's thread, never resumed here, keeps what it takes too.)
      if (!threads.has(params.threadId)) threads.set(params.threadId, rewindMode ? read("codex-history-" + params.threadId + ".json", []) : []);
      // (A turn that fails to start, once, with an error that doesn't say Codex didn't take it.)
      const failing = path.join(root, "codex-fails-next-start");
      if (fs.existsSync(failing)) { fs.rmSync(failing); refuse(-32603, "turn failed to start"); continue; }
      threads.get(params.threadId)?.push({ id: turnId, status: "inProgress", items: [{ type: "userMessage", id: "m" + turnId, clientId: params.clientUserMessageId, content: params.input }] });
      saveHistory(params.threadId);
      running.set(params.threadId, { threadId: params.threadId, turnId, input: params.input, client: params.clientUserMessageId });
      quirk(params.threadId).steers = 0;
      const script = read("codex-script.json", {});
      const key = Object.keys(script).find((each) => text.includes(each));
      const steps = key ? script[key] : [["item/completed", { item: { type: "agentMessage", id: "a" + turnId, text: "Done." } }]];
      const begin = () => {
        answer({ turn: { id: turnId, status: "inProgress" } });
        void play(params.threadId, turnId, steps);
      };
      if (steps[0]?.ackAfterFile) void wait(steps.shift().ackAfterFile).then(begin);
      else begin();
    } else if (method === "turn/steer" && childTurns.has(params.threadId) && childTurns.get(params.threadId) === params.expectedTurnId) {
      answer({ turnId: params.expectedTurnId });
    } else if (method === "turn/steer") {
      const q = quirk(params.threadId);
      const inTurn = (more) => ({ threadId: params.threadId, turnId: running.get(params.threadId).turnId, ...more });
      const took = () => threads.get(params.threadId)?.find((turn) => turn.id === running.get(params.threadId).turnId)?.items.push({ type: "userMessage", id: "s" + Date.now(), clientId: params.clientUserMessageId, content: params.input });
      if (running.get(params.threadId)?.turnId !== params.expectedTurnId || fs.existsSync(path.join(root, "codex-refuses-steers"))) {
        refuse(-32600, "no active turn to steer");
        q.refusedOne?.();
        q.refusedOne = undefined;
        continue;
      }
      if (q.losingAck) {
        q.losingAck = false;
        // (Kept on disk: a next app-server's history has it too.)
        fs.writeFileSync(path.join(root, "codex-steered-" + params.threadId + ".json"), JSON.stringify({
          id: running.get(params.threadId).turnId, status: "completed",
          items: [{ type: "userMessage", id: "first", clientId: running.get(params.threadId).client, content: running.get(params.threadId).input },
            { type: "userMessage", id: "steer", clientId: params.clientUserMessageId, content: params.input }],
        }));
        q.steers++;
        q.wake?.();
        q.wake = undefined;
        continue;
      }
      if (q.endsAsTold) {
        q.endsAsTold = false;
        took();
        const ended = running.get(params.threadId);
        running.delete(params.threadId);
        process.stdout.write(JSON.stringify({ id, result: { turnId: ended.turnId } }) + "\n" + JSON.stringify({ method: "turn/completed", params: { threadId: params.threadId, turn: { id: ended.turnId, status: "completed" } } }) + "\n");
        continue;
      }
      if (q.takesAsItSleeps) {
        q.takesAsItSleeps = false;
        took();
        const ended = running.get(params.threadId);
        running.delete(params.threadId);
        const fill = (more) => ({ threadId: params.threadId, turnId: ended.turnId, ...more });
        const sleep = sleepItem();
        process.stdout.write([
          { method: "item/started", params: fill({ item: sleep }) },
          { id, result: { turnId: ended.turnId } },
          { method: "item/started", params: fill({ item: { type: "userMessage", id: "steer" + q.steers++, content: params.input } }) },
          { method: "item/completed", params: fill({ item: sleep }) },
          { method: "turn/completed", params: { threadId: params.threadId, turn: { id: ended.turnId, status: "completed" } } },
        ].map((each) => JSON.stringify(each) + "\n").join(""));
        continue;
      }
      if (q.refusingAsItSleeps) {
        q.refusingAsItSleeps = false;
        q.sleptInBreath = sleepItem();
        process.stdout.write(JSON.stringify({ id, error: { code: -32600, message: "not now" } }) + "\n" + JSON.stringify({ method: "item/started", params: inTurn({ item: q.sleptInBreath }) }) + "\n");
        q.steers++;
        q.wake?.();
        q.wake = undefined;
        continue;
      }
      const refused = q.refusing || q.refusingNext;
      q.refusingNext = false;
      if (refused) {
        refuse(-32600, "no active turn to steer");
        q.refusedOne?.();
        q.refusedOne = undefined;
      } else {
        took();
        answer({ turnId: running.get(params.threadId).turnId });
        if (q.unread) q.unread.push({ type: "userMessage", id: "s" + ++sleeps, clientId: params.clientUserMessageId, content: params.input });
        else send({ method: "item/started", params: inTurn({ item: { type: "userMessage", id: "s" + Date.now(), content: params.input } }) });
        q.asleep?.();
        q.asleep = undefined;
      }
      q.steers++;
      q.wake?.();
      q.wake = undefined;
      continue;
    } else if (method === "turn/interrupt") {
      answer({});
      if (running.get(params.threadId)?.turnId === params.turnId) {
        const stopped = running.get(params.threadId);
        running.delete(params.threadId);
        stopped.stop?.();
        send({ method: "turn/completed", params: { threadId: params.threadId, turn: { id: params.turnId, status: "interrupted" } } });
      }
    } else if (method === "thread/compact/start") {
      answer({});
      const thread = params.threadId;
      send({ method: "turn/started", params: { threadId: thread, turn: { id: "c1" } } });
      send({ method: "item/started", params: { threadId: thread, turnId: "c1", item: { type: "contextCompaction", id: "cc1" } } });
      // (Held until stopped, for a thread the test names.)
      if (fs.existsSync(path.join(root, "codex-compact-holds-" + thread))) { running.set(thread, { threadId: thread, turnId: "c1" }); continue; }
      send({ method: "item/completed", params: { threadId: thread, turnId: "c1", item: { type: "contextCompaction", id: "cc1" } } });
      send({ method: "turn/completed", params: { threadId: thread, turn: { id: "c1", status: "completed" } } });
    } else if (method === "thread/backgroundTerminals/list") {
      const kept = terminals.get(params.threadId);
      const there = (file) => file && fs.existsSync(path.join(root, file));
      if (kept?.failsUntil && !there(kept.failsUntil)) refuse(-32603, "background terminals unavailable");
      else answer({ data: kept && !there(kept.endsWith) ? kept.terminals : [], nextCursor: null });
    } else if (method === "thread/backgroundTerminals/terminate" || method === "thread/backgroundTerminals/clean") {
      // Ended: one (by its process), or all its thread left running.
      const kept = terminals.get(params.threadId);
      if (kept) kept.terminals = method.endsWith("clean") ? [] : kept.terminals.filter((terminal) => terminal.processId !== params.processId);
      answer({});
    } else if (method === "thread/read") {
      // (A thread kept on disk reads without being loaded.)
      const kept = threads.get(params.threadId) ?? (rewindMode ? read("codex-history-" + params.threadId + ".json", undefined) : undefined);
      const steered = path.join(root, "codex-steered-" + params.threadId + ".json");
      if (fs.existsSync(path.join(root, "codex-withhold-history"))) refuse(-32603, "history unavailable");
      else if (fs.existsSync(steered)) answer({ thread: { id: params.threadId, turns: [JSON.parse(fs.readFileSync(steered, "utf8"))] } });
      else if (!kept) refuse(-32603, "history unavailable");
      else answer({ thread: { id: params.threadId, turns: kept.map((turn) => ({ ...turn, status: running.get(params.threadId)?.turnId === turn.id ? "inProgress" : "completed" })) } });
    } else if (id !== undefined) answer({});
  }
});
`;

/**
 * Codex as its own installer lays it out (`curl … install.sh | sh`): a release folder with
 * `codex-package.json`, `bin/codex` and the programs it runs beside it, `current` naming it, and
 * `~/.local/bin/codex` a link into it. That `codex` can run a command only with its
 * `codex-code-mode-host` beside it, as Codex 0.17x can't.
 */
function packagedCodex(root, bin) {
  const target = `${process.arch === "arm64" ? "aarch64" : "x86_64"}-apple-darwin`;
  const standalone = path.join(root, ".codex", "packages", "standalone");
  const release = path.join(standalone, "releases", `0.9.0-${target}`);
  const own = (relative, text, mode = 0o755) => write(path.join(release, relative), text, { mode });
  own("bin/codex", `#!${process.execPath}\nconst PACKAGED = true;\n${PROGRAM}`);
  for (const companion of ["codex-code-mode-host", "codex-exec-server"]) own(`bin/${companion}`, "#!/bin/sh\nexit 0\n");
  own("codex-path/rg", "#!/bin/sh\nexit 0\n");
  own("codex-resources/voice/manifest.json", "{}\n", 0o644);
  own("codex-package.json", JSON.stringify({
    layoutVersion: 1, version: "0.9.0", target, variant: "codex", entrypoint: "bin/codex",
    execServer: "bin/codex-exec-server", resourcesDir: "codex-resources", pathDir: "codex-path",
  }), 0o644);
  fs.symlinkSync("bin/codex", path.join(release, "codex"));
  fs.symlinkSync(release, path.join(standalone, "current"));
  fs.symlinkSync(path.join(standalone, "current", "bin", "codex"), path.join(bin, "codex"));
}

/**
 * Puts the stand-in `codex` in `root`'s `.local/bin`, signed in as `signedIn` says; `packaged`, as
 * Codex's own installer lays it out (Unix).
 */
export function standInCodex(root, { signedIn = "chatgpt", packaged = false } = {}) {
  const bin = path.join(root, ".local", "bin");
  fs.mkdirSync(bin, { recursive: true });
  if (packaged) {
    packagedCodex(root, bin);
  } else if (process.platform === "win32") {
    fs.writeFileSync(path.join(bin, "codex.cjs"), PROGRAM);
    fs.writeFileSync(path.join(bin, "codex.cmd"), `@"${process.execPath}" "%~dp0codex.cjs" %*\r\n`);
  } else {
    fs.writeFileSync(path.join(bin, "codex"), `#!${process.execPath}\n${PROGRAM}`, { mode: 0o755 });
  }
  if (signedIn) {
    const account = signedIn === "apiKey" ? { type: "apiKey" } : { type: "chatgpt", email: "you@example.test", planType: "pro" };
    seedCodexAuth(path.join(root, ".codex"), account);
  }
  return bin;
}

// Seed both the native credential file and the scripted RPC's account answer, without real tokens.
export function seedCodexAuth(home, account) {
  write(path.join(home, "fixture-auth.json"), JSON.stringify(account));
  const claims = Buffer.from(JSON.stringify({ email: account.email, "https://api.openai.com/auth": { chatgpt_plan_type: account.planType, chatgpt_account_id: account.email } })).toString("base64url");
  const token = `e30.${claims}.fixture`;
  write(path.join(home, "auth.json"), JSON.stringify(account.type === "apiKey" ? {auth_mode:"apikey",OPENAI_API_KEY:"sk-fixture"} : {auth_mode:"chatgpt",tokens:{access_token:token,id_token:token,account_id:account.email}}));
}

export function seedCodexSession(home, id, { directory = home, model = "gpt-test", permissions, agent = "build", state, metadata, title = "Codex fixture", activity } = {}) {
  write(path.join(home, "agents/sessions", id, "session.json"), JSON.stringify({
    id, ...(title !== null && { title }), projectID: "fixture", agent, ...(permissions && { permissions }), ...(metadata && { metadata }),
    location: { directory }, model: { providerID: provider, id: model },
    time: { created: 1, updated: 1, ...(activity && { activity }) }, cost: 0,
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  }));
  if (state) write(path.join(home, "agents/sessions", id, "agent.json"), JSON.stringify({ threads: { [provider]: { state } } }));
}

/** One resident on the scripted Codex. */
export async function scriptedCodex(fixture = {}) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  privateHome(home);
  const base = isolatedEnv(root);
  const bin = standInCodex(base.HOME, fixture);
  const system = process.platform === "win32" ? path.join(base.SystemRoot, "System32") : "/usr/bin:/bin";
  const given = { ...base, CODEX_HOME: path.join(base.HOME, ".codex"),  CLAUDE_CONFIG_DIR: path.join(base.HOME, ".claude"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, system].join(path.delimiter) };
  // (`released`: as a released box's start runs it.)
  const env = fixture.released ? releasedStart(home, given) : given;
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const heardFile = path.join(base.HOME, "codex-heard.jsonl");
  const scripts = {};
  let resident, listener;
  const codex = {
    binary, home, env, root: base.HOME,
    get listener() { return listener; },
    async start(version = binary) {
      resident = startBox({ binary: version, home, env, relay });
      listener = await serving(resident);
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
      await codex.stop();
      await stopFixtureHolders(home);
      await relay.close();
      // Every Codex the boxes started has ended (each is gone with its holder): a folder one still
      // runs in can't be deleted on Windows.
      const alive = (pid) => {
        try { process.kill(pid, 0); return true; } catch { return false; }
      };
      const started = [...new Set(codex.heard().map((line) => line.pid))];
      const deadline = Date.now() + 10000;
      while (started.some(alive) && Date.now() < deadline) await new Promise((done) => setTimeout(done, 50));
      const left = started.filter(alive);
      if (left.length) {
        const records = codex.heard().filter((line) => left.includes(line.pid));
        throw new Error(`A Codex the box started was left running after it stopped: ${JSON.stringify(records.slice(0, 6))}`);
      }
      const hold = path.join(home, "run", "agents", "hold");
      const lifecycle = fs.existsSync(path.join(hold, "lifecycle.log")) ? fs.readFileSync(path.join(hold, "lifecycle.log"), "utf8") : "";
      const records = fs.existsSync(hold) ? fs.readdirSync(hold) : [];
      try {
        fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
      } catch (error) {
        throw new Error(`${error.message}\nheld: ${records.join(" ")}\nlifecycle:\n${lifecycle}\nleft: ${fs.existsSync(hold) ? fs.readdirSync(hold).join(" ") : "-"}`, { cause: error });
      }
    },
    log: () => resident?.log() ?? "",
    script(text, steps) {
      scripts[text] = steps;
      write(path.join(base.HOME, "codex-script.json"), JSON.stringify(scripts));
    },
    go: (name, text = "") => write(path.join(base.HOME, name), text),
    heard: () => fs.existsSync(heardFile)
      ? fs.readFileSync(heardFile, "utf8").split("\n").slice(0, -1).map((line) => JSON.parse(line)) : [],
    /** What Kuvo sent the stand-in, by method. */
    sent: (method) => codex.heard().filter((line) => line.message?.method === method).map((line) => line.message),
    seed: (id, options) => seedCodexSession(home, id, options),
    route: (id) => `kuvo/agents/api/session/${id}`,
    async prompt(id, text, more = {}) {
      const answer = await request(listener, "POST", codex.route(id) + "/prompt", {
        id: `msg_${id.replace(/^ses_/, "")}_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
        text, ...more,
      }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
    },
    rows: (id) => transcript(listener, codex.route(id)),
    async idles(id, count = 1, why = "The Codex turn never ended.") {
      let rows = [];
      return until(async () => {
        rows = await codex.rows(id);
        return rows.filter((row) => row.type === "idle").length >= count && rows;
      }, () => [why, JSON.stringify(rows.slice(-4)), JSON.stringify(codex.heard().slice(-6)), codex.log()].join("\n"), 20000);
    },
    async compact(id) {
      return request(listener, "POST", codex.route(id) + "/compact", {}, headers, 20000);
    },
    async interrupt(id) {
      const answer = await request(listener, "POST", codex.route(id) + "/interrupt", {}, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
    },
    async permissions(id) {
      const answer = await request(listener, "GET", codex.route(id) + "/permission", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async replyPermission(id, ask, decision, message) {
      const body = message === undefined ? { decision } : { decision, message };
      const answer = await request(listener, "POST", `${codex.route(id)}/permission/${ask}/reply`, body, headers);
      assert.ok(answer.status < 300, answer.text);
    },
    async forms(id) {
      const answer = await request(listener, "GET", codex.route(id) + "/form", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data ?? answer.json;
    },
    async dismissForm(id, form) {
      return request(listener, "DELETE", `${codex.route(id)}/form/${form}`, undefined, headers);
    },
    saved: (id) => readJSON(path.join(home, "agents/sessions", id, "session.json")),
    async replyForm(id, form, answers, timeout) {
      return request(listener, "POST", `${codex.route(id)}/form/${form}/reply`, { answer: answers }, headers, timeout);
    },
    /** The box's answer to the stand-in's ask about item `item`. */
    answeredFor: (item) => until(() => {
      const asked = codex.heard().find((line) => line.asked?.params.itemId === item)?.asked;
      return asked && codex.heard().find((line) => line.message?.id === asked.id && line.message.method === undefined)?.message;
    }, `The box never answered the ask about ${item}.`),
    /** The box's answer to the stand-in's ask `ask`. */
    answered: (ask) => until(() => codex.heard().find((line) => line.message?.id === ask && line.message.method === undefined)?.message,
      `The box never answered ${ask}.`),
    /** Stop on what the session left running besides its turn. */
    async stopBackground(id) {
      const answer = await request(listener, "DELETE", codex.route(id) + "/background", undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
    },
    /** What the box says runs besides the session's turn (`kuvo/work/background…`). */
    async work(suffix = "") {
      const answer = await request(listener, "GET", `kuvo/work/background${suffix}`, undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    },
    agentState: (id) => readJSON(path.join(home, "agents/sessions", id, "agent.json")).threads?.[provider]?.state,
  };
  return codex;
}
