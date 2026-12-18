// Account deployments without the private OpenPanel credentials stay healthy and cannot ingest.
import assert from "node:assert/strict";
import { test } from "node:test";
import { call, useService, testEnv } from "./http.ts";
import { ConfigError, parseConfig } from "../src/config.ts";

useService();

test("telemetry stays unavailable until all three private OpenPanel settings are configured", async () => {
  assert.equal((await call("GET", "/health")).status, 200);
  assert.equal((await call("POST", "/analytics/v1/batch", { body: { events: [] } })).status, 503);
  assert.throws(() => parseConfig(testEnv({ OPENPANEL_CLIENT_SECRET: "fake-only" })), ConfigError);
});
