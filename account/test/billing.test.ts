import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ADMIN_EMAIL,
  admin,
  buy,
  call,
  checkoutIdOf,
  clock,
  creem,
  DAY,
  db,
  deps,
  deliver,
  hold,
  HOUR,
  mail,
  matches, MINUTE,
  minuteJob,
  overview,
  paid,
  pay,
  PRODUCT_IDS,
  setCapacity,
  sign,
  signIn,
  startSignIn,
  useService,
} from "./http.ts";
import { cancelSubscription, changeSubscription } from "../src/billing.ts";
import { authenticate } from "../src/sessions.ts";
import { verifySignIn } from "../src/signin.ts";
import { sample } from "./fake-creem.ts";

useService();

const subscriptions = async (token: string) => (await call("GET", "/v1/subscriptions", { token })).json.subscriptions as any[];
const sandboxOf = async (token: string, subscriptionId: string) => (await subscriptions(token)).find((s) => s.id === subscriptionId)?.sandbox;
const sandboxRows = () => db().all<{ id: string; state: string }>("SELECT id, state FROM sandboxes");

describe("Creem webhooks", () => {
  it("webhook signature rejected: a wrong, missing or other-secret signature changes nothing", async () => {
    await setCapacity(4);
    const token = await signIn("ada@example.com");
    const held = await hold(token, "pro");
    const paid = creem().pay(checkoutIdOf(held.json.checkoutUrl));
    const body = JSON.stringify(paid.events[0]);
    const before = creem().calls.length;
    for (const signature of [undefined, "", "0".repeat(64), sign(body, "whsec_someone_else_0123456789abcdef0123456789"), sign(`${body} `)]) {
      const answer = await call("POST", "/v1/webhooks/creem", { rawBody: body, headers: signature === undefined ? {} : { "creem-signature": signature } });
      assert.equal(answer.status, 401);
      assert.equal(answer.json.error, "bad_signature");
    }
    assert.deepEqual(sandboxRows(), []);
    // Nothing was read back from Creem for a forged event.
    assert.equal(creem().calls.length, before);
  });

  it("a repeated event is ignored, and the sale recorded once", async () => {
    await setCapacity(4);
    const token = await signIn("bea@example.com");
    const held = await hold(token, "pro");
    const paid = creem().pay(checkoutIdOf(held.json.checkoutUrl));
    const completed = paid.events[0]!;
    assert.equal((await deliver(completed)).json.outcome, "applied");
    // Creem retries keep the event id: ignored, without asking Creem again.
    const reads = creem().calls.length;
    assert.equal((await deliver(completed)).json.outcome, "repeat");
    assert.equal(creem().calls.length, reads);
    // The other events of the same payment (new ids) find the sale already made.
    for (const event of paid.events.slice(1)) assert.equal((await deliver(event)).status, 200);
    // Even two deliveries at the same moment make one sandbox.
    const again = { ...creem().renew(paid.subscriptionId) };
    await Promise.all([deliver(again), deliver(again)]);
    assert.equal(sandboxRows().length, 1);
    matches(await overview(), { liveUnits: 2, heldUnits: 0, salesByPlan: { pro: { monthly: 1 } } });
    const [sub] = await subscriptions(token);
    matches(sub, { id: paid.subscriptionId, kind: "sandbox", status: "active", billing: "monthly", sandbox: { plan: "pro", state: "live", overCapacity: false } });
  });

  it("an event's own body is never trusted: the state is read back from Creem", async () => {
    await setCapacity(4);
    const token = await signIn("cyd@example.com");
    const { subscriptionId } = await buy(token, "starter");
    // A genuine, signed event saying "canceled" while Creem itself still says active changes nothing.
    const stale = sample("subscription.canceled");
    stale.id = "evt_stale_cancel";
    stale.object.id = subscriptionId;
    assert.equal((await deliver(stale)).status, 200);
    matches(await sandboxOf(token, subscriptionId), { state: "live" });
    // A subscription Creem doesn't know: answered 503, so Creem tries again later.
    const unknown = sample("subscription.paid");
    assert.equal((await deliver(unknown)).status, 503);
    // One Creem knows but that isn't ours (another product, no checkout of ours): accepted, left alone.
    const foreign = creem().pay(creem().checkouts.keys().next().value!);
    creem().sub(foreign.subscriptionId).productId = "prod_someone_elses";
    creem().sub(foreign.subscriptionId).metadata = {};
    const answer = await deliver(creem().renew(foreign.subscriptionId));
    assert.equal(answer.status, 200);
    assert.equal((await subscriptions(token)).length, 1);
  });

  it("events that change nothing on their own (expired, refund) are read back and leave a live sandbox live", async () => {
    await setCapacity(4);
    const token = await signIn("eli@example.com");
    const { subscriptionId } = await buy(token, "starter");
    for (const type of ["subscription.expired", "refund.created"]) {
      const event = sample(type);
      event.id = `evt_${type}`;
      if (type === "refund.created") event.object.subscription.id = subscriptionId;
      else event.object.id = subscriptionId;
      const answer = await deliver(event);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.outcome, "applied");
    }
    matches((await subscriptions(token))[0], { status: "active", sandbox: { state: "live" } });
  });

  it("out of order or repeated, events end at Creem's state: a slow answer from before a refund never brings the sandbox back", async () => {
    await setCapacity(4);
    const token = await signIn("fin@example.com");
    const { subscriptionId } = await buy(token, "starter");
    clock.at = creem().sub(subscriptionId).periodEnd;
    // A renewal's event is read back while the subscription runs, and Creem's answer is slow…
    const slow = creem().slowNextRead();
    const renewed = deliver(creem().renew(subscriptionId));
    await slow.received;
    // …while the owner refunds in full: Creem ends the subscription and sends the refund, then the cancel.
    const refund = creem().refund(subscriptionId);
    const canceled = { ...sample("subscription.canceled"), id: "evt_canceled_after_refund", object: creem().subscriptionObject(creem().sub(subscriptionId)) };
    const later = Promise.all([deliver(refund), deliver(canceled)]);
    // The later events get every chance to finish first, as they would if nothing kept them in turn.
    await Promise.race([later, new Promise((resolve) => setTimeout(resolve, 300))]);
    slow.release();
    for (const answer of [await renewed, ...(await later)]) assert.equal(answer.status, 200, answer.text);
    matches((await subscriptions(token))[0], { status: "canceled", sandbox: { state: "ended" } });

    // A repeat, or an old event arriving late: read back again, still ended.
    assert.equal((await deliver(refund)).json.outcome, "repeat");
    const old = sample("subscription.paid");
    old.id = "evt_old_paid";
    old.object.id = subscriptionId;
    assert.equal((await deliver(old)).json.outcome, "applied");
    matches((await subscriptions(token))[0], { status: "canceled", sandbox: { state: "ended" } });
    assert.deepEqual(sandboxRows().map((r) => r.state), ["ended"]);
  });

  it("a trial pays nothing: no sandbox until Creem says the subscription is active", async () => {
    await setCapacity(4);
    const token = await signIn("gia@example.com");
    const held = await hold(token, "starter");
    const paid = creem().pay(checkoutIdOf(held.json.checkoutUrl));
    creem().payments.clear();
    creem().sub(paid.subscriptionId).status = "trialing";
    for (const event of paid.events) assert.equal((await deliver(event)).status, 200);
    assert.deepEqual(sandboxRows(), []);
    matches((await subscriptions(token))[0], { status: "trialing", sandbox: null });
    // The first payment: now it's a sandbox.
    assert.equal((await deliver(creem().setStatus(paid.subscriptionId, "active"))).status, 200);
    matches((await subscriptions(token))[0], { status: "active", sandbox: { state: "live" } });
  });

  it("over-capacity sale still served and flagged", async () => {
    await setCapacity(2);
    const [ana, ben] = [await signIn("ana@example.com"), await signIn("ben@example.com")];
    const late = await hold(ana, "pro");
    clock.advance(61 * 60_000);
    await minuteJob();
    // Ben takes the room the expired hold left; then Ana's payment lands.
    await buy(ben, "pro");
    const sub = await pay(late.json.checkoutUrl);
    matches(await sandboxOf(ana, sub), { state: "live", overCapacity: true });
    matches(await overview(), { liveUnits: 4, capacityUnits: 2, overCapacity: true, overCapacitySales: 1 });
  });

  it("a missed webhook is caught up by the minute job once the period ends", async () => {
    await setCapacity(4);
    const token = await signIn("dot@example.com");
    const { subscriptionId } = await buy(token, "starter");
    // Creem cancels at the end of the period, but its webhooks never arrive.
    creem().setStatus(subscriptionId, "canceled");
    clock.advance(30 * DAY + 2 * HOUR);
    await minuteJob();
    matches(await sandboxOf(token, subscriptionId), { state: "ended" });
    matches((await subscriptions(token))[0], { status: "canceled" });
  });
});

