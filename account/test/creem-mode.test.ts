// One account service, one SQLite file and provider across restarts. Each payment
// store has its own HTTP server, API key, products, customers and signature.
import assert from "node:assert/strict";
import { afterEach, beforeEach, it } from "node:test";
import { checkProducts } from "../src/check-products.ts";
import { createService } from "../src/app.ts";
import { parseConfig, type Config } from "../src/config.ts";
import { CreemClient } from "../src/creem.ts";
import { setSales } from "../src/owner-settings.ts";
import { openPause, openProviderPause } from "../src/pauses.ts";
import { FakeCreem } from "./fake-creem.ts";
import { ADMIN_EMAIL, admin, boat, buy, call, checkoutIdOf, clock, creem, DAY, db, deliver, deps, endPeriod,
  hold, minuteJob, overview, pay, registerMachine, restart, setCapacity, sign, signIn, testEnv, useService } from "./http.ts";

useService({ OWNER_EMAIL: ADMIN_EMAIL, CREEM_MODE: "test", OWNER_TEST_RENTALS: "1" }, true, true, undefined, false);

let token: string;
let live: FakeCreem;
let testSettings: Config["creem"];
const liveSettings = parseConfig(testEnv({
  CREEM_MODE: "live", CREEM_WEBHOOK_SECRET: "whsec_second_store_00000000",
  CREEM_PRODUCTS: testEnv().CREEM_PRODUCTS!.replaceAll("=prod_", "=prod_live_"),
})).creem;

beforeEach(async () => {
  testSettings = deps().config.creem;
  live = new FakeCreem(clock, liveSettings.apiKey, [...liveSettings.products.values()].filter(id => id.endsWith("_yearly")));
  await live.start();
  token = await signIn(ADMIN_EMAIL);
  await setCapacity(14);
  assert.ok(setSales(deps(), "rentals", true, null));
  assert.ok(setSales(deps(), "licence", true, null));
});
afterEach(async () => live.stop());

async function switchTo(mode: "test" | "live") {
  const store = mode === "live" ? live : creem();
  const settings = mode === "live" ? liveSettings : testSettings;
  deps().config.creem = settings;
  deps().creem = new CreemClient(store.base, settings.apiKey);
  await restart();
  assert.equal(store.calls.at(-1)?.path, "/v1/products/search");
  store.calls.length = 0;
}
const fromLive = (event: object) => deliver(event, sign(JSON.stringify(event), liveSettings.webhookSecret));
const work = (buyer = token, billing = "monthly") => call("POST", "/v1/licence/checkout", { token: buyer, body: { billing } });
const licence = async (buyer = token) => (await call("GET", "/v1/licence", { token: buyer })).json;
const portal = () => call("POST", "/v1/billing/portal", { token });
const subscriptions = async () => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions;
const rental = async (id: string) => (await call("GET", `/v1/rentals/${id}`, { token })).json;
const cancel = (id: string) => call("POST", `/v1/subscriptions/${id}/cancel`, { token });
const change = (id: string, plan: string) => call("POST", `/v1/subscriptions/${id}/change`, { token, body: { plan, billing: "monthly" } });
const grant = (id: string) => admin("POST", `/grants/from-test/${id}`);
const recheck = (id: string) => admin("POST", `/licences/${id}/recheck`);
async function machine(plan: string) {
  const sale = await buy(token, plan);
  assert.equal((await call("POST", `/v1/rentals/${sale.sandboxId}/bind`, { token, body: { setupId: "setup" } })).status, 200);
  await minuteJob();
  await registerMachine(sale.sandboxId);
  return sale;
}

