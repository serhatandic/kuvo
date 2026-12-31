// Several sandboxes on one subscription, and one of them cancelled: only that one ends, when what's paid
// for it does, and the others renew without it. (Creem's `units`, per its docs: nothing is charged or
// refunded for a lower number, the next renewal bills it.)
import assert from "node:assert/strict";
import { it } from "node:test";
import { admin, ADMIN_EMAIL, boat, call, clock, creem, DAY, db, deliver, deps, freshIp, HOUR, mail, matches, MINUTE, minuteJob, overview, pay, PRODUCT_IDS, registerMachine, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

const subscriptions = async (token: string) => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions as any[];
const cancel = (token: string, subscription: string, sandbox: string) => call("POST", `/v1/subscriptions/${subscription}/sandboxes/${sandbox}/cancel`, { token });
const updates = (id: string) => creem().calls.filter((c) => c.method === "POST" && c.path === `/v1/subscriptions/${id}`).map((c) => c.body);
const cancels = () => creem().calls.filter((c) => c.path.endsWith("/cancel")).map((c) => c.body);

/** `count` of `plan` bought in one checkout, their machines made and joined to nothing yet. */
async function batch(email: string, count = 3, plan = "starter") {
  await setCapacity(20);
  const token = await signIn(email);
  const held = await call("POST", "/v1/holds", { token, body: { plan, billing: "monthly", count, setupId: "set_abcdefghijklmnopqrstuv" }, ip: freshIp() });
  assert.equal(held.status, 201, held.text);
  const id = await pay(held.json.checkoutUrl);
  await minuteJob();
  const ids: string[] = (await subscriptions(token))[0].sandboxes.map((s: any) => s.id);
  for (const one of ids) await registerMachine(one);
  return { token, id, ids, periodEnd: creem().sub(id).periodEnd };
}
const machineOf = (sandbox: string) => [...boat().machines.values()].find((m) => m.env.KUVO_RENTAL_ID === sandbox);

function onlyJoinAlerts(ids: string[]) {
  const alerts = mail.to(ADMIN_EMAIL);
  assert.equal(alerts.length, ids.length);
  for (const id of ids) {
    assert.ok(alerts.some(m => m.subject.includes("waiting to join") && m.text.includes(id)));
  }
}

it("cancelling one of three ends only that one: the others renew for less, and keep their machines", async () => {
  const { token, id, ids, periodEnd } = await batch("one@example.com");
  const [first, leaving, last] = ids as [string, string, string];
  const answer = await cancel(token, id, leaving);
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(updates(id), [{ items: [{ id: `sitem_${id}`, price_id: creem().sub(id).priceId, units: 2 }], update_behavior: "proration-none" }]);
  assert.deepEqual(cancels(), [], "the subscription isn't cancelled");
  matches(answer.json, { status: "active", sandboxes: [{ id: first, endsAt: null }, { id: leaving, state: "starting", endsAt: new Date(periodEnd).toISOString() }, { id: last, endsAt: null }] });
  // Asked again, as after a lost answer: as it is.
  assert.equal((await cancel(token, id, leaving)).status, 200);
  assert.equal(updates(id).length, 1);

  // Renewed for two. The one cancelled ends then, and is kept for export for three days.
  clock.at = periodEnd - HOUR;
  await minuteJob();
  assert.equal((await subscriptions(token))[0].sandboxes[1].state, "starting", "it runs to the end of what's paid");
  clock.at = periodEnd;
  await deliver(creem().renew(id));
  await minuteJob();
  clock.advance(MINUTE);
  await minuteJob();
  let [sub] = await subscriptions(token);
  assert.deepEqual(sub.sandboxes.map((s: any) => s.state), ["starting", "ended", "starting"]);
  assert.equal(sub.sandboxes[1].exportUntil, new Date(periodEnd + 3 * DAY).toISOString());
  assert.equal(sub.sandbox.id, first, "where older apps look: one that goes on");
  assert.equal((await overview()).liveUnits, 2);
  assert.equal(mail.to("one@example.com").filter((m) => m.subject.endsWith("has ended")).length, 1);
  assert.ok(machineOf(leaving), "kept for export");
  // Two more months: it's deleted, never brought back by the others' renewals, and they still run.
  for (let month = 0; month < 2; month++) {
    clock.at = creem().sub(id).periodEnd;
    await deliver(creem().renew(id));
    await minuteJob();
  }
  [sub] = await subscriptions(token);
  assert.deepEqual(sub.sandboxes.map((s: any) => s.state), ["starting", "ended", "starting"]);
  assert.equal(machineOf(leaving), undefined);
  assert.ok(machineOf(first) && machineOf(last));
  onlyJoinAlerts(ids);
});

it("the last one left takes the subscription along, and an app that can't say which one is refused", async () => {
  const { token, id, ids, periodEnd } = await batch("last@example.com", 2);
  const whole = await call("POST", `/v1/subscriptions/${id}/cancel`, { token });
  assert.deepEqual([whole.status, whole.json.error], [409, "several_sandboxes"]);
  assert.deepEqual([cancels(), updates(id)], [[], []]);
  assert.equal((await cancel(token, id, ids[0]!)).status, 200);
  // An older app still offers it on the one cancelled, and means that one: the other isn't ended for it.
  assert.equal((await call("POST", `/v1/subscriptions/${id}/cancel`, { token })).json.error, "several_sandboxes");
  assert.deepEqual(cancels(), []);
  const last = await cancel(token, id, ids[1]!);
  assert.equal(last.json.status, "scheduled_cancel");
  assert.deepEqual(cancels(), [{ mode: "scheduled" }]);
  assert.equal(updates(id).length, 1);
  clock.at = periodEnd + MINUTE;
  await deliver(creem().setStatus(id, "canceled"));
  await minuteJob();
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.state), ["ended", "ended"]);
  clock.advance(4 * DAY);
  await minuteJob();
  // Concurrent reads of the shared subscription veto the earlier decision.
  clock.advance(MINUTE);
  await minuteJob();
  assert.equal(boat().machines.size, 0, "neither the separately ended unit nor the last one is still billed");
  // Someone else's, or one of another subscription.
  const other = await signIn("other@example.com");
  assert.equal((await cancel(other, id, ids[0]!)).status, 404);
  assert.equal((await cancel(token, id, "sbx_none")).status, 404);
  assert.equal((await cancel(token, id, ids[0]!)).json.error, "subscription_ended");
});

