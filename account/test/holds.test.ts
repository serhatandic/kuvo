import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  ADMIN_EMAIL,
  accounts,
  admin,
  buy,
  call,
  checkoutIdOf,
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
  it("availability lists the plans with their prices and words", async () => {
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
          id: "starter", name: "Small", units: 1, currency: "USD", monthlyCents: 1900, yearlyCents: 19000, available: true, paused: false, cpus: 2, memoryGb: 4, diskGb: 50, includesLicence: false,
          recommended: false,
        },
        {
          id: "pro", name: "Medium", units: 2, currency: "USD", monthlyCents: 4900, yearlyCents: 49000, available: true, paused: false, cpus: 4, memoryGb: 8, diskGb: 50, includesLicence: true,
          recommended: true,
        },
        {
          id: "max", name: "Large", units: 4, currency: "USD", monthlyCents: 9900, yearlyCents: 99000, available: true, paused: false, cpus: 8, memoryGb: 16, diskGb: 110, includesLicence: true,
          recommended: false,
        },
      ],
      licence: { name: "Work licence", currency: "USD", monthlyCents: 1200, yearlyCents: 12000, available: true, onSale: true },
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

  it("a reservation ends after five minutes, by the service's clock, and its checkout can still be paid", async () => {
    await setCapacity(2);
    const [ana, ben] = await accounts(2);
    const held = await hold(ana!, "pro");
    const state = async () => (await call("GET", `/v1/holds/${held.json.id}`, { token: ana })).json;
    assert.equal(held.json.expiresAt, new Date(clock.now() + 5 * MINUTE).toISOString());
    assert.deepEqual(held.json.reservation, { state: "held", secondsLeft: 300, room: true });
    clock.advance(4 * MINUTE + 1);
    assert.deepEqual((await state()).reservation, { state: "held", secondsLeft: 59, room: true });
    clock.advance(MINUTE - 2);
    matches(await available(), { starter: false });
    clock.advance(1);
    matches(await available(), { starter: true, pro: true });
    // Apps from before reservations read only `state`: they go on waiting for the payment.
    assert.deepEqual(await state(), { id: held.json.id, state: "pending", reservation: { state: "ended", room: true } });
    await minuteJob();
    assert.equal(db().get<{ state: string }>("SELECT state FROM holds WHERE id = ?1", held.json.id)?.state, "expired");
    assert.equal((await state()).state, "pending");

    // Someone else takes the room meanwhile. Ana pays all the same, and gets her sandbox.
    assert.equal((await hold(ben!, "starter")).status, 201);
    assert.deepEqual((await state()).reservation, { state: "ended", room: false });
    assert.equal((await paid(ana!, held.json)).overCapacity, true);
    assert.deepEqual(await state(), { id: held.json.id, state: "paid", askHeard: true });
  });

  it("ten sandboxes in one checkout are one reservation, ended or given back together", async () => {
    await setCapacity(10);
    const [ana, ben] = await accounts(2);
    const ten = { plan: "starter", billing: "monthly", count: 10 };
    const first = await call("POST", "/v1/holds", { token: ana, body: ten });
    assert.equal(first.json.reservation.state, "held");
    assert.equal((await hold(ben!, "starter")).json.error, "sold_out");
    await call("DELETE", `/v1/holds/${first.json.id}`, { token: ana });
    assert.equal((await hold(ben!, "starter")).status, 201);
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

  it("each account: one spot at a time, the newest checkout's, and ten sandboxes", async () => {
    await setCapacity(40);
    const [ana] = await accounts(1);
    const first = await hold(ana!, "max");
    // The app was closed, or it's another computer: nothing to wait for.
    const second = await hold(ana!, "starter");
    assert.equal(second.status, 201);
    assert.equal((await overview()).heldUnits, 1);
    assert.equal((await call("GET", `/v1/holds/${first.json.id}`, { token: ana })).json.state, "cancelled");
    // One refused gives up nothing.
    await setCapacity(1);
    assert.equal((await hold(ana!, "max")).json.error, "sold_out");
    assert.equal((await call("GET", `/v1/holds/${second.json.id}`, { token: ana })).json.reservation.state, "held");
    await setCapacity(40);
    // Its checkout can be paid although it gave up its spot.
    await paid(ana!, first.json);

    // The tenth is sold; the eleventh is refused, whatever room there is.
    for (let i = 0; i < 9; i++) {
      clock.advance(61 * MINUTE);
      await buy(ana!, "pro", "yearly");
    }
    clock.advance(61 * MINUTE);
    const eleventh = await hold(ana!, "starter");
    assert.equal(eleventh.status, 409);
    assert.equal(eleventh.json.error, "sandbox_limit");
  });

  it("a script opening checkouts without end is stopped, for a quarter of an hour", async () => {
    await setCapacity(40);
    const [ana] = await accounts(1);
    for (let i = 0; i < 10; i++) assert.equal((await hold(ana!, "starter")).status, 201);
    const refused = await hold(ana!, "starter");
    assert.deepEqual([refused.status, refused.json.error], [429, "too_many_holds"]);
    clock.advance(15 * MINUTE);
    assert.equal((await hold(ana!, "starter")).status, 201);
  });

  it("holds need a session, a known plan and a billing period", async () => {
    await setCapacity(4);
    const [ana] = await accounts(1);
    assert.equal((await call("POST", "/v1/holds", { body: { plan: "pro", billing: "monthly" } })).status, 401);
    assert.equal((await hold(ana!, "huge")).json.error, "invalid_request");
    assert.equal((await hold(ana!, "pro", "weekly")).json.error, "invalid_request");
  });
});

