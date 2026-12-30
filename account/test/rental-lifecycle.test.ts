// Real account routes, minute job and SQLite. The payment service and provider run on loopback.
// The guest registers and its owner confirms the join. Peer enrollment runs in rust-rental.test.mjs.
import assert from "node:assert/strict";
import { it } from "node:test";
import { readFileSync } from "node:fs";
import { handleCreemWebhook } from "../src/billing.ts";
import { ADMIN_EMAIL, deps, sign, boat, buy, call, checkoutIdOf, clock, creem, endPeriod, DAY, db, deliver, HOUR, mail, MINUTE, minuteJob, pay, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

function migrateFrom34() {
  db().sqlite.exec("DROP TABLE rental_checks");
  db().sqlite.exec(readFileSync(new URL("../migrations/0035_rental_period.sql", import.meta.url), "utf8"));
}

it("one private owner alert per paid sandbox still waiting a day, even without the buying computer", async () => {
  const active = await joined();
  const token = await signIn("missing-buyer@example.com");
  const at = clock.now();
  const lost = await buy(token,"starter");
  const stalled = await buy(token,"starter");
  const path = "/v1/rentals/" + stalled.sandboxId;
  await call("POST",path+"/bind",{token,body:{setupId:"owner"}});
  await minuteJob();
  await registerMachine(stalled.sandboxId);
  const {computerKey} = (await call("GET",path,{token,headers:{"kuvo-rental-cancel":"owner"}})).json;
  const machine = [...boat().machines.values()].find(m => m.id !== active.machine.id)!;
  machine.state = "error";
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"checking_join");

  const alerts = () => mail.to(ADMIN_EMAIL).filter(m => m.subject.includes("waiting to join"));
  clock.advance(DAY-1);
  await minuteJob();
  assert.equal(alerts().length,0);
  await restart();
  clock.advance(1);
  await minuteJob();
  assert.equal(alerts().length,2);
  for (const {sandboxId} of [lost,stalled]) {
    const alert = alerts().find(m => m.text.includes(sandboxId))!;
    assert.equal(alert.text, sandboxId + " paid at " + new Date(at).toISOString());
    assert.ok(!alert.text.includes(computerKey));
    assert.ok(!alert.text.includes("@"));
  }
  await restart();
  clock.advance(DAY);
  await minuteJob();
  assert.equal(alerts().length,2);
  assert.ok(boat().machines.has(machine.id));
});

async function joined(plan = "starter") {
  await setCapacity(6);
  const email = "tenant@example.com";
  const token = await signIn(email);
  const { sandboxId, subscriptionId } = await buy(token, plan);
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

for (const last of ["active", "past_due"] as const) it(`a missed renewal and an unavailable billing service cannot erase a paid disk last seen as ${last}`, async () => {
  const r = await joined();
  if (last === "past_due") await deliver(creem().setStatus(r.subscriptionId, last));
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  creem().renew(r.subscriptionId); // The payment succeeded but its event never arrived.
  await restart();
  creem().failing = true;
  await minuteJob();
  assert.equal((await r.read()).exportUntil, null);
  assert.equal((await r.subscription()).sandbox.state, last === "past_due" ? "paused" : "live");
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
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  const exportUrl = `${r.path}/export?format=chunks-v1`;
  const exportData = async () => call("GET", exportUrl, { token: r.token });
  assert.equal((await exportData()).status, 200);
  boat().holdDeletes = true;
  clock.advance(4 * DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).phase, "deleting");
  assert.equal((await r.read()).revoke, true);
  assert.equal((await exportData()).status, 409);
  assert.equal((await r.subscription()).sandbox.resumable, false);
  await restart();
  await minuteJob();
  assert.equal(boat().calls.filter(c => c.method === "DELETE").length, 1, "honor pending deletion backoff across restart");
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().calls.filter(c => c.method === "DELETE").length, 1, "inspect an accepted operation without resending");
  boat().machines.delete(r.machine.id); // The provider completes its pending operation.
  clock.advance(2 * MINUTE);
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
  await deliver(endPeriod(r.subscriptionId));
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
  // Neither the ledger nor the subscription confirms payment yet.
  creem().payments.clear();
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

async function resizable(plan: string) {
  const r = await joined(plan);
  const wakes = () => boat().calls.filter(c => c.path.endsWith("/resume")).map(c => c.body.type);
  const change = async (plan: string) => {
    const answer = await call("POST", `/v1/subscriptions/${r.subscriptionId}/change`, { token: r.token, body: { plan, billing: "monthly" } });
    assert.equal(answer.status, 200, answer.text);
    return answer.json.sandbox;
  };
  const sleepOutside = async () => {
    r.machine.state = "archived";
    await restart();
    await minuteJob();
    assert.equal((await r.subscription()).sandbox.sleeping, true);
  };
  const wake = async () => {
    assert.equal((await r.own("wake")).status, 202);
    await minuteJob();
    assert.equal(r.machine.state, "ready");
    assert.deepEqual([...boat().machines.keys()], [r.machine.id]);
  };
  return { r, sleepOutside, wake, wakes, change };
}

it("an immediate upgrade resizes the same disk on the first wake after an external stop", async () => {
  const { r, sleepOutside, wake, wakes, change } = await resizable("starter");
  const up = await change("pro");
  assert.deepEqual([up.plan, up.pendingPlan], ["pro", null]);
  assert.equal(r.machine.type, "small");
  assert.deepEqual(wakes(), []);
  assert.equal(creem().upgrades()[0]!.behavior, "proration-charge-immediately");
  await sleepOutside();
  await wake();
  assert.deepEqual(wakes(), ["default"]);
});

it("a downgrade while asleep stays pending until renewal and wakes the original disk at the new size", async () => {
  const { r, sleepOutside, wake, wakes, change } = await resizable("pro");
  assert.equal(r.machine.type, "default");
  clock.at = creem().sub(r.subscriptionId).periodEnd - HOUR;
  await sleepOutside();
  const down = await change("starter");
  assert.deepEqual([down.plan, down.pendingPlan, down.sleeping], ["pro", "starter", true]);
  assert.deepEqual(creem().upgrades().map(c => c.behavior), ["proration-none"]);
  assert.deepEqual(wakes(), []);
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().renew(r.subscriptionId));
  await restart();
  await minuteJob();
  const renewed = (await r.subscription()).sandbox;
  assert.deepEqual([renewed.plan, renewed.pendingPlan, renewed.computerKey], ["starter", null, r.computerKey]);
  await wake();
  assert.deepEqual(wakes(), ["small"]);
});

