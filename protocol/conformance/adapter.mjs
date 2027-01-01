// Launch the selected box in a private home and use the same endpoint as a desktop client.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { setTimeout as delay } from "node:timers/promises";
import { relayStandIn } from "./stand-ins/relay-stand-in.mjs";
import { watchTestProcesses } from "./stand-ins/test-home-processes.mjs";
import { scenarioParts } from "./scenario-parts.mjs";
import { leftWithoutEntry } from "./kept-files.mjs";
import { checkSeed } from "./setup-store.mjs";
import { createHash, createHmac } from "node:crypto";

const scratchFolders = new Set();
let scratchCleanupTied = false;

function removeScratch() {
  for (const folder of scratchFolders) {
    // (Every file a scenario leaves in a home is one Kuvo is known to keep.)
    const wrong = leftWithoutEntry(folder);
    if (wrong.length) {
      console.error(wrong.join("\n"));
      process.exitCode = 1;
    }
    try {
      fs.rmSync(folder, { recursive: true, force: true, maxRetries: 3 });
    } catch {
      // (Best effort: what's left is ours alone to have made.)
    }
  }
  scratchFolders.clear();
}

function tieScratchCleanup() {
  if (scratchCleanupTied) return;
  scratchCleanupTied = true;
  process.once("exit", removeScratch);
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.once(signal, () => {
      removeScratch();
      // Exit the way the signal would have, unless another handler owns it.
      if (!process.listenerCount(signal)) process.kill(process.pid, signal);
    });
  }
}

export function scratch() {
  // Keep Unix socket paths short even under macOS's long default TMPDIR. A local
  // runner may choose its own short prefix so it can identify exactly the fixture
  // processes it owns after the run, even if a child was reparented.
  const prefix = process.env.KUVO_CONFORMANCE_SCRATCH_PREFIX ?? "kc-";
  assert.match(prefix, /^[a-z0-9-]{1,12}$/i, "Use a short scratch-folder prefix");
  const folder = process.env.KUVO_CONFORMANCE_TMP
    ?? (process.platform === "win32" ? os.tmpdir() : "/tmp");
  const made = fs.mkdtempSync(path.join(folder, prefix));
  scratchFolders.add(made);
  tieScratchCleanup();
  // (What runs from it goes with this run too, whatever its environment says.)
  tiedLifetime()?.addRoot(fs.realpathSync(made));
  return made;
}

/** A box's home made private before anything's written in it: on Windows the Rust box takes only a
 * folder no other account can read (its own user, nothing inherited), as it makes one itself. */
export function privateHome(home) {
  fs.mkdirSync(home, { recursive: true });
  if (process.platform !== "win32") return;
  const icacls = path.join(process.env.SystemRoot, "System32", "icacls.exe");
  const user = os.userInfo().username;
  // (Owned by the user itself: an administrator's new folders can be the Administrators group's.)
  execFileSync(icacls, [home, "/setowner", user], { stdio: "ignore" });
  execFileSync(icacls, [home, "/inheritance:r", "/grant:r", `${user}:(OI)(CI)F`], { stdio: "ignore" });
}

export function holderAddress(folder, id) {
  if (process.platform !== "win32") return path.join(folder, id + ".sock");
  return pipeAddress(path.join(folder, "../../.."), `holder:${id}`);
}

/** The pipe a computer (its home) has for `channel` on Windows. */
export function pipeAddress(home, channel) {
  const homeKey = Buffer.from(fs.readFileSync(path.join(home, "run/socket.key"), "utf8").trim(), "hex");
  const whoami = path.join(process.env.SystemRoot, "System32", "whoami.exe");
  const user = execFileSync(whoami, ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" });
  const sid = user.match(/"((?:S-1-)(?:\d+-)*\d+)"/)[1];
  return "\\\\.\\pipe\\kuvo-" + createHmac("sha256", homeKey)
    .update(`kuvo-local-ipc-v1\0${sid}\0${channel}`).digest("hex");
}

export function write(file, data, options) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, data, options);
}

/** Your instructions for every session, as a computer in the box's home keeps them; a function to
 * take them out again. What an agent is told begins with `toldHeader`. */
