// Fixed-window limits kept in the database. Subjects (emails, IPs) are stored only as HMACs.
// nginx in front has its own per-route limits; these are the ones that know about emails and codes.

import { addressGroup } from "../../relay/src/address.ts";
import { DAY, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil, type ErrorCode } from "./errors.ts";

const FIFTEEN_MINUTES = 15 * 60_000;

export const RATE_RULES = {
  admin_ip: { limit: 120, windowMs: MINUTE },
  feedback_ip: { limit: 20, windowMs: FIFTEEN_MINUTES },
  feedback_install: { limit: 5, windowMs: FIFTEEN_MINUTES },
  signin_start_ip: { limit: 20, windowMs: FIFTEEN_MINUTES },
  signin_check_ip: { limit: 30, windowMs: FIFTEEN_MINUTES },
  waitlist_join_ip: { limit: 10, windowMs: FIFTEEN_MINUTES },
  // The two questions after a join, each one click that can be changed: room for changing them.
  waitlist_answers_ip: { limit: 30, windowMs: FIFTEEN_MINUTES },
  // Checkouts one account opens at Creem, so a script can't open them without end.
  sandbox_checkout_account: { limit: 10, windowMs: FIFTEEN_MINUTES },
  licence_checkout_account: { limit: 5, windowMs: FIFTEEN_MINUTES },
  // Asking for one, also when it's the open one given out again.
  licence_checkout_ask_account: { limit: 20, windowMs: FIFTEEN_MINUTES },
} as const;

export type RateRule = keyof typeof RATE_RULES;

const LONGEST_WINDOW_MS = Math.max(DAY, ...Object.values(RATE_RULES).map((r) => r.windowMs));

/** Counts one use against `rule` for `subject`; refuses with `refusal` once the window's limit is passed. */
export function spend(deps: Deps, rule: RateRule, subject: string, refusal: ErrorCode = "rate_limited"): void {
  const { limit, windowMs } = RATE_RULES[rule];
  const now = deps.clock.now();
  const key = rule.endsWith("_ip") ? addressGroup(subject) : subject;
  if (count(deps, rule, key, now, windowMs) > limit) {
    throw new ApiError(refusal, { retryAfterSeconds: secondsUntil(now - now % windowMs + windowMs, now) });
  }
}

/** Alert once per UTC day. A busy day must never turn off sign-in. */
export function noteSignInMail(deps: Deps): void {
  try {
    const sent = count(deps, "signin_mail", "all", deps.clock.now(), DAY);
    if (sent === 1_000) console.warn(`High sign-in mail volume: ${sent} codes sent today (UTC).`);
  } catch {
    // The code is already in the mail. Its challenge must still reach the person.
    console.warn("Could not count sign-in mail volume.");
  }
}

function count(deps: Deps, rule: RateRule | "signin_mail", subject: string, now: number, windowMs: number): number {
  const windowStart = now - (now % windowMs);
  const row = deps.db.get<{ count: number }>(
    `INSERT INTO rate_counters (rule, subject, window_start, count) VALUES (?1, ?2, ?3, 1)
     ON CONFLICT (rule, subject, window_start) DO UPDATE SET count = count + 1
     RETURNING count`,
    rule,
    deps.hasher.hmac("rate", `${rule}:${subject}`),
    windowStart,
  );
  if (!row) throw new Error("rate counter upsert returned nothing");
  return row.count;
}

/** Drops windows that have ended. */
export function pruneRateCounters(deps: Deps): void {
  deps.db.run(`DELETE FROM rate_counters WHERE window_start <
    CASE WHEN rule = 'feedback_received' THEN ?1 ELSE ?2 END`, deps.clock.now() - 30 * DAY, deps.clock.now() - LONGEST_WINDOW_MS);
}
