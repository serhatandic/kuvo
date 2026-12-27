// The work licence is never paid for twice: an open checkout is given out again, and a second one paid
// all the same is ended and refunded, its buyer told.
import assert from "node:assert/strict";
import { it } from "node:test";
import { ADMIN_EMAIL, buy, call, checkoutIdOf, clock, creem, db, deliver, DAY, HOUR, mail, matches, MINUTE, minuteJob, pay, restart, setCapacity, signIn, useService } from "./http.ts";

useService();

const open = (token: string, billing = "yearly") => call("POST", "/v1/licence/checkout", { token, body: { billing } });
const subscriptions = async (token: string) => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions as any[];
const checkouts = () => creem().calls.filter((c) => c.method === "POST" && c.path === "/v1/checkouts").length;
const paidTwice = (to: string) => mail.to(to).filter((m) => m.subject.startsWith("You paid for your work licence twice"));

it("a licence checkout still open is given out again, also when asked for at the same moment", async () => {
  const token = await signIn("reuse@example.com");
  const [first, second] = await Promise.all([open(token), open(token)]);
  assert.equal(first.status, 201, first.text);
  assert.deepEqual(second.json, first.json);
  clock.advance(50 * MINUTE);
  assert.deepEqual((await open(token)).json, first.json);
  clock.advance(50 * MINUTE);
  assert.equal((await call("GET", `/v1/holds/${first.json.requestId}`, { token })).json.state, "pending", "waited for from when it was given out last");
  assert.equal(checkouts(), 1);
  clock.advance(HOUR);
  assert.notEqual((await open(token)).json.requestId, first.json.requestId);
});

it("one paid whose webhook hasn't come is found out before another is opened", async () => {
  const token = await signIn("quick@example.com");
  const first = await open(token);
  creem().pay(checkoutIdOf(first.json.checkoutUrl));
  for (const billing of ["yearly", "monthly"]) assert.equal((await open(token, billing)).json.error, "licence_active");
  assert.equal(checkouts(), 1);
  assert.equal((await call("GET", "/v1/licence", { token })).json.active, true);
});

for (const how of ["at once", "after a restart and a refund Creem wouldn't make"]) {
  it(`two paid all the same: the second is ended and refunded in full ${how}, and its buyer told once`, async () => {
    const email = "twice@example.com";
    const token = await signIn(email);
    const [year, month] = [await open(token, "yearly"), await open(token, "monthly")];
    const kept = await pay(year.json.checkoutUrl);
    const doubled = await pay(month.json.checkoutUrl);
    if (how !== "at once") { creem().refundAnswers = ["error"]; await restart(); }
    await minuteJob();
    assert.equal(paidTwice(email).length, 1);
    if (how !== "at once") { clock.advance(10 * MINUTE); await restart(); await minuteJob(); }
    assert.equal(creem().sub(doubled).status, "canceled");
    const payment = [...creem().payments.values()].find((p) => p.subscription === doubled)!;
    assert.deepEqual([payment.status, payment.refunded_amount], ["refunded", payment.amount_paid]);
    assert.equal([...creem().payments.values()].find((p) => p.subscription === kept)!.status, "paid");
    matches((await call("GET", "/v1/licence", { token })).json, { active: true, via: "subscription", subscriptionId: kept });
    // Nothing more, on later rounds and events.
    await deliver(creem().updated(doubled));
    clock.advance(DAY);
    await minuteJob();
    assert.equal(paidTwice(email).length, 1);
    assert.equal(mail.to(email).filter((m) => m.subject.includes("has ended")).length, 0, "the licence goes on");
    assert.equal(mail.to(ADMIN_EMAIL).length, how === "at once" ? 0 : 1);
  });
}

it("the first had ended at Creem without word of it: the second is kept, and nothing is refunded", async () => {
  const email = "only@example.com";
  const token = await signIn(email);
  const [year, month] = [await open(token, "yearly"), await open(token, "monthly")];
  creem().setStatus(await pay(year.json.checkoutUrl), "canceled");
  const kept = await pay(month.json.checkoutUrl);
  // Creem can't say yet: nothing is ended on a guess.
  creem().failing = true;
  await minuteJob();
  creem().failing = false;
  assert.equal(creem().sub(kept).status, "active");
  for (let n = 0; n < 2; n++) { await minuteJob(); clock.advance(DAY); }
  matches((await call("GET", "/v1/licence", { token })).json, { active: true, subscriptionId: kept });
  assert.equal(creem().sub(kept).status, "active");
  assert.equal([...creem().payments.values()].filter((p) => p.status === "refunded").length, 0);
  assert.equal(paidTwice(email).length, 0);
});

it("a script asking for the open checkout again and again is told to wait, before Creem is asked", async () => {
  const token = await signIn("script@example.com");
  for (let n = 0; n < 20; n++) assert.equal((await open(token)).status, 201);
  const asked = creem().calls.length;
  assert.deepEqual([(await open(token)).status, creem().calls.length], [429, asked]);
});

it("a payment Creem doesn't list yet is looked for again, not given up", async () => {
  const token = await signIn("late@example.com");
  const [year, month] = [await open(token, "yearly"), await open(token, "monthly")];
  await pay(year.json.checkoutUrl);
  const doubled = await pay(month.json.checkoutUrl);
  const [id, payment] = [...creem().payments].find(([, p]) => p.subscription === doubled)!;
  creem().payments.delete(id);
  await minuteJob();
  creem().payments.set(id, payment);
  clock.advance(10 * MINUTE);
  await minuteJob();
  assert.equal(payment.status, "refunded");
});

it("a licence turned on again in the portal stops renewing once another plan with it is bought, or changed to", async () => {
  await setCapacity(10);
  for (const how of ["bought", "changed to"]) {
    const token = await signIn(`${how.replace(" ", "")}@example.com`);
    const licence = await pay((await open(token)).json.checkoutUrl);
    const { subscriptionId: medium } = await buy(token, "pro");
    assert.equal(creem().sub(licence).status, "scheduled_cancel");
    await deliver(creem().setStatus(licence, "active"));
    await deliver(creem().renew(medium));
    assert.equal(creem().sub(licence).status, "active", "their choice stands through renewals");
    if (how === "bought") await buy(token, "pro");
    else {
      const small = await buy(token, "starter");
      assert.equal(creem().sub(licence).status, "active", "Small doesn't come with one");
      await call("POST", `/v1/subscriptions/${small.subscriptionId}/change`, { token, body: { plan: "pro", billing: "monthly" } });
    }
    assert.equal(creem().sub(licence).status, "scheduled_cancel", how);
    assert.equal((await subscriptions(token)).find((s) => s.id === licence).status, "scheduled_cancel");
  }
  assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM pending_licence_cancellations")!.n, 0);
});