export function yourInstructions(home, text) {
  const file = path.join(home, "box", "instructions.json");
  write(file, JSON.stringify({ text }));
  return () => fs.rmSync(file, { force: true });
}
export const toldHeader = "The user's instructions for every session:";
/** Instructions precede the first message by a blank line. The message itself
 * can contain multiple paragraphs, including attachments. */
export const firstTold = (prompt, text) => prompt?.endsWith("\n\n" + text) ?? false;

export function assertPrompts([first, ...rest], [message, ...later]) {
  assert.ok(firstTold(first, message), `Expected first message ${JSON.stringify(message)}, got ${JSON.stringify(first)}`);
  assert.deepEqual(rest, later);
}


/** What came without the person, without its last lines: who reads the reply, and whether they're at a computer. */
export const withoutPersonLine = text =>
  text.replace(/\n\n\[(?:Kuvo can't tell whether the user is at a computer|The user (?:is at a computer now|has been away from their computers since|is back))[^\]]*\]$/, "")
    .replace(/\n\n\[(?:The user doesn't see this or your reply|Your last message goes to the user)[^\n]*\]$/, "");

/** The rows of conversation `id` as `home` keeps them, a bot's quiet turns too, which its page leaves out. */
export function keptRows(home, id) {
  const file = path.join(home, "agents/sessions", id, "messages-v1.sqlite");
  if (!fs.existsSync(file)) return [];
  const db = new DatabaseSync(file, { timeout: 5000 });
  try {
    return db.prepare("SELECT body FROM message ORDER BY position").all().map(row => JSON.parse(row.body))
      .filter(row => row.metadata?.kuvo?.steerPending !== true);
  } finally {
    db.close();
  }
}

export function readJSON(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

// Every process a test or script starts through these helpers goes when that test or script does,
// even killed with -9 (#5235: two boxes a script started ran on for 33 hours): the bridge tests'
// monitor, which a pipe from this process keeps waiting, marks them, and stops what's left of them
// once the pipe closes. (Not on Windows: there only the checks' runner, scripts/windows-checks/job.ps1,
// does it, with a Job Object; a script started there on its own still leaves its boxes.)
let lifetime;
function tiedLifetime() {
  if (process.platform === "win32") return undefined;
  // (Under node --test, a test file runs in a process of its own: the runner going stops it too. Only
  // the test file's own process: a script it starts inherits NODE_TEST_CONTEXT.)
  const testFile = process.env.NODE_TEST_CONTEXT && /\.test\.m?js$/.test(process.argv[1] ?? "");
  lifetime ??= watchTestProcesses(testFile ? [process.ppid] : []);
  return lifetime;
}
/** `env`, marked as this run's: what's started with it goes when this process does. */
export function tied(env) {
  const { KUVO_LIVE_SERVICES, ...isolated } = env;
  return tiedLifetime()?.env(isolated) ?? isolated;
}

// A runner can select an area or pass the scenario file straight to node --test.
const area = process.env.KUVO_CONFORMANCE_AREA;
const isolatedAccounts = area === "engine-sessions"
  || scenarioParts("usage").includes(area ?? path.basename(process.argv[1] ?? "", ".test.mjs"));

export function isolatedEnv(root) {
  const env = {};
  for (const name of ["PATH", "SystemRoot", "WINDIR", "PATHEXT"]) {
    if (process.env[name]) env[name] = process.env[name];
  }
  const account = path.join(root, "account");
  const tmp = path.join(root, "tmp");
  const appdata = path.join(account, "AppData", "Roaming"), localappdata = path.join(account, "AppData", "Local");
  for (const folder of [account, tmp, ...(process.platform === "win32" ? [appdata, localappdata] : [])]) fs.mkdirSync(folder, { recursive: true });
  const gitConfig = path.join(account, "gitconfig");
  write(gitConfig, "");
  return {
    ...tied(env), HOME: account, USERPROFILE: account, TMPDIR: tmp, TEMP: tmp, TMP: tmp, TZ: "UTC",
    ...(process.platform === "win32" ? { APPDATA: appdata, LOCALAPPDATA: localappdata } : {}),
    GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0",
    KUVO_TEST_NO_POWER_ASSERTIONS: "1", KUVO_TEST_VAULT_STORE: "1",
    // (The Marketplace lists made up here are signed with a key of their own: marketplace-fixture.mjs.)
    KUVO_TEST_MARKETPLACE_KEY: "6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=",
    // (Storage names what's worth clearing: here, a few bytes are.)
    KUVO_TEST_WORTH_A_ROW: "1",
    // The resident's inbox tests use its real 45-second window with a virtual clock.
    // These process tests cover delivery/replay, not waiting for wall-clock time.
    KUVO_TEST_ROUTINE_GATHER_MS: "100",
    GIT_AUTHOR_NAME: "Tests", GIT_AUTHOR_EMAIL: "tests@example.com",
    GIT_COMMITTER_NAME: "Tests", GIT_COMMITTER_EMAIL: "tests@example.com",
    ...(isolatedAccounts ? {
      CODEX_HOME: path.join(account, ".codex"),
      CLAUDE_CONFIG_DIR: path.join(account, ".claude"), KUVO_TEST_PRICE_FEEDS: "off",
      KUVO_TEST_PATH_ONLY: "1",
    } : {}),
  };
}

/**
 * The real debug Mac Helper deliberately gives children a clean environment.
 * Only its copied fixture keeper gets this extra input, for local test feeds
 * and stand-ins. Production Rust keepers never export a saved launch file.
 */
export function helperFixtureKeeper(script) {
  return script.replace("#!/bin/sh\n", `#!/bin/sh
if [ -f "$HOME/.kuvo-code/run/helper-fixture.env" ]; then
  while IFS= read -r line; do [ -n "$line" ] && export "$line"; done <"$HOME/.kuvo-code/run/helper-fixture.env"
fi
`);
}

/**
 * The environment a released box's resident runs in, as a computer's start gives it (`kuvo-start`'s
 * `environment()`, its `run/launch.env`) with its engine's settings (`engine-config tools`, as
 * `kuvo-launch` exports them: Kuvo's browser program started through `sh -c`), for `home`, the
 * box's folder. 11-29: tools tests passed on a box started without it while installs failed.
 */
export function releasedStart(home, env) {
  const K = home;
  const own = (name) => env[name] ?? "";
  for (const folder of ["data", "config", "state", "cache", "workspace", "integrations", "tmp", "bin"]) fs.mkdirSync(path.join(K, folder), { recursive: true });
  const script = 'K="$HOME/.kuvo-code"; E="$K/engine/2.2.5/opencode"; [ -x "$E" ] || E="$K/engine/$(for d in "$K"/engine/*/; do [ -x "${d}opencode" ] && basename "$d"; done | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)/opencode"; XDG_DATA_HOME="$K/data" XDG_CONFIG_HOME="$K/config" XDG_STATE_HOME="$K/state" XDG_CACHE_HOME="$K/cache" BUN_INSTALL="$K/cache/bun" KUVO_HOME="$K" KUVO_LANG="en" BUN_BE_BUN=1 exec "$E" --config=/dev/null --no-env-file "$HOME/.kuvo-code/bin/kuvo-browser.js" mcp';
  const tools = { mcp: { servers: { "kuvo-browser": {
    type: "local", codemode: false, timeout: { execution: 960000 }, command: ["sh", "-c", script],
    environment: { KUVO_INTEGRATION_SITES: "", KUVO_PAPER: "", KUVO_SEARCH: "" },
  } } } };
  return {
    ...env, OPENCODE_CLIENT: "desktop", BUN_BE_BUN: "1", OPENCODE_CONFIG_CONTENT: JSON.stringify(tools),
    KUVO_OWN_XDG_DATA_HOME: own("XDG_DATA_HOME"), KUVO_OWN_XDG_CONFIG_HOME: own("XDG_CONFIG_HOME"),
    KUVO_OWN_XDG_STATE_HOME: own("XDG_STATE_HOME"), KUVO_OWN_XDG_CACHE_HOME: own("XDG_CACHE_HOME"),
    KUVO_OWN_npm_config_cache: own("npm_config_cache"), KUVO_OWN_BUN_INSTALL: own("BUN_INSTALL"),
    XDG_DATA_HOME: path.join(K, "data"), XDG_CONFIG_HOME: path.join(K, "config"), XDG_STATE_HOME: path.join(K, "state"),
    XDG_CACHE_HOME: path.join(K, "cache"), npm_config_cache: path.join(K, "cache", "npm"), BUN_INSTALL: path.join(K, "cache", "bun"),
    KUVO_INTEGRATIONS: path.join(K, "integrations"), TMPDIR: path.join(K, "tmp"),
    PATH: [path.join(K, "bin"), env.PATH].join(path.delimiter), KUVO_BOTS: path.join(K, "bots"),
  };
}

/**
 * Calls Kuvo's tool `name` the way an agent given `server` does (MCP over HTTP, or the program it
 * names on its pipes): its answer's text, and whether it said it failed.
 */
export async function callKuvoTool(server, name, args = {}) {
  const said = await kuvoMcpRequest(server, "tools/call", { name, arguments: args });
  return { text: (said.result?.content ?? []).map((part) => part.text ?? "").join(""), isError: Boolean(said.result?.isError ?? said.error), said };
}

/** List the tools exactly as an agent is offered them. */
export async function listKuvoTools(server) {
  const said = await kuvoMcpRequest(server, "tools/list", {});
  assert.ok(Array.isArray(said.result?.tools), JSON.stringify(said).slice(0, 600));
  return said.result.tools;
}

async function kuvoMcpRequest(server, method, params) {
  const messages = [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "conformance", version: "1" } } },
    { jsonrpc: "2.0", method: "notifications/initialized" },
    { jsonrpc: "2.0", id: 2, method, params },
  ];
  if (server.url) {
    let session;
    let last;
    for (const message of messages) {
      const answer = await fetch(server.url, { method: "POST", body: JSON.stringify(message), headers: {
        "Content-Type": "application/json", Accept: "application/json, text/event-stream", ...server.headers,
        ...(session ? { "Mcp-Session-Id": session } : {}),
      } });
      const text = await answer.text();
      assert.ok(answer.status < 300, `${answer.status} ${text}`);
      session = answer.headers.get("mcp-session-id") ?? session;
      if (message.id !== undefined) last = JSON.parse(text.startsWith("{") ? text : text.split("\n").find((line) => line.startsWith("data:")).slice(5));
    }
    return last;
  }
  const child = spawn(server.command, server.args ?? [], { env: server.env, stdio: ["pipe", "pipe", "pipe"] });
  let out = "", err = "";
  child.stderr.on("data", (chunk) => { err = (err + chunk).slice(-4000); });
  try {
    const said = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`Kuvo's tools didn't answer on their pipes: ${err}`)), 20000);
      child.on("exit", (code) => { clearTimeout(timer); reject(new Error(`Kuvo's tools program ended (${code}): ${err}`)); });
      child.stdout.on("data", (chunk) => {
        out += chunk;
        for (let at = out.indexOf("\n"); at >= 0; at = out.indexOf("\n")) {
          const line = out.slice(0, at);
          out = out.slice(at + 1);
          const message = line.trim() ? JSON.parse(line) : {};
          if (message.id === 1) for (const next of messages.slice(1)) child.stdin.write(JSON.stringify(next) + "\n");
          if (message.id === 2) { clearTimeout(timer); resolve(message); }
        }
      });
      child.stdin.write(JSON.stringify(messages[0]) + "\n");
    });
    return said;
  } finally {
    child.stdin.end();
    if (child.exitCode === null) child.kill();
  }
}

