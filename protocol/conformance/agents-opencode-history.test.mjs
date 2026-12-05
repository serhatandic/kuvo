// OpenCode conversations made before its adapter opened them: the real native server creates
// two turns in a private home using a labelled stand-in model. Kuvo lists the native database
// without starting OpenCode, opens its full export, then continues the same native conversation.
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, launch, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeProgram, openCodeEnv, openCodeConfig, openCodeDatabase, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const historical = process.env.KUVO_CONFORMANCE_OPENCODE_LEGACY ?? pinned;
const version = "2.2.6";
const headers = { "x-kuvo-from": "app" };
const skip = (!pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).")
  || (boxBinary().typescript && "Native history is tested on the Rust box.")
  || (process.platform === "win32" && "The process assertion uses Unix ps.");

// (The engine's rows are `{ info, parts }`, the agents' `{ type, content }`: the app reads both.)
const role = row => row.info?.role ?? row.role ?? row.type;
const parts = row => row.parts ?? row.content ?? [];
// (OpenCode's own rows keep a message's words in `text` too.)
const text = (rows, who) => rows.filter(row => role(row) === who)
  .flatMap(row => [...(typeof row.text === "string" ? [row.text] : []), ...parts(row).filter(part => part.type === "text").map(part => part.text)])
  .join("|");

