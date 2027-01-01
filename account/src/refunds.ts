// A paid rental that can't be made is refunded through Creem, once, without anyone asking.
//
// The order: its subscription ends first (so it can't renew and charge again while the refund goes
// through), then each payment for a period it never ran in is refunded. A refunded rental is never
// made again: a restart retries only failed rentals that weren't refunded (grants). Fixed, the
// person buys again. Creem's refund takes no idempotency key and refunds whole payments only, so the
// payments are chosen once and kept, each is read back before it's asked for, and one Creem said is
// on its way is never asked for again. A subscription that bills other sandboxes too isn't
// refunded here: the admin refunds its share by hand.
//
// A second work licence paid for while the first ran is undone the same way (doubled_licences).
import { ledger } from "./rental-term.ts";
import { resolved, uncertain } from "./rental-checks.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import { CreemError, type CreemPayment } from "./creem.ts";
import type { Deps } from "./deps.ts";
import { endSubscriptionNow, licenceToUndo } from "./billing.ts";
import { licencePaidTwiceMail } from "./mail.ts";
import { post } from "./outbox.ts";
import { raiseAlert } from "./spikes.ts";

/** The longest wait between two tries of a refund Creem wouldn't make (they start at 10 minutes). */
const RETRY_MAX = 6 * HOUR;
/** How soon Creem is asked again whether a refund on its way has gone through. */
const PENDING_CHECK = 10 * MINUTE;
/** How long a refund may be on its way at Creem before the admin is told. */
const PENDING_ALERT = DAY;

type Chosen = Record<string, { askedAt: number | null }>;

/** What's owed a refund, and where how far it got is kept. */
interface Owed {
  /** As the log and the admin read it: "Sandbox sbx_…". */
  name: string;
  /** Why it's refunded, after its name, and what kind of thing that makes it. */
  because: string;
  what: string;
  subscriptionId: string;
  payments: string | null;
  tries: number;
  /** A payment for something it got: kept. */
  used(payment: CreemPayment): boolean;
  /** Its payments may not be listed yet: looked for again later. */
  waitForPayments?: boolean;
  rentalId?: string;
  savePayments(chosen: string): void;
  /** Its subscription has ended and there are payments to give back: told with their being chosen, so once. */
  begun?(): void;
  /** Tried again at `at`. `tries` counts the ones that failed. */
  later(at: number, tries: number): void;
  settled(outcome: "done" | "nothing", at: number): void;
}

/** Every minute: each refund owed and due to be tried. */
export async function refundFailedRentals(deps: Deps): Promise<void> {
  const due = deps.db.all<{ sandbox_id: string }>(
    "SELECT sandbox_id FROM rentals WHERE refund = 'due' AND refund_retry_at <= ?1 ORDER BY failed_at", deps.clock.now());
  for (const { sandbox_id: id } of due) {
    const rental = deps.db.get<{ subscription_id: string; joined_at: number | null; heart_at: number | null; refund_payments: string | null; refund_tries: number }>(
      `SELECT s.subscription_id, r.joined_at, r.heart_at, r.refund_payments, r.refund_tries FROM rentals r JOIN sandboxes s ON s.id = r.sandbox_id
       JOIN store_subscriptions b ON b.id=s.subscription_id WHERE r.sandbox_id = ?1 AND r.refund = 'due'`, id);
    if (rental) await refundOwed(deps, {
      name: `Sandbox ${id}`,
      because: "couldn't be made",
      what: "sandbox that couldn't be made",
      subscriptionId: rental.subscription_id,
      payments: rental.refund_payments,
      tries: rental.refund_tries,
      used: (payment) => ranIn(rental, payment),
      rentalId: id,
      savePayments: (chosen) => { deps.db.run("UPDATE rentals SET refund_payments = ?2 WHERE sandbox_id = ?1", id, chosen); },
      later: (at, tries) => { deps.db.run("UPDATE rentals SET refund_retry_at = ?2, refund_tries = ?3 WHERE sandbox_id = ?1", id, at, tries); },
      settled: (outcome, at) => {
        resolved(deps, id, "refund");
        deps.db.run("UPDATE rentals SET refund = ?2, refunded_at = ?3, refund_retry_at = 0 WHERE sandbox_id = ?1 AND refund = 'due'", id, outcome, at);
      },
    });
  }
}

/**
 * Every minute: a licence paid for twice. One of them ends (licenceToUndo), and all it charged goes back,
 * if Creem says that both run: the first may have ended without word of it yet.
 */