// These disposable Helpers run only the local build, including the packs
// served by the fixture. Like an ordinary debug resident they need to run
// /bin/ps to identify their parent. sandbox-exec refuses that setuid tool.
export function launchMacHelper(command, args, env, home) {
  assert.equal(process.platform, "darwin");
  assertOwnUserFolder(env);
  assert.equal(home, path.join(env.HOME, ".kuvo-code"));
  assert.equal(env.KUVO_HOME, home);
  const program = serviceSupport(path.join(home, "bin/kuvo-box"));
  assert.ok(!program.live && ["debug", "guarded"].includes(program.codes));
  return startChild(command, args, env, home, "ignore");
}

export function launch(command, args, env, cwd, stdout = "ignore") {
  // A keeper can adopt an old payload by a new path. Isolate the keeper
  // and unrecognised launchers too. Ordinary debug residents need no wrapper.
  const program = programs.get(command);
  if (process.platform === "darwin" && (program?.live || (env.KUVO_HOME && (!program || args[0] === "keep")))) {
    args = ["-p", '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))', command, ...args];
    command = "/usr/bin/sandbox-exec";
  }
  return startChild(command, args, env, cwd, stdout);
}

// Only the child we started is ever signalled. Keep its exit promise even if it exits early.
function startChild(command, args, env, cwd, stdout) {
  const child = spawn(command, args, { env: tied(env), cwd, stdio: ["pipe", stdout, "pipe"] });
  let log = "";
  child.stderr.on("data", chunk => { log = (log + chunk).slice(-16000); });
  child.stdin.on("error", () => {});
  const exited = new Promise(resolve => {
    child.once("error", error => resolve({ error }));
    child.once("close", (code, signal) => resolve({ code, signal }));
  });
  const alive = () => child.pid && child.exitCode === null && child.signalCode === null;
  const stop = async () => {
    if (!alive()) return exited;
    child.kill("SIGTERM");
    const limit = setTimeout(() => { if (alive()) child.kill("SIGKILL"); }, 3000);
    try { return await exited; } finally { clearTimeout(limit); }
  };
  return { child, exited, stop, log: () => log };
}