it("one cancelled comes back by itself inside its three days, on a subscription of its own", async () => {
  const { token, id, ids, periodEnd } = await batch("back@example.com", 2);
  const leaving = ids[1]!;
  await cancel(token, id, leaving);
  clock.at = periodEnd;
  await deliver(creem().renew(id));
  await minuteJob();
  await minuteJob();
  assert.equal((await subscriptions(token))[0].sandboxes[1].resumable, true);
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", resubscribe: leaving }, ip: freshIp() });
  assert.equal(held.status, 201, held.text);
  const own = await pay(held.json.checkoutUrl);
  await minuteJob();
  const subs = await subscriptions(token);
  matches(subs.find((s) => s.id === own), { status: "active", sandboxes: [{ id: leaving, endsAt: null }] });
  assert.deepEqual(subs.find((s) => s.id === id).sandboxes.map((s: any) => s.id), [ids[0]]);
  assert.equal((await overview()).liveUnits, 2);
  // Both renew, each its own.
  clock.at = creem().sub(id).periodEnd;
  await deliver(creem().renew(id));
  await deliver(creem().renew(own));
  await minuteJob();
  assert.equal((await overview()).liveUnits, 2);
  onlyJoinAlerts(ids);
});

it("asked while the renewal of all of them is still being charged: it's refused, and none ends", async () => {
  const { token, id, ids, periodEnd } = await batch("renewing@example.com", 2);
  clock.at = periodEnd + MINUTE;
  assert.equal((await cancel(token, id, ids[0]!)).json.error, "payments_unavailable");
  await deliver(creem().renew(id));
  await minuteJob();
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => [s.state, s.endsAt]), [["starting", null], ["starting", null]]);
  assert.equal((await cancel(token, id, ids[0]!)).json.sandboxes[0].endsAt, new Date(creem().sub(id).periodEnd).toISOString());
});

it("the last one that goes on can be cancelled once the others have ended, by an older app too", async () => {
  const { token, id, ids, periodEnd } = await batch("older@example.com", 2);
  await cancel(token, id, ids[0]!);
  clock.at = periodEnd;
  await deliver(creem().renew(id));
  assert.equal((await call("POST", `/v1/subscriptions/${id}/cancel`, { token })).json.status, "scheduled_cancel");
});