export async function undoDoubledLicences(deps: Deps): Promise<void> {
  for (const { id, since } of deps.db.all<{ id: string; since: number }>(
    "SELECT subscription_id AS id, created_at AS since FROM doubled_licences WHERE subscription_id IN (SELECT id FROM store_subscriptions) AND refund = 'check' AND refund_retry_at <= ?1 ORDER BY created_at, rowid", deps.clock.now())) {
    try {
      const undone = await licenceToUndo(deps, id, since);
      deps.db.transaction(() => {
        if (undone !== id) deps.db.run("DELETE FROM doubled_licences WHERE subscription_id = ?1", id);
        if (undone !== null) {
          deps.db.run("INSERT INTO doubled_licences (subscription_id, refund, created_at) VALUES (?1, 'due', ?2) ON CONFLICT (subscription_id) DO UPDATE SET refund = 'due', refund_retry_at = 0", undone, since);
        }
      });
    } catch (error) {
      deps.db.run("UPDATE doubled_licences SET refund_retry_at = ?2 WHERE subscription_id = ?1", id, deps.clock.now() + PENDING_CHECK);
      console.error(`which of licence ${id} and the one beside it to undo couldn't be read`, error);
    }
  }
  const due = deps.db.all<{ subscription_id: string; email: string; refund_payments: string | null; refund_tries: number; created_at: number }>(
    `SELECT d.subscription_id, a.email, d.refund_payments, d.refund_tries, d.created_at FROM doubled_licences d
     JOIN store_subscriptions s ON s.id = d.subscription_id JOIN accounts a ON a.id = s.account_id
     WHERE d.refund = 'due' AND d.refund_retry_at <= ?1 ORDER BY d.created_at`, deps.clock.now());
  for (const { subscription_id: id, email, refund_payments, refund_tries, created_at } of due) {
    await refundOwed(deps, {
      name: `Work licence ${id}`,
      because: "was paid for while its account already had one",
      what: "work licence paid for twice",
      subscriptionId: id,
      payments: refund_payments,
      tries: refund_tries,
      // (A period that was over before the second came was paid for once.)
      used: (payment) => payment.periodEnd !== null && payment.periodEnd <= created_at,
      waitForPayments: deps.clock.now() - created_at < DAY,
      savePayments: (chosen) => { deps.db.run("UPDATE doubled_licences SET refund_payments = ?2 WHERE subscription_id = ?1", id, chosen); },
      begun: () => post(deps, `kuvo-licence-twice-${id}`, licencePaidTwiceMail(email)),
      later: (at, tries) => { deps.db.run("UPDATE doubled_licences SET refund_retry_at = ?2, refund_tries = ?3 WHERE subscription_id = ?1", id, at, tries); },
      settled: (outcome) => { deps.db.run("UPDATE doubled_licences SET refund = ?2, refund_retry_at = 0 WHERE subscription_id = ?1", id, outcome); },
    });
  }
}

async function refundOwed(deps: Deps, owed: Owed): Promise<void> {
  try { await refundOne(deps, owed); }
  catch (error) { await triedAgainLater(deps, owed, error); }
}

/** A period it ran in: it had joined, and was heard from in it. A rental that never joined ran in none. */
function ranIn(rental: { joined_at: number | null; heart_at: number | null }, payment: CreemPayment): boolean {
  if (rental.joined_at === null) return false;
  const start = payment.periodStart ?? -Infinity;
  const end = payment.periodEnd ?? Infinity;
  return rental.joined_at < end && (rental.heart_at ?? rental.joined_at) >= start;
}