describe("the lifecycle of a sandbox's plan", () => {
  it("renewals move the paid period on; a failed payment keeps it running and mails a portal link", async () => {
    await setCapacity(4);
    const token = await signIn("eve@example.com");
    const { subscriptionId } = await buy(token, "starter");
    const firstEnd = (await subscriptions(token))[0].periodEnd;
    clock.advance(30 * DAY);
    await deliver(creem().renew(subscriptionId));
    const renewed = (await subscriptions(token))[0];
    assert.equal(Date.parse(renewed.periodEnd) - Date.parse(firstEnd), 30 * DAY);

    clock.advance(30 * DAY);
    await deliver(creem().setStatus(subscriptionId, "past_due"));
    matches((await subscriptions(token))[0], { status: "past_due", sandbox: { state: "live" } });
    const failed = mail.to("eve@example.com").filter((m) => m.subject.startsWith("Payment failed"));
    assert.equal(failed.length, 1);
    assert.match(failed[0]!.text, /https:\/\/creem\.io\/portal\/cust_/);
    // Creem's retries end: the plan ends and the sandbox stops (its data kept for the window).
    await deliver(creem().setStatus(subscriptionId, "unpaid"));
    matches((await subscriptions(token))[0], { status: "unpaid", sandbox: { state: "ended" } });
    assert.equal(mail.to("eve@example.com").filter((m) => m.subject.startsWith("Your Kuvo Small sandbox has ended")).length, 1);
    matches(await overview(), { liveUnits: 0 });
    // Paying within the window brings it back, outside the capacity check.
    await setCapacity(0);
    await deliver(creem().renew(subscriptionId));
    matches((await subscriptions(token))[0], { status: "active", sandbox: { state: "live" } });
  });

  it("cancel runs to the end of the period", async () => {
    await setCapacity(4);
    const token = await signIn("fay@example.com");
    const { subscriptionId } = await buy(token, "pro");
    const cancelled = await call("POST", `/v1/subscriptions/${subscriptionId}/cancel`, { token });
    assert.equal(cancelled.status, 200, cancelled.text);
    matches(cancelled.json, { status: "scheduled_cancel", sandbox: { state: "live" } });
    assert.deepEqual(creem().calls.find((c) => c.path.endsWith("/cancel"))?.body, { mode: "scheduled" });
    // Creem's own event about it changes nothing more.
    await deliver(creem().updated(subscriptionId));
    clock.advance(30 * DAY - HOUR);
    await minuteJob();
    matches(await sandboxOf(token, subscriptionId), { state: "live" });
    // The period ends: Creem cancels it and the sandbox stops.
    clock.advance(HOUR);
    await deliver(creem().setStatus(subscriptionId, "canceled"));
    matches(await sandboxOf(token, subscriptionId), { state: "ended" });
    // Someone else's subscription can't be cancelled.
    const other = await signIn("gus@example.com");
    assert.equal((await call("POST", `/v1/subscriptions/${subscriptionId}/cancel`, { token: other })).status, 404);
  });

  it("recovery refuses upgrades and cancellations still queued under the retired session", async () => {
    await setCapacity(10);
    const email = "queued@example.com";
    const setupId = "set_abcdefghijklmnopqrstuv";
    const token = await signIn(email);
    const { subscriptionId } = await buy(token, "starter");
    const bound = await call("GET", "/v1/me", { token, headers: { "kuvo-account-holder": setupId + " " + "a".repeat(43) } });
    const who = authenticate(deps(), "Bearer " + token);
    clock.advance(HOUR);
    const { json } = await startSignIn(email);

    // Both changes enter the subscription queue now. Switch credentials in
    // the same turn, before either queued operation can reach Creem.
    const upgrade = changeSubscription(deps(), who, subscriptionId, "pro", "monthly");
    const cancel = cancelSubscription(deps(), who, subscriptionId);
    const replacement = verifySignIn(deps(), {
      challengeId: json.challengeId, code: mail.codeFor(email), setupId, label: "Laptop",
      ip: "198.51.100.1", holder: "b".repeat(43), replacement: "kas_" + "x".repeat(43),
    });
    assert.equal(replacement.account.id, bound.json.account.id);
    assert.notEqual(replacement.sessionId, who.sessionId);
    const results = await Promise.allSettled([upgrade, cancel]);
    for (const result of results) {
      assert.equal(result.status, "rejected");
      assert.equal(result.reason.code, "signed_out");
    }
    assert.deepEqual(creem().upgrades(), []);
    const [sub] = await subscriptions(replacement.token);
    matches(sub, { id: subscriptionId, status: "active", sandbox: { plan: "starter", pendingPlan: null } });
  });

  it("a revoked session cannot charge after undoing a scheduled downgrade, which is planned again", async () => {
    await setCapacity(10);
    const token = await signIn("downgrade@example.com");
    const { subscriptionId } = await buy(token, "pro");
    const path = `/v1/subscriptions/${subscriptionId}/change`;
    const down = await call("POST", path, { token, body: { plan: "starter", billing: "monthly" } });
    assert.equal(down.json.sandbox.pendingPlan, "starter");
    const { sessionId } = (await call("GET", "/v1/me", { token })).json;
    const client = deps().creem;
    const change = client.changeProduct.bind(client);
    client.changeProduct = async (...args) => {
      const answer = await change(...args);
      if (args[1] === PRODUCT_IDS.pro_monthly) {
        assert.equal((await call("DELETE", "/v1/sessions/" + sessionId, { token })).status, 204);
      }
      return answer;
    };
    const up = await call("POST", path, { token, body: { plan: "max", billing: "monthly" } });
    assert.equal(up.status, 401);
    assert.deepEqual(creem().upgrades().map(u => [u.productId, u.behavior]), [[PRODUCT_IDS.starter_monthly, "proration-none"],
      [PRODUCT_IDS.pro_monthly, "proration-none"], [PRODUCT_IDS.starter_monthly, "proration-none"]]);
    client.changeProduct = change;
    const again = await signIn("downgrade@example.com");
    matches((await subscriptions(again))[0], { sandbox: { plan: "pro", pendingPlan: "starter" } });
    matches(await overview(), { liveUnits: 2 });
  });

  it("upgrade now, downgrade at renewal", async () => {
    await setCapacity(10);
    const token = await signIn("hal@example.com");
    const { subscriptionId } = await buy(token, "starter");

    // Up: at once, with the prorated difference charged now.
    const up = await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "pro", billing: "monthly" } });
    assert.equal(up.status, 200, up.text);
    matches(up.json, { sandbox: { plan: "pro", pendingPlan: null } });
    assert.deepEqual(creem().upgrades(), [{ subscriptionId, productId: PRODUCT_IDS.pro_monthly, behavior: "proration-charge-immediately" }]);
    matches(await overview(), { liveUnits: 2 });

    // Down: Creem bills the smaller plan from the next renewal (no refund); the sandbox keeps Medium until then.
    const down = await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "starter", billing: "monthly" } });
    matches(down.json, { sandbox: { plan: "pro", pendingPlan: "starter", pendingBilling: "monthly" } });
    assert.equal(creem().upgrades()[1]!.behavior, "proration-none");
    await deliver(creem().updated(subscriptionId));
    clock.advance(29 * DAY);
    await deliver(creem().updated(subscriptionId));
    matches(await sandboxOf(token, subscriptionId), { plan: "pro", pendingPlan: "starter" });
    matches(await overview(), { liveUnits: 2 });
    clock.advance(DAY);
    await deliver(creem().renew(subscriptionId));
    matches(await sandboxOf(token, subscriptionId), { plan: "starter", pendingPlan: null });
    matches(await overview(), { liveUnits: 1 });

    // Monthly to yearly also waits for the renewal.
    const yearly = await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "starter", billing: "yearly" } });
    matches(yearly.json, { billing: "yearly", sandbox: { plan: "starter", billing: "monthly", pendingPlan: "starter", pendingBilling: "yearly" } });
    clock.advance(30 * DAY);
    await deliver(creem().renew(subscriptionId));
    matches(await sandboxOf(token, subscriptionId), { plan: "starter", billing: "yearly", pendingPlan: null, pendingBilling: null });
    assert.equal((await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "starter", billing: "yearly" } })).json.error, "same_plan");
  });

  describe("a bigger plan needs room", () => {
    const change = (token: string, id: string, plan: string, billing = "monthly") =>
      call("POST", `/v1/subscriptions/${id}/change`, { token, body: { plan, billing } });

    it("for just what it adds; refused before anything is charged when full or paused, and moving down always works", async () => {
      await setCapacity(3);
      const token = await signIn("grow@example.com");
      const other = await signIn("other@example.com");
      const { subscriptionId } = await buy(token, "pro");
      // One unit free: a Large adds two.
      const full = await change(token, subscriptionId, "max");
      assert.deepEqual([full.status, full.json.error], [409, "sold_out"]);
      await setCapacity(4);
      // Someone else's reservation counts too.
      const held = await hold(other, "starter");
      assert.equal((await change(token, subscriptionId, "max")).json.error, "sold_out");
      await call("DELETE", `/v1/holds/${held.json.id}`, { token: other });
      const pause = (await admin("POST", "/pauses", { reason: "Checking" })).json.pauses[0];
      assert.equal((await change(token, subscriptionId, "max")).json.error, "sales_paused");
      assert.deepEqual(creem().upgrades(), []);
      matches(await sandboxOf(token, subscriptionId), { plan: "pro", pendingPlan: null });
      matches(await overview(), { liveUnits: 2 });
      // Down, and to another period, whatever is paused or full.
      assert.equal((await change(token, subscriptionId, "starter")).status, 200);
      await setCapacity(0);
      assert.equal((await change(token, subscriptionId, "pro", "yearly")).status, 200);
      await setCapacity(4);
      await admin("POST", `/pauses/${pause.id}/end`);
      assert.equal((await change(token, subscriptionId, "max")).status, 200);
      matches(await overview(), { liveUnits: 4, freeUnits: 0 });
    });

    it("times the sandboxes the subscription bills", async () => {
      await setCapacity(5);
      const token = await signIn("team@example.com");
      const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly", count: 3 } });
      const { subscriptionId } = await paid(token, held.json);
      const [team] = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions;
      const all = () => call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "pro", billing: "monthly", sandboxes: team.sandboxes.map((s: any) => s.id) } });
      assert.equal((await all()).json.error, "sold_out");
      await setCapacity(6);
      assert.equal((await all()).status, 200);
      matches(await overview(), { liveUnits: 6, freeUnits: 0 });
    });

    it("two buyers can't both take the last room, nor a buyer while Creem is still charging", async () => {
      await setCapacity(4);
      const [ana, ben, cat] = [await signIn("ana@example.com"), await signIn("ben@example.com"), await signIn("cat@example.com")];
      const [first, second] = [await buy(ana, "starter"), await buy(ben, "starter")];
      await setCapacity(3);
      const client = deps().creem;
      const real = client.changeProduct.bind(client);
      let during: string | undefined;
      client.changeProduct = async (...args) => {
        during = (await hold(cat, "starter")).json.error;
        return real(...args);
      };
      const answers = await Promise.all([change(ana, first.subscriptionId, "pro"), change(ben, second.subscriptionId, "pro")]);
      assert.deepEqual(answers.map((a) => a.json.error).sort(), ["sold_out", undefined]);
      assert.equal(during, "sold_out");
      assert.equal(creem().upgrades().length, 1);
      matches(await overview(), { liveUnits: 3, freeUnits: 0 });
    });

    it("gives the room back when Creem refuses, and when it can't be asked once it can", async () => {
      await setCapacity(4);
      const token = await signIn("declined@example.com");
      const { subscriptionId } = await buy(token, "starter");
      creem().changeAnswers = ["refused"];
      assert.equal((await change(token, subscriptionId, "max")).json.error, "subscription_change_refused");
      matches(await overview(), { liveUnits: 1, freeUnits: 3 });
      creem().failing = true;
      assert.equal((await change(token, subscriptionId, "max")).json.error, "payments_unavailable");
      creem().failing = false;
      await minuteJob();
      matches(await overview(), { liveUnits: 1, freeUnits: 3 });
    });

    it("one that waits for the renewal takes its room now and still has it then", async () => {
      await setCapacity(4);
      const token = await signIn("later@example.com");
      const other = await signIn("other@example.com");
      const { subscriptionId } = await buy(token, "starter");
      await setCapacity(3);
      assert.equal((await change(token, subscriptionId, "max", "yearly")).json.error, "sold_out");
      await setCapacity(4);
      matches((await change(token, subscriptionId, "max", "yearly")).json, { sandbox: { plan: "starter", pendingPlan: "max", pendingBilling: "yearly" } });
      matches(await overview(), { freeUnits: 0 });
      assert.equal((await hold(other, "starter")).json.error, "sold_out");
      // Thought better of: the room is free again. And back to it, and through to the renewal.
      await change(token, subscriptionId, "starter", "yearly");
      matches(await overview(), { freeUnits: 3 });
      await change(token, subscriptionId, "max", "yearly");
      clock.advance(30 * DAY);
      await deliver(creem().renew(subscriptionId));
      matches(await sandboxOf(token, subscriptionId), { plan: "max", billing: "yearly", pendingPlan: null });
      matches(await overview(), { liveUnits: 4, overCapacity: false });
    });
  });

  it("an upgrade while a downgrade waits charges from the plan in use", async () => {
    await setCapacity(10);
    const token = await signIn("ida@example.com");
    const { subscriptionId } = await buy(token, "pro");
    await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "starter", billing: "monthly" } });
    const up = await call("POST", `/v1/subscriptions/${subscriptionId}/change`, { token, body: { plan: "max", billing: "monthly" } });
    matches(up.json, { sandbox: { plan: "max", pendingPlan: null } });
    assert.deepEqual(
      creem().upgrades().map((u) => [u.productId, u.behavior]),
      [
        [PRODUCT_IDS.starter_monthly, "proration-none"],
        [PRODUCT_IDS.pro_monthly, "proration-none"],
        [PRODUCT_IDS.max_monthly, "proration-charge-immediately"],
      ],
    );
  });

  it("a chargeback blocks buying, stops that sandbox at once and ends its billing", async () => {
    await setCapacity(10);
    const token = await signIn("jon@example.com");
    const disputed = await buy(token, "starter");
    clock.advance(2 * HOUR);
    const kept = await buy(token, "starter");
    const answer = await deliver(creem().dispute(disputed.subscriptionId));
    assert.equal(answer.status, 200);
    matches(await sandboxOf(token, disputed.subscriptionId), { state: "ended" });
    assert.equal(db().get<{ ended_reason: string }>("SELECT ended_reason FROM sandboxes WHERE id = ?1", disputed.sandboxId)?.ended_reason, "chargeback");
    assert.deepEqual(creem().calls.find((c) => c.path === `/v1/subscriptions/${disputed.subscriptionId}/cancel`)?.body, { mode: "immediate" });
    // The other sandbox, paid separately, goes on; but nothing more can be bought.
    matches(await sandboxOf(token, kept.subscriptionId), { state: "live" });
    clock.advance(2 * HOUR);
    const refused = await hold(token, "starter");
    assert.equal(refused.status, 403);
    assert.equal(refused.json.error, "account_blocked");
    assert.equal((await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } })).json.error, "account_blocked");
    // A later "paid" from Creem doesn't bring the disputed one back.
    await deliver(creem().renew(disputed.subscriptionId));
    matches(await sandboxOf(token, disputed.subscriptionId), { state: "ended" });
    matches(await overview(), { chargebacks: 1 });
  });

  it("a disputed subscription Creem couldn't end at once is ended within the hour", async () => {
    await setCapacity(2);
    const { subscriptionId } = await buy(await signIn("later@example.com"), "starter");
    creem().ignoreImmediateCancel = true;
    await deliver(creem().dispute(subscriptionId));
    assert.equal(creem().sub(subscriptionId).status, "active");
    const told = () => mail.to(ADMIN_EMAIL).filter((m) => m.subject.includes("can't be cancelled")).length;
    assert.equal(told(), 0);
    for (let n = 0; n < 2; n++) { clock.advance(HOUR + MINUTE); await minuteJob(); }
    assert.equal(told(), 1);
    creem().ignoreImmediateCancel = false;
    clock.advance(HOUR + MINUTE);
    await minuteJob();
    assert.equal(creem().sub(subscriptionId).status, "canceled");
  });

  it("portal links come from Creem for the account's customer", async () => {
    await setCapacity(4);
    const token = await signIn("kim@example.com");
    assert.equal((await call("POST", "/v1/billing/portal", { token })).json.error, "no_billing_account");
    await buy(token, "starter");
    const link = await call("POST", "/v1/billing/portal", { token });
    assert.match(link.json.url, /^https:\/\/creem\.io\/portal\/cust_/);
  });
});

