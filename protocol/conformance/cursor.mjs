import { coldStart, slowStart } from "./stand-ins/slow-start.mjs";
// A scripted stand-in for `@cursor/sdk` that the box runs: accounts, browser sign-in, API key
// sign-in, model catalog, streaming turns, tools, Stop, model switch, steering and asks.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import http from "node:http";
import { createHash } from "node:crypto";
import { crc32 } from "node:zlib";
import {
  boxBinary, isolatedEnv, localRelay, privateHome, readJSON, releasedStart, request, scratch, startBox, until, write,
} from "./adapter.mjs";
import { headers, stopFixtureHolders, transcript } from "./claude.mjs";

export const CURSOR_PROVIDER = "cursor";
// An older release (the TypeScript bridge, and Rust betas to beta.55) keeps the unversioned 1.0.35 layout.
export const CURSOR_SDK_VERSION = "1.6.0";
function cursorSdkVersion(binary) {
  return binary.typescript ? "1.0.35" : binary.sdkVersion ?? CURSOR_SDK_VERSION;
}
export function cursorRuntimeFolder(home, binary = boxBinary()) {
  return path.join(home, "agents", "runtime", binary.typescript ? "cursor" : `cursor-${cursorSdkVersion(binary)}`);
}

/** Resolve a real Bun binary when available, or write a small Node shim for environments without Bun. */
export function resolveCursorBun(binDir) {
  if (process.env.KUVO_CURSOR_BUN && fs.existsSync(process.env.KUVO_CURSOR_BUN)) {
    return process.env.KUVO_CURSOR_BUN;
  }
  const homeBun = path.join(os.homedir(), ".bun", "bin", process.platform === "win32" ? "bun.exe" : "bun");
  if (fs.existsSync(homeBun)) return homeBun;
  for (const dir of (process.env.PATH || "").split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, process.platform === "win32" ? "bun.exe" : "bun");
    if (fs.existsSync(candidate)) return candidate;
  }
  fs.mkdirSync(binDir, { recursive: true });
  if (process.platform === "win32") {
    const shim = path.join(binDir, "cursor-bun-shim.cmd");
    fs.writeFileSync(
      shim,
      `@echo off\r\n:loop\r\nif "%~1"=="" goto run\r\nif /I "%~1"=="--config" (shift & shift & goto loop)\r\nif /I "%~1"=="--no-env-file" (shift & goto loop)\r\necho %~1 | findstr /B /C:"--config=" >nul && (shift & goto loop)\r\n:run\r\n"${process.execPath}" "%~1"\r\n`,
    );
    return shim;
  }
  const shim = path.join(binDir, "cursor-bun-shim");
  fs.writeFileSync(
    shim,
    `#!/bin/sh\nwhile [ $# -gt 0 ]; do case "$1" in --config=*|--no-env-file) shift ;; *) break ;; esac; done\nexec '${process.execPath.replace(/'/g, "'\\''")}' "$@"\n`,
    { mode: 0o755 },
  );
  return shim;
}

/**
 * Stand-in `@cursor/sdk` written into the version of the runtime folder each box uses.
 * The Rust box (`RuntimePackages`) and an older release load it directly.
 */
