// For sandboxes period_end is the last paid boundary. A collection attempt
// can advance the invoice's dates without buying another minute of compute.
import type { CreemStatus, CreemSubscription } from "./creem.ts";

export function subscriptionTerm(sub: CreemSubscription, previous: number | null, now: number) {
  const paid = sub.status === "active" || sub.status === "scheduled_cancel";
  const dated = sub.periodEnd !== null && (sub.periodStart === null || sub.periodEnd > sub.periodStart);
  const periodEnd = paid && dated ? sub.periodEnd : previous;
  // A missing cancellation date can neither shorten a known period nor
  // prove that it has ended. Require a positive read to revive an ended plan.
  const state = rentalTerm(sub.status, sub.status === "scheduled_cancel" && !dated ? null : periodEnd, now);
  return { periodEnd, state, confirmed: paid && dated && state === "paid" };
}

/** Only a fresh final answer may end the plan. Checking stops work without
 * starting an export clock. An individual cancellation caps a shared plan. */
export function rentalTerm(status: CreemStatus | null, periodEnd: number | null, now: number, endsAt: number | null = null) {
  if (endsAt !== null && endsAt <= now) return "ended";
  if (status === "canceled" || status === "unpaid" || status === "paused") return "ended";
  if (periodEnd === null || status === null || status === "trialing") return "checking";
  if (periodEnd > now) return "paid";
  return status === "scheduled_cancel" ? "ended" : "checking";
}