it("keeps the account, isolates its old checkout, portal, events, sales and licence in both directions", async () => {
  const test = await work();
  const testPayment = creem().pay(checkoutIdOf(test.json.checkoutUrl));
  const [first] = testPayment.events;
  assert.equal((await deliver(first)).status, 200);
  assert.equal((await licence()).active, true);
  const customer = creem().sub(testPayment.subscriptionId).customerId;
  const me = (await call("GET", "/v1/me", { token })).json;
  await switchTo("live");
  assert.deepEqual((await call("GET", "/v1/me", { token })).json, me);
  assert.equal((await portal()).json.error, "no_billing_account");
  assert.equal((await licence()).active, false);
  assert.deepEqual(await subscriptions(), []);
  assert.equal((await call("GET", "/v1/holds/" + test.json.requestId, { token })).status, 404);
  assert.equal((await overview()).salesByDay.length, 0);
  assert.equal((await deliver(testPayment.events[1])).status, 401);
  assert.equal((await cancel(testPayment.subscriptionId)).status, 404);
  assert.equal((await recheck(test.json.requestId)).status, 404);
  assert.equal(live.calls.length, 0);
  assert.equal((await work()).json.error, "sales_paused");
  assert.ok(setSales(deps(), "licence", true, null));
  const order = await work();
  assert.equal(order.status, 201, order.text);
  assert.deepEqual(live.calls[0]?.body?.customer, { email: ADMIN_EMAIL });
  assert.equal(live.calls[0]?.body?.product_id, "prod_live_licence_monthly");
  const paid = live.pay(checkoutIdOf(order.json.checkoutUrl));
  const event = { ...paid.events[0], id: first!.id };
  assert.equal((await fromLive(event)).json.outcome, "applied", "the two stores can repeat an event id");
  assert.deepEqual(await licence(), { active: true, via: "subscription", subscriptionId: paid.subscriptionId });
  const liveCustomer = live.sub(paid.subscriptionId).customerId;
  assert.ok((await portal()).json.url.endsWith(liveCustomer));
  await minuteJob();
  assert.deepEqual(live.refundsAsked(), []);
  assert.ok(!JSON.stringify(live.calls).includes(customer));
  assert.equal((await overview()).salesByDay[0].sales, 1);
  await switchTo("test");
  assert.ok((await portal()).json.url.endsWith(customer));
  assert.equal((await licence()).subscriptionId, testPayment.subscriptionId);
  assert.equal((await cancel(paid.subscriptionId)).status, 404);
  assert.equal((await fromLive(paid.events[1]!)).status, 401);
  await switchTo("live");
  assert.equal((await licence()).subscriptionId, paid.subscriptionId);
  assert.equal((await work()).json.error, "sales_paused");
  assert.equal((await cancel(paid.subscriptionId)).json.status, "scheduled_cancel");
  assert.equal((await fromLive(live.refund(paid.subscriptionId))).status, 200);
  assert.equal((await licence()).active, false);
});

it("does not read or reuse a test checkout or accept its request id on a live subscription", async () => {
  const old = await work();
  const held = await hold(token, "starter");
  await switchTo("live");
  assert.equal((await overview()).heldUnits, 0);
  assert.equal((await call("GET", "/v1/holds/" + held.json.id, { token })).status, 404);
  assert.equal((await call("DELETE", "/v1/holds/" + held.json.id, { token })).status, 404);
  assert.ok(setSales(deps(), "licence", true, null));
  const current = await work();
  assert.equal(current.status, 201);
  assert.deepEqual(live.calls.map(c => c.method), ["POST"]);
  const wrong = live.pay(checkoutIdOf(current.json.checkoutUrl));
  live.sub(wrong.subscriptionId).metadata.kuvoRequestId = old.json.requestId;
  await fromLive(wrong.events[2]!);
  assert.equal((await licence()).active, false);
  assert.deepEqual(await subscriptions(), []);
  assert.equal((await portal()).json.error, "no_billing_account");
});

