// Real account routes, minute job and SQLite. The payment service and provider run on loopback.
// The guest registers and its owner confirms the join. Peer enrollment runs in rust-rental.test.mjs.
import assert from "node:assert/strict";
import { it } from "node:test";
import { boat, buy, call, checkoutIdOf, clock, creem, DAY, db, deliver, HOUR, mail, MINUTE, minuteJob, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

async function joined() {
  await setCapacity(6);
  const email = "tenant@example.com";
  const token = await signIn(email);
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  const read = async () => (await call("GET", path, { token })).json;
  const subscription = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0];
  const own = (action: string, body?: object) => call("POST", `${path}/${action}`, { token, body });
  const setupId = "setup-owner";
  assert.equal((await own("bind", { setupId })).status, 200);
  await minuteJob();
  await registerMachine(sandboxId);
  const { computerKey } = await read();
  assert.equal((await own("bind", { setupId, computerKey, invitation: "opaque" })).status, 200);
  assert.equal((await own("joined", { setupId, computerKey })).status, 200);
  await minuteJob();
  const [machine] = boat().machines.values();
  return { email, token, sandboxId, subscriptionId, path, read, subscription, own, computerKey, machine };
}

it("a missed renewal and an unavailable billing service cannot erase a paid disk", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  creem().renew(r.subscriptionId); // The payment succeeded but its event never arrived.
  await restart();
  creem().failing = true;
  await minuteJob();
  assert.equal((await r.read()).exportUntil, null);
  assert.equal((await r.subscription()).sandbox.state, "ready");
  clock.advance(3 * DAY + MINUTE);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id), "the last paid period alone cannot authorize deletion");
  assert.equal(r.machine.state, "archived", "no more compute until payment is known");
  assert.equal((await r.read()).revoke, false);
  creem().failing = false;
  clock.advance(HOUR + MINUTE);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.equal((await r.subscription()).sandbox.computerKey, r.computerKey);
  assert.equal((await r.own("wake")).status, 202);
  await minuteJob();
  assert.equal(r.machine.state, "ready");
  assert.equal(creem().sub(r.subscriptionId).status, "active");
  assert.equal(mail.to(r.email).some(m => m.subject.endsWith("has ended")), false);
});

it("the first minute after a silent renewal finds it without stopping the computer", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  creem().renew(r.subscriptionId);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.equal(r.machine.state, "ready");
  assert.equal((await r.subscription()).periodEnd, new Date(creem().sub(r.subscriptionId).periodEnd).toISOString());
});

it("a restart clears an earlier service's premature export deadline only for a still renewing plan", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  // An older service recorded expiry before checking renewal.
  db().run("UPDATE rentals SET ended_at=?, phase='export' WHERE sandbox_id=?", clock.now(), r.sandboxId);
  creem().renew(r.subscriptionId);
  clock.advance(4 * DAY);
  await restart();
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.deepEqual([...boat().machines.keys()], [r.machine.id]);
  assert.equal((await r.subscription()).sandbox.exportUntil, null);
});

it("a pending provider deletion stays tracked through a restart until the disk is gone", async () => {
  const r = await joined();
  await deliver(creem().setStatus(r.subscriptionId, "canceled"));
  await minuteJob();
  const exportUrl = `${r.path}/export?format=chunks-v1`;
  const exportData = async () => call("GET", exportUrl, { token: r.token });
  assert.equal((await exportData()).status, 200);
  boat().holdDeletes = true;
  clock.advance(3 * DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).phase, "deleting");
  assert.equal((await r.read()).revoke, true);
  assert.equal((await exportData()).status, 409);
  assert.equal((await r.subscription()).sandbox.resumable, false);
  await restart();
  await minuteJob();
  assert.equal(boat().calls.filter(c => c.method === "DELETE").length, 1, "honor pending deletion backoff across restart");
  boat().holdDeletes = false;
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await r.read()).phase, "deleted");
  assert.equal(boat().machines.size, 0);
  const calls = () => boat().calls.filter(c => c.path.includes(r.machine.id));
  const done = calls().length;
  await restart();
  clock.advance(7 * DAY);
  await minuteJob();
  assert.equal(calls().length, done, "no further leases, refreshes or delete calls");
});

