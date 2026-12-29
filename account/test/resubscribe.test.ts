// Cancelling a sandbox and resubscribing while its machine is still kept brings back the same
// sandbox, machine and data, on a grant or paid through Creem; once it's gone, it can't.
import assert from "node:assert/strict";
import { it } from "node:test";
import { openProviderPause } from "../src/pauses.ts";
import { ADMIN_EMAIL, admin, boat, buy, call, checkoutIdOf, clock, creem, endPeriod, DAY, db, deps, deliver, mail, MINUTE, minuteJob, paid, pay, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

const SETUP = "set_abcdefghijklmnopqrstuv";

async function subscriptions(token: string): Promise<any[]> {
  return (await call("GET", "/v1/subscriptions", { token })).json.subscriptions;
}

it("a grantee cancels, the plan ends at its period's end, and Resubscribe brings back the same machine on the same grant", async () => {
  await setCapacity(10);
  const grant = await admin("POST", "/grants", { email: "owner@example.com", plan: "pro" });
  assert.equal(grant.status, 201, grant.text);
  const token = await signIn("owner@example.com");
  const held = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", setupId: SETUP } });
  assert.equal(held.status, 201, held.text);
  const [subscription] = await subscriptions(token);
  const sandboxId: string = subscription.sandbox.id;
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  const machine = [...boat().machines.values()][0];
  await registerMachine(sandboxId);

  // Cancel: it runs to the end of its period, then ends as a revoke would.
  const cancelled = await call("POST", `/v1/subscriptions/${subscription.id}/cancel`, { token });
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.equal(cancelled.json.status, "scheduled_cancel");
  assert.equal((await call("POST", `/v1/subscriptions/${subscription.id}/cancel`, { token })).json.error, "subscription_ended");
  clock.advance(15 * DAY);
  await minuteJob();
  assert.equal((await subscriptions(token))[0].sandbox.state, "starting", "still running inside its period");
  clock.advance(15 * DAY + MINUTE);
  await minuteJob();
  await minuteJob();
  const ended = (await subscriptions(token))[0];
  assert.equal(ended.status, "canceled");
  assert.equal(ended.sandbox.state, "ended");
  assert.ok(ended.sandbox.exportUntil);
  assert.equal(machine.state, "archived", "stopped and kept for export");
  assert.equal((await call("GET", `/v1/rentals/${sandboxId}`, { token })).json.phase, "export");

  // Resubscribe: the same sandbox, rental and machine, on the same grant, used once.
  const back = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(back.status, 201, back.text);
  assert.equal(back.json.state, "paid");
  const subs = await subscriptions(token);
  const live = subs.find((s) => s.status === "active");
  assert.notEqual(live.id, subscription.id);
  assert.equal(live.sandbox.id, sandboxId);
  assert.equal(live.sandbox.exportUntil, null);
  assert.equal(subs.find((s) => s.id === subscription.id).sandbox, null, "the old subscription no longer has it");
  const rental = (await call("GET", `/v1/rentals/${sandboxId}`, { token })).json;
  assert.deepEqual([rental.paid, rental.revoke, rental.exportUntil, rental.phase], [true, false, null, "sleeping"]);
  assert.equal((await admin("GET", "/grants")).json.grants[0].used, 1);
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/wake`, { token })).status, 202);
  await minuteJob();
  assert.deepEqual([...boat().machines.keys()], [machine.id], "no second machine");
  assert.equal(machine.state, "ready");

  // It's live again: nothing to bring back.
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } })).json.error, "not_resumable");
});

it("a paid sandbox resubscribed through Creem inside its window comes back; after the window, or someone else's, it can't", async () => {
  await setCapacity(10);
  const token = await signIn("payer@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-paid" } })).status, 200);
  await minuteJob();
  const machine = [...boat().machines.values()][0];
  await registerMachine(sandboxId);
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  clock.advance(DAY);
  await minuteJob();

  const stranger = await signIn("stranger@example.com");
  assert.equal((await call("POST", "/v1/holds", { token: stranger, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } })).status, 404);
  // Bringing an existing machine back is still a new paid checkout.
  openProviderPause(deps(), "boat", "failures", "Two accounts failed");
  const paused = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(paused.json.error, "sales_paused");
  const pause = db().get<{ id: string }>("SELECT id FROM provider_pauses WHERE kind='failures'")!;
  await admin("POST", "/pauses/" + pause.id + "/end");
  // A plan of another size works where the provider can change it (boat can).
  const held = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(held.status, 201, held.text);
  assert.ok(held.json.checkoutUrl, "a paid plan goes through Creem's checkout");
  // Asked again (the app was closed meanwhile): a checkout of its own, and the first gives up its spot.
  const second = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(second.status, 201, second.text);
  assert.equal((await call("GET", `/v1/holds/${held.json.id}`, { token })).json.state, "cancelled");
  creem().checkouts.get(checkoutIdOf(held.json.checkoutUrl))!.status = "expired";
  const again = await paid(token, second.json);
  assert.equal(again.sandboxId, sandboxId);
  assert.notEqual(again.subscriptionId, subscriptionId);
  assert.equal(db().get<{ plan: string; state: string }>("SELECT plan, state FROM sandboxes WHERE id = ?", sandboxId)?.plan, "pro");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/wake`, { token })).status, 202);
  await minuteJob();
  assert.deepEqual([...boat().machines.keys()], [machine.id]);
  assert.equal(machine.state, "ready");
  assert.equal(boat().calls.findLast((c) => c.path.endsWith("/resume"))!.body.type, "default", "it wakes at the new plan's size");

  // Ended again and past the window: the machine is deleted and can't come back.
  await deliver(endPeriod(again.subscriptionId));
  await minuteJob();
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: sandboxId } })).json.error, "not_resumable");
});