/** Allow reads while refusing delete or replacement until the fixture releases the file. */
export async function holdWindowsFile(t, file, ready, env) {
  const holder = launch("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", `
$ErrorActionPreference = 'Stop'
$held = [IO.File]::Open($env:KUVO_TEST_LOCK_FILE, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
try {
  [IO.File]::WriteAllText($env:KUVO_TEST_LOCK_READY, 'held')
  [Console]::ReadLine() | Out-Null
} finally { $held.Dispose() }
`], { ...env, KUVO_TEST_LOCK_FILE: file, KUVO_TEST_LOCK_READY: ready }, path.dirname(file));
  t.after(() => holder.stop());
  await until(() => fs.existsSync(ready), () => `Windows did not hold the fixture file: ${holder.log()}`);
  return async () => { holder.child.stdin.end(); await holder.exited; };
}

export async function until(check, why, timeout = 10000, interval = 15) {
  const deadline = performance.now() + timeout;
  for (;;) {
    const result = await check();
    if (result) return result;
    if (performance.now() >= deadline) throw new Error(typeof why === "function" ? await why() : why);
    await delay(interval);
  }
}

/** That `count` gives `wanted` and still does once a second of the same would have come. */
export async function staysAt(wanted, count, why, time = 6000) {
  const end = performance.now() + time;
  do {
    assert.equal(count(), wanted, why);
    await delay(50);
  } while (performance.now() < end);
}