it("a claimed computer stopped while its owner was away wakes for the invitation after restart", async () => {
  await setCapacity(1);
  const token = await signIn("waiting@example.com");
  const { sandboxId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  const setupId = "setup-away";
  const bind = (body: object) => call("POST", `${path}/bind`, { token, body: { setupId, ...body } });
  assert.equal((await bind({})).status, 200);
  await restart();
  await minuteJob();
  await registerMachine(sandboxId);
  const [machine] = boat().machines.values();
  const { computerKey } = (await call("GET", path, { token })).json;
  await restart();
  clock.advance(2 * HOUR);
  machine.state = "archived"; // Its initial lease ran out before the main computer returned.
  await minuteJob();
  assert.equal(machine.state, "archived");
  assert.equal((await bind({ computerKey, invitation: "opaque" })).status, 200);
  await restart();
  await minuteJob();
  assert.equal(machine.state, "ready", "the guest must be running to receive the invitation");
  assert.equal((await call("POST", `${path}/joined`, { token, body: { setupId, computerKey } })).status, 200);
  await restart();
  await minuteJob();
  const view = (await call("GET", path, { token })).json;
  assert.deepEqual([view.phase, view.joined, view.computerKey], ["ready", true, computerKey]);
  assert.equal(boat().calls.filter(c => c.path.endsWith("/resume")).length, 1);
  assert.deepEqual([...boat().machines.keys()], [machine.id]);
});

it("a create reply for another rental is recovered by label without acting on the wrong machine", async () => {
  await setCapacity(1);
  const token = await signIn("wrong-reply@example.com");
  const { sandboxId } = await buy(token, "starter");
  const path = `/v1/rentals/${sandboxId}`;
  assert.equal((await call("POST", `${path}/bind`, { token, body: { setupId: "setup" } })).status, 200);
  boat().wrongCreateReply = true;
  await minuteJob();
  const [made] = boat().machines.values();
  await restart();
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().calls.some(c => c.path.startsWith("/sandboxes/") && c.path !== `/sandboxes/${made.id}`), false);
  assert.equal(boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").length, 1);
  await registerMachine(sandboxId);
  assert.ok((await call("GET", path, { token })).json.computerKey);
});

it("an unrelated or malformed provider reply cannot revoke a disk kept for export", async () => {
  const r = await joined();
  await deliver(creem().setStatus(r.subscriptionId, "canceled"));
  await minuteJob();
  const id = r.machine.id;
  // The reply to GET our machine describes a different machine that was deleted.
  Object.assign(r.machine, { id: "another", state: "cancelled" });
  await minuteJob();
  assert.equal((await r.read()).revoke, false);
  Object.assign(r.machine, { id, state: "archived" });
  boat().failNext = { prefix: `/sandboxes/${id}`, status: 404, code: "route_not_found" };
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await r.read()).revoke, false);
  assert.equal((await call("GET", `${r.path}/export?format=chunks-v1`, { token: r.token })).status, 200);
});

it("a first payment still being retried never shows as paid without a sandbox", async () => {
  await setCapacity(2);
  const token = await signIn("retry@example.com");
  const hold = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: "set_abcdefghijklmnopqrstuv" } });
  assert.equal(hold.status, 201, hold.text);
  const { subscriptionId } = creem().pay(checkoutIdOf(hold.json.checkoutUrl));
  const status = async () => (await call("GET", `/v1/holds/${hold.json.id}`, { token })).json.state;
  // Creem's first read says the payment has not succeeded yet.
  await deliver(creem().setStatus(subscriptionId, "past_due"));
  await restart();
  await minuteJob();
  assert.equal(boat().machines.size, 0);
  assert.equal(await status(), "pending");
  const success = creem().setStatus(subscriptionId, "active");
  await deliver(success);
  await restart();
  await deliver(success);
  await minuteJob();
  assert.equal(await status(), "paid");
  assert.equal(boat().machines.size, 1);
  assert.equal(creem().subscriptions.size, 1);
  await deliver(creem().setStatus(subscriptionId, "past_due"));
  assert.equal(await status(), "paid", "a later failed renewal never undoes a paid checkout");
});

it("a restart after fencing a stop and before sending it still lets the next wake through", async () => {
  const r = await joined();
  // Last committed statement before issuing the stop. The service went down
  // before it could send the request or record a provider error.
  db().run("UPDATE rentals SET phase='stopping', ready_to_stop=1, heart_at=? WHERE sandbox_id=?", clock.now(), r.sandboxId);
  await restart();
  assert.equal((await r.own("wake")).status, 202);
  for (let i = 0; i < 3; i++) {
    clock.advance(MINUTE);
    await minuteJob();
  }
  assert.equal((await r.read()).phase, "starting");
  assert.equal(r.machine.state, "ready");
  assert.deepEqual(boat().calls.filter(c => c.method === "POST" && c.path.startsWith("/sandboxes/")).map(c => c.path),
    [`/sandboxes/${r.machine.id}/stop`, `/sandboxes/${r.machine.id}/resume`]);
});
