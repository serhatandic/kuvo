// Server-side release-list sign-up counts: one waitlist_join per new address on a list, only the
// list and its cleaned source; never awaited by the sign-up.
import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, beforeEach, describe, it } from "node:test";
import { parseWaitlistSource } from "../src/analytics.ts";
import { call, db, signIn, useService } from "./http.ts";

const env = { OPENPANEL_TRACK_URL: "", OPENPANEL_CLIENT_ID: "stub-client", OPENPANEL_CLIENT_SECRET: "stub-secret" };
const KUVO_RUN = "https://www.kuvo.run";
let server: Server;
let delivered: { body: any; headers: Record<string, unknown>; path: string }[];
let fail: boolean;
let gate: { promise: Promise<void>; open: () => void } | null;

beforeEach(async () => {
  delivered = [];
  fail = false;
  gate = null;
  server = createServer(async (req, res) => {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk as Buffer);
    const body = JSON.parse(Buffer.concat(chunks).toString());
    if (gate) await gate.promise;
    delivered.push({ body, headers: req.headers, path: req.url! });
    res.writeHead(fail ? 503 : 200);
    res.end("{}");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  env.OPENPANEL_TRACK_URL = `http://127.0.0.1:${(server.address() as AddressInfo).port}/track`;
});
useService(env);
afterEach(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

const fromWebsite = (body: Record<string, unknown>, ip = "198.51.100.77", headers: Record<string, string> = {}) =>
  call("POST", "/v1/waitlist", { body, ip, headers: { origin: KUVO_RUN, ...headers } });

const listsOf = (email: string) =>
  db().all<{ list: string }>("SELECT list FROM release_lists WHERE email = ?1 ORDER BY list", email).map((r) => r.list);

const waitFor = async (condition: () => boolean, ms = 2_000): Promise<void> => {
  const deadline = Date.now() + ms;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error("timed out waiting for OpenPanel request");
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
};

const withTimeout = async <T>(promise: Promise<T>, ms: number): Promise<T> => {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("the sign-up waited for OpenPanel")), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
};

describe("waitlist_join in OpenPanel", () => {
  it("a new sign-up sends exactly one event with only list and source, and nothing about the person", async () => {
    const marker = "private_marker_123";
    const joined = await fromWebsite(
      { email: "lea@example.com", list: "launch", source: "staged-night" },
      "198.51.100.77",
      { "user-agent": marker, cookie: marker },
    );
    assert.equal(joined.status, 202, joined.text);
    await waitFor(() => delivered.length === 1);
    assert.equal(delivered.length, 1);
    const item = delivered[0]!;
    assert.equal(item.path, "/track");
    assert.deepEqual(item.body, {
      type: "track",
      payload: { name: "waitlist_join", properties: { list: "launch", source: "staged-night" } },
    });
    assert.equal(item.headers["openpanel-client-id"], "stub-client");
    assert.equal(item.headers["openpanel-client-secret"], "stub-secret");
    assert.equal(item.headers["x-client-ip"], undefined);
    assert.ok(!String(item.headers["user-agent"] ?? "").includes(marker));
    const wire = JSON.stringify(item);
    for (const secret of ["lea@example.com", "198.51.100.77", marker]) {
      assert.ok(!wire.includes(secret), `leaked ${secret} in ${wire}`);
    }
  });

  it("an address already on that list sends no event; another list is a new sign-up", async () => {
    const original = globalThis.fetch;
    const tracks: string[] = [];
    globalThis.fetch = ((input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
      if (String(input) === env.OPENPANEL_TRACK_URL) tracks.push(String(input));
      return original(input, init);
    }) as typeof fetch;
    try {
      assert.equal((await fromWebsite({ email: "max@example.com", list: "launch", source: "x" })).status, 202);
      assert.equal(tracks.length, 1);
      assert.equal((await fromWebsite({ email: "MAX@example.com", list: "launch", source: "x" })).status, 202);
      assert.equal(tracks.length, 1);
      assert.equal((await fromWebsite({ email: "max@example.com", list: "windows", source: "x" })).status, 202);
      assert.equal(tracks.length, 2);
    } finally {
      globalThis.fetch = original;
    }
    await waitFor(() => delivered.length === 2);
    assert.deepEqual(delivered[0]!.body.payload.properties, { list: "launch", source: "x" });
    assert.deepEqual(delivered[1]!.body.payload.properties, { list: "windows", source: "x" });
    assert.deepEqual(listsOf("max@example.com"), ["launch", "windows"]);
  });

  it("a signed-in join counts with its list, and no source when none is given", async () => {
    const token = await signIn("ola@example.com");
    const joined = await call("POST", "/v1/waitlist", { token, body: { list: "linux" } });
    assert.equal(joined.status, 202, joined.text);
    await waitFor(() => delivered.length === 1);
    assert.deepEqual(delivered[0]!.body, { type: "track", payload: { name: "waitlist_join", properties: { list: "linux" } } });
  });

  it("keeps only a short safe source; an unsafe or missing one drops only the source", async () => {
    assert.equal(parseWaitlistSource("bio-1_x.y,z"), "bio-1_x.y,z");
    assert.equal(parseWaitlistSource("a".repeat(40)), "a".repeat(40));
    for (const bad of ["a".repeat(41), "x y", "https://evil.example", "<script>", "", "é", null, undefined, 123])
      assert.equal(parseWaitlistSource(bad), null, JSON.stringify(bad));

    const badSources: unknown[] = ["a".repeat(41), "x y", "https://evil.example", "<script>", 123];
    for (const [i, source] of badSources.entries()) {
      const joined = await fromWebsite({ email: `bad${i}@example.com`, list: "linux", source });
      assert.equal(joined.status, 202, joined.text);
    }
    await waitFor(() => delivered.length === badSources.length);
    for (const item of delivered) assert.deepEqual(item.body.payload.properties, { list: "linux" });

    delivered = [];
    const good = await fromWebsite({ email: "good@example.com", list: "launch", source: "bio-1_x.y,z" });
    assert.equal(good.status, 202, good.text);
    await waitFor(() => delivered.length === 1);
    assert.deepEqual(delivered[0]!.body.payload.properties, { list: "launch", source: "bio-1_x.y,z" });
  });

  it("an OpenPanel failure still returns success and keeps the sign-up", async () => {
    fail = true;
    const logs: string[] = [];
    const original = console.error;
    console.error = (...args: unknown[]) => logs.push(args.map(String).join(" "));
    try {
      const joined = await fromWebsite({ email: "kai@example.com", list: "launch", source: "x" });
      assert.equal(joined.status, 202, joined.text);
      assert.deepEqual(listsOf("kai@example.com"), ["launch"]);
      await waitFor(() => delivered.length === 1 && logs.length > 0);
    } finally {
      console.error = original;
    }
    assert.ok(!logs.join("\n").includes("kai@example.com"));
  });

  it("a slow OpenPanel never holds up the sign-up", async () => {
    let open!: () => void;
    gate = { promise: new Promise<void>((resolve) => { open = resolve; }), open: () => open() };
    const joined = await withTimeout(fromWebsite({ email: "slow@example.com", list: "windows", source: "bio" }), 1_000);
    assert.equal(joined.status, 202, joined.text);
    assert.deepEqual(listsOf("slow@example.com"), ["windows"]);
    assert.equal(delivered.length, 0);
    gate.open();
    await waitFor(() => delivered.length === 1);
    assert.deepEqual(delivered[0]!.body.payload.properties, { list: "windows", source: "bio" });
  });
});
