// Pauses stop all new sales while any is open, so they're kept for what threatens every sale: the
// admin's switch and a run of disputes. A provider's own trouble (its alarms, or the admin's switch
// for that provider) pauses only that provider: new rentals go to another, and sales pause only
// when none is left. Only the admin ends either. Spikes from one place don't pause anything: they
// flag that place (spikes.ts).

import { iso, isoOrNull } from "./clock.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import type { ProviderPauseKind } from "./providers.ts";
import { notifyWaitlist } from "./waitlist.ts";

export type PauseKind = "admin" | "disputes";

export interface PauseView {
  id: string;
  kind: PauseKind;
  reason: string;
  startedAt: string;
  endedAt: string | null;
}

export interface ProviderPauseView {
  id: string;
  provider: string;
  kind: ProviderPauseKind;
  reason: string;
  startedAt: string;
  endedAt: string | null;
}

/** Opens a pause. An automatic kind that is already open isn't opened twice; true if this opened one. */
export function openPause(deps: Deps, kind: PauseKind, reason: string): boolean {
  const opened =
    deps.db.run(
      "INSERT OR IGNORE INTO pauses (id, kind, reason, started_at) VALUES (?1, ?2, ?3, ?4)",
      randomId("pau"),
      kind,
      reason,
      deps.clock.now(),
    ) > 0;
  if (opened && kind !== "admin") console.warn(`sales paused automatically (${kind}): ${reason}`);
  return opened;
}

/** Pauses one provider. An automatic kind already open for it isn't opened twice; true if this opened one. */
export function openProviderPause(deps: Deps, provider: string, kind: ProviderPauseKind, reason: string): boolean {
  const opened =
    deps.db.run(
      "INSERT OR IGNORE INTO provider_pauses (id, provider, kind, reason, started_at) VALUES (?1, ?2, ?3, ?4, ?5)",
      randomId("pau"),
      provider,
      kind,
      reason,
      deps.clock.now(),
    ) > 0;
  if (opened && kind !== "admin") console.warn(`provider ${provider} paused automatically (${kind}): ${reason}`);
  return opened;
}

/** Ends a sales pause or a provider's pause, by its id. */
export async function endPause(deps: Deps, pauseId: string): Promise<void> {
  const now = deps.clock.now();
  const ended =
    deps.db.run("UPDATE pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", now, pauseId) +
    deps.db.run("UPDATE provider_pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", now, pauseId);
  if (ended === 0) {
    const exists = deps.db.get("SELECT 1 FROM pauses WHERE id = ?1 UNION ALL SELECT 1 FROM provider_pauses WHERE id = ?1", pauseId);
    throw new ApiError(exists ? "pause_ended" : "not_found");
  }
  // With the last pause gone, the people waiting may fit again.
  await notifyWaitlist(deps);
}

export function listPauses(deps: Deps, limit = 50): PauseView[] {
  return deps.db
    .all<{ id: string; kind: PauseKind; reason: string; started_at: number; ended_at: number | null }>(
      `SELECT id, kind, reason, started_at, ended_at FROM pauses
       ORDER BY ended_at IS NOT NULL, started_at DESC LIMIT ?1`,
      limit,
    )
    .map((r) => ({ id: r.id, kind: r.kind, reason: r.reason, startedAt: iso(r.started_at), endedAt: isoOrNull(r.ended_at) }));
}

export function listProviderPauses(deps: Deps, limit = 50): ProviderPauseView[] {
  return deps.db
    .all<{ id: string; provider: string; kind: ProviderPauseKind; reason: string; started_at: number; ended_at: number | null }>(
      `SELECT id, provider, kind, reason, started_at, ended_at FROM provider_pauses
       ORDER BY ended_at IS NOT NULL, started_at DESC LIMIT ?1`,
      limit,
    )
    .map((r) => ({ id: r.id, provider: r.provider, kind: r.kind, reason: r.reason, startedAt: iso(r.started_at), endedAt: isoOrNull(r.ended_at) }));
}

/** Every minute: each provider's alarms pause that provider. One that can't be asked is paused as unreachable. */
export async function checkProviderAlarms(deps: Deps): Promise<void> {
  for (const provider of deps.providers.all()) {
    let alarms;
    try { alarms = await provider.alarms(); }
    catch { alarms = [{ kind: "unreachable" as const, reason: "Its limits could not be checked" }]; }
    for (const alarm of alarms) openProviderPause(deps, provider.id, alarm.kind, alarm.reason);
  }
}
