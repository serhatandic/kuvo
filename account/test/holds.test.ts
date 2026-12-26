import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ADMIN_EMAIL,
  accounts,
  admin,
  buy,
  call,
  clock,
  creem,
  db,
  deliver,
  HOUR,
  hold,
  mail,
  matches,
  MINUTE,
  minuteJob,
  overview,
  paid,
  pay,
  setCapacity,
  signIn,
  useService,
} from "./http.ts";

useService();

async function available(): Promise<Record<string, boolean>> {
  const answer = await call("GET", "/v1/availability");
  return Object.fromEntries(answer.json.plans.map((p: any) => [p.id, p.available]));
}

const UNITS: Record<string, number> = { starter: 1, pro: 2, max: 4 };

describe("capacity holds", () => {
  it("availability lists the plans with their prices, each marked as a launch price, with their words", async () => {
    await setCapacity(4);
    const answer = await call("GET", "/v1/availability");
    for (const plan of answer.json.plans) {
      assert.equal(typeof plan.pitch, "string");
      assert.ok(plan.pitch.trim().length > 0);
    }
    const plans = answer.json.plans.map(({ pitch, ...details }: { pitch: string }) => details);
    assert.deepEqual({ ...answer.json, plans }, {
      sales: "open",
      plans: [
        {
          id: "starter", name: "Small", units: 1, currency: "USD", monthlyCents: 1900, yearlyCents: 19000, available: true, paused: false, cpus: 2, memoryGb: 4, diskGb: 50, includesLicence: true, launchPrice: true,
          recommended: false,
        },
        {
          id: "pro", name: "Medium", units: 2, currency: "USD", monthlyCents: 4900, yearlyCents: 49000, available: true, paused: false, cpus: 4, memoryGb: 8, diskGb: 50, includesLicence: true, launchPrice: true,
          recommended: true,
        },
        {
          id: "max", name: "Large", units: 4, currency: "USD", monthlyCents: 9900, yearlyCents: 99000, available: true, paused: false, cpus: 8, memoryGb: 16, diskGb: 110, includesLicence: true, launchPrice: true,
          recommended: false,
        },
      ],
      licence: { name: "Work licence", currency: "USD", monthlyCents: 1200, yearlyCents: 12000, launchPrice: true, available: true, onSale: true },
    });
  });

  for (const { capacity, plans } of [
    { capacity: 7, plans: ["pro"] },
    { capacity: 9, plans: ["starter", "pro", "max"] },
    { capacity: 1, plans: ["max", "pro", "starter"] },
  ]) {
    it(`holds never exceed capacity in parallel (capacity ${capacity}, plans ${plans})`, async () => {
      await setCapacity(capacity);
      const tokens = await accounts(15);
      const answers = await Promise.all(tokens.map((t, i) => hold(t, plans[i % plans.length]!)));

      const asked = answers.map((answer, i) => ({ answer, units: UNITS[plans[i % plans.length]!]! }));
      const taken = asked.filter((a) => a.answer.status === 201);
      const units = taken.reduce((sum, a) => sum + a.units, 0);
      assert.ok(units <= capacity, `${units} units held under capacity ${capacity}`);
      assert.ok(taken.length > 0);
      // Every refusal was sold out, and right: what it asked for no longer fit.
      for (const refused of asked.filter((a) => a.answer.status !== 201)) {
        assert.equal(refused.answer.json.error, "sold_out");
        assert.ok(capacity - units < refused.units);
      }
      const numbers = await overview();
      assert.equal(numbers.heldUnits, units);
      assert.ok(numbers.usedUnits <= capacity);
      // Each hold opened its own Creem checkout, the hold's id as its request_id and in its metadata.
      for (const { answer } of taken) {
        const checkout = creem().checkouts.get(answer.json.checkoutUrl.split("/").pop());
        assert.equal(checkout?.requestId, answer.json.id);
        assert.equal(checkout?.metadata.kuvoHoldId, answer.json.id);
      }
    });
  }

  it("a hold released on cancel frees its units at once", async () => {
    await setCapacity(2);
    const [ana, ben] = await accounts(2);
    const held = await hold(ana!, "pro");
    assert.equal(held.status, 201);
    assert.equal((await hold(ben!, "starter")).json.error, "sold_out");

    assert.equal((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ben })).status, 404);
    assert.equal((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ana })).status, 204);
    assert.equal((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ana })).json.error, "hold_ended");
    assert.equal((await hold(ben!, "pro")).status, 201);
  });

  it("a hold released on expiry after 60 minutes", async () => {
    await setCapacity(2);
    const [ana, ben] = await accounts(2);
    const held = await hold(ana!, "pro");
    assert.equal(held.json.expiresAt, new Date(clock.now() + 60 * MINUTE).toISOString());
    clock.advance(60 * MINUTE - 1);
    matches(await available(), { starter: false });
    clock.advance(1);
    matches(await available(), { starter: true, pro: true });
    await minuteJob();
    assert.equal(db().get<{ state: string }>("SELECT state FROM holds WHERE id = ?1", held.json.id)?.state, "expired");
    assert.equal((await hold(ben!, "pro")).status, 201);
  });

  it("a hold whose checkout Creem can't open is let go at once", async () => {
    await setCapacity(2);
    const [ana] = await accounts(1);
    creem().failing = true;
    const refused = await hold(ana!, "pro");
    assert.equal(refused.status, 503);
    assert.equal(refused.json.error, "payments_unavailable");
    creem().failing = false;
    matches(await overview(), { heldUnits: 0, freeUnits: 2 });
    assert.equal((await hold(ana!, "pro")).status, 201);
  });

  it("sold out turning holds away while existing sales are unaffected", async () => {
    await setCapacity(4);
    const [ana, ben, cat, dan] = await accounts(4);
    await buy(ana!, "pro");
    const benHold = await hold(ben!, "starter");

    // Capacity drops under what's sold: new holds are turned away...
    await setCapacity(2);
    assert.equal((await hold(cat!, "starter")).json.error, "sold_out");
    assert.deepEqual(await available(), { starter: false, pro: false, max: false });
    // ...while the open hold still becomes a sale, and the sold sandbox stays.
    const benSale = await paid(ben!, benHold.json);
    assert.match(benSale.sandboxId, /^sbx_/);
    assert.equal(benSale.overCapacity, false);
    let numbers = await overview();
    matches(numbers, { capacityUnits: 2, liveUnits: 3, heldUnits: 0, freeUnits: 0, overCapacity: true });
    assert.deepEqual(numbers.salesByPlan, { starter: { monthly: 1, yearly: 0 }, pro: { monthly: 1, yearly: 0 }, max: { monthly: 0, yearly: 0 } });

    // A payment that lands after its hold ran out still gets its sandbox, marked over capacity.
    await setCapacity(4);
    const danHold = await hold(dan!, "starter");
    clock.advance(61 * MINUTE);
    await setCapacity(3);
    const late = await paid(dan!, danHold.json);
    assert.equal(late.overCapacity, true);
    numbers = await overview();
    matches(numbers, { liveUnits: 4, overCapacitySales: 1 });
  });

  it("each account: one open hold, three an hour, ten sandboxes", async () => {
    await setCapacity(40);
    const [ana] = await accounts(1);
    const first = await hold(ana!, "starter");
    assert.equal((await hold(ana!, "starter")).json.error, "hold_open");
    await call("DELETE", `/v1/holds/${first.json.id}`, { token: ana });
    const second = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${second.json.id}`, { token: ana });
    const third = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${third.json.id}`, { token: ana });
    const fourth = await hold(ana!, "starter");
    assert.equal(fourth.status, 429);
    assert.equal(fourth.json.error, "too_many_holds");

    // The tenth is sold; the eleventh is refused, whatever room there is.
    for (let i = 0; i < 10; i++) {
      clock.advance(61 * MINUTE);
      await buy(ana!, "pro", "yearly");
    }
    assert.equal((await overview()).liveUnits, 20);
    clock.advance(61 * MINUTE);
    const eleventh = await hold(ana!, "starter");
    assert.equal(eleventh.status, 409);
    assert.equal(eleventh.json.error, "sandbox_limit");
  });

  it("holds need a session, a known plan and a billing period", async () => {
    await setCapacity(4);
    const [ana] = await accounts(1);
    assert.equal((await call("POST", "/v1/holds", { body: { plan: "pro", billing: "monthly" } })).status, 401);
    assert.equal((await hold(ana!, "huge")).json.error, "invalid_request");
    assert.equal((await hold(ana!, "pro", "weekly")).json.error, "invalid_request");
  });
});

