// A paid rental that can't be made is refunded through Creem, once, without anyone asking.
//
// The order: its subscription ends first (so it can't renew and charge again while the refund goes
// through), then each payment for a period it never ran in is refunded. A refunded rental is never
// made again: a restart retries only failed rentals that weren't refunded (grants). Fixed, the
// person buys again. Creem's refund takes no idempotency key and refunds whole payments only, so the
// payments are chosen once and kept, each is read back before it's asked for, and one Creem said is
// on its way is never asked for again. A subscription that bills other sandboxes too isn't
// refunded here: the admin refunds its share by hand.
import { DAY, HOUR, MINUTE } from "./clock.ts";
import { CreemError, type CreemPayment } from "./creem.ts";
import type { Deps } from "./deps.ts";
import { endSubscriptionNow } from "./billing.ts";
import { raiseAlert } from "./spikes.ts";

/** The longest wait between two tries of a refund Creem wouldn't make (they start at 10 minutes). */
const RETRY_MAX = 6 * HOUR;
/** How soon Creem is asked again whether a refund on its way has gone through. */
const PENDING_CHECK = 10 * MINUTE;
/** How long a refund may be on its way at Creem before the admin is told. */
const PENDING_ALERT = DAY;

type Chosen = Record<string, { askedAt: number | null }>;

/** Every minute: each refund owed and due to be tried. */
export async function refundFailedRentals(deps: Deps): Promise<void> {
  const due = deps.db.all<{ sandbox_id: string }>(
    "SELECT sandbox_id FROM rentals WHERE refund = 'due' AND refund_retry_at <= ?1 ORDER BY failed_at", deps.clock.now());
  for (const { sandbox_id } of due) {
    try { await refundOne(deps, sandbox_id); }
    catch (error) { await triedAgainLater(deps, sandbox_id, error); }
  }
}

/** A period it ran in: it had joined, and was heard from in it. A rental that never joined ran in none. */
function ranIn(rental: { joined_at: number | null; heart_at: number | null }, payment: CreemPayment): boolean {
  if (rental.joined_at === null) return false;
  const start = payment.periodStart ?? -Infinity;
  const end = payment.periodEnd ?? Infinity;
  return rental.joined_at < end && (rental.heart_at ?? rental.joined_at) >= start;
}

async function refundOne(deps: Deps, sandboxId: string): Promise<void> {
  const rental = deps.db.get<{ subscription_id: string; joined_at: number | null; heart_at: number | null; refund_payments: string | null }>(
    `SELECT s.subscription_id, r.joined_at, r.heart_at, r.refund_payments FROM rentals r JOIN sandboxes s ON s.id = r.sandbox_id
     WHERE r.sandbox_id = ?1 AND r.refund = 'due'`, sandboxId);
  if (!rental) return;
  const now = deps.clock.now();
  // First its subscription ends, so that it can't renew while its refund goes through.
  let sub;
  try { sub = await endSubscriptionNow(deps, rental.subscription_id); }
  catch (error) {
    await triedAgainLater(deps, sandboxId, error, rental.subscription_id);
    return;
  }
  const listed = (await deps.creem.payments(sub.customerId)).filter((payment) => payment.subscriptionId === sub.id);
  // Chosen once: a retry or a restart refunds these, and never a payment made later.
  let chosen: Chosen;
  if (rental.refund_payments === null) {
    chosen = Object.fromEntries(listed
      .filter((payment) => payment.status === "pending" ||
        ((payment.status === "paid" || payment.status === "partialRefund") && payment.amountPaid > 0 && !ranIn(rental, payment)))
      .map((payment) => [payment.id, { askedAt: null }]));
    deps.db.run("UPDATE rentals SET refund_payments = ?2 WHERE sandbox_id = ?1", sandboxId, JSON.stringify(chosen));
  } else chosen = JSON.parse(rental.refund_payments) as Chosen;

  let refunded = 0;
  let waiting = false;
  for (const [id, state] of Object.entries(chosen)) {
    const payment = listed.find((one) => one.id === id);
    if (!payment) throw new Error(`payment ${id} isn't listed`);
    if (payment.status === "refunded") { refunded++; continue; }
    if (payment.status !== "paid" && payment.status !== "partialRefund") {
      // Charged back, voided, or still being paid: nothing (more) to refund for it.
      if (payment.status === "pending") waiting = true;
      continue;
    }
    // A pending payment may have had neither an amount nor dates when selected.
    if (ranIn(rental, payment)) continue;
    if (payment.amountPaid <= 0) throw new Error("Payment amount unconfirmed");
    if (state.askedAt !== null) {
      // Asked (on its way at Creem, or its answer lost): never asked for twice. The admin hears if
      // it isn't confirmed for too long.
      if (now - state.askedAt >= PENDING_ALERT) {
        await raiseAlert(deps, "refund_failed", "A refund is taking longer than a day",
          `Sandbox ${sandboxId}'s refund of payment ${id} was asked of Creem at ${new Date(state.askedAt).toISOString()} and isn't confirmed yet. Check it in Creem's dashboard, and refund it there if it isn't.`, DAY);
      }
      waiting = true;
      continue;
    }
    // Kept as asked before Creem is asked: an answer lost to a timeout or a 5xx may hide a refund
    // made, so only a plain no (failed, canceled, or a 4xx) lets it be asked again.
    const asked = (askedAt: number | null) => {
      chosen[id] = { askedAt };
      deps.db.run("UPDATE rentals SET refund_payments = ?2 WHERE sandbox_id = ?1", sandboxId, JSON.stringify(chosen));
    };
    asked(now);
    let status;
    try { status = await deps.creem.refund(id); }
    catch (error) {
      if (error instanceof CreemError && error.status >= 400 && error.status < 500) { asked(null); throw error; }
      console.error(`Rental ${sandboxId}: Creem's answer to refunding payment ${id} was lost (${why(error)}); it isn't asked again, its next reads confirm it`);
      await raiseAlert(deps, "refund_failed", "A refund's answer from Creem was lost",
        [`Sandbox ${sandboxId}'s refund of payment ${id} was asked of Creem, and its answer was lost: ${why(error)}.`,
          "It isn't asked again, so it can't be refunded twice: the next reads of Creem's payments confirm it, and its owner is told once they do.",
          "If Creem's dashboard shows the payment not refunded, refund it there."].join("\n\n"), 0);
      waiting = true;
      continue;
    }
    if (status === "succeeded") { refunded++; continue; }
    if (status === "failed" || status === "canceled") { asked(null); throw new RefundRefused(status); }
    waiting = true;
  }
  if (waiting) {
    deps.db.run("UPDATE rentals SET refund_retry_at = ?2 WHERE sandbox_id = ?1", sandboxId, now + PENDING_CHECK);
    return;
  }
  const outcome = refunded > 0 ? "done" : "nothing";
  deps.db.run("UPDATE rentals SET refund = ?2, refunded_at = ?3, refund_retry_at = 0 WHERE sandbox_id = ?1 AND refund = 'due'", sandboxId, outcome, now);
  console.warn(outcome === "done"
    ? `Rental ${sandboxId}: its payment${refunded === 1 ? " was" : "s were"} refunded (${refunded}), and its subscription ended`
    : `Rental ${sandboxId}: its subscription ended; nothing it paid was left to refund`);
  // Nothing refunded for a paid rental may be Creem's list lagging, or a payment read without its
  // amount: the admin checks it, told what was listed (it may really have paid nothing).
  if (outcome === "nothing") {
    await raiseAlert(deps, "refund_failed", "A sandbox that couldn't be made had nothing to refund",
      [`Sandbox ${sandboxId} couldn't be made and its subscription ended, but nothing was refunded: ${listedWords(listed)}.`,
        "If its owner paid (Creem's list may lag, or a payment read without its amount), refund it in Creem's dashboard. If nothing was paid, there's nothing to do."].join("\n\n"), 0);
  }
}