async function refundOne(deps: Deps, owed: Owed): Promise<void> {
  const now = deps.clock.now();
  // First its subscription ends, so that it can't renew while its refund goes through.
  let sub;
  try { sub = await endSubscriptionNow(deps, owed.subscriptionId); }
  catch (error) {
    await triedAgainLater(deps, owed, error, true);
    return;
  }
  const listed = (await deps.creem.payments(sub.customerId)).filter((payment) => payment.subscriptionId === sub.id);
  // Chosen once: a retry or a restart refunds these, and never a payment made later.
  let chosen: Chosen;
  if (owed.payments === null) {
    // A decline, a pending attempt or a charge without an amount can be
    // visible before the settled charge. Do not freeze a partial selection.
    if (owed.rentalId) {
      const eligible = listed.filter(p => !owed.used(p));
      if (!ledger(eligible, sub.id).complete || eligible.some(p => p.status === "chargedBack")) {
        owed.later(uncertain(deps, owed.rentalId, "refund", "a settled charge"), owed.tries);
        return;
      }
      resolved(deps, owed.rentalId, "refund");
    }
    chosen = Object.fromEntries(listed
      .filter((payment) => payment.status === "pending" || (owed.rentalId && payment.status === "refunded") ||
        ((payment.status === "paid" || payment.status === "partialRefund") && payment.amountPaid > 0 && !owed.used(payment)))
      .map((payment) => [payment.id, { askedAt: null }]));
    if (owed.waitForPayments && !Object.keys(chosen).length) {
      owed.later(now + PENDING_CHECK, owed.tries);
      return;
    }
    deps.db.transaction(() => {
      owed.savePayments(JSON.stringify(chosen));
      if (Object.keys(chosen).length) owed.begun?.();
    });
  } else chosen = JSON.parse(owed.payments) as Chosen;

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
    if (owed.used(payment)) continue;
    if (payment.amountPaid <= 0) throw new Error("Payment amount unconfirmed");
    if (state.askedAt !== null) {
      // Asked (on its way at Creem, or its answer lost): never asked for twice. The admin hears if
      // it isn't confirmed for too long.
      if (now - state.askedAt >= PENDING_ALERT) {
        raiseAlert(deps, "refund_failed", "A refund is taking longer than a day",
          `${owed.name}: the refund of payment ${id} was asked of Creem at ${new Date(state.askedAt).toISOString()} and isn't confirmed yet. Check it in Creem's dashboard, and refund it there if it isn't.`, DAY);
      }
      waiting = true;
      continue;
    }
    // Kept as asked before Creem is asked: an answer lost to a timeout or a 5xx may hide a refund
    // made, so only a plain no (failed, canceled, or a 4xx) lets it be asked again.
    const asked = (askedAt: number | null) => {
      chosen[id] = { askedAt };
      owed.savePayments(JSON.stringify(chosen));
    };
    asked(now);
    let status;
    try { status = await deps.creem.refund(id); }
    catch (error) {
      if (error instanceof CreemError && error.status >= 400 && error.status < 500) { asked(null); throw error; }
      console.error(`${owed.name}: Creem's answer to refunding payment ${id} was lost (${why(error)}); it isn't asked again, its next reads confirm it`);
      raiseAlert(deps, "refund_failed", "A refund's answer from Creem was lost",
        [`${owed.name}: the refund of payment ${id} was asked of Creem, and its answer was lost: ${why(error)}.`,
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
    owed.later(now + PENDING_CHECK, owed.tries);
    return;
  }
  const outcome = refunded > 0 ? "done" : "nothing";
  owed.settled(outcome, now);
  console.warn(outcome === "done"
    ? `${owed.name}: its payment${refunded === 1 ? " was" : "s were"} refunded (${refunded}), and its subscription ended`
    : `${owed.name}: its subscription ended; nothing it paid was left to refund`);
  // Nothing refunded for something paid may be Creem's list lagging, or a payment read without its
  // amount: the admin checks it, told what was listed (it may really have paid nothing).
  if (outcome === "nothing") {
    raiseAlert(deps, "refund_failed", `A ${owed.what} had nothing to refund`,
      [`${owed.name} ${owed.because} and its subscription ended, but nothing was refunded: ${listedWords(listed)}.`,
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
async function triedAgainLater(deps: Deps, owed: Owed, error: unknown, stillBilled = false): Promise<void> {
  const tries = owed.tries + 1;
  const wait = Math.min(RETRY_MAX, 10 * MINUTE * 2 ** Math.min(tries - 1, 10));
  owed.later(deps.clock.now() + wait, tries);
  console.error(`${owed.name}: its refund failed (${why(error)}), try ${tries}; trying again in ${Math.round(wait / MINUTE)} minutes`);
  if (stillBilled) {
    raiseAlert(deps, "refund_failed", "A subscription that's over may still renew",
      `${owed.name} ${owed.because}. Check subscription ${owed.subscriptionId} in Creem and cancel it immediately if it is still open. Kuvo will retry cancellation and check for payments to refund once cancellation is confirmed.`,
      tries === 1 ? 0 : HOUR);
    return;
  }
  raiseAlert(deps, "refund_failed", `A refund for a ${owed.what} failed`,
    [`${owed.name} ${owed.because}, and refunding it through Creem failed: ${why(error)} (try ${tries}).`,
      "It's tried again by itself, waiting longer each time (at most 6 hours). Its owner isn't told it's refunded until Creem confirms it.",
      "If it keeps failing, refund it in Creem's dashboard: the next try sees that, and stops."].join("\n\n"));
}
