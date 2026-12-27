// Capacity and holds. Used units = live sandboxes + open holds; a hold is taken only if it fits
// under the capacity while sales aren't paused and some provider can take it, decided in one SQL
// statement so buyers at the same moment can't both take the last units. The hold names that
// provider, and its rental is made there.
//
// A hold is a checkout, and keeps its spot only for its first minutes (RESERVATION). Everything after
// that is the same without a spot: it can be paid as long as Creem takes it, and paid it always gets
// its sandboxes. So nothing here that limits spots ever stops anyone from buying.

import { salesOpen } from "./owner-settings.ts";
import { runs } from "./billing.ts";
import type { CreemStatus } from "./creem.ts";
import { DAY, HOUR, iso, MINUTE } from "./clock.ts";
import { productFor } from "./config.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, parseErrorCode, type ErrorCode } from "./errors.ts";
import { listPauses, listProviderPauses, type PauseView, type ProviderPauseView } from "./pauses.ts";
import { LICENCE, PLAN_IDS, PLANS, WITH_LICENCE, type Billing, type PlanId } from "./plans.ts";
import { EXPORT_WINDOW, MAIN_HOLD } from "./rentals.ts";
import type { Signedin } from "./sessions.ts";
import { activeAlerts, listFlags, type AlertView, type FlagView } from "./spikes.ts";
import { answerCounts, releaseListCounts, type AnswerCounts, type ReleaseListCounts } from "./release-lists.ts";
import { notifyWaitlist, waitlistCounts } from "./waitlist.ts";

/** How long an unpaid checkout keeps its spot, and how much of that one buyer gets. */
export const RESERVATION = {
  lifetimeMs: 5 * MINUTE,
  /**
   * After this many that ran out unpaid within a day, from one account or one network, neither gets
   * another until that day is over: their checkouts open with nothing reserved. Counted as time, so
   * one cancelled uses only what it took and cancelling just before the end gains nothing.
   */
  unpaidPerDay: 2,
} as const;

/** How long a checkout reads as pending. Paid later still, it counts all the same. */
export const CHECKOUT_WAIT = HOUR;

export const SANDBOXES_PER_ACCOUNT = 10;

// The SQL pieces every capacity decision shares. `now` is the parameter holding the time now.
const CAPACITY = "(SELECT capacity_units FROM sales_settings WHERE id = 1)";
// (With the room of a bigger plan Creem is being asked for.)
const LIVE_UNITS = "((SELECT COALESCE(SUM(units), 0) FROM sandboxes WHERE state = 'live') + (SELECT COALESCE(SUM(extra_units), 0) FROM subscription_changes))";
const openHold = (now: string) => `state = 'open' AND expires_at > ${now}`;
const heldUnits = (now: string) => `(SELECT COALESCE(SUM(units), 0) FROM holds WHERE ${openHold(now)})`;
// A paid resubscription keeps its provider and skips placement. It still needs to observe the account-wide pause.
const FAILURE_RUN = "EXISTS (SELECT 1 FROM provider_pauses WHERE kind = 'failures' AND ended_at IS NULL)";
const PAUSED = "EXISTS (SELECT 1 FROM pauses WHERE ended_at IS NULL)";

export interface SalesState {
  capacityUnits: number;
  liveUnits: number;
  heldUnits: number;
  freeUnits: number;
  /** A sales pause is open: nothing is sold, the licence included. */
  paused: boolean;
  /** Rentals are on but every provider is paused: no sandbox can be sold. */
  providersPaused: boolean;
}

export function salesState(deps: Deps): SalesState {
  const row = deps.db.get<{ capacity: number; live: number; held: number; paused: number; failures: number }>(
    `SELECT ${CAPACITY} AS capacity, ${LIVE_UNITS} AS live, ${heldUnits("?1")} AS held, ${PAUSED} AS paused, ${FAILURE_RUN} AS failures`,
    deps.clock.now(),
  );
  if (!row) throw new Error("sales_settings has no row");
  return {
    capacityUnits: row.capacity,
    liveUnits: row.live,
    heldUnits: row.held,
    freeUnits: Math.max(0, row.capacity - row.live - row.held),
    paused: row.paused === 1,
    providersPaused: row.failures === 1 || (deps.providers.enabled() && PLAN_IDS.every((id) => deps.providers.place(deps.db, id) === null)),
  };
}

