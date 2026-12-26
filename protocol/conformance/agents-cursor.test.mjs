// Cursor conformance suite.
// Covers: lazy startup (no download/start), catalog without start, sign-in (browser & API key)
// and sign-out (including usage withdrawal), new conversation, streaming turn & tools, Stop,
// model switch with effort parameter, steer & next-step, asks target, and usage counted once.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, describe, test } from "node:test";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { crc32 } from "node:zlib";
import { boxBinary, boxCommand, isolatedEnv, localRelay, openLine, privateHome, readJSON, request, scratch, toldHeader, until, write, yourInstructions } from "./adapter.mjs";
import { askFirst, assertMatch, headers, holderRecords, idles, keptListener, sessionAsks, stopFixtureHolders, stopPids, texts, toolCalls, transcript, twoReleases } from "./claude.mjs";
import { CURSOR_PROVIDER, cursorRuntimeFolder, resolveCursorBun, scriptedCursor, seedCursorAuth, seedCursorSession, writeStandInCursorSdk } from "./cursor.mjs";

function storedZip(entryName, data) {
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


test("a Cursor sign-in and conversation from before it was called Grok Build go on as they were", { timeout: 60000 }, async (t) => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  const id = "ses_before_rename";
  cur.seed(id);
  write(path.join(cur.home, "agents", "accounts.json"), JSON.stringify([{ formatVersion: 1 }, { kind: "cursor", id: "work", label: "Work" }]));
  await cur.start();
  await cur.prompt(id, "said before the update");
  assert.equal(idles(await cur.idles(id)).at(-1).outcome, "succeeded");
  const agent = cur.sent().at(-1).agentId;
  await cur.stop();
  await cur.start();
  const accounts = await request(cur.listener, "GET", "kuvo/agents/api/integration?fresh=1", undefined, headers, 30000);
  const row = (id) => accounts.json.data.find((each) => each.id === id);
  assert.equal(row(CURSOR_PROVIDER)?.name, "Grok Build", accounts.text);
  assert.equal(row(CURSOR_PROVIDER).connections.length, 1, "it's still signed in");
  assert.match(row(`${CURSOR_PROVIDER}@work`)?.name ?? "", /^Grok Build/, accounts.text);
  const ready = await request(cur.listener, "GET", `kuvo/sessions/models?sessions=${id}`, undefined, headers, 30000);
  assert.equal(ready.json.sessions[id].runs, true, ready.text);
  await cur.prompt(id, "said after it");
  const rows = await cur.idles(id, 2);
  assert.equal(idles(rows).at(-1).outcome, "succeeded", JSON.stringify(idles(rows).at(-1)));
  assert.deepEqual(rows.filter((each) => each.type === "user").map((each) => each.text), ["said before the update", "said after it"]);
  assert.equal(cur.sent().at(-1).agentId, agent, "the same agent goes on");
});

test("Cursor discovers Auto and runs a saved default session on it", { timeout: 60000 }, async (t) => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  const id = "ses_cursor_old_default";
  cur.seed(id, { model: "default" });
  write(path.join(cur.control, "models.json"), JSON.stringify([
    { id: "composer-2.5", displayName: "Composer 2.5" },
    { id: "auto", displayName: "Auto" },
  ]));
  await cur.start();
  const offered = await request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
  assert.equal(offered.status, 200, offered.text);
  const models = offered.json.models.filter(m => m.providerID === CURSOR_PROVIDER);
  await cur.prompt(id, "hello old default");
  const ended = idles(await cur.idles(id)).at(-1);
  assert.equal(ended.outcome, "succeeded", JSON.stringify(ended));
  assert.equal(cur.sent().at(-1).model.id, "auto");
  assert.deepEqual(models.map(m => m.id), ["auto", "composer-2.5"]);
});

test("Cursor refuses a withdrawn model before calling the SDK and refreshes its list", { timeout: 60000 }, async (t) => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  const id = "ses_cursor_withdrawn";
  cur.seed(id, { model: "default" });
  await cur.start();
  await cur.prompt(id, "old model works");
  assert.equal(idles(await cur.idles(id)).at(-1).outcome, "succeeded");
  write(path.join(cur.control, "models.json"), JSON.stringify([
    { id: "grok-4.7", displayName: "Grok 4.7" },
    { id: "composer-2.5", displayName: "Composer 2.5" },
  ]));
  await cur.prompt(id, "withdrawn model");
  const last = idles(await cur.idles(id, 2)).at(-1);
  assert.equal(last.outcome, "failed");
  assert.match(last.error.message, /no longer offers default|no longer among/);
  assert.equal(cur.sent().length, 1);
  assert.equal(cur.heard().some(e => e.op === "invalid-model"), false);
  const offered = await request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
  assert.equal(offered.status, 200, offered.text);
  assert.deepEqual(offered.json.models.filter(m => m.providerID === CURSOR_PROVIDER).map(m => m.id), ["grok-4.7", "composer-2.5"]);
});

