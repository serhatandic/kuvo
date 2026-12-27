// The invoice dates of a failed renewal can already describe next month.
import { DAY } from "./clock.ts";
import type { CreemPayment, CreemStatus, CreemSubscription } from "./creem.ts";
import { EXPORT_DAYS } from "./plans.ts";

export const EXPORT_WINDOW = EXPORT_DAYS * DAY;
export const MAIN_HOLD = 7 * DAY;

// rentals.erase_requested. An intent blocks work, but the provider might
// never have received it. Only an accepted operation is irreversible.
export const ERASE = { requested: 1, accepted: 2 } as const;

export function ledger(payments: CreemPayment[], id: string) {
  let until: number | null = null, settled = false, uncertain = false;
  for (const p of payments) {
    if (p.subscriptionId !== id) continue;
    if (p.status === "refunded" || p.status === "chargedBack") settled = true;
    else if (p.status === "paid" || p.status === "partialRefund") {
      if (p.amountPaid <= 0 || p.periodStart === null || p.periodEnd === null || p.periodEnd <= p.periodStart) uncertain = true;
      else { until = Math.max(until ?? 0, p.periodEnd); settled = true; }
    } else if (p.status !== "declined" && p.status !== "void") uncertain = true;
  }
  return { until, complete: settled && !uncertain };
}

export function subscriptionTerm(sub: Pick<CreemSubscription, "periodStart" | "periodEnd" | "status">, previous: number | null, now: number, settled: number | null = null, reversed = false) {
  const dated = sub.periodEnd !== null && (sub.periodStart === null || sub.periodEnd > sub.periodStart);
  const active = sub.status === "active" && dated ? sub.periodEnd : null;
  const periodEnd = reversed ? Math.min(now, previous ?? now)
    : Math.max(previous ?? 0, settled ?? 0, active ?? 0) || null;
  const state = rentalTerm(sub.status, periodEnd, now);
  const renewed = !reversed && (periodEnd ?? 0) > (previous ?? 0);
  return { periodEnd, renewed, state: state === "ended" && sub.status === "scheduled_cancel" && !dated ? "checking" : state };
}

export function rentalTerm(status: CreemStatus | null, periodEnd: number | null, now: number, endsAt: number | null = null) {
  if (endsAt !== null && endsAt <= now) return "ended";
  if (periodEnd !== null && now < periodEnd) return "paid";
  if (status === "canceled" || status === "unpaid" || status === "paused" ||
      (status === "scheduled_cancel" && periodEnd !== null)) return "ended";
  return "checking";
}

type Disk = {
  paid: boolean; ended: boolean; machine: boolean; stopped: boolean; ready: boolean;
  offered: number | null; main: boolean;
};

// Only the billing queue can supply a clear read's start time. A clock
// crossing a boundary while a request is in flight proves nothing.
export function diskDecision(disk: Disk, now: number, clearRead: number | null = null) {
  if (disk.paid) return "work";
  if (!disk.ended) return "billing";
  if (!disk.machine) return "wait";
  if (disk.offered === null) return disk.stopped && disk.ready ? "offer" : "wait";
  const end = disk.offered + EXPORT_WINDOW;
  if (now < end) return "export";
  if (disk.main && now < end + MAIN_HOLD) return "main";
  if (now < end + DAY) return "quiet";
  return clearRead !== null && clearRead >= end + DAY ? "delete" : "check";
}