it("a sandbox ended by a failed card can't be resubscribed while its old subscription can still be collected; collected late, it comes back on that one", async () => {
  await setCapacity(10);
  const token = await signIn("declined@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-declined" } })).status, 200);
  await minuteJob();
  const machine = [...boat().machines.values()][0];
  const sandbox = () => db().get<{ state: string; subscription_id: string; hold_id: string }>("SELECT state, subscription_id, hold_id FROM sandboxes WHERE id = ?", sandboxId)!;
  const holdBefore = sandbox().hold_id;
  await registerMachine(sandboxId);

  clock.at = creem().sub(subscriptionId).periodEnd;
  for (const status of ["unpaid", "paused"] as const) {
    // Creem sends no event of its own for a pause: an update carries it.
    const event = status === "paused" ? (creem().sub(subscriptionId).status = status, creem().updated(subscriptionId)) : creem().setStatus(subscriptionId, status);
    assert.equal((await deliver(event)).status, 200);
    await minuteJob();
    assert.equal(sandbox().state, "ended");
    const refused = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } });
    assert.deepEqual([refused.status, refused.json.error], [409, "not_resumable"], status);
  }
  assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM holds WHERE resumes IS NOT NULL")!.n, 0, "no checkout was opened");

  // Creem collects the old subscription after all: the same sandbox comes back, billed by it alone.
  assert.equal((await deliver(creem().renew(subscriptionId))).status, 200);
  assert.deepEqual({ ...sandbox() }, { state: "live", subscription_id: subscriptionId, hold_id: holdBefore });
  assert.deepEqual(db().all<{ id: string }>("SELECT id FROM sandboxes WHERE account_id = (SELECT account_id FROM sandboxes WHERE id = ?)", sandboxId).map((s) => s.id), [sandboxId]);
  await minuteJob();
  assert.deepEqual([...boat().machines.keys()], [machine.id]);
});

it("once its old subscription is cancelled a sandbox can be resubscribed, and that old subscription coming back later bills nothing and is still answered", async () => {
  await setCapacity(10);
  const token = await signIn("returning@example.com");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  assert.equal((await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: "setup-returning" } })).status, 200);
  await minuteJob();
  await deliver(endPeriod(subscriptionId));
  await minuteJob();

  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(held.status, 201, held.text);
  const again = await paid(token, held.json);
  assert.equal(again.sandboxId, sandboxId);
  const sandboxes = () => db().all<{ id: string; state: string; subscription_id: string; hold_id: string }>(
    "SELECT id, state, subscription_id, hold_id FROM sandboxes WHERE account_id = (SELECT account_id FROM sandboxes WHERE id = ?)", sandboxId).map((s) => ({ ...s }));
  const after = sandboxes();
  assert.deepEqual(after, [{ id: sandboxId, state: "live", subscription_id: again.subscriptionId, hold_id: held.json.id }]);

  // Should the old one ever come back, it's answered (no retry loop) and nothing of ours moves.
  assert.equal((await deliver(creem().renew(subscriptionId))).status, 200);
  assert.deepEqual(sandboxes(), after);
  await minuteJob();
  assert.deepEqual(sandboxes(), after);
  assert.equal(creem().sub(subscriptionId).status, "canceled");
  assert.equal(creem().sub(again.subscriptionId).status, "active");
  assert.equal(mail.to(ADMIN_EMAIL).filter(m => m.text.includes(subscriptionId)).length, 1);
});

it("a resubscribe paid after disk expiry stops billing even if the first cancellation fails", async () => {
  await setCapacity(2);
  const token = await signIn("late@example.test");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: SETUP } });
  await minuteJob();
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } });
  assert.equal(held.status, 201);
  creem().checkouts.get(checkoutIdOf(held.json.checkoutUrl))!.status = "expired";
  clock.advance(4 * DAY);
  await minuteJob();
  creem().ignoreImmediateCancel = true;
  const late = await pay(held.json.checkoutUrl);
  assert.deepEqual(db().all<{id: string}>("SELECT id FROM sandboxes").map(s => s.id), [sandboxId]);
  assert.ok(mail.to(ADMIN_EMAIL).some(m => m.text.includes(late)));
  await restart();
  creem().ignoreImmediateCancel = false;
  clock.advance(61 * MINUTE);
  await minuteJob();
  assert.equal(creem().sub(late).status, "canceled");
  assert.equal(boat().machines.size, 0);
  assert.equal((await subscriptions(token)).find(s => s.id === late).sandbox, null);
});