export function planFits(state: SalesState, plan: PlanId): boolean {
  return !state.paused && !state.providersPaused && PLANS[plan].units <= state.freeUnits;
}

export async function setCapacity(deps: Deps, units: number): Promise<void> {
  deps.db.run("UPDATE sales_settings SET capacity_units = ?1 WHERE id = 1", units);
  notifyWaitlist(deps);
}

export interface HoldView {
  id: string;
  plan: PlanId;
  billing: Billing;
  /** How many sandboxes of the plan it's for. */
  quantity: number;
  /** The capacity units it holds: the plan's units × quantity. */
  units: number;
  expiresAt: string;
}

/**
 * Why a hold would be refused right now, or NULL when it may be taken. ?1 now, ?2 the account,
 * ?3 the plan's units, ?4 the admin's grant it uses (or NULL): a grant skips only the pauses. ?5 is
 * 0 when no provider can take it, ?6 how many sandboxes it's for. The insert and the explanation
 * both run exactly this.
 */
const HOLD_VERDICT = `
  WITH verdict AS (
    SELECT CASE
      WHEN (SELECT blocked_at FROM accounts WHERE id = ?2) IS NOT NULL THEN 'account_blocked'
      WHEN ?4 IS NULL AND (${PAUSED} OR ${FAILURE_RUN}) THEN 'sales_paused'
      WHEN ?5 = 0 THEN 'sales_paused'
      WHEN (SELECT COUNT(*) FROM sandboxes WHERE account_id = ?2 AND state = 'live') + ?6 > ${SANDBOXES_PER_ACCOUNT}
        THEN 'sandbox_limit'
      WHEN ${LIVE_UNITS} + ${heldUnits("?1")} + ?3 > ${CAPACITY} THEN 'sold_out'
    END AS refusal
  )`;

/**
 * Whether a new checkout may keep a spot: not once this account's or this network's unpaid ones have
 * used up their day (RESERVATION), nor while either is flagged (spikes.ts). A network can be an
 * office or a mobile carrier, so this decides only that, never whether someone may buy. A spot still
 * open counts whole, so several asked for at once can't each pass.
 */
function mayReserve(deps: Deps, accountId: string, ipHash: string, now: number): boolean {
  const kept = `COALESCE(SUM(MIN(COALESCE(h.ended_at, h.expires_at), h.expires_at, h.created_at + ${RESERVATION.lifetimeMs}) - h.created_at), 0)`;
  const unpaid = "h.state <> 'sold' AND h.created_at > ?2";
  return deps.db.get<{ ok: number }>(
    `SELECT (SELECT ${kept} FROM holds h WHERE h.account_id = ?3 AND ${unpaid}) < ?5
        AND (SELECT ${kept} FROM holds h WHERE h.ip_hash = ?4 AND ${unpaid}) < ?5
        AND NOT EXISTS (SELECT 1 FROM flags WHERE ended_at IS NULL AND expires_at > ?1
          AND ((subject_kind = 'account' AND subject = ?3) OR (subject_kind = 'ip' AND subject = ?4))) AS ok`,
    now, now - DAY, accountId, ipHash, RESERVATION.unpaidPerDay * RESERVATION.lifetimeMs,
  )!.ok === 1;
}

/** A checkout's spot, as its buyer sees it while they pay. */
export interface ReservationView {
  /** `held` until it runs out, then `ended`. `none`: this checkout never kept one. Each can be paid. */
  state: "held" | "ended" | "none";
  /** While held: what's left by the service's clock, whatever the buyer's own says. */
  secondsLeft?: number;
  /** Whether what it's for still fits: false once others took the room. */
  room: boolean;
}

export function reservationOf(deps: Deps, hold: { units: number; state: string; created_at: number; expires_at: number }): ReservationView {
  const now = deps.clock.now();
  if (hold.state === "open" && hold.expires_at > now) {
    return { state: "held", secondsLeft: Math.floor((hold.expires_at - now) / 1000), room: true };
  }
  // (One that kept nothing ends as it starts.)
  return { state: hold.expires_at > hold.created_at ? "ended" : "none", room: hold.units <= salesState(deps).freeUnits };
}

