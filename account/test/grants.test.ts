// The admin's grant, end to end against the real service, the boat stand-in and a simulated
// guest identity: granted while sales are paused, rented through the normal flow with no Creem
// checkout, made from the template, joined, idle-stopped, woken, revoked, exported and deleted.
import assert from "node:assert/strict";
import { createHmac, createPublicKey, diffieHellman, generateKeyPairSync } from "node:crypto";
import { it } from "node:test";
import { admin, boat, call, clock, creem, DAY, db, hold, mail, MINUTE, minuteJob, overview, setCapacity, signIn, testEnv, useService } from "./http.ts";

useService({ BOAT_LIVE: "1" }, true);

const SETUP = "set_abcdefghijklmnopqrstuv";

function guestKeys() {
  const pair = generateKeyPairSync("x25519");
  return { pair, computerKey: pair.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url") };
}

it("a granted sandbox skips checkout and runs the same lifecycle, and revoking it ends like a plan", async () => {
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  await setCapacity(1);
  assert.equal((await admin("POST", "/pauses", { reason: "not on sale yet" })).status, 201);
  const token = await signIn("owner@example.com");
  const stranger = await signIn("stranger@example.com");
  assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");

  const granted = await admin("POST", "/grants", { email: " Owner@Example.com ", plan: "starter", note: "the owner's test" });
  assert.equal(granted.status, 201, granted.text);
  assert.equal(granted.json.email, "owner@example.com");
  assert.equal(granted.json.count, 1);
  const grantId = granted.json.id;

  // The grantee sees the granted plan on sale; everyone else sees the pause.
  const mine = (await call("GET", "/v1/availability", { token })).json;
  assert.equal(mine.sales, "open");
  assert.deepEqual(mine.plans.map((p: any) => [p.id, p.available]), [["starter", true], ["pro", false], ["max", false]]);
  assert.equal((await call("GET", "/v1/availability", { token: stranger })).json.sales, "paused");
  assert.equal((await call("GET", "/v1/availability", { token: "not-a-session" })).json.sales, "paused", "a bad session is just anonymous");
  assert.equal((await hold(stranger, "starter")).status, 409);

  // The normal rent flow: the hold comes back paid, pointing at the after-payment page; Creem never hears of it.
  const creemCalls = creem().calls.length;
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: SETUP } });
  assert.equal(held.status, 201, held.text);
  assert.equal(held.json.state, "paid");
  // The broker has begun this grant before the first minute job.
  assert.equal(db().get<{n: number}>("SELECT COUNT(*) AS n FROM rentals WHERE claim_hash IS NOT NULL")!.n, 1);
  assert.equal(held.json.checkoutUrl, `${testEnv().PUBLIC_BASE_URL}/v1/sandbox/paid`);
  assert.equal((await call("GET", `/v1/holds/${held.json.id}`, { token })).json.state, "paid");
  const subs = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions;
  assert.equal(subs.length, 1);
  const subscription = subs[0];
  assert.equal(subscription.status, "active");
  assert.equal(subscription.sandbox.plan, "starter");
  assert.equal(subscription.sandbox.state, "starting");
  assert.equal(subscription.granted, true, "the app says a granted plan is managed outside billing");
  assert.equal(subscription.sandbox.exportUntil, null, "nothing to export while it runs");
  const sandboxId: string = subscription.sandbox.id;
  // A grant is used up by its sandbox: the next hold is an ordinary sale, refused while paused.
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly" } })).json.error, "sales_paused");
  // No payment to change (Cancel works: test/resubscribe.test.ts).
  assert.equal((await call("POST", `/v1/subscriptions/${subscription.id}/change`, { token, body: { plan: "pro", billing: "monthly" } })).json.error, "granted_plan");
  assert.equal((await overview()).liveUnits, 1, "a grant counts against capacity");

  // The machine is made from the template, with the claim delivered as a file and nothing of the account's.
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  const machine = [...boat().machines.values()][0];
  assert.equal(machine.from, "kuvo-test");
  assert.equal(machine.type, "small");
  assert.equal(machine.ttlSeconds, 7200);
  const claim = machine.env.KUVO_RENTAL_CLAIM;
  assert.equal(machine.files[0].content, `KUVO_RENTAL_ID=${sandboxId}\nKUVO_RENTAL_CLAIM=${claim}\nKUVO_RENTAL_BROKER=https://broker.test/\n`);

  // The guest claims, the main seals it an invitation, the guest joins and the main confirms.
  const path = `/v1/rentals/${sandboxId}`;
  const { pair, computerKey } = guestKeys();
  const registered = await call("POST", `${path}/claim`, { body: { claim, computerKey } });
  assert.equal(registered.status, 200, registered.text);
  assert.equal((await call("POST", `${path}/bind`, { token, body: { setupId: SETUP, computerKey, invitation: "opaque-encrypted-invitation" } })).status, 200);
  const brokerKey = createPublicKey({ key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(registered.json.brokerKey, "base64url")]), format: "der", type: "spki" });
  const shared = diffieHellman({ privateKey: pair.privateKey, publicKey: brokerKey }).toString("hex");
  let nonce = 0, demandRevision = 0;
  const heartbeat = async (drained: boolean) => {
    const at = clock.now();
    nonce++;
    const proof = createHmac("sha256", shared).update(JSON.stringify(["rental-heartbeat-v1", sandboxId, nonce, at, 0, null, drained, true, demandRevision])).digest("hex");
    const answer = await call("POST", `${path}/heartbeat`, { body: { nonce, at, revision: 0, deadline: null, drained, joined: true, demandRevision, proof } });
    assert.equal(answer.status, 200, answer.text);
    demandRevision = answer.json.demandRevision;
    return answer.json;
  };
  assert.equal((await heartbeat(false)).invitation, "opaque-encrypted-invitation");
  assert.equal((await call("POST", `${path}/joined`, { token, body: { setupId: SETUP, computerKey } })).status, 200);
  assert.equal((await heartbeat(false)).mayWork, true);
  await minuteJob();
  const sandbox = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  assert.equal((await sandbox()).state, "ready");
  assert.equal((await sandbox()).computerKey, computerKey);

  // Idle for 15 minutes: the guest reports drained and the broker stops the machine.
  clock.advance(15 * MINUTE);
  await heartbeat(true);
  await minuteJob();
  assert.equal(machine.state, "archived");
  await minuteJob(); // the next look sees it stopped
  assert.equal((await call("GET", path, { token })).json.phase, "sleeping");

  // Opening it wakes it.
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 202);
  await minuteJob();
  assert.equal(machine.state, "ready");
  assert.equal((await heartbeat(false)).mayWork, true);

  // A standing grant renews itself and never asks Creem.
  clock.advance(25 * DAY);
  await heartbeat(false);
  await minuteJob();
  assert.ok(Date.parse((await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].periodEnd) > clock.now() + 29 * DAY);
  assert.equal(creem().calls.length, creemCalls, "Creem never heard of the granted sandbox");

  // Revoking ends it as a plan ends: stopped, kept for export, mailed, then deleted after the 3-day window.
  const revoked = await admin("POST", `/grants/${grantId}/revoke`);
  assert.equal(revoked.status, 200, revoked.text);
  assert.ok(revoked.json.revokedAt);
  assert.equal((await overview()).liveUnits, 0, "its units are free again");
  assert.equal((await heartbeat(false)).paid, false);
  await minuteJob();
  assert.equal(machine.state, "archived");
  const ended = (await call("GET", path, { token })).json;
  assert.equal(ended.phase, "export");
  assert.equal(ended.exportUntil, clock.now() + 3 * DAY);
  const endedSub = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0];
  assert.equal(endedSub.sandbox.state, "ended");
  assert.equal(endedSub.sandbox.exportUntil, new Date(clock.now() + 3 * DAY).toISOString(), "the app counts the days to export from it");
  assert.equal(mail.to("owner@example.com").filter((m) => m.subject.endsWith("has ended")).length, 1);
  assert.equal((await call("POST", `${path}/wake`, { token })).status, 409);
  const exported = await call("GET", `${path}/export?format=chunks-v1`, { token });
  assert.equal(exported.status, 200, exported.text);
  assert.deepEqual(exported.json.entries.map((entry: any) => entry.name), ["generation-000000.tar.zst"]);
  assert.equal((await call("GET", "/v1/availability", { token })).json.sales, "paused", "a revoked grant shows nothing on sale");
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal((await call("GET", path, { token })).json.phase, "deleted");
  const deleted = boat().calls.find((c) => c.method === "DELETE");
  assert.equal(deleted?.headers["x-ascii-confirm-delete"], machine.id);

  // Revoking again is harmless.
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`)).status, 200);
  const listed = (await admin("GET", "/grants")).json.grants;
  assert.equal(listed.length, 1);
  assert.equal(listed[0].used, 1);
  assert.deepEqual(listed[0].sandboxes, [{ id: sandboxId, state: "ended", phase: "deleted" }]);
  assert.equal(creem().calls.length, creemCalls);
});

it("a grant is the grantee's only, counts against capacity and keeps the account's limits", async () => {
  await setCapacity(0);
  const token = await signIn("owner@example.com");
  const other = await signIn("other@example.com");
  assert.equal((await admin("POST", "/grants", { email: "owner@example.com", plan: "pro", count: 2 })).status, 201);
  assert.equal((await admin("POST", "/grants", { email: "big@example.com", plan: "starter", count: 10 })).json.count, 10);
  assert.equal((await admin("POST", "/grants", { email: "big@example.com", plan: "starter", count: 11 })).status, 400);
  assert.equal((await admin("POST", "/grants", { email: "not an email", plan: "pro" })).status, 400);
  assert.equal((await admin("POST", "/grants", { email: "owner@example.com", plan: "huge" })).status, 400);
  assert.equal((await call("POST", "/v1/admin/grants", { body: { email: "owner@example.com", plan: "pro" }, token })).status, 404, "only the admin grants");

  // No room: the grant waits for capacity like any sale.
  const full = await call("GET", "/v1/availability", { token });
  assert.equal(full.json.plans.find((p: any) => p.id === "pro").available, false);
  assert.equal((await hold(token, "pro")).json.error, "sold_out");
  await setCapacity(4);
  assert.equal((await hold(other, "pro")).status, 201, "someone else buys through Creem as usual");
  const first = await hold(token, "pro");
  assert.equal(first.status, 201, first.text);
  assert.equal(first.json.state, "paid");
  // The other buyer's open hold holds two units, the grant's sandbox two: nothing left.
  assert.equal((await hold(token, "pro")).json.error, "sold_out");
  assert.equal((await overview()).usedUnits, 4);
  // A grant's licence comes with Medium, as with a paid one.
  assert.equal((await call("GET", "/v1/licence", { token })).json.via, "plan");
});

it("a revoke with erase cannot bypass the export window", async () => {
  await setCapacity(1);
  const token = await signIn("owner@example.com");
  const grantId = (await admin("POST", "/grants", { email: "owner@example.com", plan: "starter" })).json.id;
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "yearly", setupId: SETUP } })).json.state, "paid");
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`)).status, 200);
  await minuteJob();
  assert.equal(boat().machines.size, 1, "kept for export");
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`, { erase: "yes" })).status, 400);
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`, { erase: true })).status, 200);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  const sandboxId = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox.id;
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "deleted");
});