it("at renewal a missing store cannot end a plan, change size, delete a disk or start a paid replacement", async () => {
  const { sandboxId, subscriptionId } = await machine("pro");
  assert.equal((await change(subscriptionId, "starter")).status, 200);
  const before = db().all("SELECT * FROM subscriptions");
  const disks = [...boat().machines.keys()];
  await switchTo("live");
  assert.equal((await overview()).salesByPlan.pro.monthly, 0);
  assert.equal((await overview()).liveUnits, 2, "the machine still uses capacity");
  assert.equal((await licence()).active, false, "the test plan is not a live licence");
  assert.equal((await change(subscriptionId, "max")).status, 404);
  assert.equal((await cancel(subscriptionId)).status, 404);
  assert.equal((await rental(sandboxId)).paid, true);
  clock.advance(30 * DAY);
  await minuteJob();
  assert.equal((await rental(sandboxId)).paid, false);
  clock.advance(15 * DAY);
  await minuteJob();
  assert.deepEqual(db().all("SELECT * FROM subscriptions"), before);
  assert.deepEqual({ ...db().get<object>("SELECT state,plan,pending_plan FROM sandboxes") },
    { state: "live", plan: "pro", pending_plan: "starter" });
  assert.deepEqual([...boat().machines.keys()], disks);
  assert.equal((await rental(sandboxId)).revoke, false);
  assert.equal(live.calls.length, 0);
  assert.equal((await grant(subscriptionId)).status, 201, "the owner can still continue on this disk");
  assert.equal((await rental(sandboxId)).paid, true);
});

it("the admin can carry each owner test plan onto a grant in place, once, even with a pending change or cancellation", async () => {
  const large = await machine("max");
  const small = await machine("starter");
  const medium = await machine("pro");
  assert.equal((await change(large.subscriptionId, "starter")).status, 200);
  assert.equal((await cancel(small.subscriptionId)).json.status, "scheduled_cancel");
  const disks = db().all("SELECT sandbox_id,machine_id,setup_id,guest_key FROM rentals ORDER BY sandbox_id");
  assert.equal((await grant(small.subscriptionId)).status, 404, "no conversion in test mode");
  await switchTo("live");
  for (const { subscriptionId, sandboxId, holdId } of [large, small, medium]) {
    const answer = await grant(subscriptionId);
    assert.equal(answer.status, 201, answer.text);
    assert.deepEqual(answer.json.sandboxes.map((s: any) => s.id), [sandboxId]);
    assert.equal(answer.json.used, 1);
    assert.equal((await rental(sandboxId)).holdId, holdId);
    assert.equal((await grant(subscriptionId)).status, 404);
  }
  await restart();
  clock.advance(31 * DAY);
  await minuteJob();
  assert.equal((await admin("GET", "/grants")).json.grants.length, 3);
  assert.equal((await overview()).liveUnits, 7);
  assert.deepEqual(db().all("SELECT sandbox_id,machine_id,setup_id,guest_key FROM rentals ORDER BY sandbox_id"), disks);
  for (const row of await subscriptions()) {
    assert.equal(row.granted, true);
    assert.equal(row.status, "active");
    assert.equal(row.sandbox.pendingPlan, null);
    assert.equal(row.sandbox.endsAt, null);
    assert.equal((await rental(row.sandbox.id)).paid, true);
  }
  assert.equal((await licence()).via, "plan");
  assert.deepEqual(live.calls.map(c => c.path), ["/v1/products/search"]);
  await switchTo("test");
  await deliver(creem().setStatus(large.subscriptionId, "canceled"));
  await minuteJob();
  assert.equal((await rental(large.sandboxId)).paid, true);
  assert.equal((await subscriptions()).length, 3);
});

it("leaves an ended test disk and pending resubscription alone, including the last billing check before deletion", async () => {
  const { sandboxId, subscriptionId } = await machine("starter");
  await deliver(endPeriod(subscriptionId));
  await minuteJob();
  await minuteJob();
  const resume = () => call("POST", "/v1/holds", { token, body: { resubscribe: sandboxId, plan: "starter", billing: "monthly" } });
  assert.equal((await resume()).status, 201);
  await switchTo("live");
  assert.ok(setSales(deps(), "rentals", true, null));
  assert.equal((await resume()).json.error, "not_resumable");
  clock.advance(6 * DAY);
  await minuteJob();
  assert.equal(boat().machines.size, 1);
  assert.equal(live.calls.length, 0);
});

