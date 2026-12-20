// Several sandboxes of one plan in one checkout: the hold takes count × the plan's units, Creem
// bills one subscription for that many, and it makes that many sandboxes and rentals.
import assert from "node:assert/strict";
import { it } from "node:test";
import { admin, boat, call, creem, db, deliver, freshIp, minuteJob, overview, pay, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

const holdMany = (token: string, plan: string, count: unknown, extra: object = {}) =>
  call("POST", "/v1/holds", { token, body: { plan, billing: "monthly", count, ...extra }, ip: freshIp() });

it("three of a plan in one checkout: one subscription, three sandboxes, three rentals, and they end together", async () => {
  await setCapacity(10);
  const token = await signIn("team@example.com");
  const held = await holdMany(token, "pro", 3);
  assert.equal(held.status, 201, held.text);
  assert.deepEqual([held.json.quantity, held.json.units], [3, 6]);
  assert.equal(creem().calls.findLast((c) => c.path === "/v1/checkouts")!.body!.units, 3, "Creem bills the price three times");
  assert.equal((await overview()).heldUnits, 6);

  const subscriptionId = await pay(held.json.checkoutUrl);
  const subs = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions;
  assert.equal(subs.length, 1);
  const sandboxes: any[] = subs[0].sandboxes;
  assert.equal(sandboxes.length, 3);
  assert.equal(new Set(sandboxes.map((s) => s.id)).size, 3);
  assert.deepEqual(sandboxes.map((s) => [s.plan, s.state]), [["pro", "starting"], ["pro", "starting"], ["pro", "starting"]]);
  assert.equal(subs[0].sandbox.id, sandboxes[0].id, "the first one where older apps look");
  assert.deepEqual([(await overview()).liveUnits, (await overview()).heldUnits], [6, 0]);
  assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM sandboxes WHERE hold_id = ?", held.json.id)?.n, 3);

  for (const sandbox of sandboxes) {
    assert.equal((await call("POST", `/v1/rentals/${sandbox.id}/bind`, { token, body: { setupId: "setup-team" } })).status, 200);
  }
  await minuteJob();
  assert.equal(boat().machines.size, 3);
  assert.deepEqual([...boat().machines.values()].map((m) => m.env.KUVO_RENTAL_ID).sort(), sandboxes.map((s) => s.id).sort());

  // The webhook repeated changes nothing.
  await deliver(creem().setStatus(subscriptionId, "active"));
  assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM sandboxes")?.n, 3);

  await deliver(creem().setStatus(subscriptionId, "canceled"));
  const ended = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandboxes;
  assert.deepEqual(ended.map((s: any) => s.state), ["ended", "ended", "ended"]);
  assert.equal((await overview()).liveUnits, 0);
});

it("a count is held against capacity and the account's ten, one at a time for a resubscribe, and a grant covers it whole", async () => {
  await setCapacity(5);
  const token = await signIn("many@example.com");
  assert.equal((await holdMany(token, "pro", 3)).json.error, "sold_out", "6 units don't fit in 5");
  assert.equal((await holdMany(token, "pro", 11)).status, 400);
  assert.equal((await holdMany(token, "pro", 0)).status, 400);
  assert.equal((await holdMany(token, "pro", "2")).status, 400);
  assert.equal((await holdMany(token, "starter", 2, { resubscribe: "sbx_none" })).status, 404);

  await setCapacity(40);
  const nine = await holdMany(token, "starter", 9);
  assert.equal(nine.status, 201, nine.text);
  await pay(nine.json.checkoutUrl);
  assert.equal((await holdMany(token, "starter", 2)).json.error, "sandbox_limit", "nine live and two more is eleven");
  const tenth = await holdMany(token, "starter", 1);
  assert.equal(tenth.status, 201, tenth.text);

  // A grant for three, taken in one go: no checkout, one granted subscription for three sandboxes.
  assert.equal((await admin("POST", "/grants", { email: "granted@example.com", plan: "starter", count: 3 })).status, 201);
  const granted = await signIn("granted@example.com");
  const calls = creem().calls.length;
  assert.equal((await holdMany(granted, "starter", 4)).status, 409);
  assert.equal(creem().calls.length, calls);
  const offers = (await call("GET", "/v1/availability", { token: granted })).json;
  assert.equal(offers.plans.find((p: any) => p.id === "starter").most, 3);
  const taken = await holdMany(granted, "starter", 3);
  assert.equal(taken.status, 201, taken.text);
  assert.equal(taken.json.state, "paid");
  assert.equal(creem().calls.length, calls);
  const subs = (await call("GET", "/v1/subscriptions", { token: granted })).json.subscriptions;
  assert.deepEqual([subs.length, subs[0].granted, subs[0].sandboxes.length], [1, true, 3]);
  assert.equal((await admin("GET", "/grants")).json.grants[0].used, 3);
  // The grant is used up: a fourth goes to Creem's checkout.
  const fourth = await holdMany(granted, "starter", 1);
  assert.equal(fourth.status, 201, fourth.text);
  assert.equal(fourth.json.state, undefined);
});