it("paid after sales closed, the owner hears a sandbox was made only when one was", async () => {
  await setCapacity(3);
  const token = await signIn("gone@example.test");
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: SETUP } });
  await minuteJob();
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  const gone = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } });
  const fresh = await call("POST", "/v1/holds", { token: await signIn("new@example.test"), body: { plan: "starter", billing: "monthly" } });
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  creem().checkouts.get(checkoutIdOf(gone.json.checkoutUrl))!.status = "expired";
  clock.advance(4 * DAY);
  await minuteJob();
  const told = (id: string) => mail.to(ADMIN_EMAIL).filter((m) => m.text.includes(id)).map((m) => m.text.includes("its sandbox is made"));
  assert.deepEqual(told(await pay(gone.json.checkoutUrl)), [false], "its disk is gone: cancelled, and said once");
  assert.deepEqual(told(await pay(fresh.json.checkoutUrl)), [true]);
});

it("with sales paused, a grant's ended sandbox says it can come back, though its plan isn't on sale again", async () => {
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  await setCapacity(10);
  const pause = await admin("POST", "/pauses", { reason: "not on sale yet" });
  assert.equal(pause.status, 201);
  const grant = await admin("POST", "/grants", { email: "owner@example.com", plan: "starter" });
  assert.equal(grant.status, 201, grant.text);
  const token = await signIn("owner@example.com");
  // On sale to it through the grant: one at a time; the other sizes are paused, not sold out.
  const offered = (await call("GET", "/v1/availability", { token })).json;
  assert.deepEqual(offered.plans.map((p: any) => [p.id, p.available, p.paused, p.most]), [["starter", true, false, 1], ["pro", false, true, undefined], ["max", false, true, undefined]]);
  assert.equal((await call("GET", "/v1/availability")).json.plans[0].most, undefined, "no counts to anyone else");
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: SETUP } });
  assert.equal(held.status, 201, held.text);
  const [subscription] = await subscriptions(token);
  const sandboxId: string = subscription.sandbox.id;
  await minuteJob();
  assert.equal(subscription.sandbox.resumable, false, "running: nothing to bring back");
  assert.equal((await call("POST", `/v1/subscriptions/${subscription.id}/cancel`, { token })).status, 200);
  clock.advance(31 * DAY);
  await minuteJob();
  await minuteJob();
  const ended = (await subscriptions(token))[0];
  assert.equal(ended.sandbox.state, "ended");
  // Its grant is used: no new one on sale, but this one comes back on it.
  const now = (await call("GET", "/v1/availability", { token })).json;
  assert.equal(now.sales, "paused");
  assert.equal(now.plans[0].available, false);
  assert.deepEqual([ended.sandbox.resumable, ended.sandbox.resumesOnGrant], [true, true], "with nothing to pay");
  assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM grants")!.n, 1);
  // Revoked, it would be paid for, and sales are paused: it can't.
  assert.equal((await admin("POST", `/grants/${grant.json.id}/revoke`, {})).status, 200);
  const revoked = (await subscriptions(token))[0].sandbox;
  assert.deepEqual([revoked.resumable, revoked.resumesOnGrant], [false, false]);
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: sandboxId } })).json.error, "sales_paused");
  // On sale again, it comes back for its price: never said as free.
  db().run("UPDATE owner_settings SET new_rentals = ?1", deps().config.creem.mode);
  assert.equal((await admin("POST", `/pauses/${pause.json.pauses[0].id}/end`)).status, 200);
  const onSale = (await subscriptions(token))[0].sandbox;
  assert.deepEqual([onSale.resumable, onSale.resumesOnGrant], [true, false]);
});

it("a cancelled grant is reusable only once the old disk is gone", async () => {
  db().run("UPDATE owner_settings SET new_rentals = 'off'");
  await setCapacity(4);
  const token = await signIn("again@example.com");
  await admin("POST", "/grants", { email: "again@example.com", plan: "starter" });
  const rent = () => call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: SETUP } });
  const used = async () => (await admin("GET", "/grants")).json.grants[0].used;
  assert.equal((await rent()).json.state, "paid");
  await minuteJob();
  const [sub] = await subscriptions(token);
  await registerMachine(sub.sandbox.id);
  await call("POST", `/v1/subscriptions/${sub.id}/cancel`, { token });
  clock.advance(31 * DAY);
  await minuteJob();
  assert.equal(await used(), 1);
  assert.equal((await rent()).status, 409);
  clock.advance(4 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal(await used(), 0);
  assert.equal((await rent()).json.state, "paid");
  await minuteJob();
  assert.equal(await used(), 1);
  assert.notEqual((await subscriptions(token)).find(s => s.status === "active").sandbox.id, sub.sandbox.id);
});