it("does not settle interrupted changes, refunds or licence cancellation work in the other store", async () => {
  const workId = await pay((await work()).json.checkoutUrl);
  const { subscriptionId } = await buy(token, "starter");
  creem().changeAnswers = ["dropped"];
  assert.equal((await change(subscriptionId, "max")).status, 503);
  const failed = await buy(token, "starter");
  await call("POST", `/v1/rentals/${failed.sandboxId}/bind`, { token, body: { setupId: "setup" } });
  boat().refuseCreates = { status: 403, code: "api_key_action_forbidden" };
  creem().refundAnswers = ["pending"];
  await minuteJob();
  assert.equal(creem().refundsAsked().length, 1);
  // Durable work waiting at the instant of a restart.
  db().run("INSERT INTO pending_licence_cancellations(subscription_id) VALUES (?)", workId);
  db().run("INSERT INTO doubled_licences(subscription_id,created_at) VALUES (?,?)", workId, clock.now());
  const pending = () => ["subscription_changes", "doubled_licences", "pending_licence_cancellations",
    "rentals WHERE refund='due'"].map(table => db().all("SELECT * FROM " + table));
  const before = pending();
  assert.ok(before.every(rows => rows.length === 1));
  await switchTo("live");
  clock.advance(DAY);
  await minuteJob();
  assert.equal(live.calls.length, 0);
  assert.deepEqual(pending(), before);
  assert.equal((await grant(failed.subscriptionId)).status, 404);
  await switchTo("test");
  creem().settleRefunds();
  await minuteJob();
  assert.equal(creem().refundsAsked().length, 0, "the confirmed refund is never asked for again");
  assert.equal(db().get<{ refund: string }>("SELECT refund FROM rentals WHERE sandbox_id=?", failed.sandboxId)?.refund, "done");
});

it("does not count a test refund toward a run of live rental failures", async () => {
  const fail = async (buyer: string, id: string) => {
    const bound = await call("POST", "/v1/rentals/" + id + "/bind", { token: buyer, body: { setupId: "setup" } });
    assert.equal(bound.status, 200, bound.text);
    boat().refuseCreates = { status: 403, code: "api_key_action_forbidden" };
    await minuteJob();
    assert.ok(db().get("SELECT 1 FROM rentals WHERE sandbox_id=? AND failure IS NOT NULL AND refund IS NOT NULL", id));
  };
  await fail(token, (await buy(token, "starter")).sandboxId);
  await switchTo("live");
  for (const pause of (await overview()).providerPauses.filter((p: any) => !p.endedAt)) {
    assert.equal((await admin("POST", "/pauses/" + pause.id + "/end")).status, 200);
  }
  assert.ok(setSales(deps(), "rentals", true, null));
  const buyer = await signIn("buyer@example.test");
  const order = await hold(buyer, "starter");
  assert.equal(order.status, 201, order.text);
  const paid = live.pay(checkoutIdOf(order.json.checkoutUrl));
  assert.equal((await fromLive(paid.events[0]!)).status, 200);
  const subs = (await call("GET", "/v1/subscriptions", { token: buyer })).json.subscriptions;
  await fail(buyer, subs[0].sandbox.id);
  assert.equal(db().get("SELECT 1 FROM provider_pauses WHERE kind='failures'"), undefined);
});