describe("pauses", () => {
  it("an admin pause turns holds away until it ends, and only an admin key can", async () => {
    await setCapacity(4);
    const [ana] = await accounts(1);
    assert.equal((await call("POST", "/v1/admin/pauses", { body: { reason: "x" } })).status, 404);
    assert.equal((await call("GET", "/v1/admin/overview", { token: "wrong-key" })).json.error, "not_found");

    const paused = await admin("POST", "/pauses", { reason: "Checking boat's bill" });
    assert.equal(paused.status, 201);
    const pause = paused.json.pauses[0];
    matches(pause, { kind: "admin", reason: "Checking boat's bill", endedAt: null });
    assert.equal((await hold(ana!, "starter")).json.error, "sales_paused");
    assert.equal((await call("GET", "/v1/availability")).json.sales, "paused");
    // The licence takes no capacity, but a pause stops it too, the same way.
    const licence = await call("POST", "/v1/licence/checkout", { token: ana, body: { billing: "monthly" } });
    assert.equal(licence.status, 409);
    assert.deepEqual(licence.json, (await hold(ana!, "starter")).json);
    assert.equal(creem().checkouts.size, 0);

    const ended = await admin("POST", `/pauses/${pause.id}/end`);
    assert.notEqual(ended.json.pauses[0].endedAt, null);
    assert.equal((await admin("POST", `/pauses/${pause.id}/end`)).json.error, "pause_ended");
    assert.equal((await hold(ana!, "starter")).status, 201);
    assert.equal((await call("POST", "/v1/licence/checkout", { token: ana, body: { billing: "monthly" } })).status, 201);
  });
});