it("a failed renewal leaves three days to export the sleeping disk and payment restores it", async () => {
  const r = await joined();
  r.machine.state = "archived";
  clock.at = creem().sub(r.subscriptionId).periodEnd - MINUTE;
  await deliver(creem().setStatus(r.subscriptionId, "past_due"));
  await minuteJob();
  assert.equal((await r.read()).paid, true, "the paid period still runs");
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await r.read()).paid, false);
  clock.advance(4 * DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id), "a payment retry cannot exhaust the export window");
  await deliver(creem().setStatus(r.subscriptionId, "unpaid"));
  await restart();
  await minuteJob();
  const until = clock.now() + 3 * DAY;
  assert.equal((await r.read()).exportUntil, until);
  assert.equal((await r.subscription()).sandbox.resumable, false);
  assert.equal((await r.own("wake")).status, 409);
  const exportPath = `${r.path}/export?format=chunks-v1`;
  assert.equal((await call("GET", exportPath, { token: r.token })).status, 200);
  assert.equal(boat().calls.filter(c => c.path.endsWith("/resume")).length, 0);
  clock.at = until - MINUTE;
  await deliver(creem().renew(r.subscriptionId));
  await restart();
  await minuteJob();
  assert.equal((await r.read()).exportUntil, null);
  assert.equal((await call("GET", exportPath, { token: r.token })).status, 409);
  assert.equal((await r.own("wake")).status, 202);
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(r.machine.state, "ready");
  assert.deepEqual([...boat().machines.keys()], [r.machine.id]);
  assert.equal((await r.subscription()).sandbox.computerKey, r.computerKey);
});

for (const reason of ["late renewal", "resubscription"]) it(`a ${reason} cannot reopen work while the provider still saves the disk`, async () => {
  const r = await joined();
  boat().stopState = "ready"; // Stop accepted. The snapshot is still being made.
  if (reason === "late renewal") clock.at = creem().sub(r.subscriptionId).periodEnd;
  else await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  assert.ok(boat().calls.some(c => c.path.endsWith("/stop")));
  if (reason === "late renewal") await deliver(creem().renew(r.subscriptionId));
  else {
    const hold = await call("POST", "/v1/holds", { token: r.token, body: { plan: "starter", billing: "monthly", resubscribe: r.sandboxId } });
    assert.equal(hold.status, 201, hold.text);
    await pay(hold.json.checkoutUrl);
  }
  assert.equal((await r.own("wake")).status, 202);
  await minuteJob();
  assert.equal((await r.read()).phase, "stopping", "a running read is still the old guest");
  assert.equal(boat().calls.some(c => c.path.endsWith("/resume")), false);
  r.machine.state = "archived";
  await restart();
  await minuteJob();
  assert.equal((await r.read()).phase, "starting");
  assert.equal(r.machine.state, "ready");
  assert.equal(boat().calls.filter(c => c.path.endsWith("/resume")).length, 1);
});

for (const offered of [false,true]) it(`a failed registered machine with an older holder is remade (offered: ${offered})`, async () => {
  await setCapacity(1);
  const token = await signIn("legacy@example.com");
  const {sandboxId} = await buy(token,"starter");
  const path = "/v1/rentals/" + sandboxId;
  const bind = (body: object) => call("POST",path+"/bind",{token,body:{setupId:"owner",...body}});
  await bind({});
  await minuteJob();
  await registerMachine(sandboxId);
  const {computerKey} = (await call("GET",path,{token})).json;
  if (offered) assert.equal((await bind({computerKey,invitation:"older"})).status,200);
  const [machine] = boat().machines.values();
  machine.state = "error";
  await restart();
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.computerKey,null);
  assert.ok(boat().calls.some(c => c.method === "DELETE"));
  await minuteJob();
  assert.equal(boat().machines.size,1);
  assert.ok(!boat().machines.has(machine.id));
});

