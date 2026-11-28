// Fixed-window limits kept in the database. Subjects (emails, IPs) are stored only as HMACs.
// nginx in front has its own per-route limits; these are the ones that know about emails and codes.

import { DAY } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil } from "./errors.ts";

const FIFTEEN_MINUTES = 15 * 60_000;

export const RATE_RULES = {
  signin_start_email: { limit: 5, windowMs: FIFTEEN_MINUTES },
  // From however many IPs the asks come, one inbox gets at most this many codes or links a day.
  signin_start_email_day: { limit: 10, windowMs: DAY },
  waitlist_confirm_email: { limit: 3, windowMs: DAY },
  signin_start_ip: { limit: 20, windowMs: FIFTEEN_MINUTES },
  signin_check_ip: { limit: 30, windowMs: FIFTEEN_MINUTES },
  waitlist_join_ip: { limit: 10, windowMs: FIFTEEN_MINUTES },
  licence_checkout_account: { limit: 5, windowMs: FIFTEEN_MINUTES },
} as const;

export type RateRule = keyof typeof RATE_RULES;

const LONGEST_WINDOW_MS = Math.max(...Object.values(RATE_RULES).map((r) => r.windowMs));

/** Counts one use against `rule` for `subject`; false once the window's limit is passed. */
export function trySpend(deps: Deps, rule: RateRule, subject: string): boolean {
  return count(deps, rule, subject).within;
}

/** Counts one use against `rule` for `subject`; refuses with rate_limited once the window's limit is passed. */
export function spend(deps: Deps, rule: RateRule, subject: string): void {
  const { within, retryAt } = count(deps, rule, subject);
  if (!within) throw new ApiError("rate_limited", { retryAfterSeconds: secondsUntil(retryAt, deps.clock.now()) });
}

function count(deps: Deps, rule: RateRule, subject: string): { within: boolean; retryAt: number } {
  const { limit, windowMs } = RATE_RULES[rule];
  const now = deps.clock.now();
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
  return { within: row.count <= limit, retryAt: windowStart + windowMs };
}

/** Drops windows that have ended. */
export function pruneRateCounters(deps: Deps): void {
  deps.db.run("DELETE FROM rate_counters WHERE window_start < ?1", deps.clock.now() - LONGEST_WINDOW_MS);
}