/** An ended sandbox a hold brings back: the sandbox, and the provider its machine is at. */
export interface Resume { sandboxId: string; provider: string; grantId: string | null }

/**
 * Whether the account's ended sandbox can come back with `plan`: not ended by a chargeback, its
 * machine still kept (inside the export window, not being erased), at a provider that's set up,
 * and the same plan unless that provider can change the machine's size.
 */
export function resumable(deps: Deps, accountId: string, sandboxId: string, plan: PlanId): Resume {
  const row = deps.db.get<{ plan: PlanId; state: string; ended_reason: string | null; billing_end: number | null; grant_id: string | null;
    provider: string | null; machine_id: string | null; erase_requested: number | null; deleted_at: number | null; rental_end: number | null;
    billed_by: string | null; ends_at: number | null }>(
    `SELECT s.plan, s.state, s.ended_reason, s.ends_at, s.ended_at AS billing_end, h.grant_id, r.provider, r.machine_id, r.erase_requested,
       r.deleted_at, r.ended_at AS rental_end, sub.status AS billed_by
     FROM sandboxes s JOIN holds h ON h.id = s.hold_id LEFT JOIN rentals r ON r.sandbox_id = s.id
       LEFT JOIN subscriptions sub ON sub.id = s.subscription_id
     WHERE s.id = ?1 AND s.account_id = ?2`, sandboxId, accountId);
  if (!row) throw new ApiError("not_found");
  const ended = row.rental_end ?? row.billing_end;
  const provider = row.provider === null ? undefined : deps.providers.get(row.provider);
  // Its old subscription must be over for good: one unpaid or paused can still be collected and
  // come back, and then two subscriptions would bill one sandbox. (One cancelled by itself is no
  // longer billed by it, however long the others go on.)
  if (row.state !== "ended" || row.ended_reason === "chargeback" || (row.billed_by !== null && row.billed_by !== "canceled" && row.ends_at === null) ||
      !provider || row.machine_id === null || row.erase_requested !== 0 ||
      row.deleted_at !== null || ended === null || deps.clock.now() >= ended + EXPORT_WINDOW) throw new ApiError("not_resumable");
  if (plan !== row.plan && !provider.capabilities.resize) throw new ApiError("plan_change_unsupported");
  return { sandboxId, provider: provider.id, grantId: row.grant_id };
}

export function createHold(deps: Deps, who: Signedin, plan: PlanId, billing: Billing, ipHash: string, rentalSetup: string | null = null,
  grantId: string | null = null, resumes: Resume | null = null, quantity = 1): HoldView {
  // One sandbox comes back at a time.
  if (!Number.isSafeInteger(quantity) || quantity < 1 || quantity > SANDBOXES_PER_ACCOUNT || (resumes && quantity !== 1)) throw new ApiError("invalid_request");
  const units = PLANS[plan].units * quantity;
  const now = deps.clock.now();
  // Deciding and inserting are one statement; its explanation runs in the same transaction, so it
  // sees the state the refusal saw (the provider's pauses included).
  return deps.db.transaction(() => {
    // One spot at a time: a new checkout gives up the one this account had open (perhaps on another
    // computer, or from before the app closed). Refused, it gives up nothing.
    deps.db.run(`UPDATE holds SET state = 'released', ended_at = ?1 WHERE account_id = ?2 AND ${openHold("?1")}`, now, who.accountId);
    // Where its rental will be made: undefined without providers, null when none can take it.
    // A sandbox coming back stays where its machine is.
    const provider = resumes ? resumes.provider : deps.providers.place(deps.db, plan, grantId !== null);
    // A grant needs a configured provider even when paid sales are closed.
    const placeable = provider !== null && (provider !== undefined || grantId === null);
    const verdict = [now, who.accountId, units, grantId, placeable ? 1 : 0, quantity] as const;
    const expiresAt = now + (mayReserve(deps, who.accountId, ipHash, now) ? RESERVATION.lifetimeMs : 0);
    const hold = deps.db.get<{ id: string; expires_at: number }>(
      `${HOLD_VERDICT}
       INSERT INTO holds (id, account_id, plan, billing, units, created_at, expires_at, rental_setup, grant_id, provider, resumes, quantity, ip_hash)
       SELECT ?7, ?2, ?8, ?9, ?3, ?1, ?10, ?11, ?4, ?12, ?13, ?6, ?14 FROM verdict WHERE refusal IS NULL
       RETURNING id, expires_at`,
      ...verdict, randomId("hld"), plan, billing, expiresAt, rentalSetup, provider ?? null, resumes?.sandboxId ?? null, ipHash || null,
    );
    if (hold) return { id: hold.id, plan, billing, quantity, units, expiresAt: iso(hold.expires_at) };
    const why = deps.db.get<{ refusal: string | null }>(`${HOLD_VERDICT} SELECT refusal FROM verdict`, ...verdict);
    if (!why?.refusal) throw new Error("a hold was refused without a reason");
    throw new ApiError(parseErrorCode(why.refusal));
  });
}

