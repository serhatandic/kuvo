// A paid rental that can't be made is refunded through Creem once, by itself: the real service, its
// SQLite, and the Creem and boat stand-ins. Grants get no refund; a refund Creem won't make is tried
// again; and a provider paused for any refused call tells the admin.
import assert from "node:assert/strict";
import { it, mock } from "node:test";
import { ADMIN_EMAIL, admin, boat, buy, call, clock, creem, deliver, deps, MINUTE, mail, minuteJob, overview, pay, registerMachine, restart, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

const DAY = 24 * 60 * MINUTE;
const forbidden = { status: 403, code: "api_key_action_forbidden", details: { action: "network.write" } };

async function quietly<T>(work: () => Promise<T>): Promise<T> {
  const error = mock.method(console, "error", () => {});
  const warn = mock.method(console, "warn", () => {});
  try { return await work(); } finally { error.mock.restore(); warn.mock.restore(); }
}
const minute = () => quietly(() => minuteJob());
const creates = () => boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").length;

/** A bought rental its owner's main computer has bound, so the service may make it. */
async function bound(email: string) {
  const token = await signIn(email);
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  await call("POST", `/v1/rentals/${sandboxId}/bind`, { token, body: { setupId: `setup-${sandboxId}` } });
  const subscription = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0];
  return { token, sandboxId, subscriptionId, subscription, sandbox: async () => (await subscription()).sandbox };
}
const refundRow = (id: string) => deps().db.get<{ refund: string | null; refund_payments: string | null }>("SELECT refund, refund_payments FROM rentals WHERE sandbox_id = ?", id)!;

it("a paid rental that can't be made ends and is refunded once, across restarts, and isn't made again", async () => {
  await setCapacity(2);
  const rental = await bound("refund@example.com");
  boat().refuseCreates = forbidden;
  creem().refundAnswers = ["pending"];
  await minute();
  assert.equal(creates(), 1);
  // Its plan ends at once, so it can't renew; the refund is on its way, so it isn't said yet.
  assert.equal(creem().sub(rental.subscriptionId).status, "canceled");
  assert.deepEqual(creem().refundsAsked().length, 1);
  assert.deepEqual(await rental.sandbox().then(s => [s.state, s.refunded]), ["failed", undefined]);
  assert.equal(refundRow(rental.sandboxId).refund, "due");
  assert.deepEqual((await overview()).failedRentals.map((r: any) => [r.sandboxId, r.refund]), [[rental.sandboxId, "due"]]);
  // A restart, the provider fixed: it isn't made again, and the refund isn't asked for twice.
  boat().refuseCreates = null;
  await restart();
  for (let i = 0; i < 5; i++) { clock.advance(MINUTE); await minute(); }
  assert.equal(creates(), 1, "a rental being refunded is never made again");
  assert.equal(creem().refundsAsked().length, 1, "never asked twice while it's on its way");
  // Creem confirms it: now it says so, and nothing more is asked of Creem.
  creem().settleRefunds();
  clock.advance(10 * MINUTE); await minute();
  assert.equal(refundRow(rental.sandboxId).refund, "done");
  const seen = await rental.subscription();
  assert.deepEqual([seen.status, seen.sandbox.state, seen.sandbox.refunded], ["canceled", "failed", true]);
  await restart();
  for (let i = 0; i < 3; i++) { clock.advance(10 * MINUTE); await minute(); }
  assert.equal(creem().refundsAsked().length, 1);
  assert.equal(creates(), 1);
  assert.deepEqual(mail.to("refund@example.com").map(m => m.subject).filter(s => /ended|export/i.test(s)), [], "nothing to export: no export mails");
  assert.equal(deps().db.get<{ phase: string }>("SELECT phase FROM rentals WHERE sandbox_id = ?", rental.sandboxId)!.phase, "deleted");
  assert.match(mail.to(ADMIN_EMAIL).find(m => m.subject === "Kuvo Account: A sandbox couldn't be made")!.text, /refunded through Creem, by itself/);
});