export function writeStandInCursorSdk(home, controlDir, binary = boxBinary()) {
  const sdkDir = path.join(cursorRuntimeFolder(home, binary), "node_modules", "@cursor", "sdk");
  fs.mkdirSync(sdkDir, { recursive: true });
  if (!binary.typescript && cursorSdkVersion(binary) === CURSOR_SDK_VERSION) {
    fs.copyFileSync(new URL(`../../box/crates/kuvo_agents/src/cursor/sdk-${CURSOR_SDK_VERSION}.lock`, import.meta.url),
      path.join(cursorRuntimeFolder(home, binary), "bun.lock"));
  }
  fs.writeFileSync(
    path.join(sdkDir, "package.json"),
    JSON.stringify({ name: "@cursor/sdk", version: cursorSdkVersion(binary), type: "module", main: "index.js" }),
  );
  const rootLit = JSON.stringify(controlDir);
  const code = `import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { dirname, isAbsolute, join } from "node:path";

const root = ${rootLit};
if (process.env.OPENCODE_SESSION_ID) (${coldStart})(join(root, "cold-start"), { existsSync, readFileSync, writeFileSync });
const heardFile = join(root, "cursor-heard.jsonl");
const scriptFile = join(root, "cursor-script.json");
const log = (entry) => {
  mkdirSync(root, { recursive: true });
  appendFileSync(heardFile, JSON.stringify({ pid: process.pid, ...entry }) + "\\n");
};
const readJson = (file, fallback) => {
  try { return JSON.parse(readFileSync(file, "utf8")); } catch { return fallback; }
};
const waitFile = (name, signal) => new Promise((resolve) => {
  const check = () => {
    if (signal?.aborted) return resolve("aborted");
    if (existsSync(isAbsolute(name) ? name : join(root, name))) return resolve("ready");
    setTimeout(check, 20);
  };
  check();
});

log({ loaded: true });

export class AuthenticationError extends Error {
  constructor(message = "Invalid API key") {
    super(message);
    this.name = "AuthenticationError";
    this.status = 401;
  }
}

export class InMemoryCredentialStore {
  #creds = null;
  async load() { return this.#creds; }
  async save(creds) { this.#creds = creds; }
}

export class FileCredentialStore {
  constructor(file) { this.file = file; }
  async load() {
    try { return JSON.parse(readFileSync(this.file, "utf8")); } catch { return undefined; }
  }
  async save(creds) {
    mkdirSync(dirname(this.file), { recursive: true });
    writeFileSync(this.file, JSON.stringify(creds, null, 2));
  }
}

export class JsonlLocalAgentStore {
  constructor(storeRoot) { this.root = storeRoot; }
}

export const Cursor = {
  async me({ apiKey }) {
    log({ op: "me", apiKey });
    // "hold-me" ({key, after}): that key's asks wait while it's there, but for the first few.
    const asks = () => readFileSync(heardFile, "utf8").split("\\n").filter((line) => line.includes('"op":"me"') && line.includes(JSON.stringify(apiKey))).length;
    const asked = asks(), held = () => readJson(join(root, "hold-me"), {});
    while (held().key === apiKey && asked > held().after) await new Promise((done) => setTimeout(done, 20));
    if (apiKey === "bad-key") throw new AuthenticationError("Cursor rejected that API key.");
    return { userEmail: apiKey === "key-browser-1" ? "browser@cursor.test" : "fixture@cursor.test" };
  },
  models: {
    async list({ apiKey }) {
      log({ op: "models", apiKey });
      if (process.env.OPENCODE_SESSION_ID && existsSync(join(root, "slow-start"))) await (${slowStart})(join(root, "slow-start"), { readFileSync, writeFileSync });
      if (apiKey === "bad-key") throw new AuthenticationError("Unauthorized");
      if (existsSync(join(root, "models-slow"))) await new Promise((resolve) => setTimeout(resolve, 8500));
      if (existsSync(join(root, "models-unavailable"))) throw new Error("Cursor catalog temporarily unavailable");
      return readJson(join(root, "models.json"), [
        { id: "default", displayName: "Auto" },
        {
          id: "composer-2",
          displayName: "Composer 2",
          parameters: [{ id: "reasoning_effort", defaultValue: "high", values: [{ value: "low" }, { value: "high" }] }],
        },
        {
          id: "cursor-fast",
          displayName: "Cursor Fast",
          parameters: [{ id: "effort", values: [{ value: "medium" }] }],
        },
      ]);
    },
  },
  auth: {
    async login({ openBrowser, store, signal, apiKeyName, onLoginUrl }) {
      log({ op: "login", openBrowser: Boolean(openBrowser), apiKeyName });
      if (!existsSync(join(root, "no-page"))) onLoginUrl?.("https://cursor.example.test/login?kuvo=1");
      // (A person who takes that many seconds on the page.)
      const takes = readJson(join(root, "login-takes.json"), undefined);
      if (takes !== undefined) setTimeout(() => writeFileSync(join(root, "login-complete"), ""), takes * 1000);
      const why = await waitFile("login-complete", signal);
      if (why === "aborted") {
        log({ op: "login-cancelled" });
        throw new Error("Cancelled.");
      }
      await store.save({
        version: 1,
        backendUrl: "https://api2.cursor.sh",
        apiKey: "key-browser-1",
        createdAtMs: Date.now(),
      });
    },
  },
};

export async function createAgentPlatform() {
  return { prewarmLocalWorkspace: async () => undefined };
}

function validateModel(model) {
  const list = readJson(join(root, "models.json"), null);
  if (list && !list.some(m => m.id === model?.id || m.aliases?.includes(model?.id))) {
    log({ op: "invalid-model", model });
    throw new Error("Cannot use this model: " + model?.id + ". Available models: " + list.map(m => m.id).join(", "));
  }
}
// As a plan with fixed settings does: only a model's full variants run, and the refusal has the code of a limit.
function planRefuses(model) {
  const row = readJson(join(root, "models.json"), []).find(m => m.id === model?.id);
  const key = params => JSON.stringify((params ?? []).map(p => p.id + "=" + p.value).sort());
  const full = !row?.variants || row.variants.some(v => key(v.params) === key(model.params));
  if (full && !existsSync(join(root, "plan-refuses"))) return null;
  return { status: "error", error: {
    code: "RATE_LIMITED_CHANGEABLE",
    message: "Model unavailable on Plus Plus includes Composer 2.5, Grok 4.7, Grok 4.6, and Grok 4.5 with fixed settings. Switch to an included model to continue.",
  } };
}
// As the SDK does: each server is a program it starts with a run's first message (its own few
// variables, and what it's given), asked for its tools and told to stop with the agent. One that
// says nothing is left out. (cursor-fenced: they run where they may not connect to the box.)
const startServers = (servers) => Object.entries(servers ?? {}).filter(([, server]) => server.command).map(([name, server]) => {
  const kept = Object.fromEntries(["HOME", "PATH", "USER", "SystemRoot", "TEMP"].flatMap(each => process.env[each] ? [[each, process.env[each]]] : []));
  const fenced = existsSync(join(root, "cursor-fenced"));
  const env = { ...kept, ...server.env, ...(fenced && { KUVO_TOOL_SOCKET: join(root, "cursor-fenced", "tools.sock") }) };
  const child = spawn(server.command, server.args ?? [], { env, stdio: ["pipe", "pipe", "ignore"] });
  const say = message => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\\n");
  const listed = new Promise((resolve) => {
    let out = "";
    child.once("error", () => resolve(null));
    child.once("exit", () => resolve(null));
    child.stdin.on("error", () => {});
    child.stdout.setEncoding("utf8").on("data", (part) => {
      out += part;
      const lines = out.split("\\n");
      out = lines.pop();
      for (const line of lines) {
        const answer = JSON.parse(line);
        if (answer.id === 1) {
          if (answer.error) { resolve(null); continue; }
          say({ method: "notifications/initialized" });
          say({ id: 2, method: "tools/list" });
        }
        if (answer.id === 2) resolve(answer.result?.tools?.map(tool => tool.name) ?? null);
      }
    });
    say({ id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "cursor", version: "1" } } });
  });
  return { name, child, listed };
});
const running = new Map();
let nextAgent = 1;
const makeAgent = (agentId, options) => ({
  agentId,
  close() {
    log({ op: "close", agentId });
    for (const { child } of running.get(agentId) ?? []) child.kill();
    running.delete(agentId);
  },
  async send(message, sendOptions) {
    validateModel(sendOptions.model);
    if (!running.has(agentId)) {
      running.set(agentId, startServers(options?.mcpServers));
      for (const { name, listed } of running.get(agentId)) log({ op: "server", agentId, name, tools: await listed });
    }
    const text = typeof message === "string" ? message : message?.text ?? "";
    const refused = planRefuses(sendOptions.model);
    log({
      op: "send",
      agentId,
      text,
      hasImages: Array.isArray(message?.images) ? message.images.length : 0,
      model: sendOptions?.model,
      mode: sendOptions?.mode,
      autoReview: options?.local?.autoReview,
      sandbox: options?.local?.sandboxOptions?.enabled,
    });
    if (refused) return { wait: async () => refused, cancel: async () => {} };
    const scripts = readJson(scriptFile, {});
    const entry = Object.entries(scripts).find(([key]) => text.includes(key))?.[1];
    const spec = Array.isArray(entry) ? { steps: entry } : (entry ?? {
      steps: [{ type: "text-delta", text: "Cursor reply." }],
      result: { status: "finished" },
    });
    let cancelled = false;
    let releaseHang = null;
    const cancelSignal = { get aborted() { return cancelled; } };
    // The tools it runs now, and what waits for them to be over.
    const calls = new Set();
    let ended = false, stepOver = [];
    const callsOver = () => { for (const go of stepOver.splice(0)) go(); };
    const sayUpdate = async (update) => {
      if (update.type === "tool-call-started") calls.add(update.callId);
      await sendOptions.onDelta({ update });
      if (update.type === "tool-call-completed" && calls.delete(update.callId) && !calls.size) callsOver();
    };
    const runPromise = (async () => {
      for (const step of spec.steps ?? []) {
        if (cancelled) return { status: "cancelled" };
        if (step === "hang") {
          await new Promise((resolve) => { releaseHang = resolve; });
          if (cancelled) return { status: "cancelled" };
          continue;
        }
        if (step?.until) {
          const res = await waitFile(step.until, cancelSignal);
          if (res === "aborted") return { status: "cancelled" };
          continue;
        }
        if (step?.wait) {
          await new Promise((resolve) => setTimeout(resolve, step.wait));
          continue;
        }
        await sayUpdate(step);
      }
      if (cancelled) return { status: "cancelled" };
      return spec.result ?? { status: "finished" };
    })().finally(() => { ended = true; callsOver(); });
    return {
      wait: () => runPromise,
      async steer(message) {
        log({ op: "steer", agentId, text: message });
        if (cancelled || existsSync(join(root, "cursor-reverts-steers"))) return "revert_to_followup";
        const steerScripts = readJson(scriptFile, {});
        const steerEntry = Object.entries(steerScripts).find(([key]) => message.includes(key))?.[1];
        const steerSpec = Array.isArray(steerEntry) ? { steps: steerEntry } : steerEntry;
        // As the SDK, it answers once the turn has the message: when the tools it runs are over
        // ({until}: only then), and what it says to it comes after.
        const steps = steerSpec?.steps ?? [];
        const held = steps[0]?.until;
        if (held && await waitFile(held, cancelSignal) === "aborted" || cancelled) return "revert_to_followup";
        if (!held && calls.size) await new Promise((resolve) => stepOver.push(resolve));
        if (ended || cancelled) return "revert_to_followup";
        setImmediate(async () => {
          for (const step of steps) if (!cancelled && step?.type) await sendOptions.onDelta({ update: step });
        });
        return "complete_delivered";
      },
      cancel: async () => {
        cancelled = true;
        log({ op: "cancel", agentId });
        releaseHang?.();
        callsOver();
      },
    };
  },
});

export const Agent = {
  async create(options) {
    validateModel(options.model);
    const agentId = "cursor-agent-" + nextAgent++;
    log({
      op: "create",
      agentId,
      mode: options?.mode,
      autoReview: options?.local?.autoReview,
      sandbox: options?.local?.sandboxOptions?.enabled,
      cwd: options?.local?.cwd,
      model: options?.model,
      agents: options?.agents,
      dirs: options?.local?.dirs,
      sources: options?.local?.settingSources,
      mcpServers: options?.mcpServers,
    });
    if (existsSync(join(root, "hold-create"))) await waitFile("finish-create");
    return makeAgent(agentId, options);
  },
  async resume(id, options) {
    validateModel(options.model);
    log({
      op: "resume",
      agentId: id,
      agents: options?.agents,
      dirs: options?.local?.dirs,
      sources: options?.local?.settingSources,
      mode: options?.mode,
      autoReview: options?.local?.autoReview,
      sandbox: options?.local?.sandboxOptions?.enabled,
      mcpServers: options?.mcpServers,
    });
    return makeAgent(id, options);
  },
};
`;
  fs.writeFileSync(path.join(sdkDir, "index.js"), code);
}