test("Cursor retries a failed catalog read without offering a guessed default", { timeout: 60000 }, async (t) => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  cur.go("models-unavailable");
  await cur.start();
  const read = () => request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
  const failed = await read();
  assert.equal(failed.status, 200, failed.text);
  assert.equal(failed.json.models.some(m => m.providerID === CURSOR_PROVIDER), false);
  assert.ok(failed.json.unavailable?.some(row => row.id === CURSOR_PROVIDER), failed.text);
  fs.unlinkSync(path.join(cur.control, "models-unavailable"));
  const recovered = await read();
  assert.equal(recovered.status, 200, recovered.text);
  assert.ok(recovered.json.models.some(m => m.providerID === CURSOR_PROVIDER && m.id === "composer-2"));
  cur.go("models-unavailable");
  const lost = await read();
  assert.equal(lost.json.models.some(m => m.providerID === CURSOR_PROVIDER), false);
  const passive = () => request(cur.listener, "GET", "kuvo/models/offered", undefined, headers, 30000);
  assert.equal((await passive()).json.models.some(m => m.providerID === CURSOR_PROVIDER), false);
  fs.unlinkSync(path.join(cur.control, "models-unavailable"));
  assert.ok((await passive()).json.models.some(m => m.providerID === CURSOR_PROVIDER && m.id === "composer-2"));
});