/** The resident answers health before the Work Queue is loaded (c0b922fd20).
 * Wait for the particular read a scenario needs, not for all routes at startup. */
const queueOpeningMessage = "The Work Queue is still starting.";
export const queueOpening = (answer, message = queueOpeningMessage) =>
  answer.status === 503 && answer.json?.message === message;
export async function queueReady(call, route = "kuvo/work-queue?owner=all&glance=1&rows=0", message = queueOpeningMessage) {
  let answer;
  return until(async () => {
    answer = await call("GET", route);
    if (queueOpening(answer, message)) return false;
    // Released members use the longer opening message. Wait for their
    // first successful read too, before exercising a mixed setup.
    if (message === queueOpeningMessage && answer.json?.retryToolCall === true &&
        queueOpening(answer, "The Work Queue is still starting. Try again in a moment.")) return false;
    assert.equal(answer.status, 200, answer.text);
    return answer;
  }, () => `The read never left its opening state: ${answer?.text}`, 20000);
}

/** The runtime and the starter belong beside the native Windows executable in every release fixture. */
export function windowsRuntimeFiles(binary) {
  if (process.platform !== "win32" || binary.typescript) return {};
  // Older test binaries linked the runtime statically; the unsigned gnullvm suite stages the real
  // files. Release fixtures never run the starter, so a stand-in is enough without one.
  const beside = (name, standIn) => {
    const file = path.join(path.dirname(binary.file), name);
    return fs.existsSync(file) ? fs.readFileSync(file) : Buffer.from(standIn);
  };
  return {
    "bin/libunwind.dll": beside("libunwind.dll", "static runtime fixture"),
    "bin/kuvo-starter.exe": beside("kuvo-starter.exe", "starter fixture"),
  };
}

