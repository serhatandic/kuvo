// What a rented computer can reach, as far as it can be checked here (the rest is verified on
// boat itself; account/README.md, "Isolation"):
// - the broker host answers its own claim and heartbeat and nothing else, in the service and in
//   the nginx block in front of it;
// - one rental's claim or key does nothing for another rental;
// - the machine is made with a names-only outbound allowlist (so only 80 and 443, never port 25),
//   inbound only from boat, no account secrets and no monitoring, and the settings refuse an
//   allowlist that would open every port or reach the account API.
import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { request } from "node:http";
import { it } from "node:test";
import { parseBoat } from "../src/config.ts";
import { ADMIN_KEY, boat, buy, call, deps, minuteJob, serviceBase, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

/** A request as nginx passes it from sandbox-broker.kuvo.run (fetch can't set Host). */
function onBroker(method: string, path: string, body?: object, token?: string): Promise<{ status: number; text: string }> {
  const target = new URL(serviceBase());
  const payload = body === undefined ? undefined : JSON.stringify(body);
  return new Promise((resolve, reject) => {
    const req = request({ host: target.hostname, port: target.port, method, path, headers: {
      host: "broker.test", "x-real-ip": "198.51.100.7",
      ...(payload === undefined ? {} : { "content-type": "application/json", "content-length": Buffer.byteLength(payload) }),
      ...(token ? { authorization: `Bearer ${token}` } : {}),
    } }, (res) => {
      let text = "";
      res.on("data", (chunk) => { text += chunk; });
      res.on("end", () => resolve({ status: res.statusCode!, text }));
    });
    req.on("error", reject);
    req.end(payload);
  });
}

const key = () => generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");

it("the broker host answers a rental's claim and heartbeat and nothing else", async () => {
  await setCapacity(4);
  const token = await signIn("tenant-a@example.com");
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-a" } });
  await minuteJob();
  const claim = [...boat().machines.values()][0].env.KUVO_RENTAL_CLAIM;

  // Even with the admin key or a session, nothing else is there.
  for (const [method, path, credential] of [
    ["GET", "/v1/admin/overview", ADMIN_KEY], ["PUT", "/v1/admin/capacity", ADMIN_KEY], ["POST", "/v1/admin/grants", ADMIN_KEY],
    ["GET", "/v1/me", token], ["GET", "/v1/subscriptions", token], ["POST", "/v1/holds", token], ["POST", "/v1/billing/portal", token],
    ["GET", `/v1/rentals/${sandboxId}`, token], ["POST", `/v1/rentals/${sandboxId}/wake`, token], ["GET", `/v1/rentals/${sandboxId}/export`, token],
    ["POST", `/v1/rentals/${sandboxId}/bind`, token], ["POST", "/v1/rentals/wake-from-relay", "test-wake-secret-0123456789abcdefgh"],
    ["POST", "/v1/webhooks/creem", undefined], ["GET", "/v1/availability", undefined], ["POST", "/analytics/v1/batch", undefined],
    ["GET", "/health", undefined], ["GET", `/v1/rentals/${sandboxId}/claim`, undefined], ["POST", `/v1/rentals/${sandboxId}/claim/..%2F..%2Fadmin%2Foverview`, undefined],
  ] as const) {
    const answer = await onBroker(method, path, {}, credential);
    assert.equal(answer.status, 404, `${method} ${path} on the broker host: ${answer.text}`);
  }
  // Its own two routes reach the service (and its checks).
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/claim`, { claim, computerKey: key() })).status, 200);
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/heartbeat`, { nonce: 1 })).status, 400);
  // With a real boat, the account API's name doesn't answer them at all.
  deps().config.boat!.live = true;
  try {
    assert.equal((await call("POST", `/v1/rentals/${sandboxId}/heartbeat`, { body: { nonce: 1 } })).status, 404);
    assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/heartbeat`, { nonce: 1 })).status, 400);
  } finally { deps().config.boat!.live = false; }
  // Not with a trailing slash, on any name.
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/heartbeat/`, { nonce: 1 })).status, 404);
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/claim/`, { body: { claim, computerKey: key() } })).status, 404);
  assert.equal((await call("POST", "/v1/rentals/wake-from-relay/", { token: "test-wake-secret-0123456789abcdefgh", body: {}, headers: { "x-real-ip": "" } })).status, 404);
});

it("one rental's claim does nothing for another's", async () => {
  await setCapacity(4);
  const a = await signIn("tenant-a@example.com"), b = await signIn("tenant-b@example.com");
  const rentalA = (await buy(a, "starter")).sandboxId, rentalB = (await buy(b, "starter")).sandboxId;
  await call("POST", `/v1/rentals/${rentalA}/bind`, { token: a, body: { setupId: "setup-a" } });
  await call("POST", `/v1/rentals/${rentalB}/bind`, { token: b, body: { setupId: "setup-b" } });
  await minuteJob();
  const claimOf = (rental: string) => [...boat().machines.values()].find((m) => m.labels["kuvo-rental"] === rental).env.KUVO_RENTAL_CLAIM;
  assert.equal((await call("POST", `/v1/rentals/${rentalB}/claim`, { body: { claim: claimOf(rentalA), computerKey: key() } })).status, 401);
  const keyA = key();
  assert.equal((await call("POST", `/v1/rentals/${rentalA}/claim`, { body: { claim: claimOf(rentalA), computerKey: keyA } })).status, 200);
  // The same computer key can't be bound to a second rental either.
  assert.equal((await call("POST", `/v1/rentals/${rentalB}/claim`, { body: { claim: claimOf(rentalB), computerKey: keyA } })).status, 401);
  // A guest can't read or wake another's rental: those need the owning account.
  assert.equal((await call("POST", `/v1/rentals/${rentalA}/wake`, { token: b })).status, 404);
});

it("machines get a names-only allowlist, boat-only inbound, no account secrets, no monitoring", async () => {
  await setCapacity(4);
  const token = await signIn("tenant-a@example.com");
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-a" } });
  await minuteJob();
  const create = boat().calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
  assert.deepEqual(create.body.network, { mode: "allow", allow: ["broker.test"], inbound: "boat-only" });
  assert.equal(create.body.noEnv, true);
  assert.equal(create.body.monitoring, false);
  assert.equal(create.body.hostedPorts, undefined);
  assert.equal(create.body.setupScript, undefined, "the service never runs anything inside a machine");
  assert.equal(JSON.stringify(create.body).includes(boat().key), false);
});

it("the settings refuse an allowlist that opens every port or reaches the account API", () => {
  const account = { signinSecret: "s".repeat(40), adminKey: "a".repeat(40), publicBaseUrl: new URL("https://api.kuvo.run") };
  const env = (allow: string) => ({ BOAT_LIVE: "1", BOAT_API_BASE: "https://boat.dev/api/v1", BOAT_API_KEY: "boat_placeholder_not_a_real_key_000",
    BOAT_TEMPLATE: "kuvo-rental", BOAT_BROKER_URL: "https://sandbox-broker.kuvo.run", BOAT_BROKER_SECRET: "b".repeat(40),
    BOAT_RELAY_WAKE_SECRET: "r".repeat(40), BOAT_NETWORK_ALLOW: `sandbox-broker.kuvo.run,${allow}` });
  assert.equal(parseBoat(env("link.kuvo.run"), account).problem, null);
  for (const allow of ["203.0.113.5", "203.0.113.0/24", "smtp.example.com:25", "*", "*.kuvo.run", "api.kuvo.run", "*.boat.dev", "boat.dev", "https://github.com", "[2001:db8::1]"]) {
    const { boat: config, problem } = parseBoat(env(allow), account);
    assert.equal(config, null, allow);
    assert.match(problem ?? "", /BOAT_NETWORK_ALLOW/, allow);
  }
});

it("the nginx block for the broker host passes only the claim and heartbeat", () => {
  const conf = readFileSync(new URL("../nginx/kuvo-sandbox-broker.conf", import.meta.url), "utf8")
    .split("\n").map((line) => line.replace(/#.*$/, "")).join("\n");
  const https = conf.slice(0, conf.indexOf("listen-http.conf"));
  assert.match(https, /server_name sandbox-broker\.kuvo\.run;/);
  // Every location that reaches the service, and what each matches.
  // (A location's pattern can hold braces itself, like {1,76}: its block opens at the line's last brace.)
  const locations: { match: string; body: string }[] = [];
  for (let at = https.indexOf("location "); at !== -1; at = https.indexOf("location ", at + 1)) {
    const lineEnd = https.indexOf("\n", at);
    const open = https.lastIndexOf("{", lineEnd);
    let depth = 1, end = open + 1;
    for (; depth > 0; end++) depth += https[end] === "{" ? 1 : https[end] === "}" ? -1 : 0;
    locations.push({ match: https.slice(at + "location ".length, open).trim(), body: https.slice(open + 1, end - 1) });
  }
  const proxied = locations.filter((l) => l.body.includes("proxy_pass"));
  assert.equal(proxied.length, 1, "exactly one location reaches the service");
  const [kind, quoted] = proxied[0]!.match.split(/\s+/);
  assert.equal(kind, "~", "a case-sensitive regex, anchored");
  // nginx ends an unquoted pattern at its first brace, so one with braces must be quoted.
  assert.match(quoted!, /^"\^.*\$"$/, "quoted, as nginx needs a pattern with braces");
  const route = new RegExp(quoted!.slice(1, -1));
  assert.ok(route.test("/v1/rentals/sbx_0123abcd/claim") && route.test("/v1/rentals/sbx_0123abcd/heartbeat"));
  for (const path of ["/v1/admin/overview", "/v1/rentals/sbx_1/wake", "/v1/rentals/wake-from-relay", "/v1/rentals/sbx_1/export",
    "/v1/rentals/sbx_1/claim/x", "/v1/rentals/sbx_1/../../admin/claim", "/v1/me", "/health", "/v1/rentals/sbx_1/bind"]) assert.equal(route.test(path), false, path);
  assert.match(proxied[0]!.body, /\$request_method != POST/);
  assert.ok(locations.some((l) => l.match === "/" && /return 404/.test(l.body)), "everything else is not found");
  // The account API's own name refuses the guest routes, so they're only reachable on the broker host.
  const api = readFileSync(new URL("../nginx/kuvo-account.conf", import.meta.url), "utf8");
  const refused = [...api.matchAll(/location ~ (\S+) \{ access_log off; return 404; \}/g)].map((m) => new RegExp(m[1]!));
  for (const path of ["/v1/rentals/sbx_1/claim", "/v1/rentals/sbx_1/heartbeat/", "/v1/rentals/wake-from-relay", "/v1/rentals/wake-from-relay//"]) {
    assert.ok(refused.some((re) => re.test(path)), `api.kuvo.run refuses ${path}`);
  }
});
