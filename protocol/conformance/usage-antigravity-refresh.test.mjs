// Antigravity's ↻ between its runs (#5305): agy's quota server runs only while it has a
// conversation open, so a ↻ with agy idle opens one, sends it nothing, reads the quota from agy's
// own server, then closes it and removes it, leaving nothing in agy's list. While it reads the
// card says so; a read that fails keeps the last reading and its time, never a blank or a 0.
//
// Real: the resident, its usage reader, Antigravity's adapter and the holder that runs agy.
// Stand-ins: agy (`acp.mjs`, which keeps a conversation and brings up its quota server as agy
// does), its quota server (as agy 1.5.27 answered on the Mac mini) and Google's cloud, which must
// hear nothing.
import assert from "node:assert/strict";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { after, before, test } from "node:test";
import { request, until } from "./adapter.mjs";
import { headers } from "./claude.mjs";
import { scriptedAcp } from "./acp.mjs";

const base = "kuvo/agents/api/kuvo/limits";
let box, quota, cloud;
const methods = [], cloudCalls = [];
let remaining = 0.25;
const listen = server => new Promise(resolve => server.listen(0, "127.0.0.1", resolve));

before(async () => {
  const iso = at => new Date(at).toISOString();
  quota = createServer((req, res) => {
    const method = req.url.split("/").at(-1);
    methods.push(method);
    const groups = [
      { displayName: "Gemini Models", description: "Models within this group: ACP Test",
        buckets: [{ bucketId: "gemini-weekly", window: "weekly", remainingFraction: remaining, resetTime: iso(Date.now() + 3 * 86_400_000) },
                  { bucketId: "gemini-5h", window: "5h", remainingFraction: 1, resetTime: iso(Date.now() + 5 * 3_600_000) }] },
      { displayName: "Claude and GPT models", description: "Models within this group: Claude Fixture",
        buckets: [{ bucketId: "3p-weekly", window: "weekly", remainingFraction: 1, resetTime: iso(Date.now() + 6 * 86_400_000) },
                  { bucketId: "3p-5h", window: "5h", remainingFraction: 1, resetTime: iso(Date.now() + 5 * 3_600_000) }] },
    ];
    const answer = method === "RetrieveUserQuotaSummary" ? { response: { groups } }
      : method === "GetUserStatus" ? { userStatus: { userTier: { name: "Google AI Pro" }, cascadeModelConfigData: { clientModelConfigs: [{ label: "ACP Test (High)", modelId: "acp-test-high" }] } } } : {};
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify(answer));
  });
  cloud = createServer((req, res) => { cloudCalls.push(req.url); res.writeHead(500); res.end("{}"); });
  await listen(quota);
  await listen(cloud);
  box = await scriptedAcp({ names: ["agy"], grok: false, env: root => ({
    KUVO_TEST_ANTIGRAVITY_LIMITS: "1",
    KUVO_TEST_AG_PROC_ROOT: path.join(root, "fixture-proc"),
    KUVO_TEST_USAGE_BASE: `http://127.0.0.1:${cloud.address().port}/`,
    KUVO_TEST_AGY_QUOTA_PORT: String(quota.address().port),
  }) });
  fs.mkdirSync(path.join(box.root, "fixture-proc"), { recursive: true });
  await box.start();
});
after(async () => {
  await box?.close();
  for (const server of [quota, cloud]) { server?.close(); server?.closeAllConnections(); }
});

const limits = async () => {
  const answer = await request(box.listener, "GET", base, undefined, headers, 20000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.data;
};
const row = data => data.rows.find(r => r.provider === "antigravity");
const gemini = r => r?.windows?.find(w => w.id === "gemini-weekly");
const acp = () => path.join(box.home, "agents", "antigravity", "profile", "antigravity-acp");
const kept = folder => fs.existsSync(path.join(acp(), folder)) ? fs.readdirSync(path.join(acp(), folder)) : [];

test("a ↻ with agy idle reads its quota through agy, sends it nothing, and leaves nothing behind", { timeout: 120000 }, async () => {
  // agy idle: nothing to read, and nothing drawn as if it were known.
  const idle = row(await limits());
  assert.equal(gemini(idle), undefined, JSON.stringify(idle));
  assert.deepEqual(box.started("agy"), [], "agy isn't started for a passive read");
  // The ↻, held as agy opens its conversation: the box says it's still reading.
  box.go("hold-session-new");
  const pressed = await request(box.listener, "POST", `${base}/refresh`, {}, headers, 20000);
  assert.equal(pressed.status, 200, pressed.text);
  assert.equal(pressed.json.data.refreshPending, true, "The card says it's reading");
  assert.equal(gemini(row(pressed.json.data)), undefined, "No 0 while it reads");
  box.go("finish-session-new");
  const read = await until(async () => { const data = await limits(); return !data.refreshPending && gemini(row(data)) && data; },
    () => `It never read Antigravity.\n${box.log()}`, 60000, 100);
  const fresh = row(read);
  assert.equal(gemini(fresh).used, 0.75);
  assert.equal(fresh.usage.meters.find(m => m.window === "gemini-weekly").state, "fresh");
  assert.ok(methods.includes("RetrieveUserQuotaSummary") && methods.includes("GetUserStatus"), methods.join());
  // One conversation opened and closed, nothing sent to it, agy gone, and nothing of it left.
  assert.equal(box.sent("session/new").length, 1);
  assert.equal(box.sent("session/close").length, 1);
  assert.deepEqual(box.sent("session/prompt"), []);
  await until(() => box.started("agy").every(line => { try { process.kill(line.pid, 0); return false; } catch { return true; } }),
    "agy was left running", 20000, 100);
  assert.deepEqual(kept("conversations"), []);
  assert.deepEqual(kept("brain"), []);
  assert.deepEqual(fs.readdirSync(path.join(box.root, "fixture-proc")), [], "agy's quota server went with it");
  assert.deepEqual(cloudCalls, [], "Nothing went to Google's cloud");

  // A ↻ whose read fails keeps the last reading and its time.
  const readAt = gemini(fresh).read;
  box.go("agy-open-fails");
  remaining = 0.5;
  const again = await request(box.listener, "POST", `${base}/refresh`, {}, headers, 20000);
  assert.equal(again.status, 200, again.text);
  const after = await until(async () => { const data = await limits(); return !data.refreshPending && data; },
    () => `The second ↻ never ended.\n${box.log()}`, 60000, 100);
  const last = row(after);
  assert.equal(gemini(last).used, 0.75, JSON.stringify(last.windows));
  assert.equal(gemini(last).read, readAt);
  assert.equal(last.card.updated?.[0]?.at ?? last.card.asOf?.[0]?.at, readAt, JSON.stringify(last.card));
  assert.deepEqual(kept("conversations"), []);
  assert.deepEqual(cloudCalls, []);
});