describe("two reservations that ran out unpaid", () => {
  const office = "192.0.2.10";
  const none = { state: "none", room: true };

  it("leave the account and its network without another that day, and everyone still buys", async () => {
    await setCapacity(10);
    const [ana, ben, cat] = await accounts(3);
    for (let i = 0; i < 2; i++) {
      assert.equal((await hold(ana!, "pro", "monthly", office)).json.reservation.state, "held");
      clock.advance(5 * MINUTE);
      await minuteJob();
    }
    // Ana from anywhere, and a colleague behind the same address: a checkout with nothing reserved.
    for (const [token, ip] of [[ana!, "198.51.100.9"], [ben!, office]] as const) {
      const open = await hold(token, "pro", "monthly", ip);
      assert.equal(open.status, 201, open.text);
      assert.deepEqual(open.json.reservation, none);
      assert.equal(open.json.expiresAt, new Date(clock.now()).toISOString());
      assert.equal((await overview()).heldUnits, 0);
      assert.deepEqual((await call("GET", `/v1/holds/${open.json.id}`, { token })).json, { id: open.json.id, state: "pending", reservation: none });
      await minuteJob();
      assert.equal((await paid(token, open.json)).overCapacity, false);
    }
    // Elsewhere nothing changed.
    assert.equal((await hold(cat!, "pro")).json.reservation.state, "held");
    clock.advance(24 * HOUR);
    assert.equal((await hold(ana!, "pro", "monthly", office)).json.reservation.state, "held");
  });

  it("count by time: cancelling at once costs next to nothing, cancelling just before the end a whole one", async () => {
    await setCapacity(10);
    const [quick, sly] = await accounts(2);
    const after = async (token: string, ms: number) => {
      const held = await hold(token, "starter");
      clock.advance(ms);
      await call("DELETE", `/v1/holds/${held.json.id}`, { token });
      return held.json.reservation.state;
    };
    for (let i = 0; i < 6; i++) assert.equal(await after(quick!, 10_000), "held");
    const seen = [];
    for (let i = 0; i < 4; i++) seen.push(await after(sly!, 5 * MINUTE - 1000));
    assert.deepEqual(seen, ["held", "held", "held", "none"]);
  });

  it("spots asked for at once from one network can't all be kept: an open one counts whole, from before Creem answers", async () => {
    await setCapacity(100);
    const tokens = await accounts(5);
    const all = await Promise.all(tokens.map((token) => hold(token, "starter", "monthly", office)));
    assert.ok(all.every((held) => held.status === 201), "each can buy");
    assert.deepEqual(all.map((held) => held.json.reservation.state).sort(), ["held", "held", "none", "none", "none"]);
    clock.advance(25 * HOUR);
    await minuteJob();
    assert.equal(db().get<{ n: number }>("SELECT COUNT(ip_hash) AS n FROM holds")?.n, 0, "the network is kept a day");
  });

  it("one that was paid never counts", async () => {
    await setCapacity(20);
    const [ana] = await accounts(1);
    for (let i = 0; i < 4; i++) {
      const held = await hold(ana!, "starter", "monthly", office);
      assert.equal(held.json.reservation.state, "held");
      clock.advance(5 * MINUTE);
      await minuteJob();
      await paid(ana!, held.json);
    }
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
    matches((await state(ana!, first.json.id)).json, { id: first.json.id, state: "pending" });
    // Someone else's checkout, or none at all, isn't there; signed out isn't let in.
    assert.equal((await state(ben!, first.json.id)).json.error, "not_found");
    assert.equal((await state(ana!, "hld_none")).json.error, "not_found");
    assert.equal((await call("GET", `/v1/holds/${first.json.id}`)).status, 401);

    await paid(ana!, first.json);
    assert.equal((await state(ana!, first.json.id)).json.state, "paid");

    const second = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${second.json.id}`, { token: ana });
    assert.equal((await state(ana!, second.json.id)).json.state, "cancelled");

    // Never paid: expired after an hour, even before the minute job marks it.
    const third = await hold(ana!, "starter");
    clock.advance(HOUR + MINUTE);
    assert.equal((await state(ana!, third.json.id)).json.state, "expired");
    await minuteJob();
    assert.equal((await state(ana!, third.json.id)).json.state, "expired");
  });

  it("one that was charged is never cancelled or expired, also when sales closed before it was paid", async () => {
    await setCapacity(10);
    const [ana, ben] = await accounts(2);
    const state = async (token: string, id: string) => (await call("GET", `/v1/holds/${id}`, { token })).json.state;
    const [waits, cancelled] = [await hold(ana!, "starter"), await hold(ben!, "starter")];
    await call("DELETE", `/v1/holds/${cancelled.json.id}`, { token: ben });
    assert.equal(await state(ben!, cancelled.json.id), "cancelled");
    db().run("UPDATE owner_settings SET new_rentals = 'off'");
    for (const [token, held] of [[ana!, waits], [ben!, cancelled]] as const) {
      // (From before checkouts kept that they were given out: its sandbox waits for sales to reopen.)
      db().run("UPDATE holds SET offered_in = NULL WHERE id = ?1", held.json.id);
      await pay(held.json.checkoutUrl);
      assert.deepEqual(db().all("SELECT id FROM sandboxes"), []);
      assert.equal(await state(token, held.json.id), "paid");
    }
    clock.advance(HOUR + MINUTE);
    await minuteJob();
    assert.deepEqual([await state(ana!, waits.json.id), await state(ben!, cancelled.json.id)], ["paid", "paid"]);
  });

  it("a first payment that failed isn't read as paid, also once Creem cancels it; one paid stays so", async () => {
    await setCapacity(10);
    const [ana, ben] = await accounts(2);
    const licence = async (token: string) => (await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } })).json;
    const state = async (token: string, id: string) => (await call("GET", `/v1/holds/${id}`, { token })).json.state;
    const failed = await licence(ana!);
    const { subscriptionId } = creem().pay(checkoutIdOf(failed.checkoutUrl));
    for (const status of ["unpaid", "canceled"] as const) {
      await deliver(creem().setStatus(subscriptionId, status));
      assert.equal(await state(ana!, failed.requestId), "pending", status);
    }
    const good = await licence(ben!);
    await deliver(creem().setStatus(await pay(good.checkoutUrl), "canceled"));
    assert.equal(await state(ben!, good.requestId), "paid");
    // Heard of only once it's over: it may have been charged, so nobody is told it wasn't.
    const missed = await licence(ana!);
    const unheard = creem().pay(checkoutIdOf(missed.checkoutUrl)).subscriptionId;
    await deliver(creem().setStatus(unheard, "canceled"));
    assert.equal(await state(ana!, missed.requestId), "paid");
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
    // Never paid: it ends after an hour, and one paid later still counts.
    const late = (await call("POST", "/v1/licence/checkout", { token: ben, body: { billing: "monthly" } })).json;
    clock.advance(HOUR);
    assert.equal((await call("GET", `/v1/holds/${late.requestId}`, { token: ben })).json.state, "expired");
    await pay(late.checkoutUrl);
    assert.equal((await call("GET", `/v1/holds/${late.requestId}`, { token: ben })).json.state, "paid");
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
      const held = await hold(token, "starter", "monthly", `2001:db8:1:2::${i}`);
      assert.equal(held.json.reservation.state, "held");
      // (Given back at once: one after another, not all open together.)
      await call("DELETE", `/v1/holds/${held.json.id}`, { token });
    }
    const network = (await overview()).flags.find((f: { subjectKind: string }) => f.subjectKind === "ip");
    assert.match(network.reason, /network/);
    assert.equal((await hold(tokens[3]!, "starter", "monthly", "2001:db8:1:2::7")).json.reservation.state, "none");
    assert.equal((await hold(tokens[3]!, "starter", "monthly", "2001:db8:1:3::7")).json.reservation.state, "held");
  });

  it("many accounts taking spots from one network one after another get no more of them, and all of them still buy", async () => {
    await setCapacity(40);
    const shared = "192.0.2.200";
    const [ann, bob, cyd, dee, eli] = await accounts(5, "ip");
    const reserved = async (token: string, ip: string) => {
      const held = await hold(token, "starter", "monthly", ip);
      assert.equal(held.status, 201, held.text);
      if (token === ann || token === bob) await call("DELETE", `/v1/holds/${held.json.id}`, { token });
      return held.json.reservation.state;
    };
    assert.equal(await reserved(ann!, shared), "held");
    assert.equal(await reserved(bob!, shared), "held");
    assert.deepEqual((await overview()).flags, []);
    // The third account from it that hasn't paid: that network and those three accounts are flagged.
    assert.equal(await reserved(cyd!, shared), "held");
    const { flags, pauses } = await overview();
    assert.deepEqual(pauses, []);
    assert.deepEqual(flags.map((f: any) => f.subjectKind).sort(), ["account", "account", "account", "ip"]);

    assert.equal(await reserved(dee!, shared), "none");
    assert.equal(await reserved(ann!, "198.51.100.77"), "none");
    assert.equal((await call("POST", "/v1/licence/checkout", { token: bob, body: { billing: "monthly" }, ip: shared })).status, 201);
    // Everyone else as before, the unflagged account from another network too.
    assert.equal(await reserved(eli!, "198.51.100.80"), "held");
    assert.equal(await reserved(dee!, "198.51.100.79"), "held");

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

  it("an office whose people pay is never flagged", async () => {
    await setCapacity(40);
    for (const token of await accounts(5, "office")) {
      const held = await hold(token, "starter", "monthly", "192.0.2.201");
      assert.equal(held.json.reservation.state, "held");
      await paid(token, held.json);
    }
    assert.deepEqual((await overview()).flags, []);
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
