// Account deployments without the private OpenPanel credentials stay healthy and cannot ingest.
import assert from "node:assert/strict";
import { test } from "node:test";
import { call, db, serviceBase, useService, testEnv } from "./http.ts";
import { ConfigError, parseConfig } from "../src/config.ts";

useService();

test("telemetry stays unavailable until all three private OpenPanel settings are configured", async () => {
  assert.equal((await call("GET", "/health")).status, 200);
  assert.equal((await call("POST", "/analytics/v1/batch", { body: { events: [] } })).status, 503);
  assert.throws(() => parseConfig(testEnv({ OPENPANEL_CLIENT_SECRET: "fake-only" })), ConfigError);
});

test("with OpenPanel unset, a release-list sign-up still works and sends nothing", async () => {
  const original = globalThis.fetch;
  const calls: string[] = [];
  globalThis.fetch = ((input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
    calls.push(String(input));
    return original(input, init);
  }) as typeof fetch;
  try {
    const joined = await call("POST", "/v1/waitlist", {
      body: { email: "lea@example.com", list: "launch", source: "x" },
      ip: "198.51.100.20",
    });
    assert.equal(joined.status, 202, joined.text);
    assert.deepEqual(calls, [`${serviceBase()}/v1/waitlist`]);
    assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM release_lists WHERE email = ?1", "lea@example.com")?.n, 1);
  } finally {
    globalThis.fetch = original;
  }
});