/** The sandboxes a subscription goes on billing: running, and not cancelled by themselves. */
export function renewingSandboxes(deps: Deps, subscriptionId: string): { id: string; plan: PlanId; billing: Billing; units: number }[] {
  return deps.db.all("SELECT id, plan, billing, units FROM sandboxes WHERE subscription_id = ?1 AND state = 'live' AND ends_at IS NULL ORDER BY created_at, rowid", subscriptionId);
}

/**
 * What moving a subscription's sandboxes to `plan` adds to them, and why that's refused, if it is, by a
 * hold's own verdict. Nothing is added by a smaller plan or another billing period, so those always go
 * through.
 */
export function upgradeRoom(deps: Deps, accountId: string, subscriptionId: string, plan: PlanId): { extra: number; refusal: ErrorCode | null } {
  const extra = renewingSandboxes(deps, subscriptionId).reduce((sum, { units }) => sum + Math.max(0, PLANS[plan].units - units), 0);
  if (extra === 0) return { extra, refusal: null };
  if (!salesOpen(deps, "rentals", accountId)) return { extra, refusal: "sales_paused" };
  // (Its machine stays where it is and no sandbox is added: a place for it, and none more of them.)
  const why = deps.db.get<{ refusal: string | null }>(`${HOLD_VERDICT} SELECT refusal FROM verdict`, deps.clock.now(), accountId, extra, null, 1, 0)!;
  return { extra, refusal: why.refusal === null ? null : parseErrorCode(why.refusal) };
}

/** The buyer cancels in the app: the units are free at once. */
export async function releaseHold(deps: Deps, who: Signedin, holdId: string): Promise<void> {
  const now = deps.clock.now();
  const released = deps.db.run(
    `UPDATE holds SET state = 'released', ended_at = ?1 WHERE id = ?2 AND account_id = ?3 AND ${openHold("?1")}`,
    now,
    holdId,
    who.accountId,
  );
  if (released === 0) {
    const mine = deps.db.get("SELECT 1 FROM holds WHERE id = ?1 AND account_id = ?2", holdId, who.accountId);
    throw new ApiError(mine ? "hold_ended" : "not_found");
  }
  notifyWaitlist(deps);
}

/** Every minute: holds that ran out are marked so. (The minute's waitlist round tells of the room.) */
export function expireHolds(deps: Deps): number {
  return deps.db.run(
    "UPDATE holds SET state = 'expired', ended_at = expires_at WHERE state = 'open' AND expires_at <= ?1",
    deps.clock.now(),
  );
}

export interface Sale {
  /** The hold's sandboxes: as many as it was for, or the one it brought back. Empty if it could no longer be restored. */
  sandboxIds: string[];
  /** Paid with no spot kept for it while sales were full: it still gets its sandboxes. */
  overCapacity: boolean;
}

/**
 * Once a payment is confirmed: the hold becomes live sandboxes, as many as it was for. It never
 * goes through the capacity check (a payment always gets its sandboxes) and is safe to repeat. A
 * hold that names an ended sandbox brings that one back if its machine is still kept and its old
 * subscription is cancelled. It never substitutes a new disk. The caller links the subscription in the same transaction, so a rental reads
 * paid the moment it's live. Use the paid period's start for a late confirmation.
 * A checkout with no start date could only have been opened while the disk was
 * eligible. In doubt keep the surviving disk with its confirmed buyer.
 */