it("a refund Creem won't make is tried again, waiting longer each time, the admin told; it's said refunded only once it is", async () => {
  await setCapacity(2);
  const rental = await bound("retry@example.com");
  boat().refuseCreates = forbidden;
  creem().refundAnswers = ["error", "failed"];
  await minute();
  assert.equal(creem().refundsAsked().length, 1);
  assert.equal((await rental.sandbox()).refunded, undefined);
  const alerts = () => mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: A refund for a sandbox that couldn't be made failed");
  assert.equal(alerts().length, 1);
  assert.doesNotMatch(alerts()[0]!.text, /refunds are down|creem_test/, "never Creem's body or a key");
  clock.advance(9 * MINUTE); await minute();
  assert.equal(creem().refundsAsked().length, 1, "it waits 10 minutes first");
  clock.advance(MINUTE); await minute();
  assert.equal(creem().refundsAsked().length, 2, "Creem answered failed: asked again");
  assert.equal((await rental.sandbox()).refunded, undefined);
  clock.advance(19 * MINUTE); await minute();
  assert.equal(creem().refundsAsked().length, 2, "then 20 minutes");
  clock.advance(MINUTE); await minute();
  assert.equal(creem().refundsAsked().length, 3);
  assert.equal((await rental.sandbox()).refunded, true);
  clock.advance(DAY); await minute();
  assert.equal(creem().refundsAsked().length, 3);
});

it("only payments for periods it never ran in are refunded: a renewal it never ran in too, and not a period it ran", async () => {
  await setCapacity(4);
  // Getting ready across a renewal (boat full, then refusing for good): it never ran, so both go back.
  const never = await bound("never@example.com");
  boat().refuseCreates = { status: 503, code: "service_unavailable" };
  await minute();
  clock.advance(30 * DAY);
  assert.equal((await deliver(creem().renew(never.subscriptionId))).status, 200);
  boat().refuseCreates = forbidden;
  // (Its last claim ran out over the month: the first minute starts a fresh one, the next asks.)
  await minute(); clock.advance(MINUTE); await minute();
  const neverPaid = [...creem().payments.values()].filter(p => p.subscription === never.subscriptionId).map(p => p.id);
  assert.equal(neverPaid.length, 2);
  assert.deepEqual(creem().refundsAsked().sort(), [...neverPaid].sort());
  assert.equal((await never.sandbox()).refunded, true);

  // One that ran its first period and failed in its renewal (as a failure after joining would be
  // recorded): only the renewal's payment goes back.
  boat().refuseCreates = null;
  for (const pause of (await overview()).providerPauses.filter((p: any) => p.endedAt === null)) await admin("POST", `/pauses/${pause.id}/end`);
  const ran = await bound("ran@example.com");
  await minute();
  const first = [...creem().payments.values()].find(p => p.subscription === ran.subscriptionId)!;
  clock.advance(30 * DAY);
  assert.equal((await deliver(creem().renew(ran.subscriptionId))).status, 200);
  const renewal = [...creem().payments.values()].find(p => p.subscription === ran.subscriptionId && p.id !== first.id)!;
  deps().db.run(`UPDATE rentals SET joined_at = ?2, heart_at = ?3, phase = 'failed', failure = 'machine_failed', failure_detail = 'test',
    failed_at = ?4, refund = 'due' WHERE sandbox_id = ?1`, ran.sandboxId, first.period_start + MINUTE, first.period_end - MINUTE, clock.now());
  const before = creem().refundsAsked().length;
  await minute();
  assert.deepEqual(creem().refundsAsked().slice(before), [renewal.id]);
  assert.deepEqual(Object.keys(JSON.parse(refundRow(ran.sandboxId).refund_payments!)), [renewal.id]);
});

