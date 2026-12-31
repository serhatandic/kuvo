// The waitlist: one entry per email, in the order people joined. Single opt-in: an entry counts
// at once, from the website or the app, and nothing is mailed for joining. When room opens, the
// next people whose plan fits get a mail; nothing is reserved, the first to pay gets the room.

import { salesOpen } from "./owner-settings.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { roomOnWaitlistMail } from "./mail.ts";
import { post } from "./outbox.ts";
import { PLANS, SMALLEST_PLAN_UNITS, type PlanId } from "./plans.ts";
import { planFits, salesState } from "./sales.ts";

/**
 * How long whoever was mailed has the room to themselves before the next in line hears of it. Unpaid
 * checkouts give back the same spot every few minutes, and each time isn't news to someone else.
 */
export const HEAD_START = HOUR;

/** How long a mail may take to go out. After that the room is offered to the next in line. */
const OFFER_SENT_WITHIN = 10 * MINUTE;

/** Whoever couldn't be mailed waits longer each time, at most a day. */
const retryAfter = (failures: number) => Math.min(DAY, 8 * MINUTE * 2 ** Math.min(failures, 11));

/** How far down the list one round looks. */
const LOOK_AHEAD = 200;

/**
 * Joins (or changes plan, keeping the place). `proven`: the address is proven (a signed-in join):
 * it may change the entry's plan, join again at the back once mailed, and is mailed at once if
 * there's room. An unproven join (the website's form) only adds an address that isn't on the list,
 * so nobody can change, move or have mailed again someone else's entry. It mails nothing, so it
 * answers the same either way, as fast: the entry hears of room the next time some opens.
 */
export function joinWaitlist(deps: Deps, email: string, plan: PlanId, proven: boolean): void {
  const now = deps.clock.now();
  if (!proven) {
    deps.db.run("INSERT INTO waitlist (email, plan, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email) DO NOTHING", email, plan, now);
    return;
  }
  deps.db.transaction(() => {
    deps.db.run("DELETE FROM waitlist WHERE email = ?1 AND notified_at IS NOT NULL", email);
    deps.db.run(
      "INSERT INTO waitlist (email, plan, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email) DO UPDATE SET plan = excluded.plan, failures = 0, retry_at = NULL",
      email,
      plan,
      now,
    );
  });
  // Joining while there is room (a stale page, say) gets the mail at once.
  notifyWaitlist(deps);
}

export function leaveWaitlist(deps: Deps, email: string): void {
  deps.db.run("DELETE FROM waitlist WHERE email = ?1", email);
}

/** The units people were mailed about within their head start and haven't used yet. */
function offeredUnits(deps: Deps): number {
  const now = deps.clock.now();
  // Payment removes the entry, so a paid sale always belongs to an earlier
  // wait. An open reservation or a grant can still use this offer's units.
  return deps.db.all<{ plan: PlanId }>(
    `SELECT plan FROM waitlist w WHERE notified_at > ?1 AND NOT EXISTS (
       SELECT 1 FROM holds h JOIN accounts a ON a.id = h.account_id
       WHERE a.email = w.email AND h.created_at >= w.notified_at
         AND ((h.state = 'sold' AND h.grant_id IS NOT NULL) OR (h.state = 'open' AND h.expires_at > ?2)))`,
    now - HEAD_START, now,
  ).reduce((sum, { plan }) => sum + PLANS[plan].units, 0);
}

/**
 * Called whenever units may have freed up or capacity rose, and every minute: the next people in order
 * whose plan fits the free units are told, counting each one's plan against them (for their head
 * start, whatever happens meanwhile) so one free unit doesn't mail everyone. Their mails are written
 * down here with their turn, and sent apart (outbox.ts).
 */
export function notifyWaitlist(deps: Deps): void {
  deps.db.transaction(() => {
    const state = salesState(deps);
    if (!salesOpen(deps, "rentals", null) || state.paused || state.providersPaused) return;
    let free = state.freeUnits - offeredUnits(deps);
    if (free < SMALLEST_PLAN_UNITS) return;

    const now = deps.clock.now();
    const entries = deps.db.all<{ position: number; email: string; plan: PlanId }>(
      "SELECT position, email, plan FROM waitlist WHERE notified_at IS NULL AND (retry_at IS NULL OR retry_at <= ?2) ORDER BY position LIMIT ?1",
      LOOK_AHEAD, now,
    );
    for (const { position, email, plan } of entries) {
      if (free < SMALLEST_PLAN_UNITS) break;
      const { units } = PLANS[plan];
      if (units > free) continue;
      deps.db.run("UPDATE waitlist SET notified_at = ?1 WHERE position = ?2", now, position);
      post(deps, `kuvo-room-${position}-${now}`, roomOnWaitlistMail(email, plan), { waitlist: position, within: OFFER_SENT_WITHIN });
      free -= units;
    }
  });
}

/** Whether what a mail not sent yet tells of is still so. */
export function offerStands(deps: Deps, position: number): boolean {
  const entry = deps.db.get<{ plan: PlanId }>("SELECT plan FROM waitlist WHERE position = ?1 AND notified_at IS NOT NULL", position);
  return !!entry && salesOpen(deps, "rentals", null) && planFits(salesState(deps), entry.plan);
}

/** Their mail never went out: they're back in their place, and hear of the next room (later, if it `failed`). */
export function offerEnded(deps: Deps, position: number, failed: boolean): void {
  const entry = deps.db.get<{ failures: number }>("SELECT failures FROM waitlist WHERE position = ?1", position);
  if (!entry) return;
  deps.db.run("UPDATE waitlist SET notified_at = NULL, failures = failures + ?2, retry_at = ?3 WHERE position = ?1",
    position, Number(failed), failed ? deps.clock.now() + retryAfter(entry.failures) : null);
}

export function waitlistCounts(deps: Deps): { waiting: number; notified: number } {
  const row = deps.db.get<{ waiting: number; notified: number }>(
    "SELECT COUNT(*) - COUNT(notified_at) AS waiting, COUNT(notified_at) AS notified FROM waitlist",
  );
  return { waiting: row?.waiting ?? 0, notified: row?.notified ?? 0 };
}