it("a failed registered machine waits if an invitation could be on its way", async () => {
  await setCapacity(1);
  const token = await signIn("flight@example.com");
  const {sandboxId} = await buy(token,"starter");
  const path = "/v1/rentals/" + sandboxId;
  await call("POST",path+"/bind",{token,body:{setupId:"owner"}});
  await minuteJob();
  await registerMachine(sandboxId);
  const {computerKey} = (await call("GET",path,{token,headers:{"kuvo-rental-cancel":"owner"}})).json;
  await restart();
  const [machine] = boat().machines.values();
  machine.state = "error";
  await minuteJob();
  assert.equal((await call("GET",path,{token})).json.phase,"checking_join");
  assert.equal((await call("POST",path+"/bind",{token,body:{setupId:"owner",computerKey,cancelled:true}})).status,200);
});

for (const joined of [true, false]) it(`a failed invited machine waits for its setup even across restart (joined: ${joined})`, async () => {
  await setCapacity(1);
  const token = await signIn("join@example.com");
  const { sandboxId } = await buy(token,"starter");
  const path = "/v1/rentals/" + sandboxId;
  const setupId = "owner";
  const send = (name: string, body: object) => call("POST", path + "/" + name, {token,body});
  await send("bind",{setupId});
  await minuteJob();
  await registerMachine(sandboxId);
  const {computerKey} = (await call("GET",path,{token,headers:{"kuvo-rental-cancel":setupId}})).json;
  assert.equal((await send("bind",{setupId, computerKey, invitation:"invite"})).status,200);
  const [machine] = boat().machines.values();
  machine.state = "error";
  boat().holdDeletes = true;
  await minuteJob();
  assert.equal(boat().calls.some(c => c.method === "DELETE"), false, "the join confirmation may still be on its way");
  await restart();
  // On rollback a holder without cancellation would try a fresh
  // invitation on every read, exhausting Add a Computer.
  const previous = (await call("GET", path, {token})).json;
  assert.equal(previous.computerKey, null, "a previous holder cannot reissue this failed guest");
  const view = (await call("GET", path, {token,headers:{"kuvo-rental-cancel": setupId}})).json;
  assert.equal(view.computerKey, computerKey);
  assert.equal(view.phase, "checking_join");
  const cancel = {setupId, computerKey, cancelled:true};
  assert.notEqual((await send("bind",{...cancel,setupId:"another"})).status,200);
  assert.notEqual((await send("bind",{...cancel,computerKey:"another"})).status,200);
  assert.notEqual((await send("bind",{setupId, computerKey, invitation:"late"})).status,200);
  if (joined) {
    // The guest can still be retrying a provisional join at the new main.
    // Refresh only that invitation. No other key or setup can take it.
    const resume = {setupId, computerKey, invitation:"resumed", resume:true};
    assert.notEqual((await send("bind",{...resume,computerKey:"another"})).status,200);
    assert.notEqual((await send("bind",{...resume,setupId:"another"})).status,200);
    const offer = await send("bind",resume);
    assert.equal(offer.status,200);
    assert.equal(offer.json.phase,"checking_join");
    assert.equal(offer.json.joined,false);
    assert.ok(offer.json.invitationUntil > 0);
    assert.equal((await send("joined",{setupId,computerKey})).status,200);
    assert.notEqual((await send("bind",resume)).status,200);
    assert.notEqual((await send("bind",cancel)).status,200);
    await minuteJob();
    assert.equal(boat().calls.some(c => c.method === "DELETE"), false);
    assert.equal((await call("GET",path,{token})).json.joined,true);
    return;
  }
  assert.equal((await send("bind",cancel)).status,200);
  await minuteJob();
  assert.ok(boat().calls.some(c => c.method === "DELETE"));
  await restart();
  assert.notEqual((await send("joined",{setupId,computerKey})).status,200);
  boat().holdDeletes = false;
  clock.advance(2 * MINUTE);
  await minuteJob();
  await minuteJob();
  assert.equal(boat().machines.has(machine.id),false);
  assert.equal((await call("GET",path,{token})).json.joined,false);
  assert.equal(boat().machines.size,1);
});

it("a passing not_found for a still listed disk cannot end export", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  boat().failNext = {prefix: "/sandboxes/" + r.machine.id, status:404,code:"not_found"};
  await minuteJob();
  assert.equal((await r.read()).revoke,false);
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await call("GET", r.path+"/export?format=chunks-v1",{token:r.token})).status,200);
});

for (const confirmation of ["late", "missed", "unavailable"]) it(`a last-minute renewal survives ${confirmation} confirmation at the erase deadline`, async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().setStatus(r.subscriptionId, "unpaid"));
  await minuteJob();
  clock.advance(3 * DAY - MINUTE);
  await minuteJob(); // ordinary read-back won't be due for another hour
  const event = creem().renew(r.subscriptionId);
  clock.advance(MINUTE);
  if (confirmation === "late") await deliver(event);
  if (confirmation === "unavailable") creem().failing = true;
  clock.advance(DAY); // the final check starts after the quiet day
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal(boat().calls.some(c => c.method === "DELETE"), false);
  if (confirmation === "unavailable") {
    assert.equal((await r.read()).paid, false);
    await restart();
    clock.advance(2 * HOUR);
    creem().failing = false;
    await deliver(event);
    await minuteJob();
  }
  assert.equal((await r.read()).paid, true);
  assert.equal(creem().sub(r.subscriptionId).status, "active");
  assert.equal((await r.subscription()).sandbox.computerKey, r.computerKey);
});