describe("OpenCode conversations from before", { skip }, () => {
  const binary = boxBinary();
  let root, made, home, work, model, relay, env, box, listener, engine;
  let id, earlier, terminalId;
  const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
  const script = [];

  /** OpenCode's native server on scratch `at`, without any Kuvo conversation store. */
  async function engineOn(at) {
    const reserve = net.createServer();
    await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
    const port = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    const password = "scratch-engine";
    const dirs = Object.fromEntries(["data", "config", "state", "cache"].map(sub => [`XDG_${sub.toUpperCase()}_HOME`, path.join(at, sub)]));
    for (const folder of [...Object.values(dirs), path.join(at, "workspace")]) fs.mkdirSync(folder, { recursive: true });
    engine = launch(path.join(at, "engine", version, "opencode"), ["serve", "--port", String(port), "--hostname", "127.0.0.1"],
      { ...env, ...dirs, OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password }, path.join(at, "workspace"));
    const record = { port, password };
    await until(async () => (await request(record, "GET", "api/session?limit=1").catch(() => null))?.status === 200,
      "The native engine did not start.", 30000);
    return record;
  }

  const call = (method, route, body, timeout = 30000) => request(listener, method, route, body, headers, timeout);

  async function prefix(of) {
    let found;
    await until(async () => (found = await call("GET", `kuvo/sessions/${of}/location`)).status !== 503,
      () => `Its location never answered: ${found?.text}`, 30000, 200);
    assert.equal(found.status, 200, found.text);
    return JSON.stringify(found.json).includes("agents") ? "kuvo/agents/" : "";
  }

  async function messages(of) {
    const read = await call("GET", `${await prefix(of)}api/session/${of}/message?limit=50&order=asc`);
    assert.equal(read.status, 200, read.text);
    return read.json.data ?? read.json;
  }

  async function send(of, words) {
    const sent = await call("POST", `kuvo/sessions/${of}/send`, { id: `msg_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, words, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
  }

  async function answered(of, words) {
    let rows = [];
    await until(async () => text(rows = await messages(of), "assistant").includes(words),
      () => `It never said "${words}": ${JSON.stringify(rows).slice(-1200)}\n${box?.log?.() ?? ""}`, 90000, 250);
    return rows;
  }

  /** OpenCode's processes running on `at`, by their command lines. */
  const openCodeOn = at => execFileSync("ps", ["-ax", "-o", "command="], { encoding: "utf8" })
    .split("\n").filter(line => line.includes(at) && /opencode/.test(line) && !line.includes("kuvo-box"));

  before(async () => {
    root = fs.realpathSync(scratch());
    made = path.join(root, "made");
    home = path.join(root, "box");
    work = path.join(root, "work");
    privateHome(made);
    fs.mkdirSync(work, { recursive: true });
    write(path.join(made, "folder-version.json"), '{"version":23}\n');
    installOpenCode(root, made, historical, { legacy: true });
    model = await standInModel(script);
    write(path.join(made, "config", "opencode", "opencode.json"), JSON.stringify(standInSettings(model.url)));
    write(path.join(made, "box", "opencode.json"), "{}\n");
    env = { ...isolatedEnv(root), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    relay = await localRelay();

    // Make the historical conversation through the actual native API, so
    // both releases create their own database (without importing it into Kuvo).
    const record = await engineOn(made);
    const native = (method, route, body) => request(record, method, route, body,
      { "x-opencode-directory": encodeURIComponent(work) });
    const started = await native("POST", "api/session",
      { title: "Saved history fixture", location: { directory: work }, agent: "build", model: STAND_IN });
    assert.equal(started.status, 200, started.text);
    id = started.json.data?.id;
    assert.match(id, /^ses_/);
    script.push({ text: "First answer." }, { text: "Second answer." });
    for (const [label, words, reply] of [["first", "First message.", "First answer."],
      ["second", "Second message.", "Second answer."]]) {
      const sent = await native("POST", `api/session/${id}/prompt`, { id: `msg_history_${label}`, text: words, delivery: "steer",
        ...(label === "first" ? {files:[{name:"picture.png",uri:`data:image/png;base64,${pixel}`}]} : {}) });
      assert.equal(sent.status, 200, sent.text);
      await until(async () => {
        const read = await native("GET", `api/session/${id}/message?limit=50&order=asc`);
        assert.equal(read.status, 200, read.text);
        earlier = read.json.data;
        return earlier.at(-1)?.type === "idle" && earlier.at(-1).outcome === "succeeded"
          && text(earlier, "assistant").includes(reply);
      }, `Native history never completed the ${label} turn.`, 30000);
    }
    await engine.stop();
    engine = null;

    // The box under test on a copy of that home.
    fs.cpSync(made, home, { recursive: true, verbatimSymlinks: true });
    installOpenCode(root, home, pinned);
    write(openCodeConfig(root, home), JSON.stringify(standInSettings(model.url)));
    env = openCodeEnv(root, env);
    // A terminal conversation pre-exists in the destination. Migration must not
    // claim it, overwrite it, list it, or permit a legacy API client to read it.
    const reserve = net.createServer();
    await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
    const nativePort = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    const nativePassword = "scratch-terminal";
    const nativeAccount = path.join(root, "account");
    engine = launch(openCodeProgram(root, home), ["serve", "--hostname", "127.0.0.1", "--port", String(nativePort)],
      {...env, XDG_DATA_HOME: path.join(nativeAccount, ".local/share"), XDG_CONFIG_HOME: path.join(nativeAccount, ".config"),
       XDG_STATE_HOME: path.join(nativeAccount, ".local/state"), XDG_CACHE_HOME: path.join(root, "terminal-cache"),
       OPENCODE_PASSWORD: nativePassword, OPENCODE_SERVER_PASSWORD: nativePassword}, work);
    const nativeRecord = {port: nativePort, password: nativePassword};
    await until(async () => (await request(nativeRecord, "GET", "api/session?limit=1").catch(() => null))?.status === 200,
      "Terminal OpenCode didn't start.", 30000);
    const terminal = await request(nativeRecord, "POST", "api/session",
      {title:"Terminal-only conversation",location:{directory:work},agent:"build",model:STAND_IN},
      {"x-opencode-directory":encodeURIComponent(work)});
    assert.equal(terminal.status, 200, terminal.text);
    terminalId = terminal.json.data.id;
    await engine.stop(); engine = null;
    box = startBox({ binary, home, env, relay });
    listener = await box.ready();
  });

  after(async () => {
    await box?.stop();
    for (const at of [made, home]) if (at) await stopFixtureHolders(at);
    await engine?.stop?.();
    await relay?.close();
    await model?.close();
    if (root) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  });

  test("it's listed with its title, and listing starts no OpenCode", { timeout: 60000 }, async () => {
    let list;
    await until(async () => (list = await call("GET", "kuvo/sessions/list")).json?.sessions?.[id]?.title === "Saved history fixture",
      () => `It isn't listed: ${list?.text?.slice(0, 1500)}`, 30000, 250);
    if (!binary.typescript) {
      assert.deepEqual(openCodeOn(home), [], "Listing started OpenCode.");
      assert.ok(!fs.existsSync(path.join(home, "run", "engine.json")), "Listing started OpenCode's server.");
    }
  });

  test("search finds it before it's opened, and searching starts no OpenCode", { timeout: 60000 }, async () => {
    let found;
    await until(async () => (found = await call("GET", "kuvo/search?q=" + encodeURIComponent("second answer"))).json?.results?.length > 0,
      () => `Search never found it: ${found?.text?.slice(0, 1500)}`, 30000, 250);
    assert.deepEqual(found.json.results.map(row => row.session), [id]);
    assert.match(found.json.results[0].snippet, /Second answer/);
    if (!binary.typescript) {
      assert.deepEqual(openCodeOn(home), [], "Searching started OpenCode.");
      assert.ok(!fs.existsSync(path.join(home, "agents", "sessions", id)), "Searching took it in.");
    }
  });

  test("it opens with its whole transcript", { timeout: 90000 }, async () => {
    const rows = await messages(id);
    assert.equal(text(rows, "user"), text(earlier, "user"));
    assert.equal(text(rows, "assistant"), text(earlier, "assistant"));
    assert.equal(rows.length, earlier.length);
    assert.ok(JSON.stringify(earlier).includes(pixel), "The pinned fixture did not receive its inline attachment");
    assert.deepEqual(rows.map(row => row.id ?? row.info?.id), earlier.map(row => row.id ?? row.info?.id));
    if (!binary.typescript) assert.deepEqual(openCodeOn(home), [], "Reading it left OpenCode running.");
  });

  test("it goes on with a turn that has all that came before", { timeout: 120000 }, async () => {
    script.push({ text: "Third answer." });
    await send(id, "Third message.");
    const rows = await answered(id, "Third answer.");
    assert.ok(text(rows, "user").includes("Third message."));
    const heard = JSON.stringify(model.requests.filter(asked => asked.tools?.length).at(-1)?.messages ?? []);
    for (const earlier of ["First message.", "First answer.", "Second message.", "Second answer.", "Third message."]) {
      assert.ok(heard.includes(earlier), `The model didn't hear "${earlier}": ${heard.slice(0, 1200)}`);
    }
    assert.ok(text((await messages(id)), "assistant").includes("First answer."), "The older turns went.");
    const list = await call("GET", "kuvo/sessions/list");
    assert.equal(list.json.sessions[terminalId], undefined, "Terminal-only session became a Kuvo session");
    const raw = await call("GET", "api/session");
    assert.equal(raw.status, 200, raw.text);
    assert.ok(!JSON.stringify(raw.json).includes(terminalId), "Raw compatibility list disclosed terminal history");
    assert.equal((await call("GET", `api/session/${terminalId}/message`)).status, 404);
    assert.equal((await call("DELETE", `api/session/${terminalId}`)).status, 404);
    const db = new DatabaseSync(openCodeDatabase(root, home), { readOnly: true });
    try {
      assert.equal(db.prepare("SELECT COUNT(*) AS n FROM session_v2 WHERE id = ?").get(id).n, 1);
      assert.equal(db.prepare("SELECT title FROM session_v2 WHERE id = ?").get(terminalId).title, "Terminal-only conversation");
      const messages = db.prepare("SELECT id FROM session_message WHERE session_id = ?").all(id).map(row => row.id);
      for (const row of earlier) assert.ok(messages.includes(row.id), "Migrated history lost a native message");
      const data = db.prepare("SELECT data FROM session_message WHERE session_id = ?").all(id);
      assert.ok(JSON.stringify(data).includes(pixel), "The migrated inline attachment was lost");
    } finally { db.close(); }
    const legacy = new DatabaseSync(openCodeDatabase(root, home, true), { readOnly: true });
    try {
      assert.equal(legacy.prepare("SELECT COUNT(*) AS n FROM session_v2 WHERE id = ?").get(id).n, 1, "The original was not retained");
    } finally { legacy.close(); }
  });
});