it("a plan change after it is for the others only, and the one cancelled keeps its plan to its end", async () => {
  const { token, id, ids } = await batch("change@example.com");
  await cancel(token, id, ids[0]!);
  // An app that doesn't say it's for both: neither is changed or charged.
  for (const sandboxes of [undefined, [ids[1]!], [ids[0]!, ids[1]!]]) {
    const unsaid = await call("POST", `/v1/subscriptions/${id}/change`, { token, body: { plan: "pro", billing: "monthly", sandboxes } });
    assert.deepEqual([unsaid.status, unsaid.json.error, creem().sub(id).productId], [409, "several_sandboxes", PRODUCT_IDS.starter_monthly]);
  }
  const up = await call("POST", `/v1/subscriptions/${id}/change`, { token, body: { plan: "pro", billing: "monthly", sandboxes: ids.slice(1) } });
  assert.equal(up.status, 200, up.text);
  assert.deepEqual(up.json.sandboxes.map((s: any) => s.plan), ["starter", "pro", "pro"]);
  assert.equal((await overview()).liveUnits, 5);
});

it("the stand-in refuses an item without a price or product just as Creem does", async () => {
  const { id } = await batch("missing@example.com", 2);
  const response = await fetch(`${creem().base}/v1/subscriptions/${id}`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-api-key": creem().apiKey },
    body: JSON.stringify({ items: [{ id: `sitem_${id}`, units: 1 }], update_behavior: "proration-none" }),
  });
  assert.equal(response.status, 404);
  assert.deepEqual(await response.json(), { error: "Bad Request", message: ["Could not find product or price"] });
  assert.equal(creem().sub(id).units, 2);
});

it("without an item price the update uses the current product even if Kuvo still knows the previous one", async () => {
  const { token, id, ids } = await batch("fallback@example.com", 2);
  const sub = creem().sub(id);
  sub.priceId = null;
  sub.productId = PRODUCT_IDS.starter_yearly!;
  assert.equal((await cancel(token, id, ids[1]!)).status, 200);
  assert.deepEqual(updates(id), [{ items: [{ id: `sitem_${id}`, product_id: sub.productId, units: 1 }], update_behavior: "proration-none" }]);
});

it("a refused cancellation cannot count a pre-existing shortfall as its own change", async () => {
  const { token, id, ids } = await batch("shortfall@example.com", 2);
  creem().sub(id).units = 1;
  creem().changeAnswers = ["refused"];
  assert.equal((await cancel(token, id, ids[0]!)).status, 409);
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.endsAt), [null, null]);
  assert.equal(db().get("SELECT 1 FROM subscription_changes WHERE subscription_id = ?", id), undefined);
});

it("a price refused after the read leaves both sandboxes renewing and a retry uses the new price", async () => {
  const { token, id, ids, periodEnd } = await batch("price@example.com", 2);
  const sub = creem().sub(id);
  const before = sub.priceId;
  const read = creem().slowNextRead();
  const first = cancel(token, id, ids[1]!);
  await read.received;
  sub.priceId = "pprice_current";
  read.release();
  const refused = await first;
  assert.deepEqual([refused.status, refused.json.error], [404, "not_found"]);
  assert.equal(sub.units, 2);
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.endsAt), [null, null]);
  assert.equal(db().get("SELECT 1 FROM subscription_changes WHERE subscription_id = ?", id), undefined);
  const again = await cancel(token, id, ids[1]!);
  assert.equal(again.status, 200, again.text);
  assert.deepEqual(again.json.sandboxes.map((s: any) => s.endsAt), [null, new Date(periodEnd).toISOString()]);
  assert.equal(sub.units, 1);
  assert.deepEqual(updates(id).map(body => body!.items[0].price_id), [before, sub.priceId]);
});