it("a granted sandbox that can't be made gets no refund and no refund words, and a restart makes it", async () => {
  await setCapacity(2);
  assert.equal((await admin("POST", "/grants", { email: "granted@example.com", plan: "starter", note: "test" })).status, 201);
  const token = await signIn("granted@example.com");
  boat().refuseCreates = forbidden;
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", setupId: "set_grantedgrantedgranted1" } });
  assert.equal(held.status, 201, held.text);
  const creemCalls = creem().calls.length;
  await minute();
  const sandbox = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  assert.deepEqual([sandbox.state, sandbox.refunded], ["failed", undefined]);
  assert.equal(creem().calls.length, creemCalls, "Creem never hears of a grant");
  assert.deepEqual((await overview()).failedRentals.map((r: any) => r.refund), [null]);
  assert.match(mail.to(ADMIN_EMAIL).find(m => m.subject === "Kuvo Account: A sandbox couldn't be made")!.text, /It's a grant: nothing to refund/);
  // An hour on, the provider fixed and the service restarted: it's made, from a fresh claim, and
  // its getting ready counts from the retry, not the sale.
  clock.advance(60 * MINUTE);
  boat().refuseCreates = null;
  await restart();
  const retried = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  assert.deepEqual([retried.state, retried.slow], ["starting", undefined]);
  await minute();
  assert.equal(creates(), 2, "made again after the restart");
  const keys = boat().calls.filter(c => c.method === "POST" && c.path === "/sandboxes").map(c => c.headers["idempotency-key"]);
  assert.notEqual(keys[0], keys[1], "a fresh claim is a new create, not a changed body under the old key");
});

it("a call refused for good, whatever it is, pauses the provider and mails the admin what was refused", async () => {
  await setCapacity(2);
  const rental = await bound("lease@example.com");
  await minute();
  const machine = [...boat().machines.values()][0]!;
  // The key may no longer read a machine (no sandbox.read): every rental's lifecycle would stall.
  boat().forbidden.add(`/sandboxes/${machine.id}`);
  clock.advance(MINUTE); await minute();
  const paused = mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: boat is paused (refused)");
  assert.equal(paused.length, 1);
  assert.match(paused[0]!.text, /It refused to read a machine's state: 403 api_key_action_forbidden, in a way trying again won't change/);
  assert.match(paused[0]!.text, /Only you end it/);
  assert.deepEqual((await overview()).providerPauses.filter((p: any) => p.endedAt === null).map((p: any) => p.kind), ["refused"]);
  // Still refused: one pause, one mail.
  clock.advance(10 * MINUTE); await minute();
  assert.equal(mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: boat is paused (refused)").length, 1);
  assert.equal((await rental.sandbox()).state, "starting", "a rental already sold isn't failed for it");
});

it("a refund whose answer is lost (a 5xx or a timeout) is never asked for again: the next reads confirm it", async () => {
  await setCapacity(2);
  const rental = await bound("lost@example.com");
  boat().refuseCreates = forbidden;
  // Creem takes the refund, but its answer is lost on the way back.
  creem().refundAnswers = ["lost"];
  await minute();
  assert.equal(creem().refundsAsked().length, 1);
  assert.equal((await rental.sandbox()).refunded, undefined, "not said refunded before it's confirmed");
  const lost = mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: A refund's answer from Creem was lost");
  assert.equal(lost.length, 1);
  assert.match(lost[0]!.text, /Creem answered HTTP 502/);
  assert.doesNotMatch(lost[0]!.text, /Bad Gateway|creem_test/, "never Creem's body or a key");
  // Still reading paid at Creem a while (on its way): never asked again, across a restart too.
  for (let i = 0; i < 3; i++) { clock.advance(10 * MINUTE); await minute(); }
  await restart();
  clock.advance(10 * MINUTE); await minute();
  assert.equal(creem().refundsAsked().length, 1, "never asked twice for the same payment");
  creem().settleRefunds();
  clock.advance(10 * MINUTE); await minute();
  assert.equal(refundRow(rental.sandboxId).refund, "done");
  assert.equal((await rental.sandbox()).refunded, true);
  assert.equal(creem().refundsAsked().length, 1);
});

it("a missing payment amount leaves the refund open", async () => {
  await setCapacity(2);
  const rental = await bound("noamount@example.com");
  // Creem lists its payment without an amount (or its list lags): nothing is chosen to refund.
  for (const payment of creem().payments.values()) if (payment.subscription === rental.subscriptionId) delete payment.amount_paid;
  boat().refuseCreates = forbidden;
  await minute();
  assert.equal(creem().refundsAsked().length, 0);
  assert.equal(refundRow(rental.sandboxId).refund, "due");
  assert.equal((await rental.sandbox()).refunded, undefined);
  for (const payment of creem().payments.values()) payment.amount_paid = 1210;
  clock.advance(10 * MINUTE);
  await minute();
  assert.equal(creem().refundsAsked().length, 1);
});

it("a pending charge at cancellation is refunded once it settles, even after a restart", async () => {
  await setCapacity(2);
  const rental = await bound("settling@example.com");
  const payment = [...creem().payments.values()][0]!;
  payment.status = "pending";
  payment.amount_paid = 0;
  boat().refuseCreates = forbidden;
  await minute();
  assert.equal(refundRow(rental.sandboxId).refund, "due");
  assert.deepEqual(creem().refundsAsked(), []);
  await restart();
  payment.status = "paid";
  payment.amount_paid = 1210;
  clock.advance(10 * MINUTE);
  await minute();
  assert.deepEqual(creem().refundsAsked(), [payment.id]);
  assert.equal((await rental.sandbox()).refunded, true);
});

it("an immediate cancellation that leaves billing active needs intervention before refunding", async () => {
  await setCapacity(2);
  const rental = await bound("cancel@example.com");
  boat().refuseCreates = forbidden;
  creem().ignoreImmediateCancel = true;
  await minute();
  assert.deepEqual(creem().refundsAsked(), []);
  assert.equal(refundRow(rental.sandboxId).refund, "due");
  assert.equal((await overview()).alerts.some((a: any) => a.kind === "refund_failed"), true);
  assert.ok(mail.to(ADMIN_EMAIL).some(m => m.text.includes(rental.subscriptionId)));
  creem().sub(rental.subscriptionId).status = "canceled";
  clock.advance(10 * MINUTE);
  await minute();
  assert.equal(creem().refundsAsked().length, 1);
  assert.equal((await rental.sandbox()).refunded, true);
});

it("one that couldn't be made is still the owner's to refund after the one bought with it left for its own subscription", async () => {
  await setCapacity(4);
  const token = await signIn("left@example.com");
  const order = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 2 } });
  const id = await pay(order.json.checkoutUrl);
  const [stays, leaves] = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandboxes.map((s: any) => s.id);
  await call("POST", `/v1/rentals/${leaves}/bind`, { token, body: { setupId: "setup-one" } });
  await minute();
  await registerMachine(leaves);
  boat().refuseCreates = forbidden;
  await call("POST", `/v1/rentals/${stays}/bind`, { token, body: { setupId: "setup-two" } });
  await minute();
  assert.equal(refundRow(stays).refund, "manual");
  await call("POST", `/v1/subscriptions/${id}/sandboxes/${leaves}/cancel`, { token });
  clock.at = creem().sub(id).periodEnd;
  await deliver(creem().renew(id));
  await minute();
  await minute();
  const again = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: leaves } });
  assert.equal(again.status, 201, again.text);
  await pay(again.json.checkoutUrl);
  await restart();
  await minute();
  assert.equal(refundRow(stays).refund, "manual");
  assert.equal(creem().sub(id).status, "active");
  assert.deepEqual(creem().refundsAsked(), [], "a payment that was for both isn't given back whole");
});

