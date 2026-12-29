// A plan change Creem was being asked for when the answer was lost, or when the service stopped: what's
// outstanding is written down first, so its room comes back and a planned downgrade stays planned.
import assert from "node:assert/strict";
import { it } from "node:test";
import { ADMIN_EMAIL, buy, call, checkoutIdOf, clock, creem, DAY, db, deliver, deps, hold, HOUR, mail, matches, MINUTE, minuteJob, overview, PRODUCT_IDS, restart, setCapacity, signIn, useService } from "./http.ts";

useService();

it("a session check notices changes to this account's plans without returning the list", async () => {
  await setCapacity(10);
  const token = await signIn("watch@example.com");
  const options = { token, headers: { "kuvo-plan-revision": "1" } };
  const check = async () => {
    const me = await call("GET", "/v1/me", options);
    assert.equal(me.status, 200);
    assert.equal(me.json.subscriptions, undefined);
    const revision = me.headers.get("kuvo-plan-revision");
    assert.ok(revision);
    assert.equal((await call("GET", "/v1/subscriptions", options)).headers.get("kuvo-plan-revision"), revision);
    return revision;
  };
  const empty = await check();
  assert.equal((await call("GET", "/v1/me", { token })).headers.get("kuvo-plan-revision"), null);
  const { subscriptionId } = await buy(token, "pro");
  const paid = await check();
  assert.notEqual(paid, empty);
  await setCapacity(2);
  assert.equal(await check(), paid, "room for other plans isn't a change to this one");
  assert.equal((await call("POST", `/v1/subscriptions/${subscriptionId}/cancel`, { token })).status, 200);
  assert.notEqual(await check(), paid);
});

for (const event of ["claim", "revoke"]) it(`the plan revision notices a rental ${event} when the visible list is unchanged`, async () => {
  await setCapacity(10);
  const token = await signIn("holder@example.com");
  const { sandboxId } = await buy(token, "pro");
  db().run("INSERT OR IGNORE INTO rentals (sandbox_id, phase) VALUES (?, 'getting_ready')", sandboxId);
  if (event === "revoke") {
    db().run("UPDATE sandboxes SET state='ended' WHERE id=?", sandboxId);
    db().run("UPDATE rentals SET phase='deleting',ended_at=?,erase_requested=1 WHERE sandbox_id=?", clock.now(), sandboxId);
  }
  const options = { token, headers: { "kuvo-plan-revision": "1" } };
  const before = await call("GET", "/v1/subscriptions", options);
  if (event === "claim") db().run("UPDATE rentals SET guest_key=? WHERE sandbox_id=?", "a".repeat(43), sandboxId);
  else db().run("UPDATE rentals SET erase_requested=2 WHERE sandbox_id=?", sandboxId);
  const after = await call("GET", "/v1/subscriptions", options);
  assert.equal(after.status, 200);
  assert.deepEqual(after.json, before.json);
  const revision = (await call("GET", "/v1/me", options)).headers.get("kuvo-plan-revision");
  assert.equal(revision, after.headers.get("kuvo-plan-revision"));
  assert.notEqual(revision, before.headers.get("kuvo-plan-revision"));
});

const change = (token: string, id: string, plan: string, billing = "monthly") => call("POST", `/v1/subscriptions/${id}/change`, { token, body: { plan, billing } });
const only = async (token: string) => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0];
const outstanding = () => db().get<{ n: number }>("SELECT COUNT(*) AS n FROM subscription_changes")!.n;

/** Medium, going down to Small at its renewal. */
async function goingDown(email: string) {
  await setCapacity(10);
  const token = await signIn(email);
  const { subscriptionId: id } = await buy(token, "pro");
  assert.equal((await change(token, id, "starter")).json.sandbox.pendingPlan, "starter");
  return { token, id };
}

it("an upgrade Creem refuses after the planned downgrade was taken back: it's planned again, at the lower price", async () => {
  const { token, id } = await goingDown("refused@example.com");
  creem().changeAnswers = ["ok", "refused"];
  assert.equal((await change(token, id, "max")).status, 409);
  assert.equal(creem().sub(id).productId, PRODUCT_IDS.starter_monthly);
  matches(await only(token), { sandbox: { plan: "pro", pendingPlan: "starter" } });
  await deliver(creem().renew(id));
  matches(await only(token), { sandbox: { plan: "starter", pendingPlan: null } });
});

it("Creem won't put the planned downgrade back either: the owner hears of it once, and its buyer can still cancel", async () => {
  const { token, id } = await goingDown("stuck@example.com");
  creem().changeAnswers = ["ok", ...Array(50).fill("refused")];
  assert.equal((await change(token, id, "max")).status, 409);
  for (let n = 0; n < 5; n++) { clock.advance(HOUR / 2 + MINUTE); await minuteJob(); }
  assert.equal(mail.to(ADMIN_EMAIL).filter((m) => m.text.includes(`Subscription ${id}: a change of its plan was cut off`)).length, 1);
  const cancelled = await call("POST", `/v1/subscriptions/${id}/cancel`, { token });
  assert.deepEqual([cancelled.status, cancelled.json.status, outstanding()], [200, "scheduled_cancel", 0]);
  assert.equal((await overview()).liveUnits, 2);
});

