// A labelled stand-in model for the pinned OpenCode: an OpenAI-compatible chat endpoint on
// loopback that answers each request with the next scripted step (words, or tool calls), so the
// engine path and the OpenCode agent can be run on the same turns, byte for byte. Live proofs run a
// real model too; this one only makes the deterministic comparisons possible.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { headers, stopFixtureHolders, stopPids, twoReleases, keptListener } from "./claude.mjs";

// Native tests run the terminal's executable on PATH, not a private pinned copy.
// A home an older release made keeps its private engine copy (`legacy`). Both paths are scratch-only.
export function openCodeProgram(root, home, legacy = false) {
  return path.join(legacy ? path.join(home, "engine", "2.2.6") : path.join(root, "account", ".opencode", "bin"),
    process.platform === "win32" ? "opencode.exe" : "opencode");
}

export function installOpenCode(root, home, executable, { legacy = false, copy = false } = {}) {
  const program = openCodeProgram(root, home, legacy);
  fs.mkdirSync(path.dirname(program), { recursive: true });
  if (copy || process.platform === "win32") {
    fs.copyFileSync(fs.realpathSync(executable), program);
    fs.chmodSync(program, 0o755);
  } else {
    fs.symlinkSync(fs.realpathSync(executable), program);
  }
  return program;
}

export function openCodeEnv(root, env) {
  return { ...env, PATH: [path.join(root, "account", ".opencode", "bin"), env.PATH].join(path.delimiter),
    KUVO_TEST_PATH_ONLY: "1", OPENCODE_DISABLE_AUTOUPDATE: "1" };
}

export function openCodeConfig(root) {
  return path.join(root, "account", ".config", "opencode", "opencode.json");
}

export function openCodeDatabase(root, home, legacy = false) {
  return path.join(legacy ? path.join(home, "data") : path.join(root, "account", ".local", "share"), "opencode", "opencode.db");
}

export const STAND_IN = { providerID: "standin", id: "scripted" };

/** Settings for OpenCode naming the stand-in (merge into its `opencode.json`). */
export function standInSettings(url) {
  return {
    provider: {
      standin: {
        npm: "@ai-sdk/openai-compatible",
        name: "Stand-in (labelled test model)",
        options: { baseURL: url, apiKey: "stand-in" },
        models: Object.fromEntries(["scripted", "other"].map(id => [id, {
          name: id === "scripted" ? "Scripted stand-in" : "Other stand-in",
          attachment: true, modalities: { input: ["text", "image"], output: ["text"] },
          limit: { context: 100000, output: 8000 },
        }])),
      },
    },
  };
}

const chunk = (delta, finish = null) => ({
  id: "standin", object: "chat.completion.chunk", created: 1, model: "scripted",
  choices: [{ index: 0, delta, finish_reason: finish }],
});

/**
 * Starts the stand-in. `script`: steps, each `{ text }` or `{ tools: [{ name, args }] }` (or a
 * function of the request's messages returning one); a step's optional `when(messages)`
 * selects it from concurrent requests (background children and their parent).
 * `wait: name` holds a step until `open(name)`,
 * and `{ hang: true }` never answers (a request closed while hanging is counted in `stopped`). A
 * request past the script gets "Done.". OpenCode's titling requests get `script.title` where it's
 * set (a step as the others; `wait` holds the title), else "Scripted title". Each request is kept in
 * `requests`.
 */
