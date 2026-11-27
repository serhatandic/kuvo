// Pauses stop new sales while any is open. The admin opens and ends them; the spike rules and
// (from slice 4) boat's alarms open them on their own, and only the admin ends those.

import type { BoatAlarmKind } from "./boat.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { notifyWaitlist } from "./waitlist.ts";

export type SpikeKind = "signup_spike" | "checkout_spike" | "ip_spike";
export type PauseKind = "admin" | SpikeKind | BoatAlarmKind;

const HOUR = 60 * 60_000;

/** The spike rules from the design: more than 20 new accounts or 10 checkouts an hour, or 3+ accounts from one IP in a day. */
export const SPIKE_RULES = {
  newAccountsPerHourAbove: 20,
  checkoutsPerHourAbove: 10,
  accountsFromOneIpPerDay: 3,
} as const;

export interface PauseView {
  id: string;
  kind: PauseKind;
  reason: string;
  startedAt: string;
  endedAt: string | null;
}

/** Opens a pause. An automatic kind that is already open isn't opened twice. */
export async function openPause(deps: Deps, kind: PauseKind, reason: string): Promise<void> {
  const inserted = await deps.db
    .prepare("INSERT OR IGNORE INTO pauses (id, kind, reason, started_at) VALUES (?1, ?2, ?3, ?4) RETURNING id")
    .bind(randomId("pau"), kind, reason, deps.clock.now())
    .first();
  if (inserted && kind !== "admin") console.warn(`sales paused automatically (${kind}): ${reason}`);
}

export async function endPause(deps: Deps, pauseId: string): Promise<void> {
  const ended = await deps.db
    .prepare("UPDATE pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL RETURNING id")
    .bind(deps.clock.now(), pauseId)
    .first();
  if (!ended) {
    const exists = await deps.db.prepare("SELECT 1 FROM pauses WHERE id = ?1").bind(pauseId).first();
    throw new ApiError(exists ? "pause_ended" : "not_found");
  }
  // With the last pause gone, the people waiting may fit again.
  await notifyWaitlist(deps);
}

export async function listPauses(deps: Deps, limit = 50): Promise<PauseView[]> {
  const { results } = await deps.db
    .prepare(
      `SELECT id, kind, reason, started_at, ended_at FROM pauses
       ORDER BY ended_at IS NOT NULL, started_at DESC LIMIT ?1`,
    )
    .bind(limit)
    .all<{ id: string; kind: PauseKind; reason: string; started_at: number; ended_at: number | null }>();
  return results.map((r) => ({
    id: r.id,
    kind: r.kind,
    reason: r.reason,
    startedAt: new Date(r.started_at).toISOString(),
    endedAt: r.ended_at === null ? null : new Date(r.ended_at).toISOString(),
  }));
}

async function count(deps: Deps, sql: string, ...params: unknown[]): Promise<number> {
  const row = await deps.db.prepare(sql).bind(...params).first<{ n: number }>();
  return row?.n ?? 0;
}

/** After a new account: too many new accounts this hour, or from one IP today. */
export async function checkSignupSpikes(deps: Deps, ipHash: string): Promise<void> {
  const now = deps.clock.now();
  const lastHour = await count(deps, "SELECT COUNT(*) AS n FROM accounts WHERE created_at > ?1", now - HOUR);
  if (lastHour > SPIKE_RULES.newAccountsPerHourAbove) {
    await openPause(deps, "signup_spike", `${lastHour} new accounts in an hour`);
  }
  const fromIp = await count(
    deps,
    "SELECT COUNT(*) AS n FROM signup_sources WHERE ip_hash = ?1 AND created_at > ?2",
    ipHash,
    now - 24 * HOUR,
  );
  if (fromIp >= SPIKE_RULES.accountsFromOneIpPerDay) {
    await openPause(deps, "ip_spike", `${fromIp} accounts from one IP in a day`);
  }
}

/** After a hold (each hold starts a checkout): too many checkouts this hour. */
export async function checkCheckoutSpike(deps: Deps): Promise<void> {
  const lastHour = await count(deps, "SELECT COUNT(*) AS n FROM holds WHERE created_at > ?1", deps.clock.now() - HOUR);
  if (lastHour > SPIKE_RULES.checkoutsPerHourAbove) {
    await openPause(deps, "checkout_spike", `${lastHour} checkouts in an hour`);
  }
}

/** Every minute: boat's alarms (none until slice 4) open their pauses. */
export async function checkBoatAlarms(deps: Deps): Promise<void> {
  for (const alarm of await deps.boat.alarms()) await openPause(deps, alarm.kind, alarm.reason);
}
