// Fixed-window limits kept in D1. Subjects (emails, IPs) are stored only as HMACs.

import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil } from "./errors.ts";

const FIFTEEN_MINUTES = 15 * 60_000;

export const RATE_RULES = {
  signin_start_email: { limit: 5, windowMs: FIFTEEN_MINUTES },
  signin_start_ip: { limit: 20, windowMs: FIFTEEN_MINUTES },
  signin_check_ip: { limit: 30, windowMs: FIFTEEN_MINUTES },
  waitlist_join_ip: { limit: 10, windowMs: FIFTEEN_MINUTES },
} as const;

export type RateRule = keyof typeof RATE_RULES;

const LONGEST_WINDOW_MS = Math.max(...Object.values(RATE_RULES).map((r) => r.windowMs));

/** Counts one use against `rule` for `subject`; refuses with rate_limited once the window's limit is passed. */
export async function spend(deps: Deps, rule: RateRule, subject: string): Promise<void> {
  const { limit, windowMs } = RATE_RULES[rule];
  const now = deps.clock.now();
  const windowStart = now - (now % windowMs);
  const row = await deps.db
    .prepare(
      `INSERT INTO rate_counters (rule, subject, window_start, count) VALUES (?1, ?2, ?3, 1)
       ON CONFLICT (rule, subject, window_start) DO UPDATE SET count = count + 1
       RETURNING count`,
    )
    .bind(rule, await deps.hasher.hmac("rate", `${rule}:${subject}`), windowStart)
    .first<{ count: number }>();
  if (!row) throw new Error("rate counter upsert returned nothing");
  if (row.count > limit) {
    throw new ApiError("rate_limited", { retryAfterSeconds: secondsUntil(windowStart + windowMs, now) });
  }
}

/** Drops windows that have ended. */
export async function pruneRateCounters(deps: Deps): Promise<void> {
  await deps.db
    .prepare("DELETE FROM rate_counters WHERE window_start < ?1")
    .bind(deps.clock.now() - LONGEST_WINDOW_MS)
    .run();
}