it("licences alone work under machine pauses and zero capacity, while admin and dispute pauses still stop them", async () => {
  await switchTo("live");
  await setCapacity(0);
  assert.ok(setSales(deps(), "licence", true, null));
  const buyer = await signIn("buyer@example.test");
  openProviderPause(deps(), "boat", "balance", "low funds");
  openProviderPause(deps(), "boat", "admin", "provider on hold");
  // The old schema also admits these in the sales table.
  db().run("INSERT INTO pauses(id, kind, reason, started_at) VALUES ('old','boat_balance','low funds',?)", clock.now());
  await restart();
  const shown = async () => (await call("GET", "/v1/availability")).json;
  const view = await shown();
  assert.equal(view.sales, "paused");
  assert.equal(view.licence.available, false);
  assert.equal(view.licence.onSale, true);
  assert.ok(view.plans.every((plan: any) => !plan.available && plan.paused));
  assert.equal((await hold(buyer, "starter")).json.error, "sales_paused");
  const order = await work(buyer, "yearly");
  assert.equal(order.status, 201, order.text);
  assert.equal(live.calls.at(-1)?.body?.product_id, "prod_live_licence_yearly");
  assert.equal((await licence(buyer)).active, false);
  const probe = { id: "evt_probe", eventType: "kuvo.probe", object: {} };
  assert.equal((await deliver(probe)).json.error, "bad_signature");
  assert.equal((await fromLive(probe)).json.outcome, "ignored");
  const paid = live.pay(checkoutIdOf(order.json.checkoutUrl));
  assert.equal((await fromLive(paid.events[0]!)).status, 200);
  assert.equal((await licence(buyer)).subscriptionId, paid.subscriptionId);
  for (const reason of ["disputes", "admin"] as const) {
    openPause(deps(), reason, "all sales");
    assert.equal((await shown()).licence.onSale, false);
    assert.equal((await work()).json.error, "sales_paused");
    assert.equal((await licence(buyer)).active, true);
    const pause = db().get<{id:string}>("SELECT id FROM pauses WHERE kind=? AND ended_at IS NULL", reason)!;
    assert.equal((await admin("POST", "/pauses/" + pause.id + "/end")).status, 200);
  }
});

it("recovers a live licence paid during rollback by verified checkout, with sales closed and no second purchase", async () => {
  await switchTo("live");
  assert.ok(setSales(deps(), "licence", true, null));
  const order = await work();
  assert.equal((await recheck(order.json.requestId)).json.state, "pending");
  await switchTo("test");
  const paid = live.pay(checkoutIdOf(order.json.checkoutUrl));
  assert.equal((await fromLive(paid.events[0]!)).status, 401);
  assert.equal((await recheck(order.json.requestId)).status, 404);
  await minuteJob();
  assert.equal((await licence()).active, false);
  assert.deepEqual(creem().calls, []);
  await switchTo("live");
  assert.equal((await work()).json.error, "sales_paused");
  for (let i = 0; i < 2; i++) {
    assert.equal((await recheck(order.json.requestId)).json.state, "paid");
    assert.equal((await licence()).subscriptionId, paid.subscriptionId);
  }
  await fromLive(paid.events[0]!);
  assert.equal((await subscriptions()).length, 1);
  assert.ok(live.calls.every(c => c.method === "GET"));
});

it("refuses a partial switch before making a request with mixed settings", async () => {
  const products = new Map(liveSettings.products);
  products.set("licence_monthly", testSettings.products.get("licence_monthly")!);
  // A restart with sales disabled mustn't erase the last known settings.
  const unset = new Map(testSettings.products);
  unset.set("licence_monthly", "prod_unset_licence_monthly");
  deps().config.creem = { ...testSettings, products: unset, webhookSecret: "" };
  await restart();
  for (const settings of [
    { ...liveSettings, products },
    { ...liveSettings, webhookSecret: testSettings.webhookSecret },
    { ...liveSettings, products, webhookSecret: "" },
    { ...liveSettings, apiKey: "placeholder", webhookSecret: testSettings.webhookSecret },
  ]) {
    deps().config.creem = settings;
    deps().creem = new CreemClient(live.base, liveSettings.apiKey);
    await assert.rejects(createService(deps()), /overlap/);
    assert.equal(live.calls.length, 0);
  }
});

