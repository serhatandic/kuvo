// The actual OpenCode server, a local models.dev catalogue and a local model endpoint.
// No real accounts, provider endpoints, or keys are used. The box and all its routes are real.
import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { test } from "node:test";
import { DatabaseSync } from "node:sqlite";
import { boxBinary, isolatedEnv, launch, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { installOpenCode, openCodeEnv, openCodeDatabase, standInModel, opencodePid, keptOpenCode } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const binary = boxBinary();
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode.";
const model = { providerID: "fixture-provider-299", id: "keyed-model" };
const fakeKey = "fake-provider-key-5212";

function provider(id, url) {
  return { id, name: id, npm: "@ai-sdk/openai-compatible", api: url, env: [`FIXTURE_${id.split("-").at(-1)}_API_KEY`], models: {
    [model.id]: {
      id: model.id, name: "Keyed model", type: "chat", release_date: "2026-01-01",
      modalities: { input: ["text"], output: ["text"] },
      tool_call: true, temperature: true, reasoning: false,
      limit: { context: 100000, output: 8000 },
    },
  } };
}

test("a non-default provider from a large catalogue can be added, used in a conversation, and disconnected", { skip, timeout: 150000 }, async t => {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  let box, relay, worker, endpoint, terminal;
  t.after(async () => {
    const pid = !binary.typescript && opencodePid(home);
    await box?.stop();
    if (pid) await stopPids([pid]);
    await stopFixtureHolders(home);
    await worker?.stop();
    await terminal?.stop();
    await relay?.close();
    await endpoint?.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  });

  let keyedRequests = 0;
  endpoint = await standInModel([], { authorize(asked, authorization) {
    if (asked.model !== model.id || authorization !== `Bearer ${fakeKey}`) return false;
    if (asked.tools?.length) keyedRequests++;
    return true;
  } });
  const catalogue = path.join(root, "models.json");
  write(catalogue, JSON.stringify(Object.fromEntries(Array.from({ length: 300 }, (_, n) => {
    const id = `fixture-provider-${n}`;
    return [id, provider(id, endpoint.url)];
  }))));
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const version = "2.2.6";
  const program = installOpenCode(root, home, pinned, { legacy: binary.typescript });
  const env = { ...openCodeEnv(root, isolatedEnv(root), binary.typescript), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_MODELS_PATH: catalogue,
    // Use the existing test-only idle duration: a real conversation otherwise keeps its server
    // for fifteen minutes after a turn, longer than this scenario needs to wait.
    KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_AGENT_IDLE_MS: "1500",
  };
  relay = await localRelay();
  if (binary.typescript) {
    const reserve = net.createServer();
    await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
    const port = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    const password = "scratch-engine";
    const dirs = Object.fromEntries(["data", "config", "state", "cache"].map(sub => [`XDG_${sub.toUpperCase()}_HOME`, path.join(home, sub)]));
    for (const folder of [...Object.values(dirs), path.join(home, "workspace")]) fs.mkdirSync(folder, { recursive: true });
    worker = launch(program, ["serve", "--port", String(port), "--hostname", "127.0.0.1"],
      { ...env, ...dirs, OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password }, path.join(home, "workspace"));
    await until(async () => (await request({ port, password }, "GET", "api/session?limit=1").catch(() => null))?.status === 200, "Reference OpenCode to start", 30000);
    write(path.join(home, "run", "engine.json"), JSON.stringify({ port, password, pid: worker.child.pid, version }));
  }
  box = process.platform === "win32" && !binary.typescript
    ? await keptOpenCode({ binary, home, env, relay })
    : startBox({ binary, home, env, relay });
  const listener = await box.ready();
  const call = (method, route, body) => request(listener, method, route, body, { "x-kuvo-from": "app" }, 30000);
  let seen;
  const account = async state => until(async () => {
    const answer = await call("GET", "kuvo/accounts/catalog");
    assert.equal(answer.status, 200, answer.text);
    seen = { ids: answer.json.engine.map(row => row.id).slice(0, 10), down: answer.json.engineDown };
    const rows = answer.json.engine.filter(row => row.id.startsWith("fixture-provider-"));
    if (!rows.length) return false; // Accounts may still be reading OpenCode on demand.
    assert.equal(rows.length, 300);
    assert.ok(!answer.text.includes(fakeKey), "The catalogue must not contain the secret.");
    const row = rows.find(row => row.id === model.providerID);
    return row?.state === state && row;
  }, () => `Provider never became ${state}: ${JSON.stringify(seen)}
${box.log()}
${worker?.log() ?? ""}`, 30000, 200);
  const before = await account("signedOut");
  assert.equal(before.section, "addProvider");
  assert.ok(before.actions.some(action => action.id === "signIn"));
  const ways = await call("GET", `kuvo/sign-in/methods?integration=${model.providerID}`);
  assert.equal(ways.status, 200, ways.text);
  assert.ok(ways.json.methods.some(way => way.type === "key"), ways.text);
  const offered = async () => {
    const answer = await call("GET", "kuvo/models/offered");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const pick = async () => (await offered()).models.find(row => row.providerID === model.providerID && row.id === model.id);
  assert.equal(await pick(), undefined);
  const added = await call("POST", `kuvo/sign-in/action?integration=${model.providerID}`, { action: "addKey", key: fakeKey });
  assert.ok(added.status < 300, String(added.status));
  assert.ok(!added.text.includes(fakeKey), "Adding a key must not return the secret.");
  assert.equal((await account("signedIn")).section, "providers");
  // OpenCode owns this credential. Inspect only the scratch database, never return a secret.
  const db = new DatabaseSync(openCodeDatabase(root, home, binary.typescript), { readOnly: true });
  try {
    const rows = db.prepare("SELECT value FROM credential WHERE integration_id = ? AND active = 1").all(model.providerID);
    assert.equal(rows.length, 1);
    assert.ok(rows[0].value.includes(fakeKey), "OpenCode did not keep the entered key.");
  } finally { db.close(); }
  const picked = await until(pick, "The keyed model never reached the picker.", 30000, 200);
  assert.equal(picked.name, "Keyed model");
  for (const relative of ["config/opencode/opencode.json", "box/opencode.json", "run/engine/catalog.json"]) {
    const file = path.join(home, relative);
    if (fs.existsSync(file)) assert.ok(!fs.readFileSync(file, "utf8").includes(fakeKey), `The key leaked into ${relative}.`);
  }

  const made = await call("POST", "kuvo/sessions", { folder: work, model });
  assert.equal(made.status, 200, made.text);
  const id = made.json.info?.id ?? made.json.session;
  assert.match(id, /^ses_/);
  const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: "msg_keyedProvider", words: "Answer using the keyed provider.", delivery: "steer" });
  assert.equal(sent.status, 200, sent.text);
  let rows;
  await until(async () => {
    const where = await call("GET", `kuvo/sessions/${id}/location`);
    const prefix = JSON.stringify(where.json).includes("agents") ? "kuvo/agents/" : "";
    const read = await call("GET", `${prefix}api/session/${id}/message?limit=50&order=asc`);
    rows = read.json?.data ?? [];
    return rows.filter(row => (row.info?.role ?? row.role ?? row.type) === "assistant")
      .flatMap(row => row.parts ?? row.content ?? []).some(part => part.type === "text" && part.text.includes("Done."));
  }, () => `No answer from the keyed provider: ${JSON.stringify(rows)}\n${box.log()}`, 60000, 200);
  assert.ok(keyedRequests > 0, "The model endpoint didn't receive a turn authenticated with the fake key.");
  // A separately running copy of the terminal's OpenCode reads the same store,
  // using its own API rather than writing SQLite. Keep it alive while the box
  // disconnects, parks its server, and starts again.
  let terminalCall;
  if (!binary.typescript) {
    const reserve = net.createServer();
    await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
    const port = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    const password = "scratch-terminal";
    terminal = launch(program, ["serve", "--port", String(port), "--hostname", "127.0.0.1"],
      { ...env, XDG_DATA_HOME: path.dirname(path.dirname(openCodeDatabase(root, home))),
        XDG_CONFIG_HOME: path.join(root, "account", ".config"), XDG_CACHE_HOME: path.join(root, "terminal-cache"),
        OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password }, work);
    const record = { port, password };
    terminalCall = (method, route, body) => request(record, method, route, body);
    await until(async () => (await terminalCall("GET", "api/integration").catch(() => null))?.json?.data?.some(row => row.id === model.providerID),
      () => "The terminal OpenCode did not load its providers. " + terminal.log(), 30000);
    const terminalKeys = async () => (await terminalCall("GET", "api/credential")).json?.data?.filter(row => row.integrationID === model.providerID);
    await until(async () => (await terminalKeys())?.some(row => row.active && row.value?.key === fakeKey),
      "The terminal did not see the key added in Kuvo.", 30000);
  }
  const removed = await call("POST", `kuvo/accounts/${model.providerID}/forget`, {});
  assert.equal(removed.status, 200, removed.text);
  assert.equal((await account("signedOut")).section, "addProvider");
  await until(async () => !(await pick()), "The disconnected provider's model stayed in the picker.", 30000, 200);
  const after = new DatabaseSync(openCodeDatabase(root, home, binary.typescript), { readOnly: true });
  try {
    assert.equal(after.prepare("SELECT count(*) AS count FROM credential WHERE integration_id = ?").get(model.providerID).count, 0);
  } finally { after.close(); }
  if (!binary.typescript) {
    const empty = await offered();
    if (!empty.known.engine) {
      const providers = await call("GET", "api/provider");
      const models = await call("GET", "api/model");
      const fallback = await call("GET", "api/model/default");
      assert.fail(`A confirmed empty picker must not keep its previous models (server: ${providers.json?.data?.length} providers, ${models.json?.data?.length} models; default status ${fallback.status} body ${JSON.stringify(fallback.json)}).`);
    }
    await until(() => !opencodePid(home), "OpenCode didn't stop after the last use.", 45000, 200);
    const kept = await offered();
    assert.equal(kept.known.engine, true, "The empty list must still be known when OpenCode stops.");
    assert.ok(!kept.models.some(row => row.providerID === model.providerID), "The disconnected model returned when OpenCode stopped.");
    // A terminal sign-in must be usable in Kuvo without pasting the key again,
    // including directly from the kept picker while the conversation server is parked.
    const terminalKeys = async () => (await terminalCall("GET", "api/credential")).json?.data?.filter(row => row.integrationID === model.providerID);
    assert.deepEqual(await terminalKeys(), [], "The terminal should see the disconnect from Kuvo.");
    const connected = await terminalCall("POST", "api/credential", {
      integrationID: model.providerID, label: "Terminal fixture key", value: { type: "key", key: fakeKey }, activate: true,
    });
    assert.ok(connected.status < 300, String(connected.status));
    const terminalKey = await until(async () => (await terminalKeys())?.find(row => row.active),
      "The terminal's new key was not kept.");
    await until(pick, "The externally added key's model never reached the picker.", 30000, 200);
    assert.equal((await account("signedIn")).section, "providers");
    // The terminal disconnects while Kuvo is running. Both observe the same mutation.
    const removedThere = await terminalCall("DELETE", `api/credential/${encodeURIComponent(terminalKey.id)}`);
    assert.ok(removedThere.status < 300, String(removedThere.status));
    assert.equal((await account("signedOut")).section, "addProvider");
    await until(async () => !(await pick()), "The terminal's disconnect did not reach the picker.", 30000, 200);
    assert.deepEqual(await terminalKeys(), []);
    assert.ok(!fs.existsSync(openCodeDatabase(root, home, true)), "Fresh Kuvo sign-ins created a private database.");
  }
});