it("a paid resubscribe checkout without a webhook is read before erasure", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  clock.advance(3 * DAY - MINUTE);
  const hold = await call("POST", "/v1/holds", { token: r.token, body: { plan: "starter", billing: "monthly", resubscribe: r.sandboxId } });
  assert.equal(hold.status, 201);
  const { subscriptionId } = creem().pay(checkoutIdOf(hold.json.checkoutUrl));
  clock.advance(DAY + MINUTE);
  await restart();
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal(creem().sub(subscriptionId).status, "active");
});

it("an upgrade withdraws an obsolete erase request while a renewal is unresolved", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().setStatus(r.subscriptionId,"unpaid"));
  db().run("UPDATE rentals SET ended_at=?,phase='deleting',erase_requested=1 WHERE sandbox_id=?",clock.now(),r.sandboxId);
  clock.advance(4 * DAY);
  const event = creem().renew(r.subscriptionId);
  // Replay migration 35 on the pre-upgrade tables, then deliver before the first tick.
  migrateFrom34();
  await restart();
  await deliver(event);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).paid, true);
  assert.equal(creem().sub(r.subscriptionId).status,"active");
});

it("a scheduled cancellation without a date preserves paid time and rechecks the date", async () => {
  const r = await joined();
  const end = creem().sub(r.subscriptionId).periodEnd;
  clock.at = end - 12 * DAY;
  creem().omitPeriodEnd = true;
  await deliver(creem().setStatus(r.subscriptionId, "scheduled_cancel"));
  await restart();
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.equal((await r.subscription()).periodEnd, new Date(end).toISOString());
  clock.at = end;
  await minuteJob();
  clock.advance(4 * DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).exportUntil, null);
  creem().omitPeriodEnd = false;
  clock.advance(HOUR + MINUTE);
  await minuteJob();
  assert.equal((await r.read()).exportUntil, clock.now() + 3 * DAY);
});

it("a late cancellation after a billing outage starts three days when learned", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  creem().setStatus(r.subscriptionId,"canceled");
  creem().failing = true;
  await minuteJob();
  clock.advance(4 * DAY);
  creem().failing = false;
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).exportUntil, clock.now() + 3 * DAY);
  await restart();
  clock.advance(3 * DAY - MINUTE);
  await minuteJob();
  assert.equal((await call("GET", r.path + "/export?format=chunks-v1", { token: r.token })).status, 200);
  clock.advance(DAY + MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
});

it("an advanced past_due period cannot buy a wake or another lease", async () => {
  const r = await joined();
  const sub = creem().sub(r.subscriptionId);
  clock.at = sub.periodEnd;
  sub.periodStart = clock.now();
  sub.periodEnd += 30 * DAY;
  r.machine.state = "archived";
  await deliver(creem().setStatus(r.subscriptionId, "past_due"));
  await restart();
  await minuteJob();
  assert.equal((await r.own("wake")).status, 409);
  assert.equal((await r.read()).paid, false);
  assert.equal(boat().calls.some(c => c.path.endsWith("/resume")), false);
});

it("an old failed first checkout loses its erroneous paid flag on upgrade", async () => {
  await setCapacity(1);
  const token = await signIn("old@example.com");
  const hold = await call("POST","/v1/holds",{token, body:{plan:"starter",billing:"monthly",setupId:"set_abcdefghijklmnopqrstuv"}});
  const {subscriptionId} = creem().pay(checkoutIdOf(hold.json.checkoutUrl));
  creem().payments.clear();
  await deliver(creem().setStatus(subscriptionId,"past_due"));
  await deliver(creem().setStatus(subscriptionId,"canceled"));
  db().run("UPDATE subscriptions SET paid=1,period_end=? WHERE id=?",creem().sub(subscriptionId).periodEnd,subscriptionId);
  migrateFrom34();
  await restart();
  assert.equal((await call("GET","/v1/holds/"+hold.json.id,{token})).json.state,"pending");
});

it("a lapsed past_due rental is not offered as ready or on standby", async () => {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().setStatus(r.subscriptionId,"past_due"));
  await minuteJob();
  const { sandbox } = await r.subscription();
  assert.equal(sandbox.state,"paused");
  assert.equal(sandbox.sleeping,undefined);
  assert.equal(sandbox.exportUntil,null);
});

it("a stop that could not finish cannot use up all three export days", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  boat().stopState = "ready";
  await minuteJob();
  clock.advance(4 * DAY);
  r.machine.state = "archived";
  await restart();
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).exportUntil,clock.now()+3*DAY);
});

it("a resubscribe paid just before the deadline survives a late event", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  clock.advance(3 * DAY - MINUTE);
  const hold = await call("POST","/v1/holds",{token:r.token,body:{plan:"starter",billing:"monthly",resubscribe:r.sandboxId}});
  assert.equal(hold.status,201);
  const {events,subscriptionId} = creem().pay(checkoutIdOf(hold.json.checkoutUrl));
  clock.advance(2 * HOUR);
  await deliver(events[0]!);
  await minuteJob();
  assert.equal((await r.read()).paid,true);
  assert.equal(creem().sub(subscriptionId).status,"active");
  assert.ok(boat().machines.has(r.machine.id));
});

