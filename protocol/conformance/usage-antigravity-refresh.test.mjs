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

// #5778: Kuvo never sends an Antigravity sign-in anywhere, nor renews one. An account signed in on
// Google's earlier agent (only its token file) is read like agy's: from its own local server while
// it runs. Every request the box makes goes through a recording proxy, and Google's cloud API is a
// stand-in that records what reaches it: neither may hear of Antigravity, nor see the token.
test("an account signed in on the earlier agent is read only from its own local server, never from Google", { timeout: 120000 }, async () => {
  const token = "fixture-earlier-agent-token";
  const proxied = [], cloudHeard = [], quotaHeard = [];
  const proxy = createServer((req, res) => { proxied.push(req.url); res.writeHead(502); res.end(); });
  proxy.on("connect", (req, socket) => { proxied.push(req.url); socket.end("HTTP/1.1 502 Bad Gateway\r\n\r\n"); });
  const cloudStandIn = createServer((req, res) => {
    let body = ""; req.on("data", chunk => body += chunk);
    req.on("end", () => { cloudHeard.push({ url: req.url, auth: req.headers.authorization, body }); res.writeHead(500); res.end("{}"); });
  });
  const local = createServer((req, res) => {
    quotaHeard.push(JSON.stringify({ url: req.url, headers: req.headers }));
    const method = req.url.split("/").at(-1);
    const iso = at => new Date(at).toISOString();
    const answer = method === "RetrieveUserQuotaSummary" ? { response: { groups: [
      { displayName: "Gemini Models", description: "Models within this group: ACP Test", buckets: [
        { bucketId: "gemini-weekly", window: "weekly", remainingFraction: 0.4, resetTime: iso(Date.now() + 3 * 86_400_000) },
        { bucketId: "gemini-5h", window: "5h", remainingFraction: 0.9, resetTime: iso(Date.now() + 3_600_000) }] },
      { displayName: "Claude and GPT models", description: "Models within this group: Claude Fixture", buckets: [
        { bucketId: "3p-weekly", window: "weekly", remainingFraction: 1, resetTime: iso(Date.now() + 6 * 86_400_000) },
        { bucketId: "3p-5h", window: "5h", remainingFraction: 1, resetTime: iso(Date.now() + 3_600_000) }] }] } }
      : method === "GetUserStatus" ? { userStatus: { userTier: { name: "Google AI Pro" } } } : {};
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify(answer));
  });
  for (const server of [proxy, cloudStandIn, local]) await listen(server);
  const earlier = await scriptedAcp({ names: ["agy"], grok: false, agy: false, env: root => ({
    KUVO_TEST_ANTIGRAVITY_LIMITS: "1",
    KUVO_TEST_AG_PROC_ROOT: path.join(root, "fixture-proc"),
    KUVO_TEST_USAGE_BASE: `http://127.0.0.1:${cloudStandIn.address().port}/`,
    HTTPS_PROXY: `http://127.0.0.1:${proxy.address().port}`, HTTP_PROXY: `http://127.0.0.1:${proxy.address().port}`,
    ALL_PROXY: `http://127.0.0.1:${proxy.address().port}`, NO_PROXY: "127.0.0.1,localhost,::1",
  }) });
  try {
    const profile = path.join(earlier.home, "agents", "antigravity", "profile");
    fs.mkdirSync(path.join(earlier.root, "fixture-proc"), { recursive: true });
    fs.mkdirSync(path.join(profile, "antigravity-acp"), { recursive: true });
    fs.writeFileSync(path.join(profile, "antigravity-acp", "acp_token.json"), JSON.stringify({ access_token: token, refresh_token: token + "-refresh", expires_at: Math.floor(Date.now() / 1000) - 60 }));
    await earlier.start();
    const read = async () => {
      const pressed = await request(earlier.listener, "POST", `${base}/refresh`, {}, headers, 20000);
      assert.equal(pressed.status, 200, pressed.text);
      return until(async () => {
        const answer = await request(earlier.listener, "GET", base, undefined, headers, 20000);
        return !answer.json.data.refreshPending && answer.json.data;
      }, () => `It never settled.\n${earlier.log()}`, 60000, 100);
    };
    // Not running: nothing to read, and nothing asked of anyone else (its token expired, too).
    const idle = row(await read());
    assert.equal(idle?.problem?.reason, "no-source", JSON.stringify(idle));
    // Running: its own local server, found as /proc shows it, answers.
    const proc = path.join(earlier.root, "fixture-proc", "777");
    fs.mkdirSync(path.join(proc, "fd"), { recursive: true });
    fs.mkdirSync(path.join(proc, "net"), { recursive: true });
    fs.writeFileSync(path.join(proc, "cmdline"), "/bin/language_server\0--csrf_token\0fixture-csrf\0");
    fs.writeFileSync(path.join(proc, "environ"), `GEMINI_HOME=${profile}\0`);
    fs.symlinkSync("socket:[777]", path.join(proc, "fd", "5"));
    fs.writeFileSync(path.join(proc, "net", "tcp"), "sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n0: 0100007F:" + local.address().port.toString(16).padStart(4, "0") + " 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 777\n");
    const running = row(await read());
    assert.equal(gemini(running)?.used, 0.6, JSON.stringify(running));
    assert.equal(running.problem, undefined);
    // Nothing of Antigravity reached Google, its cloud stand-in or anything else, and its token
    // went nowhere, its local server included.
    assert.deepEqual(proxied.filter(url => /google/i.test(url)), [], proxied.join("\n"));
    assert.deepEqual(cloudHeard.filter(heard => heard.url.includes("antigravity") || JSON.stringify(heard).includes(token)), [], JSON.stringify(cloudHeard));
    assert.ok(!quotaHeard.some(heard => heard.includes(token)), "The token went to its local server");
    assert.ok(!proxied.some(url => url.includes(token)));
  } finally {
    await earlier.close();
    for (const server of [proxy, cloudStandIn, local]) { server.close(); server.closeAllConnections(); }
  }
});