export async function standInModel(script = [], { authorize = () => true } = {}) {
  const requests = [];
  const gates = new Map();
  const gate = name => {
    if (!gates.has(name)) { let open; const opened = new Promise(resolve => { open = resolve; }); gates.set(name, { opened, open }); }
    return gates.get(name);
  };
  const counts = { stopped: 0 };
  let next = 0;
  const server = http.createServer(async (req, res) => {
    let body = "";
    for await (const part of req) body += part;
    if (req.method !== "POST" || !req.url.endsWith("/chat/completions")) {
      res.writeHead(404).end();
      return;
    }
    const asked = JSON.parse(body || "{}");
    if (!authorize(asked, req.headers.authorization)) {
      res.writeHead(401).end();
      return;
    }
    requests.push(asked);
    // OpenCode's own small requests (titles), which offer no tools, aren't the conversation's turns.
    const titling = !asked.tools?.length;
    const selected = titling ? -1 : script.findIndex(step =>
      typeof step?.when !== "function" || step.when(asked.messages ?? []));
    let step = titling ? script.title ?? { text: "Scripted title" }
      : selected < 0 ? { text: "Done." } : script.splice(selected, 1)[0];
    if (typeof step === "function") step = step(asked.messages ?? []);
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
    const send = value => res.write(`data: ${JSON.stringify(value)}\n\n`);
    send(chunk({ role: "assistant" }));
    if (step.hang) {
      res.on("close", () => { counts.stopped++; });
      return;
    }
    if (step.wait) await gate(step.wait).opened;
    if (step.tools) {
      step.tools.forEach((tool, index) => send(chunk({ tool_calls: [{
        index, id: `call_${++next}_${index}`, type: "function",
        function: { name: tool.name, arguments: JSON.stringify(tool.args ?? {}) },
      }] })));
      send(chunk({}, "tool_calls"));
    } else {
      // (`text` may be pieces with waits between: `["Hello ", { wait: "rest" }, "there."]`.)
      for (const piece of [step.text].flat()) {
        if (piece?.wait) await gate(piece.wait).opened;
        else for (const word of String(piece).split(/(?<= )/)) send(chunk({ content: word }));
      }
      send(chunk({}, "stop"));
    }
    send({ ...chunk({}), choices: [], usage: { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110 } });
    res.end("data: [DONE]\n\n");
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const url = `http://127.0.0.1:${server.address().port}/v1`;
  return {
    url, requests, open: name => gate(name).open(),
    get stopped() { return counts.stopped; },
    close: () => { server.closeAllConnections?.(); return new Promise(resolve => server.close(resolve)); },
  };
}

/** A stand-in server's answer that Kuvo's own plugin ran, which the box waits for at its start. */
export const PLUGIN_RAN = `if (at === "/api/plugin") return res.writeHead(200, { "content-type": "application/json" }).end('{"data":[{"id":"kuvo-code.withheld","state":{"status":"active"}}]}');`;

/**
 * A stand-in for the computer's own OpenCode, on its PATH as Kuvo runs it (#5540): it says it's
 * 2.2.6, answers the box's checks of its commands and of its HTTP surface (run with an in-memory
 * database) by itself, and once started as the box's server answers with `serve`, the body of a
 * request handler given `req`, `res` and `at` (the path).
 */
export function standInOpenCode(box, serve) {
  const root = path.dirname(box.env.HOME);
  const program = openCodeProgram(root, box.home);
  write(program, `#!${process.execPath}
const http = require("node:http");
const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("opencode v2.2.6"); process.exit(0); }
if (args.includes("--help")) { console.log(args[0] === "serve" ? "serve --hostname --port" : "api GET"); process.exit(0); }
const port = Number(args[args.indexOf("--port") + 1]);
const checking = process.env.OPENCODE_DB === ":memory:";
const schema = { paths: { "/api/experimental/session/import": { post: {} }, "/api/experimental/session/{sessionID}/export": { get: {} } } };
http.createServer((req, res) => {
  const at = new URL(req.url, "http://opencode").pathname;
  if (at === "/openapi.json") return res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(schema));
  if (checking && at === "/api/event") return res.writeHead(200, { "content-type": "text/event-stream" }).write('data: {"type":"server.connected","data":{}}\\n\\n');
  if (checking) return res.writeHead(200, { "content-type": "application/json" }).end('{"data":[]}');
  ${PLUGIN_RAN}
${serve}
}).listen(port, "127.0.0.1");
`);
  fs.chmodSync(program, 0o755);
  // (Its update checks ask a registry that isn't there, not npm's.)
  Object.assign(box.env, openCodeEnv(root, box.env), { KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" });
}

// The server is not an agent holder. Capture its PID before stopping the resident, and
// report only fixture-owned processes (names/PIDs, no command lines) on native Windows.
export function opencodePid(home) {
  try {
    const record = JSON.parse(fs.readFileSync(path.join(home, "run", "agents", "opencode", "server.json"), "utf8"));
    return Number.isInteger(record.pid) ? record.pid : undefined;
  } catch { return undefined; }
}

export function opencodeExitDump(root, pid) {
  if (process.platform !== "win32") return pid ? `OpenCode server PID before stop: ${pid}` : "No recorded OpenCode server.";
  try {
    const powershell = path.join(process.env.SystemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
    const raw = execFileSync(powershell, ["-NoProfile", "-NonInteractive", "-Command",
      "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,ExecutablePath,CommandLine | ConvertTo-Json -Compress"],
      { encoding: "utf8", timeout: 10000, windowsHide: true });
    const answer = JSON.parse(raw);
    const rows = Array.isArray(answer) ? answer : [answer];
    const folder = root.toLowerCase(), ids = new Set(pid ? [pid] : []);
    for (const row of rows) {
      if (row.ExecutablePath?.toLowerCase().startsWith(folder + path.sep) ||
          row.CommandLine?.toLowerCase().includes(folder)) ids.add(row.ProcessId);
    }
    for (;;) {
      const count = ids.size;
      for (const row of rows) if (ids.has(row.ParentProcessId)) ids.add(row.ProcessId);
      if (ids.size === count) break;
    }
    const remaining = rows.filter(row => ids.has(row.ProcessId))
      .map(row => ({ name: row.Name, pid: row.ProcessId, parent: row.ParentProcessId }));
    return `OpenCode server PID before stop: ${pid ?? "not recorded"}; fixture processes after stop: ${JSON.stringify(remaining)}`;
  } catch (error) {
    return `Could not read fixture process list: ${error.message}; OpenCode server PID before stop: ${pid ?? "not recorded"}`;
  }
}

// A normal Windows shutdown goes through its real keeper. TerminateProcess on
// an unsupervised resident is a crash: recoverable OpenCode is left for its successor.
export async function keptOpenCode({ binary, home, env, relay }) {
  const { old, control } = twoReleases(binary, home, env, relay);
  await control(["select", old]);
  const keeper = boxCommand(binary, home, env, relay, ["keep"]);
  return {
    ready: () => keptListener(home, keeper),
    log: keeper.log,
    async stop() {
      await control(["off"]);
      await until(() => keeper.child.exitCode !== null || keeper.child.signalCode !== null,
        () => "Keeper did not stop its resident: " + keeper.log(), 30000);
      const exit = await keeper.exited;
      assert.equal(exit.code, 0, keeper.log());
    },
  };
}

export function assertOpenCodeStopped(dump) {
  if (process.platform !== "win32") return;
  assert.match(dump, /fixture processes after stop:/, dump);
  assert.doesNotMatch(dump, /"name":"(?:opencode|conhost)\.exe"/i, dump);
}

/** One resident on the scripted OpenCode server. */
export async function scriptedOpenCode() {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  const log = path.join(root, "heard.jsonl");
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1" };
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  const install = () => write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  install();
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  const relay = await localRelay();
  let resident, listener;
  const opencode = {
    home, env, id: undefined,
    get listener() { return listener; },
    async start(binary = boxBinary()) {
      resident = startBox({ binary, home, env, relay });
      listener = await resident.ready();
      if (!opencode.id) {
        const made = await request(listener, "POST", "kuvo/sessions", { folder: work, model: { providerID: "opencode-agent", id: "default" }, approval: "askFirst" }, headers, 45000);
        assert.equal(made.status, 200, made.text);
        opencode.id = made.json.info?.id ?? made.json.id;
      }
      return listener;
    },
    async stop() {
      await resident?.stop();
      resident = undefined;
      // The next box takes the running server up only where its process runs the program it was
      // started from: this one runs the script's runtime, so that program is that runtime.
      const record = path.join(home, "run/agents/opencode/server.json");
      const program = fs.existsSync(record) && readJSON(record).nativeExecutable;
      if (program) {
        fs.rmSync(program);
        fs.symlinkSync(fs.realpathSync(process.execPath), program);
      }
    },
    // A release can stop the stand-in at shutdown. The next box
    // starts it again from its own saved native transcript.
    async restartServer() {
      const pid = opencodePid(home);
      if (pid) await stopPids([pid]);
      fs.rmSync(openCodeProgram(root, home), {force: true});
      install();
    },
    async close() {
      const pid = opencodePid(home);
      await opencode.stop();
      if (pid) await stopPids([pid]);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
    /** What `opencode-rewind-stand-in.mjs` is to do next in Kuvo's conversation `id`. */
    async does(what, id, body = {}) {
      const { port } = readJSON(path.join(home, "run/agents/opencode/server.json"));
      const native = opencode.heard().findLast(row => row.kind === "prompt" && row.id === id).session;
      const done = await fetch(`http://127.0.0.1:${port}/api/session/${native}/fixture-${what}`,
        { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      assert.equal(done.status, 200);
    },
    hold: held => held ? write(log + ".hold", "") : fs.rmSync(log + ".hold", { force: true }),
    log: () => resident?.log() ?? "",
    heard: () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [],
  };
  return opencode;
}