it("the service stops between the two: the next start plans the downgrade again and gives the room back", async () => {
  const { token, id } = await goingDown("stopped@example.com");
  // Creem takes the first of the two, and nothing after that call ever runs here.
  const client = deps().creem;
  const real = client.changeProduct.bind(client);
  let reached!: () => void;
  const stopped = new Promise<void>((resolve) => { reached = resolve; });
  client.changeProduct = async (...args) => { await real(...args); reached(); return new Promise(() => {}); };
  void change(token, id, "max").catch(() => {});
  await stopped;
  client.changeProduct = real;
  assert.equal(creem().sub(id).productId, PRODUCT_IDS.pro_monthly);
  assert.equal((await overview()).liveUnits, 4, "its room is taken while it isn't known how it ended");
  await restart();
  await minuteJob();
  assert.equal(creem().sub(id).productId, PRODUCT_IDS.starter_monthly);
  matches(await only(token), { sandbox: { plan: "pro", pendingPlan: "starter" } });
  assert.deepEqual([(await overview()).liveUnits, outstanding()], [2, 0]);
});

it("the service stops after taking the room and before asking Creem: the room is free again a minute after its start", async () => {
  await setCapacity(4);
  const token = await signIn("stranded@example.com");
  const { subscriptionId: id } = await buy(token, "starter");
  const client = deps().creem;
  const real = client.changeProduct.bind(client);
  let reached!: () => void;
  const stopped = new Promise<void>((resolve) => { reached = resolve; });
  client.changeProduct = async () => { reached(); return new Promise(() => {}); };
  void change(token, id, "max").catch(() => {});
  await stopped;
  client.changeProduct = real;
  assert.equal((await hold(await signIn("next@example.com"), "starter")).json.error, "sold_out");
  await restart();
  await minuteJob();
  matches(await overview(), { liveUnits: 1, freeUnits: 3 });
  matches(await only(token), { sandbox: { plan: "starter", pendingPlan: null } });
});

it("an upgrade whose answer was lost and that Creem did counts as done, and is charged once", async () => {
  await setCapacity(4);
  const token = await signIn("lost@example.com");
  const { subscriptionId: id } = await buy(token, "starter");
  creem().changeAnswers = ["lost"];
  const answer = await change(token, id, "pro");
  assert.equal(answer.status, 200, answer.text);
  matches(answer.json, { sandbox: { plan: "pro" } });
  // Lost, and Creem can't be asked how it ended either: asked again by its buyer, it isn't charged twice.
  const client = deps().creem;
  const read = client.subscription.bind(client);
  creem().changeAnswers = ["lost"];
  client.subscription = async () => { throw new Error("no answer"); };
  assert.equal((await change(token, id, "max")).status, 503);
  client.subscription = read;
  assert.equal((await change(token, id, "max")).status, 200);
  matches(await only(token), { sandbox: { plan: "max" } });
  assert.deepEqual(creem().upgrades().map((u) => u.productId), [PRODUCT_IDS.pro_monthly, PRODUCT_IDS.max_monthly]);
  assert.deepEqual([(await overview()).liveUnits, outstanding()], [4, 0]);
});

it("lost and not done: a minute's round finds out, after giving Creem time to finish", async () => {
  await setCapacity(4);
  const token = await signIn("dropped@example.com");
  const { subscriptionId: id } = await buy(token, "starter");
  creem().changeAnswers = ["dropped"];
  assert.equal((await change(token, id, "max")).status, 503);
  await minuteJob();
  assert.equal(outstanding(), 1);
  clock.advance(2 * MINUTE);
  await minuteJob();
  assert.deepEqual([(await overview()).liveUnits, outstanding()], [1, 0]);
});

it("which plans it can change to counts only what a change adds: with two units free, Medium can become Large", async () => {
  await setCapacity(4);
  const token = await signIn("room@example.com");
  const { subscriptionId: id } = await buy(token, "pro");
  const { plans } = (await call("GET", "/v1/availability", { token })).json;
  assert.equal(plans.find((p: any) => p.id === "max").available, false, "a new one doesn't fit");
  assert.deepEqual((await only(token)).changes, { starter: "room", pro: "room", max: "room" });
  await buy(await signIn("neighbour@example.com"), "starter");
  assert.deepEqual((await only(token)).changes, { starter: "room", pro: "room", max: "sold_out" });
  assert.equal((await change(token, id, "max")).json.error, "sold_out");
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  assert.deepEqual((await only(token)).changes, { starter: "room", pro: "room", max: "sales_paused" });
});

it("paid and set to end before we first heard of it: the sandbox is made and runs through the paid time", async () => {
  await setCapacity(4);
  for (const heard of ["webhook", "minute"] as const) {
    const token = await signIn(`${heard}@example.com`);
    const held = await hold(token, "starter");
    const paid = creem().pay(checkoutIdOf(held.json.checkoutUrl));
    if (heard === "minute") {
      // Known while it couldn't be sold: the minute's round makes it once it can.
      db().run("UPDATE owner_settings SET new_rentals = 'off'");
      db().run("UPDATE holds SET offered_in = NULL WHERE id = ?", held.json.id);
    }
    creem().sub(paid.subscriptionId).status = "scheduled_cancel";
    for (const event of paid.events) assert.equal((await deliver(event)).status, 200);
    if (heard === "minute") {
      assert.equal((await only(token)).sandbox, null);
      db().run("UPDATE owner_settings SET new_rentals = 'live'");
      await minuteJob();
    }
    matches(await only(token), { status: "scheduled_cancel", sandbox: { state: "live", plan: "starter" } });
  }
  clock.advance(30 * DAY + MINUTE);
  for (const id of creem().subscriptions.keys()) await deliver(creem().setStatus(id, "canceled"));
  assert.equal((await overview()).liveUnits, 0);
});