export function recordSale(deps: Deps, holdId: string, paidAt: number | null = deps.clock.now()): Sale {
  const now = deps.clock.now();
  return deps.db.transaction(() => {
    const revived = deps.db.get<{ id: string; over_capacity: number }>(
      `UPDATE sandboxes SET hold_id = h.id, plan = h.plan, billing = h.billing, units = h.units, state = 'live',
         ended_at = NULL, ended_reason = NULL, ends_at = NULL, pending_plan = NULL, pending_billing = NULL, pending_from = NULL, licence_kept = 0,
         over_capacity = CASE WHEN h.state = 'open' AND h.expires_at > ?2 THEN 0
              WHEN ${LIVE_UNITS} + ${heldUnits("?2")} + h.units > ${CAPACITY} THEN 1 ELSE 0 END
       FROM holds h
       WHERE h.id = ?1 AND h.state <> 'sold' AND h.quantity = 1 AND sandboxes.id = h.resumes AND sandboxes.account_id = h.account_id
         AND sandboxes.state = 'ended' AND COALESCE(sandboxes.ended_reason, '') <> 'chargeback'
         AND (sandboxes.ends_at IS NOT NULL OR NOT EXISTS (SELECT 1 FROM subscriptions sub WHERE sub.id = sandboxes.subscription_id AND sub.status <> 'canceled'))
         AND EXISTS (SELECT 1 FROM rentals r WHERE r.sandbox_id = sandboxes.id AND r.machine_id IS NOT NULL
           AND r.erase_requested = 0 AND r.deleted_at IS NULL AND COALESCE(r.ended_at, sandboxes.ended_at) + ?3 > COALESCE(?4, h.created_at))
       RETURNING id, over_capacity`,
      holdId,
      now,
      EXPORT_WINDOW,
      paidAt,
    );
    if (revived) {
      // Its export window is over: the rental is paid again, and its next look wakes it on demand.
      deps.db.run("UPDATE rentals SET ended_at = NULL, reminder_day = -1, phase = CASE WHEN phase='stopping' THEN phase ELSE 'sleeping' END WHERE sandbox_id = ?1", revived.id);
      deps.db.run("UPDATE holds SET state = 'sold', ended_at = ?2 WHERE id = ?1", holdId, now);
      return { sandboxIds: [revived.id], overCapacity: revived.over_capacity === 1 };
    }
    // A paid resubscribe is for that disk alone. Consume its hold even when it
    // cannot be restored. Billing ends a sold subscription with no sandbox.
    if (deps.db.run(`UPDATE holds SET state = 'sold', ended_at = ?2
        WHERE id = ?1 AND state <> 'sold' AND resumes IS NOT NULL AND grant_id IS NULL`, holdId, now)) {
      return { sandboxIds: [], overCapacity: false };
    }
    // Decided once for all of them, before any is counted as live.
    const hold = deps.db.get<{ account_id: string; plan: PlanId; billing: Billing; quantity: number; over_capacity: number }>(
      `SELECT account_id, plan, billing, quantity,
         CASE WHEN state = 'open' AND expires_at > ?2 THEN 0
              WHEN ${LIVE_UNITS} + ${heldUnits("?2")} + units > ${CAPACITY} THEN 1 ELSE 0 END AS over_capacity
       FROM holds WHERE id = ?1 AND state <> 'sold' AND resumes IS NULL`,
      holdId,
      now,
    );
    if (hold) {
      const sandboxIds = Array.from({ length: hold.quantity }, () => randomId("sbx"));
      for (const id of sandboxIds) {
        deps.db.run(
          `INSERT INTO sandboxes (id, account_id, hold_id, plan, billing, units, state, over_capacity, created_at)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'live', ?7, ?8)`,
          id, hold.account_id, holdId, hold.plan, hold.billing, PLANS[hold.plan].units, hold.over_capacity, now,
        );
      }
      deps.db.run("UPDATE holds SET state = 'sold', ended_at = ?2 WHERE id = ?1", holdId, now);
      return { sandboxIds, overCapacity: hold.over_capacity === 1 };
    }
    const earlier = deps.db.all<{ id: string; over_capacity: number }>(
      "SELECT id, over_capacity FROM sandboxes WHERE hold_id = ?1 ORDER BY created_at, rowid",
      holdId,
    );
    if (!earlier.length) throw new ApiError("not_found");
    return { sandboxIds: earlier.map((s) => s.id), overCapacity: earlier.some((s) => s.over_capacity === 1) };
  });
}

