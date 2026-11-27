// Capacity and holds. Used units = live sandboxes + open holds; a hold is taken only if it fits
// under the capacity while sales aren't paused, decided in one SQL statement so buyers at the same
// moment can't both take the last units.

import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, parseErrorCode } from "./errors.ts";
import { checkCheckoutSpike, listPauses, type PauseView } from "./pauses.ts";
import { PLAN_IDS, PLANS, type Billing, type PlanId } from "./plans.ts";
import type { Signedin } from "./sessions.ts";
import { notifyWaitlist, waitlistCounts } from "./waitlist.ts";

export const HOLD_RULES = {
  lifetimeMs: 60 * 60_000,
  openPerAccount: 1,
  perAccountPerHour: 3,
  sandboxesPerAccount: 3,
} as const;

// The SQL pieces every capacity decision shares. `now` is the parameter holding the time now.
const CAPACITY = "(SELECT capacity_units FROM sales_settings WHERE id = 1)";
const LIVE_UNITS = "(SELECT COALESCE(SUM(units), 0) FROM sandboxes WHERE state = 'live')";
const openHold = (now: string) => `state = 'open' AND expires_at > ${now}`;
const heldUnits = (now: string) => `(SELECT COALESCE(SUM(units), 0) FROM holds WHERE ${openHold(now)})`;
const PAUSED = "EXISTS (SELECT 1 FROM pauses WHERE ended_at IS NULL)";

export interface SalesState {
  capacityUnits: number;
  liveUnits: number;
  heldUnits: number;
  freeUnits: number;
  paused: boolean;
}

export async function salesState(deps: Deps): Promise<SalesState> {
  const row = await deps.db
    .prepare(`SELECT ${CAPACITY} AS capacity, ${LIVE_UNITS} AS live, ${heldUnits("?1")} AS held, ${PAUSED} AS paused`)
    .bind(deps.clock.now())
    .first<{ capacity: number; live: number; held: number; paused: number }>();
  if (!row) throw new Error("sales_settings has no row");
  return {
    capacityUnits: row.capacity,
    liveUnits: row.live,
    heldUnits: row.held,
    freeUnits: Math.max(0, row.capacity - row.live - row.held),
    paused: row.paused === 1,
  };
}

export function planFits(state: SalesState, plan: PlanId): boolean {
  return !state.paused && PLANS[plan].units <= state.freeUnits;
}

export async function setCapacity(deps: Deps, units: number): Promise<void> {
  await deps.db.prepare("UPDATE sales_settings SET capacity_units = ?1 WHERE id = 1").bind(units).run();
  await notifyWaitlist(deps);
}

export interface HoldView {
  id: string;
  plan: PlanId;
  billing: Billing;
  units: number;
  expiresAt: string;
}

/**
 * Why a hold would be refused right now, or NULL when it may be taken. ?1 now, ?2 the account,
 * ?3 the plan's units, ?4 an hour ago. The insert and the explanation both run exactly this.
 */
const HOLD_VERDICT = `
  WITH verdict AS (
    SELECT CASE
      WHEN ${PAUSED} THEN 'sales_paused'
      WHEN (SELECT COUNT(*) FROM holds WHERE account_id = ?2 AND ${openHold("?1")}) >= ${HOLD_RULES.openPerAccount}
        THEN 'hold_open'
      WHEN (SELECT COUNT(*) FROM sandboxes WHERE account_id = ?2 AND state = 'live') >= ${HOLD_RULES.sandboxesPerAccount}
        THEN 'sandbox_limit'
      WHEN (SELECT COUNT(*) FROM holds WHERE account_id = ?2 AND created_at > ?4) >= ${HOLD_RULES.perAccountPerHour}
        THEN 'too_many_holds'
      WHEN ${LIVE_UNITS} + ${heldUnits("?1")} + ?3 > ${CAPACITY} THEN 'sold_out'
    END AS refusal
  )`;

export async function createHold(deps: Deps, who: Signedin, plan: PlanId, billing: Billing): Promise<HoldView> {
  const { units } = PLANS[plan];
  // Room can open between a refused insert and its explanation; then the insert is simply tried again.
  for (let attempt = 0; attempt < 3; attempt++) {
    const now = deps.clock.now();
    const verdictParams = [now, who.accountId, units, now - 60 * 60_000] as const;
    const hold = await deps.db
      .prepare(
        `${HOLD_VERDICT}
         INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at)
         SELECT ?5, ?2, ?6, ?7, ?3, ?1, ?8 FROM verdict WHERE refusal IS NULL
         RETURNING id, expires_at`,
      )
      .bind(...verdictParams, randomId("hld"), plan, billing, now + HOLD_RULES.lifetimeMs)
      .first<{ id: string; expires_at: number }>();
    if (hold) {
      await checkCheckoutSpike(deps);
      return { id: hold.id, plan, billing, units, expiresAt: new Date(hold.expires_at).toISOString() };
    }
    const why = await deps.db
      .prepare(`${HOLD_VERDICT} SELECT refusal FROM verdict`)
      .bind(...verdictParams)
      .first<{ refusal: string | null }>();
    if (why?.refusal) throw new ApiError(parseErrorCode(why.refusal));
  }
  throw new Error("a hold was refused three times without a reason");
}