it("a payment that reached the ledger before the subscription keeps the disk and confirms the paid month", async () => {
  const r = await joined();
  const sub = creem().sub(r.subscriptionId);
  clock.at = sub.periodEnd;
  await deliver(creem().setStatus(sub.id, "unpaid"));
  await minuteJob();
  clock.advance(3 * DAY - MINUTE);
  const confirmation = creem().renew(sub.id);
  sub.status = "unpaid"; // The new transaction is visible first.
  clock.advance(DAY + MINUTE);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.own("wake")).status, 202);
  await restart();
  sub.status = "active";
  await deliver(confirmation);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.ok(boat().machines.has(r.machine.id));
});

it("a retry after an explicit end is not confirmation of a new payment", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId, "unpaid"));
  await minuteJob();
  const until = (await r.read()).exportUntil;
  await deliver(creem().setStatus(r.subscriptionId, "past_due"));
  await minuteJob();
  assert.equal((await r.own("wake")).status, 409);
  assert.equal((await r.read()).exportUntil, until);
});

it("a checkout being processed at the deadline keeps the disk but cannot wake it", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  clock.advance(3 * DAY - MINUTE);
  const hold = await call("POST", "/v1/holds", {token: r.token, body: {plan: "starter", billing: "monthly", resubscribe: r.sandboxId}});
  const checkout = checkoutIdOf(hold.json.checkoutUrl);
  clock.advance(MINUTE);
  creem().checkouts.get(checkout)!.status = "processing";
  clock.advance(DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.own("wake")).status, 409);
  creem().checkouts.get(checkout)!.status = "expired";
  clock.advance(HOUR);
  await minuteJob();
  assert.equal(boat().machines.size, 0);
});

it("an upgrade verifies an old past_due invoice against the paid transaction before allowing work", async () => {
  const r = await joined();
  const sub = creem().sub(r.subscriptionId);
  const paidThrough = sub.periodEnd;
  clock.at = paidThrough - DAY;
  sub.periodStart = paidThrough;
  sub.periodEnd += 30 * DAY;
  await deliver(creem().setStatus(sub.id, "past_due"));
  // Like the migration, forget the invoice date that older versions trusted.
  db().run("UPDATE subscriptions SET period_end=NULL, checked_at=0 WHERE id=?", sub.id);
  await restart();
  assert.equal((await r.own("wake")).status, 409);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
  assert.equal((await r.subscription()).periodEnd, new Date(paidThrough).toISOString());
  clock.at = paidThrough;
  await minuteJob();
  assert.equal((await r.own("wake")).status, 409);
});

async function endedRental() {
  const r = await joined();
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().setStatus(r.subscriptionId, "unpaid"));
  await minuteJob();
  return r;
}

it("a queued renewal invalidates an older final ledger read before it can delete", async () => {
  const r = await endedRental();
  clock.advance(4 * DAY);
  db().run("UPDATE subscriptions SET checked_at=?", clock.now());
  let delivery: Promise<string> | undefined;
  const client = deps().creem;
  const payments = client.payments.bind(client);
  client.payments = async customer => {
    const stale = await payments(customer);
    client.payments = payments;
    const body = JSON.stringify(creem().renew(r.subscriptionId));
    // Hand it to the real webhook handler while the last read is still outstanding.
    delivery = handleCreemWebhook(deps(), body, sign(body));
    return stale;
  };
  await minuteJob();
  assert.equal(await delivery, "applied");
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).paid, true);
  assert.equal((await r.read()).exportUntil, null);
});

it("no deletion or final billing read until a quiet day after the full export window", async () => {
  const r = await endedRental();
  clock.advance(4 * DAY - MINUTE);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await call("GET", r.path + "/export?format=chunks-v1", { token:r.token })).status,409);
  await restart();
  clock.advance(MINUTE);
  const before = creem().calls.length;
  await minuteJob();
  assert.ok(creem().calls.slice(before).some(c => c.path.includes("subscriptions")));
  assert.equal(boat().machines.size,0);
});

it("no export time before a lost create is found, stopped and its inventory is available", async () => {
  boat().loseCreate = boat().hideMachines = true;
  const r = await joined();
  assert.equal(db().get<any>("SELECT machine_id FROM rentals").machine_id, null);
  boat().stopState = "ready";
  clock.at = creem().sub(r.subscriptionId).periodEnd;
  await deliver(creem().setStatus(r.subscriptionId,"unpaid"));
  await minuteJob();
  assert.equal((await r.read()).exportUntil,null);
  boat().hideMachines = false;
  clock.advance(DAY);
  await minuteJob();
  assert.equal((await r.read()).exportUntil,null);
  await restart();
  r.machine.state = "archived";
  boat().inventoryNotReady = 100;
  clock.advance(4 * DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).exportUntil,null);
  assert.notEqual((await r.read()).phase, "export");
  boat().inventoryNotReady = 0;
  clock.advance(DAY);
  await minuteJob();
  assert.equal((await r.read()).exportUntil,clock.now()+3*DAY);
});