it("leaves a shared subscription's individually cancelled disk in place and skips a disputed test renewal", async () => {
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 2 } });
  const id = await pay(held.json.checkoutUrl);
  const sandbox = (await subscriptions())[0].sandbox.id;
  const cancelOne = () => call("POST", `/v1/subscriptions/${id}/sandboxes/${sandbox}/cancel`, { token });
  assert.equal((await cancelOne()).status, 200);
  const other = await buy(token, "starter");
  creem().ignoreImmediateCancel = true;
  await deliver(creem().dispute(other.subscriptionId));
  await switchTo("live");
  assert.equal((await cancelOne()).status, 404);
  clock.advance(32 * DAY);
  await minuteJob();
  assert.equal(db().get<{state:string}>("SELECT state FROM sandboxes WHERE id=?", sandbox)?.state, "live");
  assert.equal((await overview()).chargebacks, 0);
  assert.equal(live.calls.length, 0);
});

it("does not adopt a live subscription, a non-owner's plan as a grant", async () => {
  const test = await buy(token, "pro");
  await switchTo("live");
  deps().config.ownerEmail = "other@example.test";
  assert.equal((await grant(test.subscriptionId)).status, 404);
  deps().config.ownerEmail = ADMIN_EMAIL;
  assert.ok(setSales(deps(), "rentals", true, null));
  const offer = await hold(token, "starter");
  const paid = live.pay(checkoutIdOf(offer.json.checkoutUrl));
  assert.equal((await fromLive(paid.events[0]!)).status, 200);
  assert.equal((await grant(paid.subscriptionId)).status, 404);
  assert.deepEqual((await admin("GET", "/grants")).json.grants, []);
  assert.equal((await cancel(paid.subscriptionId)).json.status, "scheduled_cancel");
  await fromLive(live.refund(paid.subscriptionId));
  assert.equal((await subscriptions())[0].sandbox.state, "ended");
});

it("won't restore a licence unless the stored checkout, subscription and customer match", async () => {
  await switchTo("live");
  assert.ok(setSales(deps(), "licence", true, null));
  const order = await work();
  const id = checkoutIdOf(order.json.checkoutUrl);
  const payment = live.pay(id);
  const sub = live.sub(payment.subscriptionId);
  const customer = sub.customerId;
  sub.customerId = "different";
  assert.equal((await recheck(order.json.requestId)).status, 503);
  sub.customerId = customer;
  sub.productId = liveSettings.products.get("licence_yearly")!;
  assert.equal((await recheck(order.json.requestId)).status, 503);
  assert.equal((await licence()).active, false);
  assert.equal((await portal()).json.error, "no_billing_account");
});

it("the preflight requires an accepted key and eight matching prices, without opening sales or creating an order", async () => {
  await switchTo("live");
  const client = new CreemClient(live.base, liveSettings.apiKey);
  const check = () => checkProducts(client, liveSettings);
  const prices = [1900, 19000, 4900, 49000, 9900, 99000, 1200, 12000];
  live.catalogue = [...liveSettings.products.values()].map((id, index) => ({
    id, price: prices[index], currency: "USD", billing_type: "recurring",
    billing_period: index % 2 ? "every-year" : "every-month", status: "active", tax_mode: "exclusive",
  }));
  assert.equal((await check()).length, 8);
  for (const status of [401, 403, 503]) {
    live.productSearch = status;
    await assert.rejects(check());
  }
  live.productSearch = 200;
  for (const wrong of [{ id: "unknown" }, { price: 1 }, { currency: "EUR" }, { billing_period: "every-year" }, { status: "archived" }]) {
    const first = live.catalogue[0]!;
    live.catalogue[0] = { ...first, ...wrong };
    await assert.rejects(check(), /starter_monthly/);
    live.catalogue[0] = first;
  }
  assert.equal((await work()).json.error, "sales_paused");
  assert.ok(live.calls.every(c => c.method === "GET"));
});