/** What Creem listed for the subscription, as counts by status (no amounts, ids or bodies). */
function listedWords(listed: CreemPayment[]): string {
  if (!listed.length) return "Creem listed no payments for its subscription";
  const counts = new Map<string, number>();
  for (const payment of listed) {
    const status = /^[A-Za-z_]{1,32}$/.test(payment.status) ? payment.status : "other";
    const key = (status === "paid" || status === "partialRefund") && payment.amountPaid <= 0 ? `${status} with no amount` : status;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return `Creem listed ${listed.length} payment${listed.length === 1 ? "" : "s"} for its subscription (${[...counts].map(([status, n]) => `${n} ${status}`).join(", ")})`;
}

class RefundRefused extends Error {
  readonly status: string;
  constructor(status: string) { super(`Creem answered ${status}`); this.status = status; }
}

/** What went wrong, for the log and the admin: a status or a kind, never a body or a key. */
function why(error: unknown): string {
  if (error instanceof RefundRefused) return `Creem's refund answered ${error.status}`;
  if (error instanceof CreemError) return `Creem answered HTTP ${error.status}`;
  if (error instanceof Error && error.name === "TimeoutError") return "Creem didn't answer in time";
  return "Creem couldn't be asked, or answered something unexpected";
}

/** Tried again later, waiting longer each time (10 minutes, doubling, at most 6 hours); the admin hears of it. */
async function triedAgainLater(deps: Deps, sandboxId: string, error: unknown, cancelId?: string): Promise<void> {
  const tries = (deps.db.get<{ refund_tries: number }>("SELECT refund_tries FROM rentals WHERE sandbox_id = ?1", sandboxId)?.refund_tries ?? 0) + 1;
  const wait = Math.min(RETRY_MAX, 10 * MINUTE * 2 ** Math.min(tries - 1, 10));
  deps.db.run("UPDATE rentals SET refund_tries = ?2, refund_retry_at = ?3 WHERE sandbox_id = ?1", sandboxId, tries, deps.clock.now() + wait);
  console.error(`Rental ${sandboxId}: its refund failed (${why(error)}), try ${tries}; trying again in ${Math.round(wait / MINUTE)} minutes`);
  if (cancelId) {
    await raiseAlert(deps, "refund_failed", "A sandbox subscription may still renew",
      `Sandbox ${sandboxId} couldn't be made. Check subscription ${cancelId} in Creem and cancel it immediately if it is still open. Kuvo will retry cancellation and check for payments to refund once cancellation is confirmed.`,
      tries === 1 ? 0 : HOUR);
    return;
  }
  await raiseAlert(deps, "refund_failed", "A refund for a sandbox that couldn't be made failed",
    [`Sandbox ${sandboxId} couldn't be made, and refunding it through Creem failed: ${why(error)} (try ${tries}).`,
      "It's tried again by itself, waiting longer each time (at most 6 hours). Its owner isn't told it's refunded until Creem confirms it.",
      "If it keeps failing, refund it in Creem's dashboard: the next try sees that, and stops."].join("\n\n"));
}