describe("the work licence", () => {
  async function buyLicence(token: string, billing = "yearly") {
    const checkout = await call("POST", "/v1/licence/checkout", { token, body: { billing } });
    assert.equal(checkout.status, 201, checkout.text);
    return pay(checkout.json.checkoutUrl);
  }

  async function checkOverlap(token: string, licence: string, sandbox: string) {
    const listed = await subscriptions(token);
    matches(listed.find(s => s.id === licence), { kind: "licence", status: "scheduled_cancel" });
    matches(listed.find(s => s.id === sandbox), { kind: "sandbox", status: "active" });
    assert.equal(creem().sub(licence).status, "scheduled_cancel");
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, { active: true, via: "plan", subscriptionId: sandbox });
  }

  for (const plan of ["pro", "max"]) {
    it(`a paid ${plan} stops the separate licence's renewal and preserves its paid period`, async () => {
      await setCapacity(10);
      const token = await signIn("owner@example.com");
      const licence = await buyLicence(token);
      const end = creem().sub(licence).periodEnd;
      const held = await hold(token, plan);
      assert.equal(creem().sub(licence).status, "active");
      const sandbox = await pay(held.json.checkoutUrl);
      await checkOverlap(token, licence, sandbox);
      assert.equal(creem().sub(licence).periodEnd, end);
      const cancels = creem().calls.filter(c => c.path.endsWith("/cancel"));
      assert.deepEqual(cancels.map(c => [c.path, c.body]), [[`/v1/subscriptions/${licence}/cancel`, { mode: "scheduled" }]]);
      // Ending the sandbox first leaves the rest of the paid licence usable.
      await deliver(creem().refund(sandbox));
      assert.deepEqual((await call("GET", "/v1/licence", { token })).json, { active: true, via: "subscription", subscriptionId: licence });
      clock.advance(366 * DAY);
      assert.equal((await call("GET", "/v1/licence", { token })).json.active, false);
    });
  }

  it("a licence checkout paid after Medium stops its own renewal", async () => {
    await setCapacity(10);
    const token = await signIn("late-licence@example.com");
    const checkout = await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } });
    assert.equal(checkout.status, 201, checkout.text);
    const { subscriptionId: sandbox } = await buy(token, "pro");
    const paid = creem().pay(checkoutIdOf(checkout.json.checkoutUrl));
    // Only the first event of the payment arrives: Creem may send the others late, or never.
    assert.equal((await deliver(paid.events[0]!)).status, 200);
    const licence = paid.subscriptionId;
    await checkOverlap(token, licence, sandbox);
    assert.deepEqual(creem().calls.filter(c => c.path.endsWith("/cancel")).map(c => [c.path, c.body]),
      [[`/v1/subscriptions/${licence}/cancel`, { mode: "scheduled" }]]);
    for (const event of paid.events.slice(1)) assert.equal((await deliver(event)).status, 200);
    await minuteJob();
    assert.equal(creem().calls.filter(c => c.path.endsWith("/cancel")).length, 1);
  });

  async function existingOverlap(licenceBilling = "yearly", sandboxBilling = "monthly") {
    await setCapacity(10);
    const token = await signIn("overlap@example.com");
    const licence = await buyLicence(token, licenceBilling);
    const { subscriptionId: sandbox } = await buy(token, "pro", sandboxBilling);
    // State before automatic cancellation existed, on both sides.
    creem().sub(licence).status = "active";
    db().run("UPDATE subscriptions SET status = 'active' WHERE id = ?", licence);
    return { token, licence, sandbox };
  }

  for (const changed of ["licence", "sandbox"]) {
    it(`an existing overlap is resolved on the next ${changed} renewal`, async () => {
      const { token, licence, sandbox } = await existingOverlap();
      await deliver(creem().renew(changed === "licence" ? licence : sandbox));
      await checkOverlap(token, licence, sandbox);
    });
  }

  it("ending monthly Medium before the annual licence renews keeps the licence renewing", async () => {
    const { token, licence, sandbox } = await existingOverlap();
    assert.ok(creem().sub(sandbox).periodEnd < creem().sub(licence).periodEnd);
    const stopped = await call("POST", `/v1/subscriptions/${sandbox}/cancel`, { token });
    assert.equal(stopped.status, 200);
    await deliver(creem().updated(licence));
    await minuteJob();
    const listed = await subscriptions(token);
    matches(listed.find(s => s.id === sandbox), { status: "scheduled_cancel" });
    matches(listed.find(s => s.id === licence), { status: "active" });
    assert.equal(creem().sub(licence).status, "active");
  });

  it("a final paid year of Medium still covers the monthly licence renewal", async () => {
    const { token, licence, sandbox } = await existingOverlap("monthly", "yearly");
    assert.ok(creem().sub(sandbox).periodEnd > creem().sub(licence).periodEnd);
    await deliver(creem().setStatus(sandbox, "scheduled_cancel"));
    const listed = await subscriptions(token);
    matches(listed.find(s => s.id === sandbox), { status: "scheduled_cancel" });
    matches(listed.find(s => s.id === licence), { status: "scheduled_cancel" });
    assert.equal(creem().sub(licence).status, "scheduled_cancel");
  });

  it("respects a licence reactivated in the portal across later changes and renewals", async () => {
    await setCapacity(10);
    const token = await signIn("reactivate@example.com");
    const licence = await buyLicence(token);
    const { subscriptionId: sandbox } = await buy(token, "pro");
    await checkOverlap(token, licence, sandbox);
    await deliver(creem().setStatus(licence, "active"));
    await deliver(creem().updated(licence));
    await deliver(creem().renew(sandbox));
    await deliver(creem().renew(licence));
    await minuteJob();
    matches((await subscriptions(token)).find(s => s.id === licence), { status: "active" });
    assert.equal(creem().sub(licence).status, "active");
    assert.equal(creem().calls.filter(c => c.path.endsWith("/cancel")).length, 1);
  });

  it("a sandbox refunded during the licence read prevents cancellation on retry", async () => {
    await setCapacity(10);
    const token = await signIn("refund@example.com");
    const licence = await buyLicence(token);
    const client = deps().creem;
    const cancel = client.cancel.bind(client);
    client.cancel = async () => { throw new Error("unavailable"); };
    const { subscriptionId: sandbox } = await buy(token, "pro");
    client.cancel = cancel;
    const slow = creem().slowNextRead();
    const retry = minuteJob();
    await slow.received;
    try {
      await deliver(creem().refund(sandbox));
      matches((await subscriptions(token)).find(s => s.id === sandbox), { status: "canceled", sandbox: { state: "ended" } });
    } finally {
      slow.release();
      await retry;
    }
    await minuteJob();
    assert.equal(creem().sub(licence).status, "active");
    assert.equal(creem().calls.filter(c => c.path.endsWith("/cancel")).length, 0);
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, { active: true, via: "subscription", subscriptionId: licence });
  });

  for (const failure of ["request", "response"]) {
    it(`recovers a lost cancellation ${failure} without another webhook or a second cancellation`, async () => {
      await setCapacity(10);
      const token = await signIn("retry@example.com");
      const licence = await buyLicence(token);
      const client = deps().creem;
      const cancel = client.cancel.bind(client);
      client.cancel = async (id, mode) => {
        if (failure === "response") await cancel(id, mode);
        throw new Error("unavailable");
      };
      const { subscriptionId: sandbox } = await buy(token, "pro");
      matches((await subscriptions(token)).find(s => s.id === licence), { status: "active" });
      client.cancel = cancel;
      await minuteJob();
      await checkOverlap(token, licence, sandbox);
      assert.equal(creem().calls.filter(c => c.path.endsWith("/cancel")).length, 1);
    });
  }

  it("Small neither includes the licence nor stops one bought on its own", async () => {
    await setCapacity(10);
    const [own, small] = [await signIn("own@example.com"), await signIn("small@example.com")];
    const licence = await buyLicence(own);
    await buy(own, "starter");
    await minuteJob();
    assert.equal(creem().sub(licence).status, "active");
    assert.deepEqual((await call("GET", "/v1/licence", { token: own })).json, { active: true, via: "subscription", subscriptionId: licence });

    await buy(small, "starter");
    assert.deepEqual((await call("GET", "/v1/licence", { token: small })).json, { active: false, via: null, subscriptionId: null });
    const bought = await buyLicence(small);
    assert.deepEqual((await call("GET", "/v1/licence", { token: small })).json, { active: true, via: "subscription", subscriptionId: bought });
    assert.equal((await overview()).includedLicences, 0);
  });

  it("a plan moving to Small keeps its licence until the move, and no longer stops one that renews after it", async () => {
    const { token, licence, sandbox } = await existingOverlap();
    assert.ok(creem().sub(sandbox).periodEnd < creem().sub(licence).periodEnd);
    const moved = await call("POST", `/v1/subscriptions/${sandbox}/change`, { token, body: { plan: "starter", billing: "monthly" } });
    assert.equal(moved.status, 200, moved.text);
    matches(moved.json.sandbox ?? moved.json.subscription?.sandbox, { plan: "pro", pendingPlan: "starter" });
    await deliver(creem().updated(licence));
    await minuteJob();
    assert.equal(creem().sub(licence).status, "active", "the yearly licence goes on after Medium ends");
    assert.equal((await overview()).includedLicences, 1, "Medium's is paid for until then");

    clock.advance(31 * DAY);
    await deliver(creem().renew(sandbox));
    matches((await subscriptions(token)).find(s => s.id === sandbox), { sandbox: { plan: "starter" } });
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, { active: true, via: "subscription", subscriptionId: licence });
    assert.equal((await overview()).includedLicences, 0);
  });

  it("a Small bought while it included the licence keeps it until its plan changes", async () => {
    await setCapacity(10);
    const token = await signIn("early@example.com");
    const { subscriptionId: sandbox } = await buy(token, "starter");
    db().run("UPDATE sandboxes SET licence_kept = 1");
    const included = { active: true, via: "plan", subscriptionId: sandbox };
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, included);
    assert.equal((await overview()).includedLicences, 1);
    clock.advance(31 * DAY);
    await deliver(creem().renew(sandbox));
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, included);
    // Ended, and brought back by its same subscription.
    await deliver(creem().refund(sandbox));
    assert.equal((await call("GET", "/v1/licence", { token })).json.active, false);
    await deliver(creem().setStatus(sandbox, "active"));
    assert.deepEqual((await call("GET", "/v1/licence", { token })).json, included);
    for (const plan of ["pro", "starter"]) {
      const changed = await call("POST", `/v1/subscriptions/${sandbox}/change`, { token, body: { plan, billing: "monthly" } });
      assert.equal(changed.status, 200, changed.text);
    }
    clock.advance(31 * DAY);
    await deliver(creem().renew(sandbox));
    assert.equal((await call("GET", "/v1/licence", { token })).json.active, false);
  });

  it("the work licence bought on its own or included with Medium and Large", async () => {
    await setCapacity(10);
    const [lea, max, ned] = [await signIn("lea@example.com"), await signIn("max@example.com"), await signIn("ned@example.com")];
    assert.deepEqual((await call("GET", "/v1/licence", { token: lea })).json, { active: false, via: null, subscriptionId: null });

    // Bought on its own: $12 a month or $120 a year, no capacity needed.
    await setCapacity(0);
    const checkout = await call("POST", "/v1/licence/checkout", { token: lea, body: { billing: "yearly" } });
    assert.equal(checkout.status, 201, checkout.text);
    assert.equal(creem().checkouts.get(checkoutIdOf(checkout.json.checkoutUrl))?.productId, PRODUCT_IDS.licence_yearly);
    const licence = await pay(checkout.json.checkoutUrl);
    assert.deepEqual((await call("GET", "/v1/licence", { token: lea })).json, { active: true, via: "subscription", subscriptionId: licence });
    matches((await subscriptions(lea)).find(s => s.id === licence), { kind: "licence", billing: "yearly", status: "active", sandbox: null });
    assert.equal((await call("POST", "/v1/licence/checkout", { token: lea, body: { billing: "monthly" } })).json.error, "licence_active");
    matches(await overview(), { licences: { monthly: 0, yearly: 1 }, liveUnits: 0 });

    // A live Medium or Large includes the licence and blocks a duplicate checkout.
    await setCapacity(10);
    const pro = await buy(max, "pro");
    matches((await call("GET", "/v1/licence", { token: max })).json, { active: true, via: "plan", subscriptionId: pro.subscriptionId });
    assert.equal((await call("POST", "/v1/licence/checkout", { token: max, body: { billing: "monthly" } })).json.error, "licence_active");
    const large = await buy(ned, "max");
    assert.deepEqual((await call("GET", "/v1/licence", { token: ned })).json, { active: true, via: "plan", subscriptionId: large.subscriptionId });
    assert.equal((await call("POST", "/v1/licence/checkout", { token: ned, body: { billing: "monthly" } })).json.error, "licence_active");

    const nedSubscriptions = await subscriptions(ned);
    assert.equal(nedSubscriptions.length, 1);
    matches(nedSubscriptions[0], { id: large.subscriptionId, status: "active", kind: "sandbox" });

    // A cancelled licence runs to its period's end.
    await call("POST", `/v1/subscriptions/${licence}/cancel`, { token: lea });
    matches((await call("GET", "/v1/licence", { token: lea })).json, { active: true });
    clock.advance(366 * DAY);
    await deliver(creem().setStatus(licence, "canceled"));
    matches((await call("GET", "/v1/licence", { token: lea })).json, { active: false });
  });
});
