// The waitlist: one entry per email, in the order people joined. When room opens, the next people
// whose plan fits get a mail; nothing is reserved, the first to pay gets the room.

import type { Deps } from "./deps.ts";
import { roomOnWaitlistMail } from "./mail.ts";
import { PLANS, SMALLEST_PLAN_UNITS, type PlanId } from "./plans.ts";
import { salesState } from "./sales.ts";

/** How far down the list one round of mail looks. */
const LOOK_AHEAD = 200;

/** Joins (or changes plan, keeping the place). Someone already mailed joins again at the back. */
export async function joinWaitlist(deps: Deps, email: string, plan: PlanId): Promise<void> {
  await deps.db.batch([
    deps.db.prepare("DELETE FROM waitlist WHERE email = ?1 AND notified_at IS NOT NULL").bind(email),
    deps.db
      .prepare(
        `INSERT INTO waitlist (email, plan, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (email) DO UPDATE SET plan = excluded.plan`,
      )
      .bind(email, plan, deps.clock.now()),
  ]);
  // Joining while there is room (a stale page, say) gets the mail at once.
  await notifyWaitlist(deps);
}

export async function leaveWaitlist(deps: Deps, email: string): Promise<void> {
  await deps.db.prepare("DELETE FROM waitlist WHERE email = ?1").bind(email).run();
}

export interface NotifyResult {
  notified: number;
  failed: number;
}

/**
 * Called whenever units may have freed up or capacity rose: mails the next people in order whose
 * plan fits the free units, counting each one's plan against them so one free unit doesn't mail everyone.
 */
export async function notifyWaitlist(deps: Deps): Promise<NotifyResult> {
  const result: NotifyResult = { notified: 0, failed: 0 };
  const state = await salesState(deps);
  if (state.paused) return result;
  let free = state.freeUnits;
  if (free < SMALLEST_PLAN_UNITS) return result;

  const { results } = await deps.db
    .prepare("SELECT position, email, plan FROM waitlist WHERE notified_at IS NULL ORDER BY position LIMIT ?1")
    .bind(LOOK_AHEAD)
    .all<{ position: number; email: string; plan: PlanId }>();
  for (const entry of results) {
    if (free < SMALLEST_PLAN_UNITS) break;
    const { units } = PLANS[entry.plan];
    if (units > free) continue;
    // Claimed before sending, so two rounds at once never mail one person twice.
    const claimed = await deps.db
      .prepare("UPDATE waitlist SET notified_at = ?1 WHERE position = ?2 AND notified_at IS NULL RETURNING position")
      .bind(deps.clock.now(), entry.position)
      .first();
    if (!claimed) continue;
    try {
      await deps.mailer.send(roomOnWaitlistMail(entry.email, entry.plan));
      result.notified++;
      free -= units;
    } catch (error) {
      await deps.db.prepare("UPDATE waitlist SET notified_at = NULL WHERE position = ?1").bind(entry.position).run();
      console.error("waitlist mail failed", error);
      result.failed++;
    }
  }
  return result;
}

export async function waitlistCounts(deps: Deps): Promise<{ waiting: number; notified: number }> {
  const row = await deps.db
    .prepare(
      `SELECT COUNT(*) - COUNT(notified_at) AS waiting, COUNT(notified_at) AS notified FROM waitlist`,
    )
    .first<{ waiting: number; notified: number }>();
  return { waiting: row?.waiting ?? 0, notified: row?.notified ?? 0 };
}