export function seedCursorAuth(home, apiKey = "key-fixture-1") {
  write(
    path.join(home, "agents", "cursor", "auth.json"),
    JSON.stringify({ version: 1, backendUrl: "https://api2.cursor.sh", apiKey, createdAtMs: Date.now() }),
  );
}

export function seedCursorSession(home, id, { directory = home, model = "composer-2", variant, permissions, state, metadata } = {}) {
  write(
    path.join(home, "agents/sessions", id, "session.json"),
    JSON.stringify({
      id,
      title: "Cursor fixture",
      projectID: "fixture",
      agent: "build",
      ...(permissions && { permissions }), ...(metadata && { metadata }),
      location: { directory },
      model: { providerID: CURSOR_PROVIDER, id: model, ...(variant && { variant }) },
      time: { created: 1, updated: 1 },
      cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
    }),
  );
  if (state) {
    write(
      path.join(home, "agents/sessions", id, "agent.json"),
      JSON.stringify({ threads: { [CURSOR_PROVIDER]: { state } } }),
    );
  }
}

/** An archive with one file, stored as it is. */
export function storedZip(entryName, data) {
  const name = Buffer.from(entryName, "utf8");
  const crc = crc32(data) >>> 0;
  const size = data.length;
  const local = Buffer.alloc(30 + name.length);
  local.writeUInt32LE(0x04034b50, 0);
  local.writeUInt16LE(20, 4);
  local.writeUInt32LE(crc, 14);
  local.writeUInt32LE(size, 18);
  local.writeUInt32LE(size, 22);
  local.writeUInt16LE(name.length, 26);
  name.copy(local, 30);
  const cdOffset = local.length + size;
  const cd = Buffer.alloc(46 + name.length);
  cd.writeUInt32LE(0x02014b50, 0);
  cd.writeUInt16LE(20, 4);
  cd.writeUInt16LE(20, 6);
  cd.writeUInt32LE(crc, 16);
  cd.writeUInt32LE(size, 20);
  cd.writeUInt32LE(size, 24);
  cd.writeUInt16LE(name.length, 28);
  name.copy(cd, 46);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(1, 8);
  eocd.writeUInt16LE(1, 10);
  eocd.writeUInt32LE(cd.length, 12);
  eocd.writeUInt32LE(cdOffset, 16);
  return Buffer.concat([local, data, cd, eocd]);
}