describe("Cursor (not set up)", () => {
  test("opening the app with Cursor not set up starts nothing and downloads nothing", { timeout: 60000 }, async (t) => {
    const cur = await scriptedCursor({ signedIn: false, installSdk: false });
    t.after(() => cur.close());
    await cur.start();

    const accounts = await request(cur.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
    assert.equal(accounts.status, 200, accounts.text);
    const row = accounts.json.data.find((each) => each.id === CURSOR_PROVIDER);
    assert.ok(row, "Cursor account row missing");
    assert.equal(row.connections.length, 0);
    assert.equal(row.metadata.installed, true);
    assert.match(row.metadata.message, /Sign in with your Grok Build account/);

    const offered = await request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
    assert.equal(offered.status, 200, offered.text);
    assert.equal(offered.json.models.some((m) => m.providerID === CURSOR_PROVIDER), false);

    // Nothing was downloaded or started for Cursor.
    assert.equal(fs.existsSync(path.join(cur.home, "run", "agents", "programs", "bun")), false);
    assert.equal(fs.existsSync(path.join(cursorRuntimeFolder(cur.home), "node_modules")), false);
    assert.equal(cur.heard().length, 0);
  });

  test("pinned Bun downloads only on first Cursor setup, verifies SHA-256, stages side by side, and runs real Bun", {
    timeout: 90000,
  }, async (t) => {
    const probeDir = scratch();
    t.after(() => fs.rmSync(probeDir, { recursive: true, force: true }));
    const bunBin = resolveCursorBun(probeDir);
    const isRealBun = /^bun(\.exe)?$/i.test(path.basename(bunBin));
    if (!isRealBun) t.skip("No real bun binary installed on this host.");

    const binaryName = process.platform === "win32" ? "bun.exe" : "bun";
    const archive = storedZip(`bun-pinned/${binaryName}`, fs.readFileSync(bunBin));
    const sha256 = createHash("sha256").update(archive).digest("hex");
    let downloads = 0;
    const server = http.createServer((_req, res) => {
      downloads += 1;
      res.writeHead(200, { "content-type": "application/zip", "content-length": String(archive.length) });
      res.end(archive);
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const url = `http://127.0.0.1:${server.address().port}/bun.zip`;
    t.after(() => new Promise((resolve) => server.close(resolve)));

    const cur = await scriptedCursor({
      signedIn: false,
      extraEnv: {
        KUVO_CURSOR_BUN: "",
        KUVO_CURSOR_BUN_VERSION: "1.4.5-conformance",
        KUVO_CURSOR_BUN_URL: url,
        KUVO_CURSOR_BUN_SHA256: sha256,
      },
    });
    t.after(() => cur.close());
    await cur.start();

    // Opening the app and listing accounts + models downloads nothing.
    const accounts = await request(cur.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
    assert.equal(accounts.status, 200, accounts.text);
    const offered = await request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
    assert.equal(offered.status, 200, offered.text);
    assert.equal(downloads, 0, "Bun was downloaded before Cursor was set up");
    assert.equal(fs.existsSync(path.join(cur.home, "run", "agents", "programs", "bun")), false);

    // First Cursor setup (API key sign-in) downloads once, verifies SHA-256, stages under run/agents/programs/bun/, and runs real Bun.
    const connect = await request(
      cur.listener,
      "POST",
      `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/key`,
      { key: "key-pinned-bun" },
      headers,
      45000,
    );
    assert.equal(connect.status, 200, connect.text);
    assert.equal(downloads, 1, "Expected exactly one Bun download");
    const stagedExe = path.join(cur.home, "run", "agents", "programs", "bun", "v_1.4.5-conformance", binaryName);
    assert.equal(fs.existsSync(stagedExe), true, `Missing staged Bun at ${stagedExe}`);
    assert.equal(
      fs.readFileSync(path.join(cur.home, "run", "agents", "programs", "bun", "current"), "utf8").trim(),
      "v_1.4.5-conformance",
    );

    // Subsequent setup reuses the staged Bun without downloading again.
    const connect2 = await request(
      cur.listener,
      "POST",
      `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/key`,
      { key: "key-pinned-bun-2" },
      headers,
      30000,
    );
    assert.equal(connect2.status, 200, connect2.text);
    assert.equal(downloads, 1, "Staged Bun was not reused");
  });
});

describe("Cursor (sign-in, sign-out and lazy catalog)", () => {
  test("browser OAuth sign-in, cancel, API key sign-in, lazy catalog without start, and sign-out", { timeout: 90000 }, async (t) => {
    const cur = await scriptedCursor({ signedIn: false });
    t.after(() => cur.close());
    await cur.start();

    // Invalid API key is rejected and doesn't write auth.json.
    const bad = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/key`, { key: "bad-key" }, headers, 25000);
    assert.ok(bad.status >= 400, `Expected rejection for bad key, got ${bad.status}: ${bad.text}`);
    assert.equal(fs.existsSync(path.join(cur.home, "agents", "cursor", "auth.json")), false);

    // Browser OAuth sign-in returns a URL (openBrowser=false) and cancels cleanly.
    const started = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/oauth`, { methodID: "browser" }, headers, 25000);
    assert.equal(started.status, 200, started.text);
    const attempt1 = started.json.data.attemptID;
    assert.equal(started.json.data.url, "https://cursor.example.test/login?kuvo=1");
    assert.equal(started.json.data.mode, "auto");
    const cancelled = await request(cur.listener, "DELETE", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/oauth/${attempt1}`, undefined, headers);
    assert.equal(cancelled.status, 200, cancelled.text);
    assert.ok(cur.heard().some((e) => e.op === "login" && e.openBrowser === false));

    // Browser OAuth sign-in completes when Cursor approves, writes auth.json, and caches models.
    const started2 = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/oauth`, { methodID: "browser" }, headers, 25000);
    assert.equal(started2.status, 200, started2.text);
    const attempt2 = started2.json.data.attemptID;
    cur.go("login-complete");
    await until(async () => {
      const poll = await request(cur.listener, "GET", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/oauth/${attempt2}`, undefined, headers);
      return poll.status === 200 && poll.json.data.status === "complete";
    }, () => "Browser login did not complete: " + cur.log(), 25000);

    assert.equal(fs.existsSync(path.join(cur.home, "agents", "cursor", "auth.json")), true);

    // Listing accounts and models now returns the cached catalog WITHOUT starting Cursor again (Rust lazy catalog).
    const heardBeforeList = cur.heard().length;
    const row = await request(cur.listener, "GET", `kuvo/agents/api/integration/${CURSOR_PROVIDER}`, undefined, headers);
    assert.equal(row.status, 200, row.text);
    assert.equal(row.json.data.connections.length, 1);
    assert.equal(row.json.data.metadata.account, "Grok Build · Plan not checked · browser@cursor.test");

    const offered = await request(cur.listener, "GET", "kuvo/models/offered", undefined, headers, 30000);
    assert.equal(offered.status, 200, offered.text);
    const cursorModels = offered.json.models.filter((m) => m.providerID === CURSOR_PROVIDER);
    assert.ok(cursorModels.some((m) => m.id === "composer-2"), JSON.stringify(cursorModels));
    assert.equal(cur.heard().length, heardBeforeList, "Listing accounts and models started Cursor");

    // Sign out removes auth.json and clears connections.
    const out = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/disconnect`, {}, headers);
    assert.equal(out.status, 200, out.text);
    assert.equal(fs.existsSync(path.join(cur.home, "agents", "cursor", "auth.json")), false);
    const afterOut = await request(cur.listener, "GET", `kuvo/agents/api/integration/${CURSOR_PROVIDER}`, undefined, headers);
    assert.equal(afterOut.status, 200, afterOut.text);
    assert.equal(afterOut.json.data.connections.length, 0);

    // Sign in with valid API key works and populates account + models.
    const goodKey = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/connect/key`, { key: "key-valid-2" }, headers, 25000);
    assert.equal(goodKey.status, 200, goodKey.text);
    const afterKey = await request(cur.listener, "GET", `kuvo/agents/api/integration/${CURSOR_PROVIDER}`, undefined, headers);
    assert.equal(afterKey.status, 200, afterKey.text);
    assert.equal(afterKey.json.data.connections.length, 1);
    assert.equal(afterKey.json.data.metadata.account, "Grok Build · Plan not checked · fixture@cursor.test");
  });

  test("Accounts disconnect withdraws Cursor's live usage limits rows", {
    timeout: 60000,
  }, async (t) => {
    const now = Date.now();
    const payload = Buffer.from(JSON.stringify({ sub: "workos|user_cursor_disconnect", exp: Math.floor(now / 1000) + 3600 })).toString("base64url");
    const jwt = `eyJhbGciOiJub25lIn0.${payload}.sig`;
    const usageApi = http.createServer((req, res) => {
      res.writeHead(200, { "content-type": "application/json" });
      if (req.url === "/cursor/exchange") return res.end(JSON.stringify({ accessToken: jwt }));
      if (req.url === "/cursor/GetPlanInfo") return res.end(JSON.stringify({ planInfo: { planName: "pro" } }));
      if (req.url === "/cursor/GetCurrentPeriodUsage") {
        return res.end(JSON.stringify({
          enabled: true,
          billingCycleStart: now - 86_400_000,
          billingCycleEnd: now + 86_400_000,
          planUsage: { limit: 10000, totalSpend: 2500, totalPercentUsed: 25 },
        }));
      }
      if (req.url === "/cursor/GetCreditGrantsBalance") return res.end(JSON.stringify({ hasCreditGrants: false }));
      if (req.url === "/cursor/auth/stripe") return res.end(JSON.stringify({ customerBalance: 0 }));
      res.end("{}");
    });
    await new Promise((resolve) => usageApi.listen(0, "127.0.0.1", resolve));
    const base = `http://127.0.0.1:${usageApi.address().port}/`;
    t.after(() => new Promise((resolve) => usageApi.close(resolve)));

    const cur = await scriptedCursor({
      signedIn: true,
      extraEnv: { KUVO_TEST_USAGE_BASE: base },
    });
    t.after(() => cur.close());
    await cur.start();

    // Trigger refresh and confirm Cursor appears in live limits.
    const refreshed = await request(cur.listener, "POST", "kuvo/agents/api/kuvo/limits/refresh", {}, headers, 20000);
    assert.equal(refreshed.status, 200, refreshed.text);
    await until(async () => {
      const limits = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/limits", undefined, headers);
      return limits.status === 200 && limits.json.data?.accounts?.some((a) => a.provider === CURSOR_PROVIDER);
    }, () => "Cursor live limits row never appeared: " + cur.log(), 15000);

    // Sign out through Settings › Accounts disconnect -> live limits row withdraws.
    const out = await request(cur.listener, "POST", `kuvo/agents/api/integration/${CURSOR_PROVIDER}/disconnect`, {}, headers);
    assert.equal(out.status, 200, out.text);
    await until(async () => {
      const limits = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/limits", undefined, headers);
      return limits.status === 200 && !limits.json.data?.accounts?.some((a) => a.provider === CURSOR_PROVIDER);
    }, () => "Cursor live limits row was not withdrawn after sign-out: " + cur.log(), 15000);
  });
});

test("Cursor runs each model with every setting its plan fixes, and a refused model is no usage limit", { timeout: 90000 }, async (t) => {
  const cur = await scriptedCursor();
  t.after(() => cur.close());
  const params = (values) => Object.entries(values).map(([id, value]) => ({ id, value }));
  const model = (id, extra, ...sets) => ({
    id, displayName: id, ...extra,
    parameters: Object.keys(sets[0]).map(key => ({ id: key, values: [...new Set(sets.map(set => set[key]))].map(value => ({ value })) })),
    variants: sets.map((set, at) => ({ params: params(set), displayName: id, ...(at === 0 && { isDefault: true }) })),
  });
  write(path.join(cur.control, "models.json"), JSON.stringify([
    model("composer-2.5", { aliases: ["composer-latest"] }, { fast: "false" }),
    model("grok-4.7", {},
      { context: "256k", reasoning_effort: "medium", fast: "false" },
      { context: "256k", reasoning_effort: "low", fast: "false" }),
  ]));
  const id = "ses_cursor_plan";
  cur.seed(id, { model: "composer-latest" });
  await cur.start();
  const offered = await request(cur.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 30000);
  const rows = offered.json.models.filter(m => m.providerID === CURSOR_PROVIDER);
  assert.deepEqual(rows.map(m => [m.id, m.efforts]), [["composer-2.5", []], ["grok-4.7", ["medium", "low"]]]);

  let turns = 0;
  const turn = async (text) => {
    await cur.prompt(id, text);
    return idles(await cur.idles(id, ++turns)).at(-1);
  };
  const pick = async (picked) => {
    const answer = await request(cur.listener, "POST", `${cur.route(id)}/model`, { model: { providerID: CURSOR_PROVIDER, ...picked } }, headers);
    assert.equal(answer.status, 200, answer.text);
  };
  const sent = () => {
    const { id: name, params: list } = cur.sent().at(-1).model;
    return [name, Object.fromEntries(list.map(p => [p.id, p.value]))];
  };

  assert.equal((await turn("by its other name")).outcome, "succeeded");
  assert.deepEqual(sent(), ["composer-2.5", { fast: "false" }]);
  assert.deepEqual(cur.heard().find(e => e.op === "create").model.params, params({ fast: "false" }));
  await pick({ id: "grok-4.7" });
  assert.equal((await turn("no effort picked")).outcome, "succeeded");
  assert.deepEqual(sent(), ["grok-4.7", { context: "256k", reasoning_effort: "medium", fast: "false" }]);
  await pick({ id: "grok-4.7", variant: "low" });
  assert.equal((await turn("an effort picked")).outcome, "succeeded");
  assert.deepEqual(sent(), ["grok-4.7", { context: "256k", reasoning_effort: "low", fast: "false" }]);

  await pick({ id: "grok-4.7", variant: "high" });
  assert.equal((await turn("an effort the plan lost")).outcome, "succeeded");
  assert.deepEqual(sent(), ["grok-4.7", { context: "256k", reasoning_effort: "medium", fast: "false" }]);
  await turn("the same effort again");
  const said = (await cur.rows(id)).filter(row => row.type === "synthetic").map(row => row.text);
  assert.equal(said.filter(text => /at high effort, so it runs at medium effort/.test(text)).length, 1, JSON.stringify(said));

  cur.go("plan-refuses");
  const refused = await turn("refused anyway");
  assert.equal(refused.outcome, "failed");
  assert.equal(refused.error.type, "agent", JSON.stringify(refused.error));
  assert.equal(refused.error.limit, undefined);
  assert.match(refused.error.message, /Pick another of its models/);
});

describe("Cursor (conversations, turns, Stop, model switch, asks and usage)", () => {
  let cur;
  const pool = { plain: [], ask: [] };

  before(async () => {
    cur = await scriptedCursor({ signedIn: true });
    for (const [kind, permissions] of [["plain"], ["ask", askFirst]]) {
      for (let i = 1; i <= 8; i++) {
        const id = `ses_cursor_${kind}_${i}`;
        const directory = path.join(cur.home, "projects", id);
        write(path.join(directory, ".keep"), "");
        cur.seed(id, { directory, permissions });
        pool[kind].push(id);
      }
    }
    await cur.start();
  });
  after(async () => cur?.close());

  function nextSession(ask = false) {
    const id = pool[ask ? "ask" : "plain"].shift();
    assert.ok(id, "Seed more Cursor sessions");
    return id;
  }

  test("new conversation via POST kuvo/sessions starts on Cursor and streams a turn", { timeout: 60000 }, async () => {
    const dir = path.join(cur.home, "projects", "new-cursor-chat");
    write(path.join(dir, ".keep"), "");
    // Register project so POST kuvo/sessions accepts its folder.
    write(
      path.join(cur.home, "box", "projects.json"),
      JSON.stringify({ projects: [{ id: "proj_cur", name: "CursorProj", directory: dir }] }),
    );
    cur.script("hello new cursor", {
      steps: [{ type: "text-delta", text: "Hello from Cursor!" }],
      result: { status: "finished" },
    });
    const created = await request(
      cur.listener,
      "POST",
      "kuvo/sessions",
      {
        folder: dir,
        title: "Fresh Cursor",
        model: { providerID: CURSOR_PROVIDER, id: "composer-2" },
        task: "hello new cursor",
      },
      headers,
      30000,
    );
    assert.equal(created.status, 200, created.text);
    const id = created.json.session ?? created.json.info?.id;
    assert.match(id ?? "", /^ses_/, created.text);
    const rows = await cur.idles(id);
    assert.ok(texts(rows).join("").includes("Hello from Cursor!"), JSON.stringify(texts(rows)));
    assert.equal(idles(rows).at(-1).outcome, "succeeded");
  });

  test("streaming turn: thinking, tools, shell output, edit diff, step split, and usage counted once", { timeout: 60000 }, async () => {
    const id = nextSession();
    cur.script("run suite", {
      steps: [
        { type: "thinking-delta", text: "Checking tests." },
        { type: "thinking-completed" },
        { type: "text-delta", text: "Running now." },
        { type: "tool-call-started", callId: "c1", toolCall: { type: "shell", args: { command: "bun test" } } },
        { type: "shell-output-delta", event: { case: "stdout", value: { data: "3 pass\n" } } },
        {
          type: "tool-call-completed",
          callId: "c1",
          toolCall: {
            type: "shell",
            args: { command: "bun test" },
            result: { status: "success", value: { exitCode: 0, stdout: "3 pass\n", stderr: "" } },
          },
        },
        { type: "tool-call-started", callId: "c2", toolCall: { type: "edit", args: { path: "/p/a.ts" } } },
        {
          type: "tool-call-completed",
          callId: "c2",
          toolCall: {
            type: "edit",
            args: { path: "/p/a.ts" },
            result: { status: "success", value: { diffString: "@@ -1 +1 @@\n-old\n+new" } },
          },
        },
        { type: "tool-call-started", callId: "c3", toolCall: { type: "read", args: { path: "/p/missing.ts" } } },
        {
          type: "tool-call-completed",
          callId: "c3",
          toolCall: {
            type: "read",
            args: { path: "/p/missing.ts" },
            result: { status: "error", error: { message: "No such file." } },
          },
        },
        { type: "step-completed" },
        { type: "text-delta", text: "All 3 pass." },
        {
          type: "turn-ended",
          usage: { inputTokens: 1500, outputTokens: 200, reasoningTokens: 40, cacheReadTokens: 23000, cacheWriteTokens: 0 },
        },
      ],
      result: {
        status: "finished",
        usage: { inputTokens: 9999, outputTokens: 999, reasoningTokens: 100, cacheReadTokens: 40000, cacheWriteTokens: 0 },
      },
    });
    await cur.prompt(id, "run suite");
    const rows = await cur.idles(id);
    const assistantSteps = rows.filter((r) => r.type === "assistant");
    assert.equal(assistantSteps.length, 2, JSON.stringify(assistantSteps));
    assert.ok(texts(rows).join("").includes("Running now."));
    assert.ok(texts(rows).join("").includes("All 3 pass."));

    const calls = toolCalls(rows);
    assertMatch(calls.find((c) => (c.name ?? c.tool) === "shell"), {
      state: { status: "completed", input: { command: "bun test" }, metadata: { output: "3 pass\n", exit: 0 } },
    });
    assertMatch(calls.find((c) => (c.name ?? c.tool) === "edit"), {
      state: { status: "completed", metadata: { files: [{ file: "/p/a.ts", additions: 1, deletions: 1 }] } },
    });
    assertMatch(calls.find((c) => (c.name ?? c.tool) === "read"), {
      state: { status: "error", error: { message: "No such file." } },
    });

    // Thinking counted once; last turn's usage wins over run cumulative total.
    assert.deepEqual(assistantSteps.at(-1).tokens, {
      input: 1500,
      output: 160,
      reasoning: 40,
      cache: { read: 23000, write: 0 },
    });
    assert.equal(idles(rows).at(-1).outcome, "succeeded");
  });

  test("Stop mid-turn cancels Cursor's run, keeps streamed output, and marks tool aborted", { timeout: 60000 }, async () => {
    const id = nextSession();
    cur.script("long work", {
      steps: [
        { type: "text-delta", text: "Starting long command." },
        { type: "tool-call-started", callId: "s1", toolCall: { type: "shell", args: { command: "sleep 60" } } },
        { type: "shell-tool-call-delta", callId: "s1", modelCallId: "m1", stream: "stdout", content: "partial\n" },
        "hang",
      ],
    });
    await cur.prompt(id, "long work");
    await until(async () => {
      const calls = toolCalls(await cur.rows(id));
      return calls[0]?.state?.metadata?.output === "partial\n";
    }, () => "Shell output never streamed: " + cur.log(), 20000);

    await cur.interrupt(id);
    const rows = await cur.idles(id);
    assert.equal(idles(rows).at(-1).outcome, "interrupted");
    assert.ok(cur.cancels().length >= 1, "Cancel was never sent to Cursor SDK");
    assert.ok(texts(rows).join("").includes("Starting long command."));
    assertMatch(toolCalls(rows)[0], { state: { status: "error", error: { type: "aborted", message: "Stopped." } } });
  });

  test("an answer Cursor keeps repeating ends the turn as finished", { timeout: 60000 }, async () => {
    const id = nextSession();
    const pass = [{ type: "step-started" }, { type: "text-delta", text: "All done." }, { type: "step-completed" }];
    // Kuvo's cancel is what ends it: the run waits for one after its passes.
    cur.script("repeat yourself", { steps: [...pass, ...pass, ...pass, ...pass, "hang"] });
    const before = cur.cancels().length;
    await cur.prompt(id, "repeat yourself");
    const rows = await cur.idles(id);
    assert.equal(idles(rows).at(-1).outcome, "succeeded", JSON.stringify(idles(rows).at(-1)));
    assert.equal(texts(rows).join("").split("All done.").length - 1, 2, JSON.stringify(texts(rows)));
    assert.equal(cur.cancels().length, before + 1);
  });

  test("your instructions for every session go with a new conversation's first message", { timeout: 60000 }, async () => {
    const id = nextSession();
    const remove = yourInstructions(cur.home, "Answer in Turkish, always.");
    try {
      cur.script("yours first", { steps: [{ type: "text-delta", text: "Tamam." }] });
      await cur.prompt(id, "yours first");
      await cur.idles(id, 1);
      const told = cur.sent().filter((e) => e.text.includes("yours first")).at(-1)?.text;
      assert.ok(told?.includes(`${toldHeader}\nAnswer in Turkish, always.`), told);
    } finally {
      remove();
    }
  });

  test("instructions that no longer hold are named", { timeout: 60000 }, async () => {
    const id = nextSession();
    let turns = 0;
    const said = async (words, yours) => {
      const remove = yours && yourInstructions(cur.home, yours);
      try {
        cur.script(words, { steps: [{ type: "text-delta", text: "Done." }] });
        await cur.prompt(id, words);
        await cur.idles(id, ++turns);
      } finally {
        remove?.();
      }
      return cur.sent().filter((e) => e.text.includes(words)).at(-1).text;
    };
    await said("rules one", "Never push.\n\nAnswer in Turkish.");
    const less = await said("rules two", "Answer in Turkish.");
    assert.match(less, /no longer hold at all, each named by how it starts: [^\n]*“Never push\.”/);
    assert.ok(less.includes("Answer in Turkish.") && less.endsWith("rules two"), less);
    const none = await said("rules three");
    assert.match(none, /no longer hold at all, each named by how it starts: [^\n]*Answer in Turkish\.”/);
    assert.ok(!(await said("rules four")).includes("no longer hold"));
  });

  test("model switch sends the newly selected model and its effort parameter on the next turn", { timeout: 60000 }, async () => {
    const id = nextSession();
    // Seed catalog via API key sign-in or warm first turn so effort parameters are known.
    cur.script("turn one model", { steps: [{ type: "text-delta", text: "One." }] });
    cur.script("turn two model", { steps: [{ type: "text-delta", text: "Two." }] });

    await cur.prompt(id, "turn one model");
    await cur.idles(id, 1);

    const switched = await request(
      cur.listener,
      "POST",
      `${cur.route(id)}/model`,
      { model: { providerID: CURSOR_PROVIDER, id: "cursor-fast", variant: "medium" } },
      headers,
    );
    assert.equal(switched.status, 200, switched.text);

    await cur.prompt(id, "turn two model");
    await cur.idles(id, 2);

    const sent = cur.sent().filter((e) => e.text.includes("turn two model")).at(-1);
    assert.ok(sent, "Second turn was not sent");
    assert.equal(sent.model?.id, "cursor-fast");
    assert.equal(sent.model?.params?.[0]?.value, "medium");
  });

  test("asks: kuvo/sessions/:id/asks routes through Agents without starting OpenCode, and Ask First enables sandbox + one-time notice", { timeout: 60000 }, async () => {
    const id = nextSession(true);
    // Querying asks and opening the asks event stream on a Cursor session succeeds without OpenCode.
    const asks = await sessionAsks(cur.listener, id);
    assert.deepEqual(asks, []);
    const line = await openLine(cur.listener, "", `kuvo/sessions/${id}/asks/events`, headers, 20000);
    assert.equal(line.status, 200);
    const firstFrame = (await line.frames().next()).value;
    assert.deepEqual(firstFrame.asks, []);
    line.close();

    // Two turns in Ask First emit the notice once and pass autoReview=true, sandbox=true, mode="agent".
    cur.script("ask first 1", { steps: [{ type: "text-delta", text: "First." }] });
    cur.script("ask first 2", { steps: [{ type: "text-delta", text: "Second." }] });
    await cur.prompt(id, "ask first 1");
    await cur.idles(id, 1);
    await cur.prompt(id, "ask first 2");
    const rows = await cur.idles(id, 2);

    const notices = rows.filter((r) => r.type === "synthetic").map((r) => r.text);
    assert.equal(notices.length, 1, JSON.stringify(notices));
    assert.match(notices[0], /^Grok Build can't stop to ask you before it acts here/);
    const sent = cur.sent().filter((e) => e.text.includes("ask first 1")).at(-1);
    assert.equal(sent.mode, "agent");
    assert.equal(sent.autoReview, true);
    assert.equal(sent.sandbox, true);
  });

  test("compact is refused and usage limit preserves resetsAt", { timeout: 60000 }, async () => {
    const id = nextSession();
    cur.script("limit check", {
      steps: [],
      result: { status: "error", error: { code: "resource_exhausted", message: "Usage limit reached. Try again in 2 hours." } },
    });
    await cur.prompt(id, "limit check");
    const rows = await cur.idles(id, 1);
    const idle = idles(rows).at(-1);
    assert.equal(idle.outcome, "failed");
    assert.equal(idle.error.type, "limit");
    assert.equal(idle.error.limit.scope, "provider");
    assert.ok(idle.error.limit.resetsAt > Date.now() + 6_000_000);

    const compact = await request(cur.listener, "POST", `${cur.route(id)}/compact`, {}, headers);
    assert.equal(compact.status, 400, compact.text);
    assert.match(compact.text, /Grok Build can't summarize on request/);
  });

  test("usage is counted once in Insights for a Cursor turn", {
    timeout: 60000,
  }, async () => {
    const id = nextSession();
    const beforeSum = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1", undefined, headers);
    assert.equal(beforeSum.status, 200, beforeSum.text);
    const before = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", undefined, headers);
    assert.equal(before.status, 200, before.text);
    const beforeCalls = before.json.data?.totals?.calls ?? 0;
    const beforeSessions = before.json.data?.totals?.sessions ?? 0;

    cur.script("usage counted once", {
      steps: [
        { type: "text-delta", text: "Counted once." },
        { type: "turn-ended", usage: { inputTokens: 100, outputTokens: 20, reasoningTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0 } },
      ],
      result: { status: "finished" },
    });
    await cur.prompt(id, "usage counted once");
    await cur.idles(id, 1);

    // Insights records the Cursor turn once without double-counting transcript tokens (Cursor API history owns billing tokens).
    await until(async () => {
      const sum = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1", undefined, headers);
      if (sum.status !== 200) return false;
      const full = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", undefined, headers);
      return full.status === 200 && (full.json.data?.totals?.calls ?? 0) >= beforeCalls + 1;
    }, () => "Cursor turn did not appear in Insights", 20000);
    const full = await request(cur.listener, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", undefined, headers);
    assert.equal(full.status, 200, full.text);
    assert.equal(full.json.data.totals.calls, beforeCalls + 1, JSON.stringify(full.json.data.totals));
    assert.equal(full.json.data.totals.sessions, beforeSessions + 1, JSON.stringify(full.json.data.totals));
    assert.equal(full.json.data.totals.tokens, null, "Cursor transcript tokens should not be double-counted");
    const cursorRow = full.json.data.providers.find((p) => p.provider === CURSOR_PROVIDER);
    assert.ok(cursorRow, JSON.stringify(full.json.data.providers));
    assert.equal(cursorRow.calls, beforeCalls + 1);
    assert.equal(cursorRow.tokens, null);
  });
});

// A real keeper, two releases, and a single held SDK worker. The external SDK is scripted:
// the runner opens an absolute gate path outside the SDK's control directory after switching.
test("a Cursor turn held on an absolute gate finishes once across a resident replacement", { timeout: 90000 }, async () => {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  const residents = [];
  let keeper, control;
  try {
    privateHome(home);
    const base = isolatedEnv(root);
    const sdk = path.join(root, "cursor-control");
    const gate = path.join(root, "gate-cursor");
    const session = "ses_cursor_kept";
    const route = `kuvo/agents/api/session/${session}`;
    const env = { ...base, KUVO_CURSOR_BUN: resolveCursorBun(path.join(root, "bin")), KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_TEST_PRICE_FEEDS: "off" };
    writeStandInCursorSdk(home, sdk);
    // Seed the previous release and the unversioned layout through beta.55 so neither fetches packages.
    writeStandInCursorSdk(home, sdk, { sdkVersion: "1.5.3" });
    writeStandInCursorSdk(home, sdk, { typescript: true });
    seedCursorAuth(home);
    seedCursorSession(home, session);
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    write(path.join(sdk, "cursor-script.json"), JSON.stringify({ "wait for update": { steps: [
      { type: "text-delta", text: "Before the switch. " }, { until: gate },
      { type: "text-delta", text: "After the switch." },
    ] } }));
    const releases = twoReleases(binary, home, env, relay);
    control = releases.control;
    await control(["select", releases.old]);
    keeper = boxCommand(binary, home, env, relay, ["keep"]);
    const first = await keptListener(home, keeper);
    residents.push(first.pid);
    const prompt = await request(first, "POST", route + "/prompt", { id: "msg_cursor_kept", text: "wait for update" }, headers);
    assert.equal(prompt.status, 200, prompt.text);
    let before;
    await until(async () => {
      before = await transcript(first, route);
      return texts(before).join("") === "Before the switch. ";
    }, () => `Cursor never began its turn: ${JSON.stringify(before?.slice(-3))}\n${keeper.log()}`);
    const held = () => holderRecords(home).find(record => record.meta?.provider === CURSOR_PROVIDER && record.meta?.session === session);
    const initial = await until(held, "Cursor never recorded its holder.");
    assert.equal(Object.values(initial.meta.turns)[0]?.turn, "msg_cursor_kept");
    await control(["select", releases.next]);
    const second = await keptListener(home, keeper, first.pid);
    residents.push(second.pid);
    const adopted = await until(() => {
      const record = held();
      return record?.generation > initial.generation && record;
    }, "The replacement did not adopt Cursor's holder.");
    assert.deepEqual([adopted.pid, adopted.child], [initial.pid, initial.child]);
    write(gate, "go");
    let last;
    const rows = await until(async () => {
      last = await transcript(second, route);
      return last.at(-1)?.outcome === "succeeded" && last;
    }, () => `Cursor never completed after its gate opened: ${JSON.stringify(last?.slice(-3))}\n${keeper.log()}`, 15000);
    assert.equal(texts(rows).join(""), "Before the switch. After the switch.");
    assert.deepEqual(rows.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded"]);
    const heard = fs.readFileSync(path.join(sdk, "cursor-heard.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
    assert.equal(heard.filter(row => row.op === "send").length, 1);
  } finally {
    if (keeper && control) await control(["off"]);
    await keeper?.stop();
    await stopPids(residents);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

// Fault the save after the real adapter requested a native agent but before the first prompt.
// Unix directory modes keep the native record readable but prevent publishing its replacement.
test("Cursor does not send a prompt when its native conversation ID cannot be saved", {
  timeout: 60000,
  skip: process.platform === "win32" || process.getuid?.() === 0
    ? "The Rust adapter's Unix read-only-folder fault requires an unprivileged process." : false,
}, async (t) => {
  const cur = await scriptedCursor();
  const id = "ses_save_failure";
  const folder = path.join(cur.home, "agents/sessions", id);
  cur.seed(id, { state: { cursorAskNoted: true } });
  cur.go("hold-create");
  t.after(async () => {
    fs.chmodSync(folder, 0o700);
    await cur.close();
  });
  await cur.start();

  // Follow the user's turn so that assertions run after it has ended.
  const { feedOf } = await import("./agent-feed.mjs");
  const feed = await feedOf(cur.listener, id);
  try {
    await cur.prompt(id, "A native agent must be saved first.");
    await until(() => cur.heard().some(e => e.op === "create"), "the adapter's native create");
    fs.chmodSync(folder, 0o500);
    cur.go("finish-create");
    const ended = await feed.next(e => /^session\.execution\.(failed|interrupted|succeeded)$/.test(e.type), "the refused turn");
    assert.deepEqual(cur.sent(), [], "Cursor ran a prompt without a saved conversation ID");
    assert.equal(ended.type, "session.execution.failed");
    assert.match(ended.data.error.message, /agent\.json/);
  } finally {
    feed.close();
  }
});

// Its SDK starts the programs it's given with a run. Where they may not connect to the box (a team's
// own rules can put them in a sandbox), the conversation says so, once, and goes on without them.
test("Cursor reaches Kuvo's tools through a program it starts, and says when it can't", {
  timeout: 120000,
  skip: process.platform === "win32" || process.getuid?.() === 0 ? "A folder closed to its own user needs an unprivileged Unix process." : false,
}, async (t) => {
  const cur = await scriptedCursor({ released: true });
  const closed = path.join(cur.control, "cursor-fenced");
  t.after(async () => {
    if (fs.existsSync(closed)) fs.chmodSync(closed, 0o700);
    await cur.close();
  });
  const long = { steps: [{ type: "text-delta", text: "Done." }, { wait: 10500 }], result: { status: "finished" } };
  cur.script("go", long);
  for (const id of ["ses_reaches", "ses_fenced"]) cur.seed(id, { state: { cursorAskNoted: true } });
  await cur.start();
  const notices = async (id) => (await cur.rows(id)).filter((row) => row.type === "synthetic").map((row) => row.text);
  const listed = () => cur.heard().filter((line) => line.op === "server" && line.name === "kuvo").at(-1);

  await cur.prompt("ses_reaches", "go");
  await cur.idles("ses_reaches");
  assert.ok(listed().tools.includes("find_tools"), JSON.stringify(listed()));
  assert.deepEqual(await notices("ses_reaches"), []);
  assert.equal(readJSON(path.join(cur.home, "run/agents/relay.json")).port, undefined, "no port is opened for it");

  fs.mkdirSync(closed);
  fs.chmodSync(closed, 0);
  // A quick answer after a slow start says nothing about them yet: they start with the message.
  cur.script("Hello.", { steps: [{ type: "text-delta", text: "Hi." }, { wait: 1500 }], result: { status: "finished" } });
  cur.go("models-slow");
  await cur.prompt("ses_fenced", "Hello.");
  await cur.idles("ses_fenced");
  assert.deepEqual(await notices("ses_fenced"), []);
  fs.rmSync(path.join(cur.control, "models-slow"));
  await cur.prompt("ses_fenced", "go");
  await cur.idles("ses_fenced", 2);
  assert.equal((await notices("ses_fenced")).length, 1);
  await cur.prompt("ses_fenced", "go again");
  const rows = await cur.idles("ses_fenced", 3);
  assert.deepEqual(rows.filter((row) => row.type === "idle").map((row) => row.outcome), ["succeeded", "succeeded", "succeeded"]);
  const said = await notices("ses_fenced");
  assert.equal(said.length, 1, JSON.stringify(said));
  assert.match(said[0], /^Grok Build couldn't reach Kuvo's tools or your MCP servers, so it worked without them\./);
});