it("early unpaid cannot cut off a settled month", async () => {
  const r = await joined();
  const end = creem().sub(r.subscriptionId).periodEnd;
  clock.at = end - 12*DAY;
  await deliver(creem().setStatus(r.subscriptionId,"unpaid"));
  await restart();
  clock.advance(5*DAY);
  await minuteJob();
  assert.equal((await r.read()).paid,true);
  assert.equal((await r.own("wake")).status,202);
  clock.at = end;
  await minuteJob();
  assert.equal((await r.read()).exportUntil,end + 3*DAY);
});

for (const status of ["past_due","unpaid"] as const) it("scheduled cancellation cannot promote an advanced "+status+" invoice", async () => {
  const r = await joined();
  const sub = creem().sub(r.subscriptionId);
  clock.at = sub.periodStart = sub.periodEnd;
  sub.periodEnd += 30*DAY;
  await deliver(creem().setStatus(sub.id,status));
  await minuteJob();
  await deliver(creem().setStatus(sub.id,"scheduled_cancel"));
  await restart();
  await minuteJob();
  assert.equal((await r.own("wake")).status,409);
  assert.equal((await r.read()).paid,false);
  assert.equal(boat().calls.some(c => c.path.endsWith("/resume")),false);
});

it("an old undated cancellation recovers the remaining month from its ledger", async () => {
  const r = await joined();
  const end = creem().sub(r.subscriptionId).periodEnd;
  clock.at = end - 12*DAY;
  creem().omitPeriodEnd = true;
  await deliver(creem().setStatus(r.subscriptionId,"scheduled_cancel"));
  db().run("UPDATE subscriptions SET period_end=NULL,checked_at=0");
  db().run("UPDATE sandboxes SET state='ended', ended_reason='plan_ended',ended_at=?",clock.now());
  await restart();
  await minuteJob();
  assert.equal((await r.read()).paid,true);
  assert.equal((await r.subscription()).periodEnd,new Date(end).toISOString());
});

for (const state of ["pending","processing","outage"] as const) it("unresolved "+state+" keeps the disk, slows down and alerts once across restarts", async () => {
  const r=await joined();
  clock.at=creem().sub(r.subscriptionId).periodEnd;
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  clock.advance(3*DAY-2*HOUR);
  if(state!=="outage"){
    const hold=await call("POST","/v1/holds",{token:r.token,body:{plan:"starter",billing:"monthly",resubscribe:r.sandboxId}});
    creem().checkouts.get(checkoutIdOf(hold.json.checkoutUrl))!.status=state;
  } else creem().failing=true;
  clock.advance(DAY+2*HOUR);
  for(let day=0;day<=16;day++){
    if(day===8 || day===15) await restart();
    await minuteJob();
    assert.ok(boat().machines.has(r.machine.id));
    assert.equal((await r.own("wake")).status,409);
    assert.equal(mail.to(ADMIN_EMAIL).filter(m=>m.text.includes(r.sandboxId)).length,day>=14?1:0);
    if(day===6){
      const count=creem().calls.length;
      for(let i=0;i<10;i++){clock.advance(MINUTE);await minuteJob();}
      assert.equal(creem().calls.length,count);
      clock.advance(-10*MINUTE);
    }
    clock.advance(DAY);
  }
});

it("an older pending checkout cannot hide a second settled replacement", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  const open = async () => {
    const answer = await call("POST", "/v1/holds", {token:r.token, body:{plan:"starter",billing:"monthly",resubscribe:r.sandboxId}});
    assert.equal(answer.status,201);
    return checkoutIdOf(answer.json.checkoutUrl);
  };
  await open();
  const next = await open();
  clock.advance(3*DAY-MINUTE);
  const replacement = creem().pay(next);
  clock.advance(DAY+MINUTE);
  await minuteJob();
  assert.equal((await r.read()).paid,true);
  assert.ok(db().get("SELECT 1 FROM sandboxes WHERE id=? AND subscription_id=?", r.sandboxId, replacement.subscriptionId));
  assert.ok(boat().machines.has(r.machine.id));
});

it("a still missing cancellation date escalates once and preserves maintenance-only access", async () => {
  const r = await joined();
  const end = creem().sub(r.subscriptionId).periodEnd;
  creem().omitPeriodEnd = true;
  await deliver(creem().setStatus(r.subscriptionId,"scheduled_cancel"));
  for(let day=0;day<60;day++){
    clock.at=end+day*DAY;
    if(day%13===0) await restart();
    await minuteJob();
    assert.equal((await r.read()).exportUntil,null);
    assert.equal((await r.own("wake")).status,409);
    assert.equal(mail.to(ADMIN_EMAIL).filter(m=>m.text.includes(r.sandboxId)).length,day>=14?1:0);
  }
  const starts=boat().calls.filter(c=>c.path.endsWith("/resume"));
  assert.ok(starts.length>0 && starts.length<=8);
  assert.ok(starts.every(c=>c.body.ttlSeconds===60));
  creem().omitPeriodEnd=false;
  clock.advance(DAY);
  await minuteJob();
  assert.equal((await r.read()).exportUntil,clock.now()+3*DAY);
});

it("an unseen paid period which has already ended cancels the old export clock too", async () => {
  const r = await endedRental();
  clock.advance(2*DAY);
  creem().renew(r.subscriptionId);
  clock.advance(30*DAY);
  await deliver(creem().setStatus(r.subscriptionId,"canceled"));
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  clock.advance(MINUTE);
  await minuteJob();
  assert.ok((await r.read()).exportUntil >= clock.now() + 3*DAY - MINUTE);
});

