// The boat client against the stand-in answering boat's documented shapes (boat-samples/), and
// the settings that turn rentals on: never fatal, real boat only with BOAT_LIVE=1.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { BoatClient, BoatError, type BoatConfig } from "../src/boat.ts";
import { parseBoat, parseConfig } from "../src/config.ts";
import { FakeBoat } from "./fake-boat.ts";
import { testEnv } from "./http.ts";

const LIVE = {
  BOAT_LIVE: "1",
  BOAT_API_BASE: "https://boat.dev/api/v1",
  BOAT_API_KEY: "boat_placeholder_not_a_real_key_000",
  BOAT_TEMPLATE: "kuvo-rental",
  BOAT_BROKER_URL: "https://sandbox-broker.kuvo.run",
  BOAT_BROKER_SECRET: "broker-secret-0123456789abcdefghijkl",
  BOAT_RELAY_WAKE_SECRET: "relay-wake-secret-0123456789abcdefgh",
  BOAT_EXPORT_HOSTS: "chunks.example-storage.com",
};
const ACCOUNT = { signinSecret: "test-signin-secret-0123456789abcdef0123", adminKey: "test-admin-key-0123456789abcdef01234567", publicBaseUrl: new URL("https://api.kuvo.run") };

describe("rental settings", () => {
  it("a stray BOAT_* setting turns rentals off with one line, never the service", () => {
    const config = parseConfig(testEnv({ BOAT_API_KEY: "boat_stray_key_left_in_the_env_000" }));
    assert.equal(config.boat, null);
    assert.match(config.boatProblem ?? "", /^Rentals are off: /);
    assert.doesNotMatch(config.boatProblem!, /boat_stray_key/, "the line names settings, never their values' secrets");
  });

  it("nothing set: rentals off and nothing to say", () => {
    const config = parseConfig(testEnv());
    assert.equal(config.boat, null);
    assert.equal(config.boatProblem, null);
  });

  it("a real boat needs every setting valid and BOAT_LIVE=1", () => {
    const on = parseBoat(LIVE, ACCOUNT);
    assert.equal(on.problem, null);
    assert.equal(on.boat?.live, true);
    assert.equal(on.boat?.base.toString(), "https://boat.dev/api/v1");
    assert.match(parseBoat({ ...LIVE, BOAT_LIVE: undefined }, ACCOUNT).problem ?? "", /BOAT_LIVE=1/);
    assert.match(parseBoat({ ...LIVE, BOAT_LIVE: "yes" }, ACCOUNT).problem ?? "", /BOAT_LIVE/);
    assert.match(parseBoat({ ...LIVE, BOAT_TEMPLATE: undefined }, ACCOUNT).problem ?? "", /BOAT_TEMPLATE/);
    assert.match(parseBoat({ ...LIVE, BOAT_API_BASE: "http://boat.dev/api/v1" }, ACCOUNT).problem ?? "", /BOAT_API_BASE/);
    assert.match(parseBoat({ ...LIVE, BOAT_API_KEY: "sk_not_a_boat_key_0000000000" }, ACCOUNT).problem ?? "", /boat key/);
    assert.match(parseBoat({ ...LIVE, BOAT_BROKER_URL: "https://api.kuvo.run" }, ACCOUNT).problem ?? "", /separate guest-only host/);
    assert.match(parseBoat({ ...LIVE, BOAT_BROKER_URL: "https://sandbox-broker.kuvo.run/v1" }, ACCOUNT).problem ?? "", /an origin/);
    assert.match(parseBoat({ ...LIVE, BOAT_RELAY_WAKE_SECRET: LIVE.BOAT_BROKER_SECRET }, ACCOUNT).problem ?? "", /must differ/);
    // Outbound is open: the old allowlist is ignored, and inbound only from boat is asked for by name.
    assert.equal(parseBoat({ ...LIVE, BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).problem, null);
    assert.equal(parseBoat({ BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).boat, null, "the old allowlist alone turns nothing on");
    assert.equal(parseBoat({ BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).problem, null);
    assert.equal(on.boat?.inboundBoatOnly, false);
    assert.equal(parseBoat({ ...LIVE, BOAT_INBOUND: "boat-only" }, ACCOUNT).boat?.inboundBoatOnly, true);
    assert.match(parseBoat({ ...LIVE, BOAT_INBOUND: "public" }, ACCOUNT).problem ?? "", /BOAT_INBOUND/);
    // Without BOAT_EXPORT_HOSTS rentals run; exports are refused until it names boat's download host.
    assert.deepEqual(parseBoat({ ...LIVE, BOAT_EXPORT_HOSTS: undefined }, ACCOUNT).boat?.exportHosts, []);
  });

  it("the service starts with a stray BOAT_* setting and says rentals are off", async () => {
    const data = mkdtempSync(join(tmpdir(), "kuvo-account-stray-"));
    // Only what the service needs: no KUVO_* or other variables from the shell running the test.
    const env = { PATH: process.env.PATH ?? "", HOME: data, ...testEnv({ BOAT_TEMPLATE: "kuvo-rental", DATA_DIR: data, PORT: "0", HOST: "127.0.0.1" }) };
    const child = spawn(process.execPath, ["--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/server.ts"],
      { cwd: new URL("..", import.meta.url), env: env as NodeJS.ProcessEnv, stdio: ["ignore", "pipe", "pipe"] });
    let out = "", err = "";
    child.stdout.on("data", (chunk) => { out += chunk; });
    child.stderr.on("data", (chunk) => { err += chunk; });
    try {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error(`no start line: ${out} ${err}`)), 20_000);
        child.on("exit", (code) => { clearTimeout(timer); reject(new Error(`exited ${code}: ${err}`)); });
        child.stdout.on("data", () => { if (out.includes("Kuvo Account on")) { clearTimeout(timer); resolve(); } });
      });
      // The problem line follows the start line; wait for it rather than for a while.
      for (let waited = 0; !err.includes("Rentals are off") && waited < 10_000; waited += 20) await new Promise((resolve) => setTimeout(resolve, 20));
      assert.match(out, /rentals off/);
      assert.equal(err.trim().split("\n").filter((line) => line.startsWith("Rentals are off")).length, 1, err);
    } finally {
      if (child.exitCode === null && child.pid) process.kill(child.pid, "SIGTERM");
      await new Promise((resolve) => child.exitCode === null ? child.on("exit", resolve) : resolve(null));
      rmSync(data, { recursive: true, force: true });
    }
  });
});