it("a failed machine on a shared plan survives a renewal arriving after expiry", async () => {
  await setCapacity(2);
  const token = await signIn("renew@example.com");
  const order = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 2 } });
  const id = await pay(order.json.checkoutUrl);
  const sandbox = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox;
  await call("POST", `/v1/rentals/${sandbox.id}/bind`, { token, body: { setupId: "setup-team" } });
  boat().refuseCreates = forbidden;
  await minute();
  assert.equal(refundRow(sandbox.id).refund, "manual");
  clock.advance(30 * DAY + MINUTE);
  await minute();
  await deliver(creem().renew(id));
  boat().refuseCreates = null;
  await minute();
  assert.equal(creates(), 1);
  await restart();
  await minute();
  assert.deepEqual([...boat().machines.values()].map(m => m.env.KUVO_RENTAL_ID), [sandbox.id]);
  assert.deepEqual(creem().refundsAsked(), []);
});

it("an empty payment list is retried across restart and the delayed charge is refunded once", async () => {
  await setCapacity(1);
  const r = await bound("delayed@example.com");
  const payments = new Map(creem().payments);
  creem().payments.clear();
  boat().refuseCreates = forbidden;
  await minute();
  assert.equal(refundRow(r.sandboxId).refund, "due");
  assert.equal(refundRow(r.sandboxId).refund_payments, null);
  await restart();
  for (const [id, payment] of payments) creem().payments.set(id, payment);
  clock.advance(11 * MINUTE);
  await minute();
  await minute();
  assert.equal(creem().refundsAsked().length, 1);
  assert.equal(refundRow(r.sandboxId).refund, "done");
});

it("declined alone never settles a refund, alerts once and finds the delayed charge", async () => {
  await setCapacity(1);
  const r = await bound("partial@example.com");
  const [id, paid] = [...creem().payments][0]!;
  creem().payments.clear();
  creem().payments.set("declined",{...paid,id:"declined",status:"declined",amount_paid:0});
  boat().refuseCreates=forbidden;
  for(let day=0;day<=16;day++){
    if(day===8 || day===15) await restart();
    await minute();
    assert.equal(refundRow(r.sandboxId).refund,"due");
    assert.equal(refundRow(r.sandboxId).refund_payments,null);
    assert.equal(mail.to(ADMIN_EMAIL).filter(m=>m.subject.includes("14 days") && m.text.includes(r.sandboxId)).length,day>=14?1:0);
    clock.advance(DAY);
  }
  creem().payments.set(id,paid);
  await minute();
  await minute();
  assert.deepEqual(creem().refundsAsked(),[id]);
  assert.equal(refundRow(r.sandboxId).refund,"done");
});