it("a short or ambiguous billing list cannot prove there is no newer charge", async () => {
  const r = await endedRental();
  clock.advance(4*DAY);
  const payment = [...creem().payments.values()][0]!;
  const original=payment.period_end;
  payment.period_end=null;
  for(let day=0;day<=15;day++) {
    await minuteJob();
    assert.ok(boat().machines.has(r.machine.id));
    assert.equal((await r.own("wake")).status,409);
    clock.advance(DAY);
  }
  assert.equal(mail.to(ADMIN_EMAIL).filter(m=>m.text.includes(r.sandboxId)).length,1);
  payment.period_end=original;
  await minuteJob();
  assert.equal(boat().machines.size,0);
});

it("a waiting completion of a replacement checkout also vetoes the old subscription decision", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  const hold=await call("POST","/v1/holds",{token:r.token,body:{plan:"starter",billing:"monthly",resubscribe:r.sandboxId}});
  const checkout=checkoutIdOf(hold.json.checkoutUrl);
  clock.advance(3*DAY-MINUTE);
  const replacement=creem().pay(checkout);
  const client=deps().creem;
  const read=client.checkout.bind(client);
  let delivery: Promise<string>|undefined;
  client.checkout=async id=>{
    const answer=await read(id);
    client.checkout=read;
    const body=JSON.stringify(replacement.events[0]);
    delivery=handleCreemWebhook(deps(),body,sign(body));
    return {...answer,status:"expired",subscriptionId:null};
  };
  clock.advance(DAY+MINUTE);
  // The completion reaches us but its read is still waiting when the
  // previous subscription says it is over.
  const subscription=client.subscription.bind(client);
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  client.subscription=async id=>{
    if(id===replacement.subscriptionId) await held;
    return subscription(id);
  };
  try { await minuteJob(); } finally { release(); }
  assert.equal(await delivery,"applied");
  assert.ok(boat().machines.has(r.machine.id));
  assert.equal((await r.read()).paid,true);
});

it("a payment before expiry retains the disk through a pending answer from a two-hour-old checkout", async () => {
  const r=await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  clock.advance(3*DAY-2*HOUR);
  const hold=await call("POST","/v1/holds",{token:r.token,body:{plan:"starter",billing:"monthly",resubscribe:r.sandboxId}});
  const checkout=checkoutIdOf(hold.json.checkoutUrl);
  const client=deps().creem;
  const pending=await client.checkout(checkout);
  clock.advance(2*HOUR-MINUTE);
  const replacement=creem().pay(checkout);
  clock.advance(DAY+MINUTE);
  const read=client.checkout.bind(client);
  client.checkout=async()=>pending;
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  client.checkout=read;
  await deliver(replacement.events[0]!);
  assert.equal((await r.read()).paid,true);
});

it("an incomplete last payment page cannot authorize deletion",async()=>{
  const r=await endedRental();
  creem().incompletePayments=true;
  clock.advance(4*DAY);
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  creem().incompletePayments=false;
  clock.advance(HOUR);
  await minuteJob();
  assert.equal(boat().machines.size,0);
});

it("an upgrade and a billing outage cannot start export before the old canceled month is verified", async () => {
  const r = await joined();
  const sub = creem().sub(r.subscriptionId);
  sub.status = "canceled";
  clock.at = sub.periodEnd - 12*DAY;
  db().run("UPDATE subscriptions SET status='canceled',period_end=NULL,checked_at=0");
  db().run("UPDATE sandboxes SET state='ended',ended_at=?,ended_reason='plan_ended'", clock.now());
  creem().failing = true;
  await restart();
  await minuteJob();
  assert.equal((await r.read()).exportUntil,null);
  creem().failing = false;
  clock.advance(2*HOUR);
  await minuteJob();
  assert.equal((await r.read()).paid,true);
});

it("a persistent deletion 404 with the ID still listed is paced, escalated and never acknowledged", async () => {
  const r = await endedRental();
  clock.advance(4 * DAY);
  for (let day = 0; day <= 15; day++) {
    boat().failNext = {prefix: "/sandboxes/" + r.machine.id, status: 404, code: "not_found"};
    await minuteJob();
    assert.ok(boat().machines.has(r.machine.id));
    assert.equal((await r.read()).phase, "deleting");
    const attempts = boat().calls.filter(c => c.method === "DELETE").length;
    await restart();
    await minuteJob();
    assert.equal(boat().calls.filter(c => c.method === "DELETE").length, attempts);
    assert.equal(mail.to(ADMIN_EMAIL).filter(m => m.text.includes(r.sandboxId)).length, day >= 14 ? 1 : 0);
    clock.advance(DAY);
  }
  boat().machines.clear();
  await minuteJob();
  assert.equal((await r.read()).phase, "deleted");
});

async function failBeforeDelete(r: Awaited<ReturnType<typeof joined>>) {
  clock.advance(4 * DAY);
  deps().providers.get("boat")!.release = async () => { throw new Error("before send"); };
  await minuteJob();
  assert.equal((await r.read()).phase, "deleting");
  assert.ok(!boat().calls.some(c => c.method === "DELETE"));
}

