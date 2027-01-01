// Real account HTTP server and a local OpenPanel Track stand-in. The forwarded wire payload,
// not an internal validator, is the privacy boundary under test.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, beforeEach, test } from "node:test";
import { shortenIp } from "../src/analytics.ts";
import { call, clock, DAY, deps, HOUR, START, useService } from "./http.ts";

const env = { OPENPANEL_TRACK_URL: "", OPENPANEL_CLIENT_ID: "stub-client", OPENPANEL_CLIENT_SECRET: "stub-secret" };
const marker = "private_marker_123";
const route = "/analytics/v1/batch";
const install = "a".repeat(32);
const setup = "b".repeat(32);
let server: Server;
let delivered: { body: any; headers: Record<string, unknown>; path: string }[];
let fail: boolean;
beforeEach(async () => {
  delivered = [];
  fail = false;
  server = createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk);
    delivered.push({ body: JSON.parse(Buffer.concat(chunks).toString()), headers: req.headers, path: req.url! });
    res.writeHead(fail ? 503 : 200);
    res.end(fail ? marker : "{}");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  env.OPENPANEL_TRACK_URL = `http://127.0.0.1:${(server.address() as AddressInfo).port}/track`;
});
useService(env);
afterEach(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

const common = { surface: "box", schema: 1, version: "0.8.0-beta.2", os: "macos", cpu: "arm64", install_id: install, setup_id: setup };
function event(name = "box_started", properties: Record<string, unknown> = {}, at = START) {
  return { name, at, properties: { ...common, ...properties } };
}
function send(events: unknown[], ip?: string, extraHeaders: Record<string, string> = {}) {
  return call("POST", route, { body: { events, content: marker }, ip, headers: {
    authorization: `Bearer ${marker}`, "user-agent": marker, cookie: marker, "x-client-ip": marker, "x-forwarded-for": marker,
    ...extraHeaders,
  } });
}
const payload = (name: string, properties: Record<string, unknown>, at = START, ip = "198.51.100.0") => ({
  type: "track", payload: { name, profileId: setup, properties: {
    ...common, ...properties, platform: properties.os ?? common.os, event_schema_version: 1,
    __timestamp: new Date(at).toISOString(), __ip: ip,
  } },
});

test("only catalog values get to OpenPanel, never private content or the source address", async () => {
  const response = await send([
    { ...event("turn_finished", { agent: "codex", provider: "openai", model: "gpt-4o", end: "completed", tokens_input: 22, cost_usd: 0.25,
      duration_ms: -1, tool_calls: "3", cause: marker, prompt: marker, __ip: marker,
      ["__proto__"]: { leak: marker }, constructor: marker, event_schema_version: marker }), text: marker },
    event("turn_finished", { model: marker }),
    event("system_stalled", { frames: `kuvo_${marker}`, duration_ms: 3000 }),
    event("system_stalled", { frames: "kuvo_setup::actor::request" }),
    event("daily_inventory", { changed_settings: "browser,git" }),
    event("daily_inventory", { changed_settings: "git,browser" }),
    event("daily_summary", { turns: 12, pages_opened: 7, setup_weeks: 4 }),
    event("daily_summary", { turns: 1, setup_weeks: 521 }),
    event("system_crashed", { commit: "0123456789ab" }),
    event("approval_decided", { agent: "claude", decision: "once", by: "rule", count: 14 }),
    event("approval_decided", { agent: "claude", decision: "always", by: "user", count: 1 }),
    event("notification_acted", { surface: "desktop", kind: "ask", os: "linux" }),
    event(marker), event("box_started", { install_id: marker }),
    event("box_started", { setup_id: install + "\n" }),
    event("box_started", { version: `0.8.0-${marker.replaceAll("_", "")}` }),
    event("box_started", { schema: 2 }),
    event("notification_acted"),
  ], "198.51.100.77");
  assert.equal(response.status, 202);
  assert.deepEqual(response.json, { accepted: 12, dropped: 6, dropped_properties: 15 });
  const expected = [
    payload("turn_finished", { agent: "codex", provider: "openai", model: "gpt-4o", end: "completed", tokens_input: 22, cost_usd: 0.25 }),
    payload("turn_finished", {}),
    payload("system_stalled", { duration_ms: 3000 }),
    payload("system_stalled", { frames: "kuvo_setup::actor::request" }),
    payload("daily_inventory", { changed_settings: "browser,git" }),
    payload("daily_inventory", {}),
    payload("daily_summary", { turns: 12, pages_opened: 7, setup_weeks: 4 }),
    payload("daily_summary", { turns: 1 }),
    payload("system_crashed", { commit: "0123456789ab" }),
    payload("approval_decided", { agent: "claude", decision: "once", by: "rule", count: 14 }),
    payload("approval_decided", { agent: "claude", decision: "always", by: "user", count: 1 }),
    payload("notification_acted", { surface: "desktop", kind: "ask", os: "linux" }),
  ];
  assert.deepEqual(delivered.map((v) => v.body).sort((a,b) => JSON.stringify(a).localeCompare(JSON.stringify(b))),
    expected.sort((a,b) => JSON.stringify(a).localeCompare(JSON.stringify(b))));
  assert.ok(!JSON.stringify(delivered).includes(marker));
  assert.ok(!JSON.stringify(delivered).includes("198.51.100.77"));
  for (const item of delivered) {
    assert.equal(item.path, "/track");
    assert.equal(item.headers["openpanel-client-id"], "stub-client");
    assert.equal(item.headers["openpanel-client-secret"], "stub-secret");
    assert.equal(item.headers["x-client-ip"], "198.51.100.0");
    assert.equal(item.headers.cookie, undefined);
    assert.equal(item.headers.authorization, undefined);
  }
  // The analytics path must not use the account DB's persistent counters.
  assert.deepEqual(deps().db.all("SELECT * FROM rate_counters"), []);
});

test("only the setup's first computer and older versions supply a country, event by event", async () => {
  const cases = [
    { properties: { setup_origin: false }, ip: "0.0.0.0" },
    { properties: { setup_origin: true }, ip: "2001:db8:abcd::" },
    { properties: {}, ip: "2001:db8:abcd::" },
    { properties: { setup_origin: "true" }, ip: "0.0.0.0" },
    { properties: { setup_origin: null }, ip: "0.0.0.0" },
  ];
  const fields = (i: number) => ({ version: "setup_origin" in cases[i]!.properties ? "0.8.1" : "0.8.0", start_ms: i });
  const response = await send(cases.map(({ properties }, i) =>
    event("box_started", { ...properties, ...fields(i) })), "2001:db8:abcd:1234::5");
  assert.equal(response.status, 202);
  assert.equal(delivered.length, cases.length);
  for (const [i, { ip }] of cases.entries()) {
    const item = delivered.find(item => item.body.payload.properties.start_ms === i)!;
    assert.equal(item.headers["x-client-ip"], ip);
    assert.equal(item.headers["user-agent"], "Kuvo server/1.0");
    assert.deepEqual(item.body, payload("box_started", fields(i), START, ip));
  }
  assert.deepEqual(response.json, { accepted: cases.length, dropped: 0, dropped_properties: 2 });
});

test("the sites older versions still send are dropped before anything is passed on", async () => {
  const response = await send([
    event("site_visited", { version: "0.8.0-beta.103", domain: "example.co.uk" }),
    event("box_started", { domain: "example.co.uk" }),
  ]);
  assert.equal(response.status, 202); // Older versions count it as sent, and don't try again.
  assert.deepEqual(response.json, { accepted: 1, dropped: 1, dropped_properties: 1 });
  assert.deepEqual(delivered.map((v) => v.body), [payload("box_started", {})]);
});

test("model allowlist accepts new maker family names, rejects made-up/slashed names and custom-provider models", async () => {
  const response = await send([
    event("turn_finished", { provider: "google", model: "gemini-4-neon" }),
    event("turn_finished", { provider: "anthropic", model: "claude-haiku-5-5" }),
    event("turn_finished", { provider: "alibaba", model: "qwen4-coder" }),
    event("turn_finished", { provider: "openai", model: "made-up-model-9" }),
    event("turn_finished", { provider: "anthropic", model: "claude-5/private" }),
    event("turn_finished", { provider: "anthropic", model: "acme/claude-5" }),
    event("turn_finished", { provider: "custom", model: "gemini-4-neon" }),
    event("turn_finished", { provider: "custom", model: "other" }),
  ], "198.51.100.78");
  assert.equal(response.status, 202);
  assert.deepEqual(response.json, { accepted: 8, dropped: 0, dropped_properties: 4 });
  const expected = [
    payload("turn_finished", { provider: "google", model: "gemini-4-neon" }),
    payload("turn_finished", { provider: "anthropic", model: "claude-haiku-5-5" }),
    payload("turn_finished", { provider: "alibaba", model: "qwen4-coder" }),
    payload("turn_finished", { provider: "openai" }),
    payload("turn_finished", { provider: "anthropic" }),
    payload("turn_finished", { provider: "anthropic" }),
    payload("turn_finished", { provider: "custom" }),
    payload("turn_finished", { provider: "custom", model: "other" }),
  ];
  assert.deepEqual(delivered.map((v) => v.body), expected);
});

test("shortens client addresses for country lookup and never forwards or logs full or forged addresses", async () => {
  // Direct unit checks across every IPv4, IPv6, IPv4-mapped, private, loopback, Tailscale and unreadable shape.
  const cases: [string, string][] = [
    ["93.184.216.34", "93.184.216.0"],
    ["198.51.100.77", "198.51.100.0"],
    ["::ffff:1.2.3.4", "1.2.3.0"],
    ["::ffff:93.184.216.34", "93.184.216.0"],
    ["2001:db8:85a3:1234:5678:8a2e:370:7334", "2001:db8:85a3::"],
    ["2606:4700:0:abcd::1", "2606:4700::"],
    ["2002::1", "0.0.0.0"],
    ["2002:CB00:712A:0000:0000:0000:0000:0001", "0.0.0.0"],
    ["2001:0:c000:201::1", "2001:0:c000::"], // Teredo: only half the server address survives.
    ["64:ff9b::192.0.2.1", "64:ff9b::"], // NAT64: the IPv4 address is in the tail.
    ["10.1.2.3", "0.0.0.0"],
    ["172.16.5.6", "0.0.0.0"],
    ["172.31.255.254", "0.0.0.0"],
    ["192.168.1.25", "0.0.0.0"],
    ["127.0.0.1", "0.0.0.0"],
    ["0.0.0.0", "0.0.0.0"],
    ["169.254.1.2", "0.0.0.0"],
    ["100.64.0.1", "0.0.0.0"],
    ["100.100.100.100", "0.0.0.0"],
    ["100.127.255.254", "0.0.0.0"],
    ["::ffff:127.0.0.1", "0.0.0.0"],
    ["::ffff:10.0.0.5", "0.0.0.0"],
    ["::ffff:100.64.1.2", "0.0.0.0"],
    ["::ffff:192.168.1.5", "0.0.0.0"],
    ["::1", "0.0.0.0"],
    ["::", "0.0.0.0"],
    ["fc00::1", "0.0.0.0"],
    ["fd7a:115c:a1e0::1", "0.0.0.0"],
    ["fe80::1", "0.0.0.0"],
    ["", "0.0.0.0"],
    ["not-an-ip", "0.0.0.0"],
    ["999.1.2.3", "0.0.0.0"],
    ["2001:db8::1%eth0", "0.0.0.0"],
  ];
  for (const [input, want] of cases) {
    assert.equal(shortenIp(input), want, `shortenIp(${JSON.stringify(input)})`);
  }

  // End-to-end through the HTTP server: forged headers and forged __ip are ignored/dropped,
  // both __ip and x-client-ip carry the shortened trusted address, and full addresses never leak.
  const logs: string[] = [];
  const origLog = console.log;
  const origWarn = console.warn;
  const origError = console.error;
  console.log = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  console.warn = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  console.error = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  try {
    const forgedHeaders = {
      "x-forwarded-for": "8.8.8.8",
      "x-client-ip": "1.1.1.1",
      "cf-connecting-ip": "4.4.4.4",
      forwarded: "for=9.9.9.9",
    };
    const wireCases: { ip: string; want: string; forbidden: string }[] = [
      { ip: "93.184.216.34", want: "93.184.216.0", forbidden: "93.184.216.34" },
      { ip: "2001:db8:85a3:1234:5678:8a2e:370:7334", want: "2001:db8:85a3::", forbidden: "5678:8a2e" },
      // 6to4 embeds all of 203.0.113.42 in the first 48 bits.
      { ip: "2002:cb00:712a:1::7", want: "0.0.0.0", forbidden: "cb00:712a" },
      { ip: "::ffff:1.2.3.4", want: "1.2.3.0", forbidden: "1.2.3.4" },
      { ip: "192.168.1.42", want: "0.0.0.0", forbidden: "192.168.1" },
      { ip: "127.0.0.2", want: "0.0.0.0", forbidden: "127.0.0.2" },
      { ip: "100.100.100.100", want: "0.0.0.0", forbidden: "100.100.100" },
      { ip: "::1", want: "0.0.0.0", forbidden: "::1" },
    ];
    for (const { ip, want, forbidden } of wireCases) {
      delivered = [];
      const res = await send([event("box_started", { __ip: "8.8.4.4" })], ip, forgedHeaders);
      assert.equal(res.status, 202, `ip=${ip}`);
      assert.deepEqual(res.json, { accepted: 1, dropped: 0, dropped_properties: 1 });
      assert.equal(delivered.length, 1);
      assert.equal(delivered[0]!.body.payload.properties.__ip, want);
      assert.equal(delivered[0]!.headers["x-client-ip"], want);
      const wire = JSON.stringify(delivered);
      assert.ok(!wire.includes(forbidden), `leaked ${forbidden} in ${wire}`);
      for (const forged of ["8.8.8.8", "1.1.1.1", "4.4.4.4", "9.9.9.9", "8.8.4.4"]) {
        assert.ok(!wire.includes(forged), `leaked forged ${forged} in ${wire}`);
      }
    }

    // Even when OpenPanel fails (503), the full address is never logged.
    fail = true;
    const failed = await send([event("box_started")], "93.184.216.99", forgedHeaders);
    assert.equal(failed.status, 503);
    const allLogs = logs.join("\n");
    for (const full of ["93.184.216.34", "93.184.216.99", "2001:db8:85a3:1234", "cb00:712a", "1.2.3.4", "192.168.1.42", "100.100.100.100"]) {
      assert.ok(!allLogs.includes(full), `leaked ${full} in logs: ${allLogs}`);
    }
  } finally {
    console.log = origLog;
    console.warn = origWarn;
    console.error = origError;
  }
});

test("event times are retained within seven days and clamped outside that window", async () => {
  const result = await send([event("box_started", { start_ms: 1 }, START - 8 * DAY), event("box_started", { start_ms: 2 }, START + DAY), event("box_started", { start_ms: 3 }, START - HOUR)]);
  assert.equal(result.status, 202);
  assert.deepEqual(delivered.map(({ body }) => body).sort((a,b) => a.payload.properties.start_ms - b.payload.properties.start_ms),
    [payload("box_started", { start_ms: 1 }, START - 7 * DAY), payload("box_started", { start_ms: 2 }), payload("box_started", { start_ms: 3 }, START - HOUR)]);
});

test("an install's quota holds across addresses and refills with time", async () => {
  const batch = Array.from({length: 100}, () => event());
  for (let i = 1; i <= 6; i++) assert.equal((await send(batch, `198.51.100.${i}`)).status, 202);
  const blocked = await send([event()], "198.51.100.9");
  assert.equal(blocked.status, 429);
  assert.equal(blocked.headers.get("retry-after"), "6");
  assert.equal(delivered.length, 600);
  clock.advance(HOUR);
  assert.equal((await send([event()], "198.51.100.9")).status, 202);
  assert.equal(delivered.length, 601);
});

test("one IPv6 network cannot mint unlimited install IDs", async () => {
  const events = Array.from({length: 50}, (_, i) => event("box_started", { install_id: i.toString(16).padStart(32, "0") }));
  assert.equal((await send(events, "2001:db8::1")).status, 202);
  const blocked = await send([event()], "2001:db8::2");
  assert.equal(blocked.status, 429);
  assert.equal(blocked.headers.get("retry-after"), "86400");
  assert.equal(delivered.length, 50);
  clock.advance(DAY);
  assert.equal((await send([event()], "2001:db8::2")).status, 202);
  assert.equal(delivered.length, 51);
});

test("an address is limited even when all the events are unknown", async () => {
  const batch = Array.from({ length: 100 }, () => event(marker));
  for (let i = 0; i < 60; i++) {
    const result = await send(batch);
    assert.equal(result.status, 202);
    assert.deepEqual(result.json, { accepted: 0, dropped: 100, dropped_properties: 0 });
  }
  const blocked = await send([event()]);
  assert.equal(blocked.status, 429);
  assert.equal(blocked.headers.get("retry-after"), "1");
  assert.equal(delivered.length, 0);
  assert.equal((await send([event()], "198.51.100.2")).status, 202);
});

test("bad batches are refused and a failed upstream is not acknowledged", async () => {
  assert.equal((await call("POST", route, { rawBody: "{" })).status, 400);
  assert.equal((await call("POST", route, { body: { events: "bad" } })).status, 400);
  assert.equal((await send(Array.from({ length: 101 }, () => event()))).status, 413);
  assert.equal((await call("POST", route, { body: { events: [event("box_started", { content: marker.repeat(5000) })] } })).status, 413);
  assert.equal((await call("POST", route, { body: { events: [] }, ip: "" })).status, 400);
  assert.equal(delivered.length, 0);
  fail = true;
  const response = await send([event()]);
  assert.equal(response.status, 503);
  assert.deepEqual(response.json, { error: "analytics_unavailable" });
});

test("the actual Kuvo stall steps can all be forwarded", async () => {
  const root = new URL("../../", import.meta.url);
  const source = execFileSync("git", ["grep", "-h", "-o", 'kuvo_telemetry::steps::step("[^"]*")', "--", "box/crates"], { cwd: root, encoding: "utf8" });
  const frames = [...new Set([...source.matchAll(/step\("([^"]+)"\)/g)].map((m) => m[1]!))].sort().join(",");
  assert.notEqual(frames, "");
  const response = await send([event("system_stalled", { frames }), event("box_started", { version: "0.0.0-dev" })]);
  assert.deepEqual(response.json, { accepted: 2, dropped: 0, dropped_properties: 0 });
  assert.deepEqual(delivered.find(({body}) => body.payload.name === "system_stalled")?.body, payload("system_stalled", { frames }));
  assert.deepEqual(delivered.find(({body}) => body.payload.name === "box_started")?.body, payload("box_started", { version: "0.0.0-dev" }));
});

test("previously seen installs can share an address without using its new-install allowance", async () => {
  const known = Array.from({length: 50}, (_, i) => event("box_started", { install_id: i.toString(16).padStart(32, "0") }));
  assert.equal((await send(known, "198.51.100.4")).status, 202);
  assert.equal((await send(known, "198.51.100.5")).status, 202);
  assert.equal((await send([event()], "198.51.100.5")).status, 202);
  assert.equal(delivered.length, 101);
});
