// The waitlist: one entry per email, in the order people joined. Single opt-in: an entry counts
// at once, from the website or the app, and nothing is mailed for joining. When room opens, the
// next people whose plan fits get a mail; nothing is reserved, the first to pay gets the room.

import { salesOpen } from "./owner-settings.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { roomOnWaitlistMail } from "./mail.ts";
import { PLANS, SMALLEST_PLAN_UNITS, type PlanId } from "./plans.ts";
import { salesState } from "./sales.ts";

/**
 * How long whoever was mailed has the room to themselves before the next in line hears of it. Unpaid
 * checkouts give back the same spot every few minutes, and each time isn't news to someone else.
 */
export const HEAD_START = HOUR;

/** A mail that couldn't be sent waits a minute, then twice as long each time, at most a day. */
const retryAfter = (failures: number) => Math.min(DAY, MINUTE * 2 ** Math.min(failures, 11));

/** How far down the list one round of mail looks. */
const LOOK_AHEAD = 200;

/**
 * Joins (or changes plan, keeping the place). `proven`: the address is proven (a signed-in join):
 * it may change the entry's plan, join again at the back once mailed, and is mailed at once if
 * there's room. An unproven join (the website's form) only adds an address that isn't on the list,
 * so nobody can change, move or have mailed again someone else's entry. It mails nothing, so it
 * answers the same either way, as fast: the entry hears of room the next time some opens.
 */
export async function joinWaitlist(deps: Deps, email: string, plan: PlanId, proven: boolean): Promise<void> {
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
  await notifyWaitlist(deps);
}

export function leaveWaitlist(deps: Deps, email: string): void {
  deps.db.run("DELETE FROM waitlist WHERE email = ?1", email);
}

export interface NotifyResult {
  notified: number;
  failed: number;
}

/** The units people were mailed about within their head start and haven't used yet. */
function offeredUnits(deps: Deps): number {
  const now = deps.clock.now();
  return deps.db.all<{ plan: PlanId }>(
    `SELECT plan FROM waitlist w WHERE notified_at > ?1 AND NOT EXISTS (
       SELECT 1 FROM holds h JOIN accounts a ON a.id = h.account_id
       WHERE a.email = w.email AND h.created_at >= w.notified_at AND (h.state = 'sold' OR (h.state = 'open' AND h.expires_at > ?2)))`,
    now - HEAD_START, now,
  ).reduce((sum, { plan }) => sum + PLANS[plan].units, 0);
}

/**
 * Called whenever units may have freed up or capacity rose, and every minute: mails the next people
 * in order whose plan fits the free units, counting each one's plan against them (for their head
 * start, whatever happens meanwhile) so one free unit doesn't mail everyone.
 */
export async function notifyWaitlist(deps: Deps): Promise<NotifyResult> {
  const result: NotifyResult = { notified: 0, failed: 0 };
  const state = salesState(deps);
  if (!salesOpen(deps, "rentals", null) || state.paused || state.providersPaused) return result;
  let free = state.freeUnits - offeredUnits(deps);
  if (free < SMALLEST_PLAN_UNITS) return result;

  const entries = deps.db.all<{ position: number; email: string; plan: PlanId; failures: number }>(
    "SELECT position, email, plan, failures FROM waitlist WHERE notified_at IS NULL AND (retry_at IS NULL OR retry_at <= ?2) ORDER BY position LIMIT ?1",
    LOOK_AHEAD, deps.clock.now(),
  );
  for (const entry of entries) {
    if (free < SMALLEST_PLAN_UNITS || !salesOpen(deps, "rentals", null)) break;
    const { units } = PLANS[entry.plan];
    if (units > free) continue;
    // Claimed before sending, so two rounds at once never mail one person twice.
    const claimed = deps.db.run(
      "UPDATE waitlist SET notified_at = ?1 WHERE position = ?2 AND notified_at IS NULL",
      deps.clock.now(),
      entry.position,
    );
    if (claimed === 0) continue;
    try {
      await deps.mailer.send(roomOnWaitlistMail(entry.email, entry.plan));
      result.notified++;
      free -= units;
    } catch (error) {
      deps.db.run("UPDATE waitlist SET notified_at = NULL, failures = failures + 1, retry_at = ?2 WHERE position = ?1",
        entry.position, deps.clock.now() + retryAfter(entry.failures));
      console.error("waitlist mail failed", error);
      result.failed++;
    }
  }
  return result;
}

export function waitlistCounts(deps: Deps): { waiting: number; notified: number } {
  const row = deps.db.get<{ waiting: number; notified: number }>(
    "SELECT COUNT(*) - COUNT(notified_at) AS waiting, COUNT(notified_at) AS notified FROM waitlist",
  );
  return { waiting: row?.waiting ?? 0, notified: row?.notified ?? 0 };
}