export type EndReason = "plan_ended" | "chargeback";

/**
 * Skip the rest of a sandbox's export window and delete its machine at once (a full refund, or a
 * revoke asked to erase). Writes the rental row if there isn't one yet, under the provider the
 * sale was placed with (the column's default when it was placed with none), so the mark is kept.
 */
export function requestErase(deps: Deps, sandboxId: string): void {
  deps.db.run(
    `INSERT OR IGNORE INTO rentals (sandbox_id, provider)
     SELECT s.id, h.provider FROM sandboxes s JOIN holds h ON h.id = s.hold_id WHERE s.id = ?1 AND h.provider IS NOT NULL`,
    sandboxId,
  );
  deps.db.run("INSERT OR IGNORE INTO rentals (sandbox_id) SELECT id FROM sandboxes WHERE id = ?1", sandboxId);
  deps.db.run("UPDATE rentals SET erase_requested = 1 WHERE sandbox_id = ?1", sandboxId);
}

/** A sandbox stops for good (its plan ended, or a chargeback): its units free up. True if it was live. */
export function endSandbox(deps: Deps, sandboxId: string, reason: EndReason = "plan_ended"): boolean {
  return (
    deps.db.run(
      "UPDATE sandboxes SET state = 'ended', ended_at = ?1, ended_reason = ?3 WHERE id = ?2 AND state = 'live'",
      deps.clock.now(),
      sandboxId,
      reason,
    ) > 0
  );
}

export interface Availability {
  /** Whether sandboxes are on sale. The licence says so itself. */
  sales: "open" | "paused";
  plans: {
    id: PlanId;
    name: string;
    units: number;
    currency: "USD";
    monthlyCents: number;
    yearlyCents: number;
    available: boolean;
    /**
     * Not on sale only because sales are paused (not full): the app shows it as not on sale yet,
     * not sold out, also to an account that a grant shows other plans on sale to.
     */
    paused: boolean;
    /**
     * The most of it one rent can take now with a grant (its room, and
     * the capacity's): said only to that grant's account. No unit counts otherwise.
     */
    most?: number;
    /** The machine it runs on. */
    cpus: number;
    memoryGb: number;
    diskGb: number;
    includesLicence: boolean;
    /** What it is for and whether Plans raises it (`src/plans.ts`). */
    pitch: string;
    recommended: boolean;
  }[];
  /**
   * `onSale`: whether the licence can be bought now, whatever `sales` says of sandboxes. `available` is
   * for apps up to 0.8.0-beta.104, whose button for it does nothing while `sales` is paused.
   */
  licence: { name: string; currency: "USD"; monthlyCents: number; yearlyCents: number; available: boolean; onSale: boolean };
}

/** Whether the account can buy the licence now. It takes no capacity and no provider: only a pause of all sales stops it. */
export function licenceOnSale(deps: Deps, accountId: string | null): boolean {
  return salesOpen(deps, "licence", accountId) && !salesState(deps).paused;
}

/**
 * What the app and the website show: prices, and which plans fit now. No unit counts leave the
 * service. A signed-in account with an admin's grant sees its granted plans on sale, even while
 * sales are paused for everyone else (the grant skips the pause, not capacity).
 */