/** The buyer cancels in the app: the units are free at once. */
export async function releaseHold(deps: Deps, who: Signedin, holdId: string): Promise<void> {
  const now = deps.clock.now();
  const released = await deps.db
    .prepare(
      `UPDATE holds SET state = 'released', ended_at = ?1
       WHERE id = ?2 AND account_id = ?3 AND ${openHold("?1")} RETURNING id`,
    )
    .bind(now, holdId, who.accountId)
    .first();
  if (!released) {
    const mine = await deps.db
      .prepare("SELECT 1 FROM holds WHERE id = ?1 AND account_id = ?2")
      .bind(holdId, who.accountId)
      .first();
    throw new ApiError(mine ? "hold_ended" : "not_found");
  }
  await notifyWaitlist(deps);
}

/** Every minute: holds that ran out are marked so, and the waitlist hears of the room. */
export async function expireHolds(deps: Deps): Promise<number> {
  const { meta } = await deps.db
    .prepare("UPDATE holds SET state = 'expired', ended_at = expires_at WHERE state = 'open' AND expires_at <= ?1")
    .bind(deps.clock.now())
    .run();
  if (meta.changes > 0) await notifyWaitlist(deps);
  return meta.changes;
}

export interface Sale {
  sandboxId: string;
  /** Paid after its hold had ended while sales were full: it still gets its sandbox. */
  overCapacity: boolean;
}

/**
 * The seam slice 3 calls once a payment is confirmed: the hold becomes a live sandbox. It never
 * goes through the capacity check (a payment always gets its sandbox) and is safe to repeat.
 */
export async function recordSale(deps: Deps, holdId: string): Promise<Sale> {
  const now = deps.clock.now();
  const [inserted] = await deps.db.batch<{ id: string; over_capacity: number }>([
    deps.db
      .prepare(
        `INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at)
         SELECT ?1, h.account_id, h.id, h.plan, h.billing, h.units, 'live',
           CASE WHEN h.state = 'open' AND h.expires_at > ?3 THEN 0
                WHEN ${LIVE_UNITS} + ${heldUnits("?3")} + h.units > ${CAPACITY} THEN 1
                ELSE 0 END,
           ?3
         FROM holds h WHERE h.id = ?2 AND h.state <> 'sold'
         RETURNING id, over_capacity`,
      )
      .bind(randomId("sbx"), holdId, now),
    deps.db.prepare("UPDATE holds SET state = 'sold', ended_at = ?2 WHERE id = ?1 AND state <> 'sold'").bind(holdId, now),
  ]);
  const made = inserted?.results[0];
  if (made) return { sandboxId: made.id, overCapacity: made.over_capacity === 1 };
  const earlier = await deps.db
    .prepare("SELECT id, over_capacity FROM sandboxes WHERE hold_id = ?1")
    .bind(holdId)
    .first<{ id: string; over_capacity: number }>();
  if (!earlier) throw new ApiError("not_found");
  return { sandboxId: earlier.id, overCapacity: earlier.over_capacity === 1 };
}

/** The seam slices 3–4 call when a sandbox is deleted: its units free up. */
export async function endSandbox(deps: Deps, sandboxId: string): Promise<void> {
  const { meta } = await deps.db
    .prepare("UPDATE sandboxes SET state = 'ended', ended_at = ?1 WHERE id = ?2 AND state = 'live'")
    .bind(deps.clock.now(), sandboxId)
    .run();
  if (meta.changes > 0) await notifyWaitlist(deps);
}

export interface Availability {
  sales: "open" | "paused";
  plans: {
    id: PlanId;
    name: string;
    units: number;
    currency: "USD";
    monthlyCents: number;
    yearlyCents: number;
    available: boolean;
  }[];
}

/** What the app and the website show: prices, and which plans fit now. No unit counts leave the service. */
export async function availability(deps: Deps): Promise<Availability> {
  const state = await salesState(deps);
  return {
    sales: state.paused ? "paused" : "open",
    plans: PLAN_IDS.map((id) => {
      const plan = PLANS[id];
      return {
        id,
        name: plan.name,
        units: plan.units,
        currency: "USD",
        monthlyCents: plan.cents.monthly,
        yearlyCents: plan.cents.yearly,
        available: planFits(state, id),
      };
    }),
  };
}

export interface Overview extends SalesState {
  usedUnits: number;
  overCapacity: boolean;
  overCapacitySales: number;
  salesByPlan: Record<PlanId, Record<Billing, number>>;
  waitlist: { waiting: number; notified: number };
  pauses: PauseView[];
}

/** The admin's numbers. */
export async function overview(deps: Deps): Promise<Overview> {
  const [state, sales, waitlist, pauses] = await Promise.all([
    salesState(deps),
    deps.db
      .prepare(
        `SELECT plan, billing, COUNT(*) AS n, SUM(over_capacity) AS over FROM sandboxes
         WHERE state = 'live' GROUP BY plan, billing`,
      )
      .all<{ plan: PlanId; billing: Billing; n: number; over: number }>(),
    waitlistCounts(deps),
    listPauses(deps),
  ]);
  const salesByPlan = Object.fromEntries(PLAN_IDS.map((id) => [id, { monthly: 0, yearly: 0 }])) as Overview["salesByPlan"];
  let overCapacitySales = 0;
  for (const row of sales.results) {
    salesByPlan[row.plan][row.billing] = row.n;
    overCapacitySales += row.over;
  }
  const usedUnits = state.liveUnits + state.heldUnits;
  return {
    ...state,
    usedUnits,
    overCapacity: usedUnits > state.capacityUnits,
    overCapacitySales,
    salesByPlan,
    waitlist,
    pauses,
  };
}