// An older signed peer can ask about account ownership before anyone signs
// in. Released programs contain the test URL names too. Only
// debug programs support direct invitations. Inspect once, even if stripped.
const programs = new Map();
export function serviceSupport(file) {
  const { dev, ino, size, mtimeMs } = fs.statSync(file);
  const key = [dev, ino, size, mtimeMs].join("/");
  const cached = programs.get(file);
  if (cached?.key === key) return cached;
  const found = new Set();
  const blank = "kuvo-release-stamp-v1:::" + "-".repeat(48);
  const markers = ["KUVO_TEST_INVITATIONS", "KUVO_TEST_SETUP_PORT", "https://link.kuvo.run/setup-code",
    "https://api.kuvo.run", "/analytics/v1/batch", "KUVO_LIVE_SERVICES", blank];
  const overlap = Math.max(...markers.map(s => s.length)) - 1;
  const data = Buffer.allocUnsafe(1024 * 1024 + overlap);
  const fd = fs.openSync(file, "r");
  let tail = 0;
  try {
    for (;;) {
      const read = fs.readSync(fd, data, tail, data.length - tail);
      if (!read) break;
      const chunk = data.subarray(0, tail + read);
      for (const marker of markers) if (!found.has(marker) && chunk.includes(marker)) found.add(marker);
      if (found.has("KUVO_TEST_INVITATIONS") && found.has("KUVO_TEST_SETUP_PORT")) break;
      tail = Math.min(overlap, chunk.length);
      chunk.copy(data, 0, chunk.length - tail);
    }
  } finally {
    fs.closeSync(fd);
  }
  const debug = found.has("KUVO_TEST_INVITATIONS") && found.has("KUVO_TEST_SETUP_PORT");
  const guarded = found.has("KUVO_LIVE_SERVICES") && found.has(blank);
  const codes = debug ? "debug" : guarded ? "guarded" : found.has("https://link.kuvo.run/setup-code") ? "public" : "before codes";
  const live = !debug && !guarded && (found.has("https://api.kuvo.run") || found.has("/analytics/v1/batch"));
  const support = { key, codes, live };
  programs.set(file, support);
  return support;
}

/** The box a test runs: with no `value`, the one under test (`KUVO_BOX_BIN`, always the native
 * kuvo-box); given one, that program, which may be an older release's kuvo-link.js (`typescript`),
 * a computer still on a version before the Rust box. */
export function boxBinary(value) {
  const tested = value === undefined;
  value ??= process.env.KUVO_BOX_BIN;
  assert.ok(value, "Set KUVO_BOX_BIN to the native kuvo-box executable.");
  const file = fs.realpathSync(value);
  const typescript = /\.m?js$/.test(file);
  assert.ok(!(tested && typescript), "KUVO_BOX_BIN is the native kuvo-box: a stored release's kuvo-link.js runs only as an older computer a test names.");
  // Some update fixtures copy the previous executable into a release tree
  // without running it directly. It must be safe before a keeper can adopt it.
  const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  if (tested && process.platform !== "darwin" && previous) boxBinary(previous);
  if (!typescript && serviceSupport(file).live) {
    // Historical pre-paired peers can still run inside the Mac sandbox below.
    // A current binary must be safe on its own, including direct CLI calls.
    assert.ok(!tested && process.platform === "darwin" && file !== fs.realpathSync(process.env.KUVO_BOX_BIN),
      "This program uses Kuvo’s live services. Supply a debug build of the same version.");
  }
  return { file, typescript };
}