export function availability(deps: Deps, granted: ReadonlyMap<PlanId, number> = new Map(), accountId: string | null = null): Availability {
  const state = salesState(deps);
  const open = salesOpen(deps, "rentals", accountId);
  const licence = licenceOnSale(deps, accountId);
  const paidFits = (id: PlanId) => open && planFits(state, id);
  const grantFits = (id: PlanId) => granted.has(id) && PLANS[id].units <= state.freeUnits && typeof deps.providers.place(deps.db, id, true) === "string";
  const fits = (id: PlanId) => paidFits(id) || grantFits(id);
  // A grant takes precedence even when regular sales are open.
  const most = (id: PlanId) => grantFits(id)
    ? { most: Math.min(granted.get(id)!, Math.floor(state.freeUnits / PLANS[id].units)) } : {};
  const sales = (!open || state.paused || state.providersPaused) && !PLAN_IDS.some(grantFits) ? "paused" : "open";
  return {
    sales,
    plans: PLAN_IDS.map((id) => {
      const plan = PLANS[id];
      return {
        id,
        name: plan.name,
        units: plan.units,
        currency: "USD",
        monthlyCents: plan.cents.monthly,
        yearlyCents: plan.cents.yearly,
        available: fits(id),
        paused: !fits(id) && (!open || state.paused || state.providersPaused),
        ...most(id),
        cpus: plan.spec.vcpu,
        memoryGb: plan.spec.memoryGb,
        diskGb: plan.spec.diskGb,
        includesLicence: plan.includesLicence,
        pitch: plan.pitch,
        recommended: plan.recommended,
      };
    }),
    licence: { name: LICENCE.name, currency: "USD", monthlyCents: LICENCE.cents.monthly, yearlyCents: LICENCE.cents.yearly, available: licence && sales === "open", onSale: licence },
  };
}

export interface Overview extends SalesState {
  accounts: number;
  openRentals: number;
  includedLicences: number;
  feedback: { since: number; day: number; week: number; month: number };
  usedUnits: number;
  overCapacity: boolean;
  overCapacitySales: number;
  salesByPlan: Record<PlanId, Record<Billing, number>>;
  licences: Record<Billing, number>;
  chargebacks: number;
  waitlist: { waiting: number; notified: number };
  releaseLists: ReleaseListCounts;
  /** What launch-list joins said after joining: their systems, and how many want sandboxes too. */
  waitlistAnswers: AnswerCounts;
  pauses: PauseView[];
  /** Each provider's own pauses: new rentals skip a paused provider. */
  providerPauses: ProviderPauseView[];
  flags: FlagView[];
  alerts: AlertView[];
  /** Rentals past their export window kept because their last heartbeat says they're their owner's main computer. */
  mainHolds: MainHoldView[];
  /** Rentals that couldn't be made: they wait for a restart of the service, which tries them again. */
  failedRentals: FailedRentalView[];
}

export interface FailedRentalView {
  sandboxId: string;
  accountId: string;
  provider: string;
  /** `refused` (its provider refused in a way trying again won't change) or `machine_failed`. */
  failure: string;
  /** What the provider answered (its HTTP status and error code), or how its machines failed. */
  detail: string | null;
  failedAt: string;
  /** `due` (being refunded through Creem), `manual` (the admin refunds its share by hand), or null (a grant). */
  refund: string | null;
}

export interface MainHoldView {
  sandboxId: string;
  accountId: string;
  provider: string;
  /** When the erase was first held. */
  heldSince: string;
  /** When it's erased anyway, if main hasn't moved by then. */
  erasesAt: string;
  /** Whether the owner has been mailed about it. */
  mailed: boolean;
}