describe("a checkout's state", () => {
  it("a hold reads as pending, paid, cancelled or expired, and only by its owner", async () => {
    await setCapacity(10);
    const [ana, ben] = await accounts(2);
    const state = (token: string, id: string) => call("GET", `/v1/holds/${id}`, { token });

    const first = await hold(ana!, "starter");
    assert.deepEqual((await state(ana!, first.json.id)).json, { id: first.json.id, state: "pending" });
    // Someone else's checkout, or none at all, isn't there; signed out isn't let in.
    assert.equal((await state(ben!, first.json.id)).json.error, "not_found");
    assert.equal((await state(ana!, "hld_none")).json.error, "not_found");
    assert.equal((await call("GET", `/v1/holds/${first.json.id}`)).status, 401);

    await paid(ana!, first.json);
    assert.equal((await state(ana!, first.json.id)).json.state, "paid");

    const second = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${second.json.id}`, { token: ana });
    assert.equal((await state(ana!, second.json.id)).json.state, "cancelled");

    // Run out: expired even before the minute job marks it.
    const third = await hold(ana!, "starter");
    clock.advance(HOUR + MINUTE);
    assert.equal((await state(ana!, third.json.id)).json.state, "expired");
    await minuteJob();
    assert.equal((await state(ana!, third.json.id)).json.state, "expired");
  });

  it("a licence's checkout reads by its request id: pending, then paid", async () => {
    const [ana, ben] = await accounts(2);
    const checkout = await call("POST", "/v1/licence/checkout", { token: ana, body: { billing: "monthly" } });
    assert.equal(checkout.status, 201, checkout.text);
    const id = checkout.json.requestId;
    assert.deepEqual((await call("GET", `/v1/holds/${id}`, { token: ana })).json, { id, state: "pending" });
    assert.equal((await call("GET", `/v1/holds/${id}`, { token: ben })).json.error, "not_found");
    await pay(checkout.json.checkoutUrl);
    assert.equal((await call("GET", `/v1/holds/${id}`, { token: ana })).json.state, "paid");
  });
});

describe("spikes", () => {
  const alertMails = () => mail.to(ADMIN_EMAIL).filter((m) => m.subject.includes("checkouts"));

  it("a volume spike alerts the admin without pausing: more than 10 checkouts in an hour", async () => {
    await setCapacity(40);
    const tokens = await accounts(13);
    // Sign-ins alone never count: 13 new accounts and no alert.
    assert.deepEqual((await overview()).alerts, []);
    for (const t of tokens.slice(0, 10)) assert.equal((await hold(t, "starter")).status, 201);
    assert.deepEqual((await overview()).alerts, []);
    assert.equal(alertMails().length, 0);

    assert.equal((await hold(tokens[10]!, "starter")).status, 201);
    const numbers = await overview();
    matches(numbers, { pauses: [], alerts: [{ kind: "volume_spike" }] });
    assert.equal(alertMails().length, 1);
    assert.match(alertMails()[0]!.text, /11 checkouts and 11 new accounts/);
    assert.match(alertMails()[0]!.text, /buyer\d+@example\.com  1 checkouts/);
    // Sales go on, and the alert mails at most once an hour while it lasts.
    assert.equal((await hold(tokens[11]!, "starter")).status, 201);
    assert.equal(alertMails().length, 1);
    clock.advance(30 * MINUTE);
    assert.equal((await hold(tokens[12]!, "starter")).status, 201);
    assert.equal(alertMails().length, 1);
    assert.equal((await call("GET", "/v1/availability")).json.sales, "open");
  });

  it("checkouts from different IPv6 addresses share a network flag only within their /64", async () => {
    await setCapacity(40);
    const tokens = await accounts(4, "network");
    for (const [i, token] of tokens.slice(0, 3).entries()) {
      assert.equal((await hold(token, "starter", "monthly", `2001:db8:1:2::${i}`)).status, 201);
    }
    const network = (await overview()).flags.find((f: { subjectKind: string }) => f.subjectKind === "ip");
    assert.match(network.reason, /network/);
    assert.equal((await hold(tokens[3]!, "starter", "monthly", "2001:db8:1:2::7")).json.error, "flagged");
    assert.equal((await hold(tokens[3]!, "starter", "monthly", "2001:db8:1:3::7")).status, 201);
  });

  it("a spike refuses only the flagged IP or account", async () => {
    await setCapacity(40);
    const shared = "192.0.2.200";
    const [ann, bob, cyd, dee, eli] = await accounts(5, "ip");
    // Two accounts check out from one IP: nothing happens.
    const annHold = await hold(ann!, "starter", "monthly", shared);
    assert.equal(annHold.status, 201);
    assert.equal((await hold(bob!, "starter", "monthly", shared)).status, 201);
    assert.deepEqual((await overview()).flags, []);
    // The third account from it in a day: that IP and those three accounts are flagged.
    clock.advance(10 * HOUR);
    assert.equal((await hold(cyd!, "starter", "monthly", shared)).status, 201);
    const { flags, pauses } = await overview();
    assert.deepEqual(pauses, []);
    assert.deepEqual(flags.map((f: any) => f.subjectKind).sort(), ["account", "account", "account", "ip"]);

    // A fourth account from that IP is refused; so are the flagged accounts from anywhere else.
    const fromFlaggedIp = await hold(dee!, "starter", "monthly", shared);
    assert.equal(fromFlaggedIp.status, 403);
    assert.equal(fromFlaggedIp.json.error, "flagged");
    assert.equal((await hold(ann!, "starter", "monthly", "198.51.100.77")).json.error, "flagged");
    assert.equal((await call("POST", "/v1/licence/checkout", { token: bob, body: { billing: "monthly" }, ip: "198.51.100.78" })).json.error, "flagged");
    // Everyone else buys as before, the unflagged account from another IP too.
    assert.equal((await hold(eli!, "starter")).status, 201);
    assert.equal((await hold(dee!, "starter", "monthly", "198.51.100.79")).status, 201);

    // The admin can lift a flag; the others run out after a day.
    const ipFlag = flags.find((f: any) => f.subjectKind === "ip");
    assert.equal((await admin("POST", `/flags/${ipFlag.id}/end`)).status, 200);
    assert.equal((await admin("POST", `/flags/${ipFlag.id}/end`)).json.error, "flag_ended");
    assert.equal((await overview()).flags.length, 3);
    clock.advance(24 * HOUR);
    assert.deepEqual((await overview()).flags, []);
    // A day on, the checkouts no longer keep their IP's HMAC.
    clock.advance(MINUTE);
    await minuteJob();
    assert.equal(db().get<{ n: number }>("SELECT COUNT(*) AS n FROM checkouts WHERE ip_hash <> ''")?.n, 0);
  });

  it("the third dispute in 24 hours pauses sales", async () => {
    await setCapacity(40);
    const tokens = await accounts(4, "disputer");
    const bought = [];
    for (const t of tokens) bought.push(await buy(t, "starter"));

    for (const [i, sale] of bought.slice(0, 2).entries()) {
      clock.advance(5 * HOUR);
      assert.equal((await deliver(creem().dispute(sale.subscriptionId))).status, 200);
      assert.equal((await overview()).pauses.length, 0, `after dispute ${i + 1}`);
    }
    clock.advance(5 * HOUR);
    await deliver(creem().dispute(bought[2]!.subscriptionId));
    const numbers = await overview();
    matches(numbers, { chargebacks: 3, pauses: [{ kind: "disputes", reason: "3 disputes in 24 hours", endedAt: null }] });
    assert.equal(mail.to(ADMIN_EMAIL).filter((m) => m.subject.includes("disputes")).length, 1);
    const other = await signIn("innocent@example.com");
    assert.equal((await hold(other, "starter")).json.error, "sales_paused");
    assert.equal((await call("POST", "/v1/licence/checkout", { token: other, body: { billing: "monthly" } })).json.error, "sales_paused");
  });
});

it("without a configured provider, a granted plan isn't on sale and its hold is refused, whatever the capacity", async () => {
  await setCapacity(1);
  assert.equal((await admin("POST", "/pauses", { reason: "not on sale yet" })).status, 201);
  const token = await signIn("granted@example.com");
  assert.equal((await admin("POST", "/grants", { email: "granted@example.com", plan: "starter" })).status, 201);
  const shown = (await call("GET", "/v1/availability", { token })).json;
  assert.equal(shown.sales, "paused", "nowhere to make it");
  assert.equal(shown.plans.find((p: { id: string }) => p.id === "starter").available, false);
  assert.equal((await hold(token, "starter")).json.error, "sales_paused");
});