// The address derivation is part of the relay's hello protocol.
export const relayAddress = secret => createHash("sha256").update("kuvo-link address v1").update(secret).digest().subarray(0, 16);
export const localRelay = options => relayStandIn({ addressOf: relayAddress }, options);

// Bun for an older release's kuvo-link.js and the golden home generators; with none installed (a Linux or
// Windows test computer), the pinned engine, which is Bun underneath (`BUN_BE_BUN=1`).
export function typescriptRuntime() {
  const installed = path.join(os.homedir(), ".bun", "bin", process.platform === "win32" ? "bun.exe" : "bun");
  return process.env.KUVO_CONFORMANCE_BUN || process.env.BUN
    || (fs.existsSync(installed) ? installed : process.env.KUVO_CONFORMANCE_ENGINE || "bun");
}

function prepareWindowsFixtureHome(home, env) {
  if (!fs.existsSync(home)) return;
  const fixture = path.dirname(env.HOME);
  assert.equal(path.dirname(env.TMPDIR), fixture, "An isolated fixture owns the home and temporary folder.");
  assert.ok(!fs.lstatSync(home).isSymbolicLink(), "The fixture home cannot be a link.");
  const relative = path.relative(fs.realpathSync(fixture), fs.realpathSync(home));
  assert.ok(!path.isAbsolute(relative) && relative.split(path.sep)[0] !== "..", "The Windows home must be in the fixture.");
  // Tests seed files before the resident starts. Give their homes the same
  // protected, inheritable ACL as a home created by the native installer.
  const script = `
$ErrorActionPreference = 'Stop'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = [Security.AccessControl.DirectorySecurity]::new()
# (Its owner and who may use it, and not what's audited, which only an administrator sets.)
$acl.SetSecurityDescriptorSddlForm("O:$($sid.Value)D:P(A;OICI;FA;;;$($sid.Value))", 'Owner, Access')
[IO.Directory]::SetAccessControl($env:KUVO_FIXTURE_HOME, $acl)
`;
  const powershell = path.join(env.SystemRoot ?? env.WINDIR, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
  execFileSync(powershell,
    ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(script, "utf16le").toString("base64")],
    { env: { ...env, KUVO_FIXTURE_HOME: home }, windowsHide: true, timeout: 10000 });
}

/**
 * A box is never started with this account's own folder for its user's, nor with none (which it
 * takes as that): it would read the real ~/.claude and ~/.codex logs (#5225).
 */
function assertOwnUserFolder(env) {
  const key = process.platform === "win32" ? "USERPROFILE" : "HOME";
  assert.ok(env[key], `A box was started with no ${key}: it would take this account's own folder.`);
  // (Folder names don't tell case apart on Windows and, as it's set up, a Mac.)
  const fold = folder => ["win32", "darwin"].includes(process.platform) ? folder.toLowerCase() : folder;
  const within = path.relative(fold(path.resolve(env[key])), fold(path.resolve(os.homedir())));
  assert.ok(within.startsWith("..") || path.isAbsolute(within),
    `A box was started with ${key}=${env[key]}, this account's own folder or one holding it.`);
}