/** The admin's numbers. */
export function overview(deps: Deps): Overview {
  const state = salesState(deps);
  const salesByPlan = Object.fromEntries(PLAN_IDS.map((id) => [id, { monthly: 0, yearly: 0 }])) as Overview["salesByPlan"];
  let overCapacitySales = 0;
  const sold = deps.db.all<{ plan: PlanId; billing: Billing; n: number; over: number }>(
    `SELECT plan, billing, COUNT(*) AS n, SUM(over_capacity) AS over FROM sandboxes
     WHERE state = 'live' GROUP BY plan, billing`,
  );
  for (const row of sold) {
    salesByPlan[row.plan][row.billing] = row.n;
    overCapacitySales += row.over;
  }
  const licences: Record<Billing, number> = { monthly: 0, yearly: 0 };
  const now = deps.clock.now();
  for (const row of deps.db.all<{ product_id: string; status: CreemStatus; period_end: number | null }>(
    `SELECT product_id, status, period_end FROM subscriptions b JOIN accounts a ON b.account_id = a.id
      WHERE b.kind = 'licence' AND a.blocked_at IS NULL AND status <> 'canceled'`,
  )) {
    if (!runs({ status: row.status, periodEnd: row.period_end }, now)) continue;
    const product = productFor(deps.config, row.product_id);
    if (product) licences[product.billing]++;
  }
  const usedUnits = state.liveUnits + state.heldUnits;
  return {
    ...state,
    accounts: deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM accounts")!.n,
    openRentals: deps.db.get<{ n: number }>(`SELECT COUNT(*) AS n FROM rentals r JOIN sandboxes s ON s.id = r.sandbox_id
      WHERE s.state = 'live' AND r.ended_at IS NULL AND r.deleted_at IS NULL AND r.erase_requested = 0`)!.n,
    includedLicences: deps.db.get<{ n: number }>(`SELECT COUNT(DISTINCT s.account_id) AS n FROM sandboxes s
      JOIN accounts a ON a.id = s.account_id WHERE s.state = 'live' AND a.blocked_at IS NULL AND ${WITH_LICENCE}`)!.n,
    feedback: deps.db.get<Overview["feedback"]>(`SELECT (SELECT feedback_since FROM owner_settings WHERE id = 1) AS since,
      COALESCE(SUM(count) FILTER (WHERE window_start >= ?1), 0) AS day,
      COALESCE(SUM(count) FILTER (WHERE window_start >= ?2), 0) AS week, COALESCE(SUM(count), 0) AS month
      FROM rate_counters WHERE rule = 'feedback_received' AND subject = '' AND window_start >= ?3`,
      ...[1, 7, 30].map(days => now - now % MINUTE - days * DAY))!,
    usedUnits,
    overCapacity: usedUnits > state.capacityUnits,
    overCapacitySales,
    salesByPlan,
    licences,
    chargebacks: deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM disputes")?.n ?? 0,
    waitlist: waitlistCounts(deps),
    releaseLists: releaseListCounts(deps),
    waitlistAnswers: answerCounts(deps),
    pauses: listPauses(deps),
    providerPauses: listProviderPauses(deps),
    flags: listFlags(deps),
    alerts: activeAlerts(deps),
    mainHolds: deps.db.all<{ sandbox_id: string; account_id: string; provider: string; erase_held_at: number; ended_at: number; erase_hold_mailed: number }>(
      `SELECT r.sandbox_id, s.account_id, r.provider, r.erase_held_at, r.ended_at, r.erase_hold_mailed
       FROM rentals r JOIN sandboxes s ON s.id = r.sandbox_id
       WHERE r.erase_held_at IS NOT NULL AND r.is_main = 1 AND r.deleted_at IS NULL AND r.erase_requested = 0 AND r.ended_at IS NOT NULL
       ORDER BY r.erase_held_at, r.sandbox_id`,
    ).map((r) => ({ sandboxId: r.sandbox_id, accountId: r.account_id, provider: r.provider, heldSince: iso(r.erase_held_at),
      erasesAt: iso(r.ended_at + EXPORT_WINDOW + MAIN_HOLD), mailed: r.erase_hold_mailed === 1 })),
    // Until made again, or refunded (its plan ended at once): one still being refunded stays.
    failedRentals: deps.db.all<{ sandbox_id: string; account_id: string; provider: string; failure: string; failure_detail: string | null; failed_at: number; refund: string | null }>(
      `SELECT r.sandbox_id, s.account_id, r.provider, r.failure, r.failure_detail, r.failed_at, r.refund
       FROM rentals r JOIN sandboxes s ON s.id = r.sandbox_id
       WHERE r.failure IS NOT NULL AND ((r.phase = 'failed' AND r.deleted_at IS NULL) OR r.refund = 'due') ORDER BY r.failed_at, r.sandbox_id`,
    ).map((r) => ({ sandboxId: r.sandbox_id, accountId: r.account_id, provider: r.provider, failure: r.failure,
      detail: r.failure_detail, failedAt: iso(r.failed_at), refund: r.refund })),
  };
}
