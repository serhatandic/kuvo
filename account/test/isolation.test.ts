// What a rented computer can reach, as far as it can be checked here (the rest is verified on
// boat itself; account/README.md, "Isolation"):
// - the broker host answers its own claim and heartbeat and nothing else, in the service and in
//   the nginx block in front of it;
// - one rental's claim or key does nothing for another rental;
// - the machine is made with open outbound (boat blocks port 25; the template's rules keep Kuvo's
//   user off private and metadata addresses), no account secrets and no monitoring, and inbound
//   only from boat unless BOAT_INBOUND=open says otherwise.
import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { request } from "node:http";
import { it } from "node:test";
import { BoatClient } from "../src/boat.ts";
import { FakeBoat } from "./fake-boat.ts";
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
    ["GET", "/health", undefined], ["GET", `/v1/rentals/${sandboxId}/claim`, undefined],
  ] as const) {
    const answer = await onBroker(method, path, {}, credential);
    assert.equal(answer.status, 404, `${method} ${path} on the broker host: ${answer.text}`);
  }
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/claim/..%2F..%2Fadmin%2Foverview`)).status, 400);
  // Its own two routes reach the service (and its checks).
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/claim`, { claim, computerKey: key() })).status, 200);
  assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/heartbeat`, { nonce: 1 })).status, 400);
  // With a real boat, the account API's name doesn't answer them at all.
  deps().config.rentals!.hostOnly = true;
  try {
    assert.equal((await call("POST", `/v1/rentals/${sandboxId}/heartbeat`, { body: { nonce: 1 } })).status, 404);
    assert.equal((await onBroker("POST", `/v1/rentals/${sandboxId}/heartbeat`, { nonce: 1 })).status, 400);
  } finally { deps().config.rentals!.hostOnly = false; }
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

it("machines get open outbound, inbound only from boat, no account secrets, no monitoring", async () => {
  await setCapacity(4);
  const token = await signIn("tenant-a@example.com");
  const { sandboxId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-a" } });
  await minuteJob();
  const create = boat().calls.find((c) => c.method === "POST" && c.path === "/sandboxes")!;
  assert.deepEqual(create.body.network, { mode: "open", inbound: "boat-only" }, "open outbound like a person's computer; the template's rules keep Kuvo off private addresses");
  assert.equal(create.body.noEnv, true);
  assert.equal(create.body.monitoring, false);
  assert.equal(create.body.hostedPorts, undefined);
  assert.equal(create.body.setupScript, undefined, "the service never runs anything inside a machine");
  assert.equal(JSON.stringify(create.body).includes(boat().key), false);
});

it("inbound is opened only when BOAT_INBOUND=open says so", async () => {
  const fake = new FakeBoat();
  await fake.start();
  try {
    fake.expectNetwork = undefined;
    const client = new BoatClient({ live: false, base: new URL(fake.base), apiKey: fake.key, accountKey: fake.accountKey, start: { from: "kuvo-test" }, inboundBoatOnly: false, exportHosts: [] });
    await client.create("sbx_inbound", "small", 60, "claim", "https://broker.test/", "sbx_inbound.1");
    assert.equal(fake.calls.at(-1)!.body.network, undefined, "no network field: boat's default");
  } finally { await fake.stop(); }
});

/** The broker host's https server block (comments left out), and each of its locations. */
function brokerLocations() {
  const conf = readFileSync(new URL("../nginx/kuvo-sandbox-broker.conf", import.meta.url), "utf8")
    .split("\n").map((line) => line.replace(/#.*$/, "")).join("\n");
  const https = conf.slice(0, conf.indexOf("listen-http.conf"));
  assert.match(https, /server_name sandbox-broker\.kuvo\.run;/);
  // Every location, and what each matches.
  // (A location's pattern can hold braces itself, like {1,76}: its block opens at the line's last brace.)
  const locations: { match: string; body: string }[] = [];
  for (let at = https.indexOf("location "); at !== -1; at = https.indexOf("location ", at + 1)) {
    const lineEnd = https.indexOf("\n", at);
    const open = https.lastIndexOf("{", lineEnd);
    let depth = 1, end = open + 1;
    for (; depth > 0; end++) depth += https[end] === "{" ? 1 : https[end] === "}" ? -1 : 0;
    locations.push({ match: https.slice(at + "location ".length, open).trim(), body: https.slice(open + 1, end - 1) });
    at = end - 1;
  }
  return locations;
}

it("the nginx block for the broker host passes only the claim and heartbeat", () => {
  const locations = brokerLocations();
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

// INTERIM (rentals without a template, BOAT_SETUP_*): nginx serves the published Linux pack itself.
it("the broker host serves a published pack from disk, GET only, cached for good, capped per address by connections", () => {
  const locations = brokerLocations();
  const packs = locations.filter((l) => l.body.includes("/opt/edge/nginx/rental-pack/"));
  assert.equal(packs.length, 1);
  const pack = packs[0]!;
  const [kind, quoted] = pack.match.split(/\s+/);
  assert.equal(kind, "~");
  assert.match(quoted!, /^"\^.*\$"$/, "quoted, as nginx needs a pattern with braces");
  const route = new RegExp(quoted!.slice(1, -1));
  assert.equal(route.exec("/v1/rental-pack/box-0.8.0-beta.66-x86_64-unknown-linux-musl.tar.gz")?.groups?.kuvo_pack, "box-0.8.0-beta.66-x86_64-unknown-linux-musl.tar.gz");
  assert.ok(route.test("/v1/rental-pack/box-0.8.0-x86_64-unknown-linux-musl.tar.gz"));
  for (const path of ["/v1/rental-pack/private.tar.gz", "/v1/rental-pack/box-0.8.0-darwin.tar.gz", "/v1/rental-pack/", "/v1/rental-pack/a/b.tar.gz", "/v1/rental-pack/../boxes.tar.gz", "/v1/rental-pack/x.tar.gz/", "/v1/rental-pack/boxes.json",
    "/v1/rental-pack/x.tar.gz?x", "/v1/rental-pack/%2e%2e.tar.gz", `/v1/rental-pack/${"a".repeat(101)}.tar.gz`, "/v1/rentals/sbx_1/claim"]) assert.equal(route.test(path), false, path);
  assert.match(pack.body, /^\s*alias \/opt\/edge\/nginx\/rental-pack\/\$kuvo_pack;$/m);
  assert.match(pack.body, /limit_except GET \{\s*deny all;\s*\}/);
  assert.match(pack.body, /^\s*access_log off;$/m);
  assert.match(pack.body, /^\s*default_type application\/gzip;$/m);
  assert.match(pack.body, /add_header X-Content-Type-Options "nosniff" always;/);
  assert.match(pack.body, /add_header Cache-Control "public, max-age=31536000, immutable";/);
  assert.match(pack.body, /add_header Strict-Transport-Security "max-age=31536000" always;/, "said again, as a location's add_header replaces the server's");
  assert.equal(/proxy_pass|limit_req/.test(pack.body), false, "never reaches the service; not a request rate");
  assert.match(pack.body, /^\s*limit_conn kuvobroker_pack_net 20;$/m);
  const common = readFileSync(new URL("../../relay/nginx/01-kuvo-common.conf", import.meta.url), "utf8");
  assert.match(common, /^limit_conn_zone \$kuvo_network zone=kuvobroker_pack_net:10m;$/m);
  // Everything else on the host stays not found.
  assert.ok(locations.some((l) => l.match === "/" && /return 404/.test(l.body)));
  assert.equal(locations.length, 3, "the guest routes, the pack, and not found");
});