/**
 * Bun's archive from a server of the test's, `lasts` seconds long (a slow connection), and the
 * settings that send a box to it. `cut` ends each answer after that part of it, `stall` leaves it
 * open there without another byte. `asked`: the ranges asked for so far.
 */
export async function slowBun(folder, { lasts = 0 } = {}) {
  const archive = storedZip("bun-stand-in/bun", Buffer.concat([fs.readFileSync(resolveCursorBun(folder)), Buffer.alloc(200_000, "\n")]));
  const bun = { asked: [], lasts, cut: undefined, stall: undefined };
  const server = http.createServer(async (req, res) => {
    const from = Number(/^bytes=(\d+)-/.exec(req.headers.range ?? "")?.[1] ?? 0);
    bun.asked.push(from);
    res.writeHead(from ? 206 : 200, { "content-type": "application/zip", "content-length": String(archive.length - from) });
    const step = Math.ceil(archive.length / Math.max(1, bun.lasts * 5));
    for (let at = from; at < archive.length && !res.destroyed; at += step) {
      if (bun.cut !== undefined && at >= bun.cut * archive.length) return res.destroy();
      while (bun.stall !== undefined && at >= bun.stall * archive.length && !res.destroyed) await new Promise(done => setTimeout(done, 50));
      res.write(archive.subarray(at, at + step));
      if (bun.lasts) await new Promise(done => setTimeout(done, 200));
    }
    res.end();
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  return Object.assign(bun, {
    size: archive.length,
    env: {
      KUVO_CURSOR_BUN: "",
      KUVO_CURSOR_BUN_VERSION: "1.4.5-conformance",
      KUVO_CURSOR_BUN_URL: `http://127.0.0.1:${server.address().port}/bun.zip`,
      KUVO_CURSOR_BUN_SHA256: createHash("sha256").update(archive).digest("hex"),
    },
    close: () => new Promise(done => { server.close(done); server.closeAllConnections(); }),
  });
}

/** One resident running against the stand-in Cursor SDK. */
export async function scriptedCursor({ signedIn = true, installSdk = true, extraEnv = {}, released = false } = {}) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  privateHome(home);
  const base = isolatedEnv(root);
  const control = path.join(root, "control");
  fs.mkdirSync(control, { recursive: true });
  if (installSdk) writeStandInCursorSdk(home, control);
  if (signedIn) seedCursorAuth(home);
  const bunPath = resolveCursorBun(path.join(root, "bin"));
  const system = process.platform === "win32" ? path.join(base.SystemRoot, "System32") : "/usr/bin:/bin";
  const env = {
    ...base,
    CODEX_HOME: path.join(base.HOME, ".codex"),
    CLAUDE_CONFIG_DIR: path.join(base.HOME, ".claude"),
    KUVO_CURSOR_BUN: bunPath,
    KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_PATH_ONLY: "1",
    KUVO_SANDBOX: "off",
    PATH: system,
    ...extraEnv,
  };
  // (`released`: as a released box's start runs it.)
  if (released) Object.assign(env, releasedStart(home, env));
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const heardFile = path.join(control, "cursor-heard.jsonl");
  const scriptFile = path.join(control, "cursor-script.json");
  const scripts = {};
  let resident, listener;
  const fixture = {
    binary, home, env, root: base.HOME, control, bunPath,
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
    /** As the power goes: the box and every agent it holds, at once. */
    async powerCut() {
      resident.child.kill("SIGKILL");
      await resident.exited;
      resident = undefined;
      await stopFixtureHolders(home);
    },
    async close() {
      await fixture.stop();
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
    log: () => resident?.log() ?? "",
    script(matchText, spec) {
      scripts[matchText] = spec;
      write(scriptFile, JSON.stringify(scripts));
    },
    go: (name) => write(path.join(control, name), ""),
    heard: () => (fs.existsSync(heardFile)
      ? fs.readFileSync(heardFile, "utf8").split("\n").slice(0, -1).map((line) => JSON.parse(line))
      : []),
    sent: () => fixture.heard().filter((e) => e.op === "send"),
    steers: () => fixture.heard().filter((e) => e.op === "steer"),
    cancels: () => fixture.heard().filter((e) => e.op === "cancel"),
    seed: (id, options) => seedCursorSession(home, id, options),
    route: (id) => `kuvo/agents/api/session/${id}`,
    async prompt(id, text) {
      const answer = await request(listener, "POST", fixture.route(id) + "/prompt", {
        id: `msg_${id.replace(/^ses_/, "")}_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
        text,
      }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
    },
    rows: (id) => transcript(listener, fixture.route(id)),
    async idles(id, count = 1, why = "Cursor turn never ended.") {
      let rows = [];
      return until(async () => {
        rows = await fixture.rows(id);
        return rows.filter((row) => row.type === "idle").length >= count && rows;
      }, () => [why, JSON.stringify(rows.slice(-4)), JSON.stringify(fixture.heard().slice(-8)), fixture.log()].join("\n"), 25000);
    },
    async interrupt(id) {
      const answer = await request(listener, "POST", fixture.route(id) + "/interrupt", {}, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
    },
    saved: (id) => readJSON(path.join(home, "agents/sessions", id, "session.json")),
  };
  return fixture;
}
