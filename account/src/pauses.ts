// Pauses stop all new sales while any is open, so they're kept for what threatens every sale: the
// admin's switch, a run of disputes, and (from slice 4) boat's alarms. Only the admin ends one.
// Spikes from one place don't pause anything: they flag that place (spikes.ts).

import type { BoatAlarmKind } from "./boat.ts";
import { iso, isoOrNull } from "./clock.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { notifyWaitlist } from "./waitlist.ts";

export type PauseKind = "admin" | "disputes" | BoatAlarmKind;

export interface PauseView {
  id: string;
  kind: PauseKind;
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

export async function endPause(deps: Deps, pauseId: string): Promise<void> {
  const ended = deps.db.run("UPDATE pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", deps.clock.now(), pauseId);
  if (ended === 0) {
    const exists = deps.db.get("SELECT 1 FROM pauses WHERE id = ?1", pauseId);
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

/** Every minute: boat's alarms (none until slice 4) open their pauses. */
export async function checkBoatAlarms(deps: Deps): Promise<void> {
  for (const alarm of await deps.boat.alarms()) openPause(deps, alarm.kind, alarm.reason);
}
