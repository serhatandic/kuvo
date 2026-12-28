import { DAY, HOUR, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { raiseAlert } from "./spikes.ts";

type Task = "disk" | "refund";
export const REVIEW_AFTER = 14 * DAY;

export function nextCheck(now: number, since: number, attempts: number) {
  const next = now + Math.min(6 * HOUR, MINUTE * 2 ** Math.min(9, attempts));
  return now < since + REVIEW_AFTER ? Math.min(next, since + REVIEW_AFTER) : next;
}

// A change of symptom or a restart must not reset the age of the uncertainty.
export function uncertain(deps: Deps, id: string, task: Task, reason: string) {
  const now = deps.clock.now();
  const old = deps.db.get<{since: number; attempts: number}>(
    "SELECT since,attempts FROM rental_checks WHERE sandbox_id=? AND task=?", id, task);
  const next = nextCheck(now, old?.since ?? now, old?.attempts ?? 0);
  deps.db.run(`INSERT INTO rental_checks(sandbox_id,task,reason,since,next_at,attempts) VALUES(?,?,?,?,?,1)
    ON CONFLICT(sandbox_id,task) DO UPDATE SET reason=excluded.reason,next_at=excluded.next_at,attempts=attempts+1`,
    id, task, reason, now, next);
  return next;
}

export function resolved(deps: Deps, id: string, task: Task) {
  deps.db.run("DELETE FROM rental_checks WHERE sandbox_id=? AND task=?", id, task);
}

export function alertOverdue(deps: Deps) {
  for (const {sandbox_id: id, task, reason} of deps.db.all<{sandbox_id:string; task:Task; reason:string}>(
    "SELECT sandbox_id,task,reason FROM rental_checks WHERE alerted=0 AND since<=?", deps.clock.now() - REVIEW_AFTER)) {
    deps.db.transaction(() => {
      if (!deps.db.run("UPDATE rental_checks SET alerted=1 WHERE sandbox_id=? AND task=? AND alerted=0", id, task)) return;
      raiseAlert(deps, "refund_failed", `A sandbox ${task} check has been waiting 14 days`,
        `Sandbox ${id} is waiting for ${reason}. Check billing and storage. Kuvo will keep trying.`, 0);
    });
  }
}