describe("boat client", () => {
  const boat = new FakeBoat();
  let client: BoatClient;
  before(async () => {
    await boat.start();
    const config: BoatConfig = { live: false, base: new URL(boat.base), apiKey: boat.key, template: "kuvo-test",
      brokerUrl: new URL("https://broker.test"), brokerSecret: "x".repeat(32), relayWakeSecret: "y".repeat(32), inboundBoatOnly: false, exportHosts: ["127.0.0.1"] };
    client = new BoatClient(config);
  });
  after(() => boat.stop());

  it("makes, reads, leases, stops, resumes and deletes with boat's documented calls", async () => {
    const made = await client.create("sbx_one", "small", 7200, "claim-one", "https://broker.test/", "sbx_one.1");
    assert.equal(made.state, "provisioning");
    const create = boat.calls.at(-1)!;
    assert.equal(create.headers["idempotency-key"], "sbx_one.1");
    assert.equal(create.body.from, "kuvo-test");
    assert.equal(create.body.ttlSeconds, 7200);
    assert.equal(create.body.network, undefined, "open outbound, boat's default (port 25 blocked by boat)");
    assert.equal((await client.get(made.id)).state, "ready");
    await client.lease(made.id, 3600);
    assert.deepEqual(boat.calls.at(-1)!.body, { ttlSeconds: 3600 });
    await client.stop(made.id);
    assert.equal((await client.get(made.id)).state, "archived");
    await client.stop(made.id); // already stopped: boat answers 200
    await client.resume(made.id, "small", 600);
    assert.deepEqual(boat.calls.at(-1)!.body, { type: "small", ttlSeconds: 600 });
    await client.delete(made.id);
    assert.equal(boat.calls.at(-1)!.headers["x-ascii-confirm-delete"], made.id);
    await client.delete(made.id); // gone already: fine
    assert.ok(boat.calls.every((c) => c.headers.authorization === `Bearer ${boat.key}`));
  });

  it("finds a rental's machine across pages and ignores deleted ones", async () => {
    boat.pageSize = 1;
    try {
      for (const rental of ["sbx_a", "sbx_b", "sbx_c"]) await client.create(rental, "small", 60, "claim", "https://broker.test/", `${rental}.1`);
      const found = await client.find("sbx_b");
      assert.equal(found?.labels?.["kuvo-rental"], "sbx_b");
      assert.equal(await client.find("sbx_missing"), undefined);
      [...boat.machines.values()].find((m) => m.labels["kuvo-rental"] === "sbx_c").state = "cancelled";
      assert.equal(await client.find("sbx_c"), undefined);
    } finally { boat.pageSize = 200; }
  });

  it("reads boat's error body and Retry-After, and a refused start pauses sales", async () => {
    boat.failNext = { prefix: "/sandboxes", status: 429, code: "rate_limited", retryAfter: 17 };
    const error = await client.create("sbx_limited", "small", 60, "claim", "https://broker.test/", "sbx_limited.1").catch((e) => e);
    assert.ok(error instanceof BoatError);
    assert.deepEqual([error.status, error.code, error.retrySeconds], [429, "rate_limited", 17]);
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["boat_refused"]);
    assert.deepEqual(await client.alarms(), [], "said once");
    boat.failNext = { prefix: "/sandboxes", status: 402, code: "billing_required" };
    await client.create("sbx_broke", "small", 60, "claim", "https://broker.test/", "sbx_broke.1").catch(() => {});
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["boat_refused"]);
  });

  it("watches boat's limits: start windows, the wallet and a full machine count", async () => {
    boat.limits.starts.minute.used = 10;
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["boat_starts"]);
    boat.limits.starts.unlimited = true;
    assert.deepEqual(await client.alarms(), []);
    boat.limits.starts.unlimited = false; boat.limits.starts.minute.used = 0;
    boat.limits.startWindowFull = true;
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["boat_refused"]);
    boat.limits.startWindowFull = false;
    boat.failNext = { prefix: "/limits", status: 503, code: "service_unavailable" };
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["boat_refused"]);
  });

  it("a transport failure is a retryable boat error that names nothing", async () => {
    const config: BoatConfig = { live: false, base: new URL("http://127.0.0.1:9"), apiKey: boat.key, template: "kuvo-test",
      brokerUrl: new URL("https://broker.test"), brokerSecret: "x".repeat(32), relayWakeSecret: "y".repeat(32), inboundBoatOnly: false, exportHosts: [] };
    const error = await new BoatClient(config).get("bx_1").catch((e) => e);
    assert.ok(error instanceof BoatError);
    assert.equal(error.status, 0);
    assert.doesNotMatch(error.message, /boat_test/);
  });
});