export function boxCommand(binary, home, env, relay, args, extra = {}, stdout = "ignore") {
  assertOwnUserFolder({ ...env, ...extra });
  const ts = binary.typescript;
  // Installed copies can come straight from a release tree without boxBinary().
  if (!ts && process.platform !== "darwin") boxBinary(binary.file);
  if (process.platform === "win32" && !ts && args[0] !== "here"
      && !(args[0] === "install" && args.includes("--status"))) {
    prepareWindowsFixtureHome(extra.KUVO_HOME ?? home, env);
  }
  return launch(ts ? typescriptRuntime() : binary.file,
    ts ? [`--config=${os.devNull}`, "--no-env-file", binary.file, ...args] : args,
    { ...env, ...(ts ? { BUN_BE_BUN: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" } : {}),
      KUVO_TEST_INVITATIONS: env.KUVO_TEST_INVITATIONS ?? "1",
      KUVO_HOME: home, KUVO_TEST_RELAY: relay.url, KUVO_RELAY_URL: relay.url, ...extra }, home, stdout);
}

export function startBox({ binary, home, env, relay, mac = false, args = [] }) {
  checkSeed(home);
  const proc = boxCommand(binary, home, env, relay,
    ["serve", ...(binary.typescript ? ["--resident"] : []), ...args],
    mac ? { OPENCODE_PASSWORD: "conformance-local", KUVO_TEST_NO_PEERS: "1" } : {});
  const file = path.join(home, "run", "serve.json");
  const ready = (timeout = 25000) => Promise.race([
    until(() => {
      if (proc.child.exitCode !== null || proc.child.signalCode !== null || !proc.child.pid) {
        throw new Error(`serve exited before publishing ${file}\n${proc.log()}`);
      }
      if (!fs.existsSync(file)) return;
      const record = readJSON(file);
      if (record.pid !== proc.child.pid) return;
      assert.ok(Number.isInteger(record.port) && record.port > 0 && record.port <= 65535, "serve.json contains a TCP port");
      assert.ok(typeof record.password === "string" && record.password.length, "serve.json contains a password");
      return record;
    }, () => `serve did not publish ${file}\n${proc.log()}`, timeout),
    proc.exited.then(result => { throw new Error(`serve exited before readiness: ${JSON.stringify(result)}\n${proc.log()}`); }),
  ]);
  return { ...proc, ready };
}

// Discovery happens at bind, before recovery and service startup. For scenarios
// that need a working resident, use the keeper's probe within the startup budget.
export async function serving(proc, timeout = 25000) {
  const deadline = performance.now() + timeout;
  const record = await proc.ready(timeout);
  const remaining = Math.ceil(deadline - performance.now());
  assert.ok(remaining > 0, "The resident did not publish its listener within the startup budget");
  const info = await request(record, "GET", "kuvo/info", undefined, {}, remaining);
  assert.equal(info.status, 200, info.text);
  if (record.generation) assert.equal(info.json?.serverGeneration, record.generation, "A different resident answered");
  return record;
}

const authorization = password => "Basic " + Buffer.from(`opencode:${password}`).toString("base64");

// Use origin-form paths directly so encoded paths reach the server without URL rewriting.
export async function request(record, method, route, body, headers = {}, timeout = 10000) {
  const data = body === undefined ? undefined : Buffer.from(typeof body === "string" ? body : JSON.stringify(body));
  const reply = await new Promise((resolve, reject) => {
    const req = http.request({
      host: "127.0.0.1", port: record.port, method, path: "/" + route, agent: false,
      signal: typeof timeout === "number" ? AbortSignal.timeout(timeout) : timeout,
      headers: { authorization: authorization(record.password), "x-kuvo-route-version": "1",
        ...(data ? { "content-type": "application/json", "content-length": data.length } : {}),
        ...headers },
    }, resolve);
    req.on("error", error => {
      if (typeof timeout === "number" && error.code === "ABORT_ERR") {
        error.message = `${method} ${route.split("?", 1)[0]} gave no reply within ${timeout} ms`;
      }
      reject(error);
    });
    req.end(data);
  });
  const chunks = [];
  for await (const chunk of reply) chunks.push(chunk);
  const bytes = Buffer.concat(chunks);
  const text = bytes.toString("utf8");
  let json;
  try { json = JSON.parse(text); } catch {}
  return { status: reply.statusCode, type: reply.headers["content-type"] ?? "", text, json, bytes };
}

export async function openLine(record, query = "", route = "kuvo/line", headers = {}, timeout = 10000) {
  const stop = new AbortController();
  const response = await fetch(`http://127.0.0.1:${record.port}/${route}${query}`, {
    headers: { authorization: authorization(record.password), "x-kuvo-route-version": "1", ...headers },
    redirect: "error", signal: AbortSignal.any([stop.signal, AbortSignal.timeout(timeout)]),
  });
  return {
    status: response.status, type: response.headers.get("content-type"),
    async *frames() {
      let pending = "";
      for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
        pending += chunk;
        const lines = pending.split("\n");
        pending = lines.pop();
        for (const line of lines) if (line.trim()) yield JSON.parse(line);
      }
      if (pending.trim()) yield JSON.parse(pending);
    },
    close: () => stop.abort(),
  };
}