for (const [answer, ends] of [["refused", false], ["limited", false], ["dropped", false], ["lost", true]] as const) {
  it(`Creem's answer to it is ${answer}: ${ends ? "it counts as done" : "all of them go on, and it can be asked again"}`, async () => {
    const { token, id, ids } = await batch(`${answer}@example.com`, 2);
    creem().changeAnswers = [answer];
    const asked = await cancel(token, id, ids[0]!);
    if (answer === "refused") assert.deepEqual([asked.status, asked.json.error], [409, "subscription_change_refused"]);
    else if (!ends) assert.deepEqual([asked.status, asked.json.error], [503, "payments_unavailable"]);
    else assert.equal(asked.status, 200, asked.text);
    if (answer === "refused") {
      assert.equal(creem().sub(id).units, 2);
      assert.equal(db().get("SELECT 1 FROM subscription_changes WHERE subscription_id = ?", id), undefined);
    }
    assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.endsAt !== null), [ends, false]);
    assert.equal((await cancel(token, id, ids[0]!)).status, 200);
    assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.endsAt !== null), [true, false]);
    assert.equal(creem().sub(id).units, 1);
    assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM subscription_changes")!.n, 0);
  });
}

it("a restart between Creem's yes and writing it down: the one cancelled still ends, by itself", async () => {
  const { token, id, ids, periodEnd } = await batch("crash@example.com", 2);
  // As the crash left it: asked for, and done at Creem.
  db().run(`INSERT INTO subscription_changes (subscription_id, product_from, sandbox_id, units_to, created_at, retry_at) VALUES (?1, ?2, ?3, 1, ?4, ?4)`,
    id, creem().sub(id).productId, ids[1]!, clock.now());
  creem().sub(id).units = 1;
  await minuteJob();
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.endsAt), [null, new Date(periodEnd).toISOString()]);
});

it("the answer is lost just before the renewal and found out after it: it ends when it was promised to, not a period later", async () => {
  const { token, id, ids, periodEnd } = await batch("promised@example.com", 2);
  clock.at = periodEnd - MINUTE;
  creem().changeAnswers = ["lost"];
  const client = deps().creem;
  const read = client.subscription.bind(client);
  let reads = 0;
  client.subscription = async (...args) => { if (++reads > 1) throw new Error("no answer"); return read(...args); };
  assert.equal((await cancel(token, id, ids[0]!)).status, 503);
  client.subscription = read;
  clock.at = periodEnd + 2 * MINUTE;
  creem().renew(id);
  await minuteJob();
  await minuteJob();
  const [sub] = await subscriptions(token);
  assert.deepEqual(sub.sandboxes.map((s: any) => [s.state, s.endsAt]), [["ended", new Date(periodEnd).toISOString()], ["starting", null]]);
});

it("all of them renewed while it was being asked: it runs through the period it was paid for", async () => {
  const { token, id, ids, periodEnd } = await batch("between@example.com", 2);
  const client = deps().creem;
  const real = client.setUnits.bind(client);
  client.setUnits = async (...args) => { creem().renew(id); return real(...args); };
  const answer = await cancel(token, id, ids[0]!);
  client.setUnits = real;
  assert.ok(creem().sub(id).periodEnd > periodEnd);
  assert.equal(answer.json.sandboxes[0].endsAt, new Date(creem().sub(id).periodEnd).toISOString());
});

it("granted sandboxes are cancelled one by one the same way", async () => {
  await setCapacity(10);
  await admin("POST", "/grants", { email: "granted@example.com", plan: "starter", count: 2 });
  const token = await signIn("granted@example.com");
  await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 2 } });
  const [sub] = await subscriptions(token);
  const [first, second] = sub.sandboxes.map((s: any) => s.id);
  assert.equal((await call("POST", `/v1/subscriptions/${sub.id}/cancel`, { token })).json.error, "several_sandboxes");
  matches((await cancel(token, sub.id, first)).json, { status: "active", sandboxes: [{ endsAt: sub.periodEnd }, { endsAt: null }] });
  for (let day = 0; day < 31; day++) { clock.advance(DAY); await minuteJob(); }
  matches((await subscriptions(token))[0], { status: "active", sandboxes: [{ state: "ended" }, { state: "starting" }] });
  assert.equal((await cancel(token, sub.id, second)).json.status, "scheduled_cancel");
});

it("a subscription found billing fewer than it runs is said to the owner, and all of them keep running", async () => {
  const { token, id } = await batch("fewer@example.com", 2);
  creem().sub(id).units = 1;
  await deliver(creem().updated(id));
  await deliver(creem().renew(id));
  assert.match(mail.to(ADMIN_EMAIL)[0]!.text, /bills 1, and 2 sandboxes run on it/);
  assert.deepEqual((await subscriptions(token))[0].sandboxes.map((s: any) => s.state), ["starting", "starting"]);
});
