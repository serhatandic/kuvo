// The boat client against the stand-in answering boat's documented shapes (boat-samples/), and
// the settings that turn rentals on: never fatal, real boat only with BOAT_LIVE=1.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, it } from "node:test";
import { BoatClient, BoatError, BoatProvider, parseBoat as parseBoatOnly, type BoatConfig } from "../src/boat.ts";
import { parseConfig, parseRentals } from "../src/config.ts";
import { ProviderError } from "../src/providers.ts";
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
/** The rentals settings as the service reads them, with boat's own under `boat`. */
function parseBoat(env: Record<string, string | undefined>, account = ACCOUNT) {
  const { rentals, problem } = parseRentals(env, account);
  return { problem, rentals, boat: (rentals?.providers.find((p) => p.adapter.id === "boat")?.config ?? null) as BoatConfig | null };
}

describe("rental settings", () => {
  it("a stray BOAT_* setting turns rentals off with one line, never the service", () => {
    const config = parseConfig(testEnv({ BOAT_API_KEY: "boat_stray_key_left_in_the_env_000" }));
    assert.equal(config.rentals, null);
    assert.match(config.rentalsProblem ?? "", /^Rentals are off: /);
    assert.doesNotMatch(config.rentalsProblem!, /boat_stray_key/, "the line names settings, never their values' secrets");
  });

  it("without a saved image rentals are off and the line says so, also with the settings an older server still has", () => {
    // The four a server had while rentals ran without a saved image: read by nothing now.
    const old = { BOAT_SETUP_PACK_URL: "https://sandbox-broker.kuvo.run/v1/rental-pack/x.tar.gz", BOAT_SETUP_PACK_SHA256: "a".repeat(64), BOAT_SETUP_PACK_SIZE: "1", BOAT_SETUP_RELEASE: "e30=" };
    for (const extra of [{}, old]) {
      const config = parseConfig(testEnv({ ...LIVE, ...extra, BOAT_TEMPLATE: undefined }));
      assert.equal(config.rentals, null);
      assert.equal(config.rentalsProblem, "Rentals are off: boat: BOAT_TEMPLATE is missing (the saved image every rental starts from)");
    }
    const { rentals, problem } = parseBoat({ ...LIVE, ...old });
    assert.equal(problem, null);
    assert.equal(rentals?.providers.length, 1);
    assert.equal(parseConfig(testEnv(old)).rentalsProblem, null, "alone they turn nothing on");
  });

  it("nothing set: rentals off and nothing to say", () => {
    const config = parseConfig(testEnv());
    assert.equal(config.rentals, null);
    assert.equal(config.rentalsProblem, null);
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
    // The account key is optional (its reads go unchecked, with an alert), but never a stray value.
    assert.equal(on.boat?.accountKey, null);
    assert.equal(parseBoat({ ...LIVE, BOAT_ACCOUNT_KEY: "boat_account_placeholder_not_real_0" }, ACCOUNT).boat?.accountKey, "boat_account_placeholder_not_real_0");
    assert.match(parseBoat({ ...LIVE, BOAT_ACCOUNT_KEY: "sk_not_a_boat_key_0000000000" }, ACCOUNT).problem ?? "", /BOAT_ACCOUNT_KEY isn't a boat key/);
    assert.match(parseBoat({ ...LIVE, BOAT_BROKER_URL: "https://api.kuvo.run" }, ACCOUNT).problem ?? "", /separate guest-only host/);
    assert.match(parseBoat({ ...LIVE, BOAT_BROKER_URL: "https://sandbox-broker.kuvo.run/v1" }, ACCOUNT).problem ?? "", /an origin/);
    assert.match(parseBoat({ ...LIVE, BOAT_RELAY_WAKE_SECRET: LIVE.BOAT_BROKER_SECRET }, ACCOUNT).problem ?? "", /must differ/);
    // Outbound is open: the old allowlist is ignored. Inbound only from boat unless BOAT_INBOUND=open.
    assert.equal(parseBoat({ ...LIVE, BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).problem, null);
    assert.equal(parseBoat({ BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).boat, null, "the old allowlist alone turns nothing on");
    assert.equal(parseBoat({ BOAT_NETWORK_ALLOW: "link.kuvo.run" }, ACCOUNT).problem, null);
    assert.equal(on.boat?.inboundBoatOnly, true, "inbound only from boat unless a setting opens it");
    assert.equal(parseBoat({ ...LIVE, BOAT_INBOUND: "boat-only" }, ACCOUNT).boat?.inboundBoatOnly, true);
    assert.equal(parseBoat({ ...LIVE, BOAT_INBOUND: "open" }, ACCOUNT).boat?.inboundBoatOnly, false);
    assert.match(parseBoat({ ...LIVE, BOAT_INBOUND: "public" }, ACCOUNT).problem ?? "", /BOAT_INBOUND/);
    // Without BOAT_EXPORT_HOSTS rentals run; exports are refused until it names boat's download host.
    assert.deepEqual(parseBoat({ ...LIVE, BOAT_EXPORT_HOSTS: undefined }, ACCOUNT).boat?.exportHosts, []);
  });

  it("the broker's own settings are read first, and boat's older names for them still work", () => {
    const old = parseBoat(LIVE);
    assert.equal(old.rentals?.brokerUrl.toString(), "https://sandbox-broker.kuvo.run/");
    assert.equal(old.rentals?.brokerSecret, LIVE.BOAT_BROKER_SECRET);
    assert.equal(old.rentals?.hostOnly, true);
    const renamed = { ...LIVE, BOAT_BROKER_URL: undefined, BOAT_BROKER_SECRET: undefined, BOAT_RELAY_WAKE_SECRET: undefined,
      RENTAL_BROKER_URL: "https://broker.kuvo.run", RENTAL_BROKER_SECRET: "rental-broker-secret-0123456789abcdef", RENTAL_RELAY_WAKE_SECRET: "rental-wake-secret-0123456789abcdefgh" };
    const fresh = parseBoat(renamed);
    assert.equal(fresh.problem, null);
    assert.equal(fresh.rentals?.brokerUrl.hostname, "broker.kuvo.run");
    assert.equal(fresh.rentals?.relayWakeSecret, renamed.RENTAL_RELAY_WAKE_SECRET);
    // Both set: the new name wins.
    assert.equal(parseBoat({ ...LIVE, RENTAL_BROKER_URL: "https://broker.kuvo.run" }).rentals?.brokerUrl.hostname, "broker.kuvo.run");
    // A broker without any provider runs nothing.
    const alone = parseBoat({ RENTAL_BROKER_URL: renamed.RENTAL_BROKER_URL, RENTAL_BROKER_SECRET: renamed.RENTAL_BROKER_SECRET, RENTAL_RELAY_WAKE_SECRET: renamed.RENTAL_RELAY_WAKE_SECRET });
    assert.equal(alone.rentals, null);
    assert.match(alone.problem ?? "", /^Rentals are off: /);
    assert.equal(parseBoatOnly(LIVE).config?.live, true);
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

describe("snapshot download hosts", () => {
  const boat = new FakeBoat();
  const storage = "s3.eu-west-par.io.cloud.ovh.net";
  const pattern = `ascii-snapshots-par*.${storage}`;
  const bucket = (shard: string) => `https://ascii-snapshots-par${shard}.${storage}`;
  let id: string;

  function client(hosts: string) {
    const { boat: config, problem } = parseBoat({ ...LIVE, BOAT_EXPORT_HOSTS: hosts });
    assert.equal(problem, null);
    assert.ok(config);
    // Keep live download rules, with only the API calls going to the stand-in.
    return new BoatClient({ ...config, base: new URL(boat.base), apiKey: boat.key });
  }

  before(async () => {
    await boat.start();
    id = (await client(LIVE.BOAT_EXPORT_HOSTS).create("sbx_export", "small", 60, "claim", "https://broker.test/", "sbx_export.1")).id;
  });
  after(() => boat.stop());

  it("refuses an earlier signed inventory link beside the correct object name", async () => {
    boat.exportChunkOrigins = [bucket(""), bucket("")];
    boat.exportGenerations = 2;
    boat.staleInventoryLink = true;
    try { await assert.rejects(client(pattern).exportManifest(id), /inventory mismatch/); }
    finally { boat.staleInventoryLink = false; boat.exportGenerations = 1; }
  });

  it("waits for an inventory still being written after a stop", async () => {
    boat.exportChunkOrigins = [bucket(""), bucket("")];
    boat.inventoryNotReady = 1;
    try { assert.ok((await client(pattern).exportManifest(id)).inventory); }
    finally { boat.inventoryNotReady = 0; }
  });

  it("exports chunks from the base bucket and new numbered shards alongside exact hosts", async () => {
    const exporter = client(`${pattern}, chunks.example-storage.com`);
    for (const origins of [[bucket("-1"), bucket("-21")], [bucket(""), "https://chunks.example-storage.com"]]) {
      boat.exportChunkOrigins = origins;
      const manifest = await exporter.exportManifest(id);
      assert.deepEqual(manifest.entries[0]!.chunks.map(chunk => chunk.url),
        origins.map((origin, index) => `${origin}/export-chunks/${index}?sig=fixture`));
    }
  });

  it("keeps a comma-separated list of exact hosts exact", async () => {
    const exporter = client(`ASCII-SNAPSHOTS-PAR.${storage}, ascii-snapshots-par-1.${storage}`);
    boat.exportChunkOrigins = [bucket(""), bucket("-1")];
    assert.equal((await exporter.exportManifest(id)).entries[0]!.chunks.length, 2);
    boat.exportChunkOrigins = [bucket(""), bucket("-21")];
    await assert.rejects(exporter.exportManifest(id), /Unexpected snapshot storage origin/);
  });

  it("refuses the whole export if one chunk uses HTTP, a different bucket or a lookalike host", async () => {
    const exporter = client(pattern);
    for (const origin of [
      bucket("-1").replace("https:", "http:"), "https://evil-s3.eu-west-par.io.cloud.ovh.net.attacker.com",
      `${bucket("-21")}.attacker.com`, `https://ascii-snapshots-par-1.x${storage}`, `https://x${storage}`,
      `https://other.${storage}`, `https://xascii-snapshots-par-1.${storage}`, bucket("21"), bucket("-other"), bucket("-1.extra"),
    ]) {
      boat.exportChunkOrigins = [bucket("-1"), origin];
      await assert.rejects(exporter.exportManifest(id), /Unexpected snapshot storage origin/, origin);
    }
  });

  it("keeps malformed signed links out of exceptions", async () => {
    boat.exportChunkOrigins = ["malformed-link-marker"];
    const error = await client(pattern).exportManifest(id).then(() => null, error => error);
    assert.ok(error instanceof Error && !("input" in error) && !error.message.includes("malformed-link-marker"));
  });

  it("requires a bucket prefix and a fixed domain for a shard pattern", () => {
    for (const hosts of [`*.${storage}`, `.${storage}`, `ascii*.*.${storage}`, "ascii-snapshots-par*"]) {
      assert.match(parseBoat({ ...LIVE, BOAT_EXPORT_HOSTS: hosts }).problem ?? "", /BOAT_EXPORT_HOSTS/, hosts);
    }
  });
});

describe("boat client", () => {
  const boat = new FakeBoat();
  let client: BoatClient;
  let config: BoatConfig;
  before(async () => {
    await boat.start();
    config = { live: false, base: new URL(boat.base), apiKey: boat.key, accountKey: boat.accountKey, template: "kuvo-test",
      inboundBoatOnly: true, exportHosts: ["127.0.0.1"] };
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
    assert.deepEqual(create.body.network, { mode: "open", inbound: "boat-only" }, "open outbound (port 25 blocked by boat), inbound only from boat");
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
      boat.conflictingCursor = true;
      try { await assert.rejects(client.absent("not-on-first-page")); }
      finally { boat.conflictingCursor = false; }
      const found = await client.find("sbx_b");
      assert.equal(found?.labels?.["kuvo-rental"], "sbx_b");
      assert.equal(await client.find("sbx_missing"), undefined);
      [...boat.machines.values()].find((m) => m.labels["kuvo-rental"] === "sbx_c").state = "cancelled";
      assert.equal(await client.find("sbx_c"), undefined);
    } finally { boat.pageSize = 200; }
  });

  it("an incomplete filtered page is never evidence that a lost create made nothing", async () => {
    await client.create("sbx_partial", "small", 60, "claim", "https://broker.test/", "sbx_partial.1");
    boat.omitListLabels = true;
    try { await assert.rejects(client.find("sbx_partial")); }
    finally { boat.omitListLabels = false; }
    assert.ok(await client.find("sbx_partial"));
  });

  it("reads boat's error body and Retry-After, and a refused start pauses sales", async () => {
    boat.failNext = { prefix: "/sandboxes", status: 429, code: "rate_limited", retryAfter: 17 };
    const error = await client.create("sbx_limited", "small", 60, "claim", "https://broker.test/", "sbx_limited.1").catch((e) => e);
    assert.ok(error instanceof BoatError);
    assert.deepEqual([error.status, error.code, error.retrySeconds], [429, "rate_limited", 17]);
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["refused"]);
    assert.deepEqual(await client.alarms(), [], "said once");
    boat.failNext = { prefix: "/sandboxes", status: 402, code: "billing_required" };
    await client.create("sbx_broke", "small", 60, "claim", "https://broker.test/", "sbx_broke.1").catch(() => {});
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["refused"]);
  });

  it("watches boat's limits: start windows, the wallet and a full machine count", async () => {
    boat.limits.starts.minute.used = 10;
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["rate_limit"]);
    boat.limits.starts.unlimited = true;
    assert.deepEqual(await client.alarms(), []);
    boat.limits.starts.unlimited = false; boat.limits.starts.minute.used = 0;
    boat.limits.startWindowFull = true;
    assert.deepEqual((await client.alarms()).map((a) => a.kind), ["refused"]);
    boat.limits.startWindowFull = false;
    // boat can't be asked: paused until it can, and then by itself (its cause).
    boat.failNext = { prefix: "/limits", status: 503, code: "service_unavailable" };
    assert.deepEqual((await client.alarms()).map((a) => [a.kind, a.cause]), [["unreachable", "limits_unreadable"]]);
  });

  it("the account's reads go with the account key, and sandbox calls never do", async () => {
    await client.create("sbx_keys", "small", 60, "claim", "https://broker.test/", "sbx_keys.1");
    assert.equal(boat.calls.at(-1)!.headers.authorization, `Bearer ${boat.key}`);
    assert.deepEqual(await client.alarms(), []);
    assert.deepEqual([boat.calls.at(-1)!.path, boat.calls.at(-1)!.headers.authorization], ["/limits", `Bearer ${boat.accountKey}`]);
  });

  it("limits the account key may not read are a missing scope, named, not boat refusing anything", async () => {
    boat.forbidden.add("/limits");
    try {
      const [alarm, ...rest] = await client.alarms();
      assert.deepEqual(rest, []);
      assert.deepEqual([alarm!.kind, alarm!.cause], ["scope", "limits_unreadable"], "an alert, never a pause");
      assert.match(alarm!.reason, /BOAT_ACCOUNT_KEY can't read Boat's limits \(GET \/limits answers 403 api_key_action_forbidden\): it needs the permission account\.read/);
      assert.doesNotMatch(alarm!.reason, /not on the key/, "never boat's words");
    } finally { boat.forbidden.clear(); }
  });

  it("without an account key the limits go unchecked, said once as an alert, and boat isn't asked", async () => {
    const keyless = new BoatClient({ ...config, accountKey: null });
    const before = boat.calls.length;
    const [alarm, ...rest] = await keyless.alarms();
    assert.deepEqual(rest, []);
    assert.deepEqual([alarm!.kind, alarm!.cause, alarm!.kind === "scope" && alarm!.summary], ["scope", "limits_unreadable", "Boat's account key isn't set"]);
    assert.deepEqual((await keyless.checkAccess()).map((a) => a.summary), ["Boat's account key isn't set"]);
    assert.ok(boat.calls.slice(before).every((c) => c.path === "/sandboxes" && c.headers.authorization === `Bearer ${boat.key}`), "only the sandbox key's own list");
  });

  it("at start, each key's reads are checked by read-only calls alone, and the sandbox key's refused account reads are expected", async () => {
    const before = boat.calls.length;
    assert.deepEqual(await client.checkAccess(), [], "both keys can do their part");
    assert.ok(boat.calls.slice(before).every((c) => c.headers.authorization === `Bearer ${["/limits", "/me", "/api-keys"].includes(c.path) ? boat.accountKey : boat.key}`));
    const reasons = async () => (await client.checkAccess()).map((a) => a.reason);
    boat.forbidden.add("/limits"); boat.forbidden.add("/me");
    try {
      const found = await reasons();
      assert.equal(found.length, 2);
      assert.match(found[0]!, /BOAT_ACCOUNT_KEY can't read Boat's limits \(GET \/limits answers 403 api_key_action_forbidden\): it needs the permission account\.read/);
      assert.match(found[1]!, /BOAT_ACCOUNT_KEY can't read Boat's account \(GET \/me answers 403 api_key_action_forbidden\): it needs the permission account\.read/);
    } finally { boat.forbidden.clear(); }
    // A key boat doesn't take at all is said once, and not as a missing permission.
    boat.accountKeyDeleted = true;
    try {
      const found = await reasons();
      assert.equal(found.length, 1);
      assert.match(found[0]!, /Boat doesn't accept BOAT_ACCOUNT_KEY \(GET \/limits answers 401 unauthorized\)/);
    } finally { boat.accountKeyDeleted = false; }
    boat.forbidden.add("/sandboxes");
    try { assert.match((await reasons()).join(), /BOAT_API_KEY can't read the list of sandboxes \(GET \/sandboxes answers 403 api_key_action_forbidden\): it needs the permission sandbox\.read/); }
    finally { boat.forbidden.clear(); }
    // network.write, as far as the account's list of keys plainly says.
    boat.keyActions = ["sandbox.create", "sandbox.read"];
    const network = await reasons();
    assert.equal(network.length, 1);
    assert.match(network[0]!, /BOAT_API_KEY needs the permission network\.write/);
    for (const unclear of [null, ["sandbox.*", "network.*"]]) {
      boat.keyActions = unclear;
      const warned: string[] = [];
      const warn = console.warn;
      console.warn = (line: string) => { warned.push(line); };
      try { assert.deepEqual(await reasons(), [], "what it can't tell isn't an alarm"); } finally { console.warn = warn; }
      assert.match(warned.join(), /network\.write couldn't be checked/);
    }
    boat.keyActions = ["sandbox.create", "sandbox.read", "network.write"];
    assert.deepEqual(await new BoatClient({ ...config, inboundBoatOnly: false, accountKey: boat.accountKey }).checkAccess(), [], "with inbound open, network.write isn't needed");
    // An outage isn't a missing scope.
    boat.failNext = { prefix: "/limits", status: 503, code: "service_unavailable" };
    assert.deepEqual(await client.checkAccess(), []);
    assert.ok(boat.calls.slice(before).every((c) => c.method === "GET"), "nothing is made or changed to check");
  });

  it("behind the seam, boat's states and errors read as every provider's", async () => {
    const provider = new BoatProvider(client);
    const made = await provider.provision({ rentalId: "sbx_seam", plan: "max", ttlSeconds: 600, claim: "claim", brokerUrl: "https://broker.test/", idempotencyKey: "sbx_seam.1" });
    assert.equal(boat.calls.at(-1)!.body.type, "large", "a plan becomes boat's size here");
    assert.equal(made.state, "provisioning");
    assert.equal((await provider.inspect(made.id)).state, "running");
    assert.equal((await provider.findByRental("sbx_seam"))?.id, made.id);
    await provider.sleep(made.id);
    assert.equal((await provider.inspect(made.id)).state, "stopped");
    await provider.release(made.id, "expired");
    assert.equal((await provider.inspect(made.id)).state, "gone");
    boat.failNext = { prefix: "/sandboxes", status: 429, code: "rate_limited", retryAfter: 17 };
    const limited = await provider.provision({ rentalId: "sbx_seam2", plan: "starter", ttlSeconds: 60, claim: "c", brokerUrl: "https://broker.test/", idempotencyKey: "k2" }).catch((e) => e);
    assert.ok(limited instanceof ProviderError);
    assert.deepEqual([limited.code, limited.retrySeconds, limited.createUncommitted], ["rate_limited", 17, false]);
    boat.failNext = { prefix: "/sandboxes", status: 402, code: "billing_required" };
    const broke = await provider.provision({ rentalId: "sbx_seam3", plan: "starter", ttlSeconds: 60, claim: "c", brokerUrl: "https://broker.test/", idempotencyKey: "k3" }).catch((e) => e);
    assert.deepEqual([broke.code, broke.createUncommitted], ["billing_required", true], "nothing was made: the next try may use a fresh claim");
    await client.alarms();
  });

  it("a refusal says boat's status, code and the action it named, and whether a retry could change it", async () => {
    const provider = new BoatProvider(client);
    const provision = (key: string) => provider.provision({ rentalId: `sbx_${key}`, plan: "starter", ttlSeconds: 60, claim: "c", brokerUrl: "https://broker.test/", idempotencyKey: `sbx_${key}.1` }).catch((e) => e);
    const cases: [number, string, object, boolean, string][] = [
      [403, "api_key_action_forbidden", { action: "network.write" }, true, "403 api_key_action_forbidden action=network.write"],
      // Free text in the details is never taken for an action.
      [403, "api_key_action_forbidden", { action: "needs network.write; key boat_xyz" }, true, "403 api_key_action_forbidden"],
      [401, "unauthorized", {}, true, "401 unauthorized"],
      // Nor for a code: only a plain code is taken.
      [403, "Forbidden: key boat_xyz lacks it", {}, true, "403 no code"],
      [403, `a${"b".repeat(80)}`, {}, true, "403 no code"],
      [400, "invalid_request", {}, true, "400 invalid_request"],
      [422, "validation_failed", {}, true, "422 validation_failed"],
      [400, "limit_reached", {}, false, "400 limit_reached"],
      [429, "rate_limited", {}, false, "429 rate_limited"],
      [402, "billing_required", {}, false, "402 billing_required"],
      [503, "service_unavailable", {}, false, "503 service_unavailable"],
    ];
    for (const [status, code, details, lasting, detail] of cases) {
      boat.refuseCreates = { status, code, details, message: "words boat wrote for a person" };
      const error = await provision(`${status}${code}`);
      assert.ok(error instanceof ProviderError);
      assert.deepEqual([error.lasting, error.detail], [lasting, detail], `${status} ${code}`);
    }
    boat.refuseCreates = null;
    await client.alarms();
  });

  it("a transport failure is a retryable boat error that names nothing", async () => {
    const config: BoatConfig = { live: false, base: new URL("http://127.0.0.1:9"), apiKey: boat.key, accountKey: null, template: "kuvo-test",
      inboundBoatOnly: false, exportHosts: [] };
    const error = await new BoatClient(config).get("bx_1").catch((e) => e);
    assert.ok(error instanceof BoatError);
    assert.equal(error.status, 0);
    assert.doesNotMatch(error.message, /boat_test/);
    const seam = await new BoatProvider(new BoatClient(config)).inspect("bx_1").catch((e) => e);
    assert.ok(seam instanceof ProviderError);
    assert.deepEqual([seam.code, seam.lasting, seam.detail], ["unavailable", false, "unreachable"], "a timeout or outage passes");
  });
});
