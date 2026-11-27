import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { recordSale } from "../src/sales.ts";
import { admin, call, hold, minuteCron, overview, setCapacity, signIn } from "./http.ts";
import { clock, depsFor } from "./worker.ts";

const MINUTE = 60_000;
const sell = (holdId: string) => recordSale(depsFor(env), holdId);

async function accounts(count: number): Promise<string[]> {
  const tokens: string[] = [];
  for (let i = 0; i < count; i++) tokens.push(await signIn(`buyer${i}@example.com`));
  return tokens;
}

async function available(): Promise<Record<string, boolean>> {
  const answer = await call("GET", "/v1/availability");
  return Object.fromEntries(answer.json.plans.map((p: any) => [p.id, p.available]));
}

describe("capacity holds", () => {
  it("availability lists the plans with their prices", async () => {
    await setCapacity(4);
    const answer = await call("GET", "/v1/availability");
    expect(answer.json).toEqual({
      sales: "open",
      plans: [
        { id: "starter", name: "Starter", units: 1, currency: "USD", monthlyCents: 1900, yearlyCents: 19000, available: true },
        { id: "pro", name: "Pro", units: 2, currency: "USD", monthlyCents: 4900, yearlyCents: 49000, available: true },
        { id: "max", name: "Max", units: 4, currency: "USD", monthlyCents: 9900, yearlyCents: 99000, available: true },
      ],
    });
  });

  it.each([
    { capacity: 7, plans: ["pro"] },
    { capacity: 9, plans: ["starter", "pro", "max"] },
    { capacity: 1, plans: ["max", "pro", "starter"] },
  ])("holds never exceed capacity in parallel (capacity $capacity, plans $plans)", async ({ capacity, plans }) => {
    await setCapacity(capacity);
    const tokens = await accounts(15);
    const answers = await Promise.all(tokens.map((t, i) => hold(t, plans[i % plans.length]!)));

    const UNITS = { starter: 1, pro: 2, max: 4 } as Record<string, number>;
    const asked = answers.map((answer, i) => ({ answer, units: UNITS[plans[i % plans.length]!]! }));
    const taken = asked.filter((a) => a.answer.status === 201);
    const units = taken.reduce((sum, a) => sum + a.units, 0);
    expect(units).toBeLessThanOrEqual(capacity);
    expect(taken.length).toBeGreaterThan(0);
    // Every refusal was sold out, and right: what it asked for no longer fit.
    for (const refused of asked.filter((a) => a.answer.status !== 201)) {
      expect(refused.answer.json.error).toBe("sold_out");
      expect(capacity - units).toBeLessThan(refused.units);
    }
    const numbers = await overview();
    expect(numbers.heldUnits).toBe(units);
    expect(numbers.usedUnits).toBeLessThanOrEqual(capacity);
  });

  it("a hold released on cancel frees its units at once", async () => {
    await setCapacity(2);
    const [ana, ben] = await accounts(2);
    const held = await hold(ana!, "pro");
    expect(held.status).toBe(201);
    expect((await hold(ben!, "starter")).json.error).toBe("sold_out");

    expect((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ben })).status).toBe(404);
    expect((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ana })).status).toBe(204);
    expect((await call("DELETE", `/v1/holds/${held.json.id}`, { token: ana })).json.error).toBe("hold_ended");
    expect((await hold(ben!, "pro")).status).toBe(201);
  });

  it("a hold released on expiry after 60 minutes", async () => {
    await setCapacity(2);
    const [ana, ben] = await accounts(2);
    const held = await hold(ana!, "pro");
    expect(held.json.expiresAt).toBe(new Date(clock.now() + 60 * MINUTE).toISOString());
    clock.advance(60 * MINUTE - 1);
    expect(await available()).toMatchObject({ starter: false });
    clock.advance(1);
    expect(await available()).toMatchObject({ starter: true, pro: true });
    await minuteCron();
    const row = await env.DB.prepare("SELECT state FROM holds WHERE id = ?1").bind(held.json.id).first("state");
    expect(row).toBe("expired");
    expect((await hold(ben!, "pro")).status).toBe(201);
  });

  it("sold out turning holds away while existing sales are unaffected", async () => {
    await setCapacity(4);
    const [ana, ben, cat, dan] = await accounts(4);
    const anaHold = await hold(ana!, "pro");
    await sell(anaHold.json.id);
    const benHold = await hold(ben!, "starter");

    // Capacity drops under what's sold: new holds are turned away...
    await setCapacity(2);
    expect((await hold(cat!, "starter")).json.error).toBe("sold_out");
    expect(await available()).toEqual({ starter: false, pro: false, max: false });
    // ...while the open hold still becomes a sale, and the sold sandbox stays.
    expect(await sell(benHold.json.id)).toEqual({ sandboxId: expect.stringMatching(/^sbx_/), overCapacity: false });
    let numbers = await overview();
    expect(numbers).toMatchObject({ capacityUnits: 2, liveUnits: 3, heldUnits: 0, freeUnits: 0, overCapacity: true });
    expect(numbers.salesByPlan).toEqual({ starter: { monthly: 1, yearly: 0 }, pro: { monthly: 1, yearly: 0 }, max: { monthly: 0, yearly: 0 } });

    // A payment that lands after its hold ran out still gets its sandbox, marked over capacity.
    await setCapacity(4);
    const danHold = await hold(dan!, "starter");
    clock.advance(61 * MINUTE);
    await setCapacity(3);
    expect(await sell(danHold.json.id)).toMatchObject({ overCapacity: true });
    expect(await sell(danHold.json.id)).toMatchObject({ overCapacity: true });
    numbers = await overview();
    expect(numbers).toMatchObject({ liveUnits: 4, overCapacitySales: 1 });
  });

  it("each account: one open hold, three an hour, three sandboxes", async () => {
    await setCapacity(40);
    const [ana] = await accounts(1);
    const first = await hold(ana!, "starter");
    expect((await hold(ana!, "starter")).json.error).toBe("hold_open");
    await call("DELETE", `/v1/holds/${first.json.id}`, { token: ana });
    const second = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${second.json.id}`, { token: ana });
    const third = await hold(ana!, "starter");
    await call("DELETE", `/v1/holds/${third.json.id}`, { token: ana });
    const fourth = await hold(ana!, "starter");
    expect(fourth.status).toBe(429);
    expect(fourth.json.error).toBe("too_many_holds");

    for (let i = 0; i < 3; i++) {
      clock.advance(61 * MINUTE);
      await sell((await hold(ana!, "pro", "yearly")).json.id);
    }
    clock.advance(61 * MINUTE);
    expect((await hold(ana!, "starter")).json.error).toBe("sandbox_limit");
  });

  it("holds need a session, a known plan and a billing period", async () => {
    await setCapacity(4);
    const [ana] = await accounts(1);
    expect((await call("POST", "/v1/holds", { body: { plan: "pro", billing: "monthly" } })).status).toBe(401);
    expect((await hold(ana!, "huge")).json.error).toBe("invalid_request");
    expect((await hold(ana!, "pro", "weekly")).json.error).toBe("invalid_request");
  });
});

describe("pauses", () => {
  it("an admin pause turns holds away until it ends, and only an admin key can", async () => {
    await setCapacity(4);
    const [ana] = await accounts(1);
    expect((await call("POST", "/v1/admin/pauses", { body: { reason: "x" } })).status).toBe(401);
    expect((await call("GET", "/v1/admin/overview", { token: "wrong-key" })).json.error).toBe("not_admin");

    const paused = await admin("POST", "/pauses", { reason: "Checking boat's bill" });
    expect(paused.status).toBe(201);
    const pause = paused.json.pauses[0];
    expect(pause).toMatchObject({ kind: "admin", reason: "Checking boat's bill", endedAt: null });
    expect((await hold(ana!, "starter")).json.error).toBe("sales_paused");
    expect((await call("GET", "/v1/availability")).json.sales).toBe("paused");

    const ended = await admin("POST", `/pauses/${pause.id}/end`);
    expect(ended.json.pauses[0].endedAt).not.toBeNull();
    expect((await admin("POST", `/pauses/${pause.id}/end`)).json.error).toBe("pause_ended");
    expect((await hold(ana!, "starter")).status).toBe(201);
  });

  it("a signup spike pauses sales: more than 20 new accounts in an hour", async () => {
    await setCapacity(40);
    const tokens = await accounts(20);
    expect((await overview()).pauses).toEqual([]);
    await signIn("one-too-many@example.com");
    const { pauses } = await overview();
    expect(pauses).toMatchObject([{ kind: "signup_spike", endedAt: null }]);
    expect((await hold(tokens[0]!, "starter")).json.error).toBe("sales_paused");
  });

  it("three accounts from one IP in a day pause sales", async () => {
    await setCapacity(40);
    await signIn("x1@example.com", "192.0.2.200");
    clock.advance(10 * 60 * MINUTE);
    await signIn("x2@example.com", "192.0.2.200");
    expect((await overview()).pauses).toEqual([]);
    clock.advance(10 * 60 * MINUTE);
    await signIn("x3@example.com", "192.0.2.200");
    expect((await overview()).pauses).toMatchObject([{ kind: "ip_spike" }]);
  });

  it("a checkout spike pauses sales: more than 10 checkouts in an hour", async () => {
    await setCapacity(40);
    const tokens = await accounts(11);
    for (const t of tokens.slice(0, 10)) expect((await hold(t, "starter")).status).toBe(201);
    expect((await overview()).pauses).toEqual([]);
    expect((await hold(tokens[10]!, "starter")).status).toBe(201);
    expect((await overview()).pauses).toMatchObject([{ kind: "checkout_spike" }]);
  });
});