for (const when of ["before restart", "after restart", "without a webhook"] as const) {
  it("a renewal " + when + " rescues the same disk after an unsent delete", async () => {
    const r = await endedRental();
    await failBeforeDelete(r);
    const event = creem().renew(r.subscriptionId);
    if (when === "before restart") await deliver(event);
    await restart();
    if (when === "after restart") await deliver(event);
    clock.advance(2 * MINUTE);
    await minuteJob();
    assert.equal(creem().sub(r.subscriptionId).status, "active");
    const view = await r.read();
    assert.deepEqual([view.paid, view.revoke, view.computerKey, view.exportUntil], [true, false, r.computerKey, null]);
    assert.equal((await r.own("wake")).status, 202);
    await minuteJob();
    assert.equal(r.machine.state, "ready");
    assert.deepEqual([...boat().machines.keys()], [r.machine.id]);
    assert.equal(boat().calls.filter(c => c.method === "DELETE").length, 0);
    assert.equal(mail.to(ADMIN_EMAIL).some(m => m.subject.includes("no longer covers")), false);
  });
}

it("an unsent delete cannot revoke membership or use an inconclusive inspection to restore work", async () => {
  const r = await endedRental();
  await failBeforeDelete(r);
  assert.equal((await r.read()).revoke, false);
  await deliver(creem().renew(r.subscriptionId));
  await restart();
  clock.advance(2 * MINUTE);
  boat().failNext = { prefix: "/sandboxes/" + r.machine.id, status: 503, code: "service_unavailable" };
  await minuteJob();
  assert.equal((await r.own("wake")).status, 409);
  assert.equal(creem().sub(r.subscriptionId).status, "active");
  clock.advance(6 * HOUR);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
});

it("a provider-accepted delete cannot be withdrawn just because the machine is still listed", async () => {
  const r = await endedRental();
  boat().holdDeletes = true;
  clock.advance(4 * DAY);
  await minuteJob();
  await restart();
  await deliver(creem().renew(r.subscriptionId));
  clock.advance(2 * MINUTE);
  await minuteJob();
  assert.equal((await r.own("wake")).status, 409);
  assert.equal(creem().sub(r.subscriptionId).status, "canceled");
  assert.ok(mail.to(ADMIN_EMAIL).some(m => m.text.includes(r.subscriptionId) && m.text.includes("refund")));
});

it("a confirmed renewal still recovers an unsent delete when billing subsequently goes offline", async () => {
  const r = await endedRental();
  await failBeforeDelete(r);
  await deliver(creem().renew(r.subscriptionId));
  creem().failing = true;
  await restart();
  clock.advance(2 * MINUTE);
  await minuteJob();
  assert.equal((await r.read()).paid, true);
});

it("a newly discovered paid period after an unsent delete gets its own three export days", async () => {
  const r = await endedRental();
  await failBeforeDelete(r);
  creem().renew(r.subscriptionId);
  clock.advance(32 * DAY);
  await deliver(creem().setStatus(r.subscriptionId, "canceled"));
  await restart();
  await minuteJob();
  assert.ok(boat().machines.has(r.machine.id));
  // The long pause made the seven-day maintenance refresh due.
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal((await r.read()).exportUntil, clock.now() + 3 * DAY);
});

it("a paid replacement recovers an unsent delete without losing the original computer", async () => {
  const r = await joined();
  await deliver(endPeriod(r.subscriptionId));
  await minuteJob();
  const hold = await call("POST", "/v1/holds", {
    token: r.token, body: { plan: "starter", billing: "monthly", resubscribe: r.sandboxId },
  });
  creem().checkouts.get(checkoutIdOf(hold.json.checkoutUrl))!.status = "expired";
  await failBeforeDelete(r);
  const next = await pay(hold.json.checkoutUrl);
  await restart();
  clock.advance(2 * MINUTE);
  await minuteJob();
  const view = await r.read();
  assert.equal(creem().sub(next).status, "active");
  assert.deepEqual([view.paid, view.computerKey, view.exportUntil], [true, r.computerKey, null]);
  assert.deepEqual([...boat().machines.keys()], [r.machine.id]);
});

for (const pending of [false, true]) {
  it("a renewal in flight cannot revive a " + (pending ? "pending" : "completed") + " provider deletion", async () => {
    const r = await endedRental();
    clock.advance(4 * DAY);
    boat().holdDeletes = pending;
    const provider = deps().providers.get("boat")!;
    const release = provider.release.bind(provider);
    provider.release = async (...args) => {
      await deliver(creem().renew(r.subscriptionId));
      assert.equal((await r.own("wake")).status, 409);
      await release(...args);
    };
    await minuteJob();
    await restart();
    clock.advance(2 * MINUTE);
    await minuteJob();
    if (pending) {
      const view = await r.read();
      assert.deepEqual([view.phase, view.paid, view.revoke, view.exportUntil], ["deleting", false, true, null]);
      boat().machines.delete(r.machine.id);
      clock.advance(6 * HOUR);
      await minuteJob();
    }
    assert.equal((await r.read()).phase, "deleted");
    assert.equal(creem().sub(r.subscriptionId).status, "canceled");
    assert.ok(mail.to(ADMIN_EMAIL).some(m => m.text.includes(r.subscriptionId) && m.text.includes("refund")));
    assert.equal(boat().machines.size, 0);
  });
}
