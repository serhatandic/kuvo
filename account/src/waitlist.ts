// The waitlist: one entry per email, in the order people joined. An entry from the website counts
// once its address confirms (a link by mail); one from the app is confirmed already, since signing
// in proved the address. When room opens, the next confirmed people whose plan fits get a mail;
// nothing is reserved, the first to pay gets the room.

import { DAY, MINUTE } from "./clock.ts";
import { randomToken, sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { confirmWaitlistMail, roomOnWaitlistMail } from "./mail.ts";
import { PLANS, SMALLEST_PLAN_UNITS, type PlanId } from "./plans.ts";
import { trySpend } from "./rate-limits.ts";
import { salesState } from "./sales.ts";

/** How far down the list one round of mail looks. */
const LOOK_AHEAD = 200;
/** A confirmation link is mailed again for the same entry only after this long. */
const RESEND_CONFIRM_AFTER_MS = 10 * MINUTE;
/** Entries never confirmed are deleted after this long. */
const UNCONFIRMED_KEEP_MS = 7 * DAY;

export type JoinResult = "joined" | "confirm_sent" | "confirm_pending";

/**
 * Joins (or changes plan, keeping the place). Someone already mailed joins again at the back.
 * `proven`: the address is already proven (a signed-in join), so it counts at once. An unproven join
 * changes nothing about an entry already there until the mailed link is opened, and answers the
 * same whether or not the address was on the list.
 */
export async function joinWaitlist(deps: Deps, email: string, plan: PlanId, proven: boolean): Promise<JoinResult> {
  const now = deps.clock.now();
  const entry = deps.db.transaction(() => {
    deps.db.run("DELETE FROM waitlist WHERE email = ?1 AND notified_at IS NOT NULL", email);
    return deps.db.get<{ position: number; confirm_sent_at: number | null }>(
      proven
        ? `INSERT INTO waitlist (email, plan, created_at, confirmed_at) VALUES (?1, ?2, ?3, ?3)
           ON CONFLICT (email) DO UPDATE SET plan = excluded.plan, pending_plan = NULL, confirmed_at = COALESCE(confirmed_at, ?3)
           RETURNING position, confirm_sent_at`
        : `INSERT INTO waitlist (email, plan, created_at) VALUES (?1, ?2, ?3)
           ON CONFLICT (email) DO UPDATE SET email = email
           RETURNING position, confirm_sent_at`,
      email,
      plan,
      now,
    );
  });
  if (!entry) throw new Error("waitlist upsert returned nothing");

  if (proven) {
    // Joining while there is room (a stale page, say) gets the mail at once.
    await notifyWaitlist(deps);
    return "joined";
  }
  if (entry.confirm_sent_at !== null && now - entry.confirm_sent_at < RESEND_CONFIRM_AFTER_MS) return "confirm_pending";
  // A few links a day at most, whoever asks, so the form can't fill a stranger's inbox.
  if (!trySpend(deps, "waitlist_confirm_email", email)) return "confirm_pending";

  // The plan asked for counts once this link is opened; any older link stops working.
  const token = randomToken("wlc");
  deps.db.run(
    "UPDATE waitlist SET confirm_hash = ?2, confirm_sent_at = ?3, pending_plan = ?4 WHERE position = ?1",
    entry.position,
    sha256Hex(token),
    now,
    plan,
  );
  const link = new URL("/v1/waitlist/confirm", deps.config.publicBaseUrl);
  link.searchParams.set("token", token);
  try {
    await deps.mailer.send(confirmWaitlistMail(email, plan, link.toString()));
  } catch (error) {
    deps.db.run("UPDATE waitlist SET confirm_hash = NULL, confirm_sent_at = NULL, pending_plan = NULL WHERE position = ?1", entry.position);
    console.error("waitlist confirmation mail failed", error);
    throw new ApiError("mail_unavailable");
  }
  return "confirm_sent";
}

/** The link in the confirmation mail was followed: the entry counts, with the plan that link asked for. */
export async function confirmWaitlist(deps: Deps, token: string): Promise<void> {
  const changed = deps.db.run(
    `UPDATE waitlist SET confirmed_at = COALESCE(confirmed_at, ?2), plan = COALESCE(pending_plan, plan), pending_plan = NULL, confirm_hash = NULL
     WHERE confirm_hash = ?1`,
    sha256Hex(token),
    deps.clock.now(),
  );
  if (changed === 0) throw new ApiError("unknown_confirmation");
  await notifyWaitlist(deps);
}

export function leaveWaitlist(deps: Deps, email: string): void {
  deps.db.run("DELETE FROM waitlist WHERE email = ?1", email);
}

export interface NotifyResult {
  notified: number;
  failed: number;
}

/**
 * Called whenever units may have freed up or capacity rose: mails the next confirmed people in
 * order whose plan fits the free units, counting each one's plan against them so one free unit
 * doesn't mail everyone.
 */
export async function notifyWaitlist(deps: Deps): Promise<NotifyResult> {
  const result: NotifyResult = { notified: 0, failed: 0 };
  const state = salesState(deps);
  if (state.paused) return result;
  let free = state.freeUnits;
  if (free < SMALLEST_PLAN_UNITS) return result;

  const entries = deps.db.all<{ position: number; email: string; plan: PlanId }>(
    `SELECT position, email, plan FROM waitlist WHERE notified_at IS NULL AND confirmed_at IS NOT NULL
     ORDER BY position LIMIT ?1`,
    LOOK_AHEAD,
  );
  for (const entry of entries) {
    if (free < SMALLEST_PLAN_UNITS) break;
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
      deps.db.run("UPDATE waitlist SET notified_at = NULL WHERE position = ?1", entry.position);
      console.error("waitlist mail failed", error);
      result.failed++;
    }
  }
  return result;
}

export function waitlistCounts(deps: Deps): { waiting: number; unconfirmed: number; notified: number } {
  const row = deps.db.get<{ waiting: number; unconfirmed: number; notified: number }>(
    `SELECT COUNT(*) FILTER (WHERE notified_at IS NULL AND confirmed_at IS NOT NULL) AS waiting,
            COUNT(*) FILTER (WHERE confirmed_at IS NULL) AS unconfirmed,
            COUNT(notified_at) AS notified
     FROM waitlist`,
  );
  return { waiting: row?.waiting ?? 0, unconfirmed: row?.unconfirmed ?? 0, notified: row?.notified ?? 0 };
}

/** Entries never confirmed go after a week. */
export function pruneWaitlist(deps: Deps): void {
  deps.db.run("DELETE FROM waitlist WHERE confirmed_at IS NULL AND created_at < ?1", deps.clock.now() - UNCONFIRMED_KEEP_MS);
}
