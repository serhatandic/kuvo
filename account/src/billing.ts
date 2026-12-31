// Payments through Creem: checkouts, webhooks, the subscriptions they keep current, plan changes,
// cancelling, the portal and the work licence.
//
// A webhook is only a nudge. Its signature is checked and a repeated event id is ignored, but what
// it says is never acted on: the subscription is read back from Creem's API, and that state is
// applied (applySubscription). The minute job reads back any subscription whose period ended
// without word, so a lost webhook only delays things.

import { addressGroup } from "../../relay/src/address.ts";
import { promisedMode, salesAudience, salesOpen } from "./owner-settings.ts";
import { customerColumn } from "./payment-store.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import { productFor, productId } from "./config.ts";
import { CreemError, signatureValid, type CreemStatus, type CreemSubscription } from "./creem.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, type ErrorCode } from "./errors.ts";
import { paymentFailedMail, planEndedMail } from "./mail.ts";
import { EXPORT_DAYS, PLAN_IDS, PLANS, WITH_LICENCE, WITH_LICENCE_NEXT, type Billing, type PlanId, type Product } from "./plans.ts";
import { spend } from "./rate-limits.ts";
import { asksHeard } from "./heard.ts";
import { CHECKOUT_WAIT, createHold, endSandbox, licenceOnSale, planFits, recordSale, renewingSandboxes, reservationOf, resumable, salesState, upgradeRoom, type HoldView, type ReservationView } from "./sales.ts";
import { requireActiveSession, type Signedin } from "./sessions.ts";
import { cancelGrantedSandbox, cancelGrantedSubscription, grantStands, isGranted, takeGrant } from "./grants.ts";
import { resolved } from "./rental-checks.ts";
import { ERASE, ledger, subscriptionTerm, rentalTerm } from "./rental-term.ts";
import { EXPORT_WINDOW, MAIN_HOLD, SLOW_AFTER } from "./rentals.ts";
import { afterCheckout, afterDispute, raiseAlert } from "./spikes.ts";
import { post } from "./outbox.ts";
import { leaveWaitlist, notifyWaitlist } from "./waitlist.ts";

type Kind = Product["kind"];

/**
 * What follows a change, done once its transaction has committed. A crash in between loses it, so only
 * what a later round finds out by itself is one: mail is written down in the transaction (post).
 */
type Effect =
  | { kind: "payment_link"; accountId: string; plan: PlanId | null; key: string }
  | { kind: "stop_licence_renewal"; subscriptionId: string }
  | { kind: "room_freed" }
  | { kind: "licence_active" }
  | { kind: "end_unmatched"; subscriptionId: string }
  | { kind: "end_disputed"; subscriptionId: string; again?: boolean };

// ---------------------------------------------------------------------------------------------
// Checkouts

function ipHashOf(deps: Deps, ip: string): string {
  return deps.hasher.hmac("ip", addressGroup(ip));
}

function recordCheckout(
  deps: Deps,
  row: { requestId: string; creemCheckoutId: string; url?: string; accountId: string; kind: Kind; holdId: string | null; plan: PlanId | null; billing: Billing; ipHash: string },
): void {
  deps.db.run(
    `INSERT INTO checkouts (request_id, creem_checkout_id, account_id, kind, hold_id, plan, billing, ip_hash, created_at, url, creem_mode)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)`,
    row.requestId,
    row.creemCheckoutId,
    row.accountId,
    row.kind,
    row.holdId,
    row.plan,
    row.billing,
    row.ipHash,
    deps.clock.now(),
    row.url ?? null,
    deps.config.creem.mode,
  );
}

export interface SandboxCheckout extends HoldView {
  checkoutUrl: string;
  /** `paid` already: a granted plan, with no checkout to finish. */
  state?: "paid";
  /** Its spot while it's being paid. */
  reservation?: ReservationView;
}

/**
 * Holds the plan's units for a few minutes (or, by RESERVATION's rule, not at all) and opens a Creem
 * checkout for them, the hold's id as its request_id.
 * `resubscribe` names the account's ended sandbox to bring back instead of making a new one.
 */
export async function startSandboxCheckout(deps: Deps, who: Signedin, plan: PlanId, billing: Billing, ip: string, rentalSetup: string | null = null,
  resubscribe: string | null = null, quantity = 1): Promise<SandboxCheckout> {
  const resumes = resubscribe === null ? null : resumable(deps, who.accountId, resubscribe, plan);
  // The admin's grant comes first: no checkout, the sandboxes are made (or one comes back) at once.
  const granted = takeGrant(deps, who, plan, billing, rentalSetup, resumes, quantity);
  if (granted) return granted;
  // Only a grant covering the whole request can bypass the paid sales switch.
  if (!salesOpen(deps, "rentals", who.accountId)) throw new ApiError("sales_paused");
  spend(deps, "sandbox_checkout_account", who.accountId, "too_many_holds");
  const ipHash = ipHashOf(deps, ip);
  const hold = createHold(deps, who, plan, billing, ipHash, rentalSetup, null, resumes, quantity);
  let checkout: { id: string; url: string };
  try {
    checkout = await deps.creem.createCheckout({
      productId: productId(deps.config, { kind: "sandbox", plan, billing }),
      requestId: hold.id,
      email: who.email,
      successUrl: deps.config.creem.successUrl,
      // Several of one plan: one subscription billing the price that many times.
      ...(quantity > 1 ? { units: quantity } : {}),
      metadata: { kuvoRequestId: hold.id, kuvoHoldId: hold.id, kuvoAccountId: who.accountId },
    });
  } catch (error) {
    // No checkout, so no hold: its units go back at once.
    deps.db.run("UPDATE holds SET state = 'released', ended_at = ?2 WHERE id = ?1 AND state = 'open'", hold.id, deps.clock.now());
    console.error("Creem checkout failed", error);
    notifyWaitlist(deps);
    throw new ApiError("payments_unavailable");
  }
  recordCheckout(deps, {
    requestId: hold.id,
    creemCheckoutId: checkout.id,
    accountId: who.accountId,
    kind: "sandbox",
    holdId: hold.id,
    plan,
    billing,
    ipHash,
  });
  await afterCheckout(deps, ipHash);
  if (!salesOpen(deps, "rentals", who.accountId)) throw new ApiError("sales_paused");
  deps.db.run("UPDATE holds SET offered_in = ?2 WHERE id = ?1", hold.id, deps.config.creem.mode);
  // Said last: opening the checkout took some of its time.
  const reservation = reservationOf(deps, deps.db.get<HoldRow>(HOLD_ROW, hold.id, who.accountId)!);
  return { ...hold, checkoutUrl: checkout.url, reservation };
}

/**
 * Opens a Creem checkout for the work licence. Refused while the account already has one (bought or with
 * its plan). One that's still open is given out again: two could both be paid.
 */
export async function startLicenceCheckout(deps: Deps, who: Signedin, billing: Billing, ip: string): Promise<{ requestId: string; checkoutUrl: string }> {
  return oneAtATime(deps, `licence of ${who.accountId}`, async () => {
    const ipHash = ipHashOf(deps, ip);
    if (deps.db.get("SELECT 1 FROM accounts WHERE id = ?1 AND blocked_at IS NOT NULL", who.accountId)) throw new ApiError("account_blocked");
    if (!licenceOnSale(deps, who.accountId)) throw new ApiError("sales_paused");
    if (licenceStatus(deps, who.accountId).active) throw new ApiError("licence_active");
    // (Finding the open one asks Creem too.)
    spend(deps, "licence_checkout_ask_account", who.accountId);
    const open = await openLicenceCheckout(deps, who.accountId, billing);
    if (licenceStatus(deps, who.accountId).active) throw new ApiError("licence_active");
    if (!licenceOnSale(deps, who.accountId)) throw new ApiError("sales_paused");
    if (open) return open;
    spend(deps, "licence_checkout_account", who.accountId);
    const requestId = randomId("lco");
    let checkout: { id: string; url: string };
    try {
      checkout = await deps.creem.createCheckout({
        productId: productId(deps.config, { kind: "licence", billing }),
        requestId,
        email: who.email,
        successUrl: deps.config.creem.successUrl,
        metadata: { kuvoRequestId: requestId, kuvoAccountId: who.accountId },
      });
    } catch (error) {
      console.error("Creem checkout failed", error);
      throw new ApiError("payments_unavailable");
    }
    recordCheckout(deps, { requestId, creemCheckoutId: checkout.id, url: checkout.url, accountId: who.accountId, kind: "licence", holdId: null, plan: null, billing, ipHash });
    await afterCheckout(deps, ipHash);
    if (!licenceOnSale(deps, who.accountId)) throw new ApiError("sales_paused");
    return { requestId, checkoutUrl: checkout.url };
  });
}

/**
 * The account's licence checkout for `billing` that can still be paid, as Creem says, if it has one. One
 * found paid already, whose webhook hasn't come yet, is applied on the way.
 */
async function openLicenceCheckout(deps: Deps, accountId: string, billing: Billing): Promise<{ requestId: string; checkoutUrl: string } | null> {
  const rows = deps.db.all<{ request_id: string; creem_checkout_id: string; billing: Billing; url: string }>(
    `SELECT request_id, creem_checkout_id, billing, url FROM store_checkouts c WHERE account_id = ?1 AND kind = 'licence' AND url IS NOT NULL AND created_at > ?2
     AND NOT EXISTS (SELECT 1 FROM subscriptions s WHERE s.request_id = c.request_id) ORDER BY created_at DESC, rowid DESC LIMIT 5`,
    accountId, deps.clock.now() - CHECKOUT_WAIT);
  let open: { requestId: string; checkoutUrl: string } | null = null;
  try {
    for (const row of rows) {
      const checkout = await readLicenceCheckout(deps, row);
      if (checkout.status === "completed") return null;
      if (!open && row.billing === billing && (checkout.status === "pending" || checkout.status === "processing")) open = { requestId: row.request_id, checkoutUrl: row.url };
    }
  } catch (error) {
    console.error("reading back an open licence checkout failed", error);
  }
  // It's waited for from now.
  if (open) deps.db.run("UPDATE checkouts SET created_at = ?2 WHERE request_id = ?1", open.requestId, deps.clock.now());
  return open;
}

interface LicenceOrder { request_id: string; creem_checkout_id: string; billing: Billing }

/** A checkout can complete without a webhook. Read both objects in the same
 * store and follow the normal subscription queue and duplicate-payment rules. */
async function readLicenceCheckout(deps: Deps, row: LicenceOrder) {
  const checkout = await deps.creem.checkout(row.creem_checkout_id);
  if (checkout.id !== row.creem_checkout_id || checkout.requestId !== row.request_id ||
      checkout.productId !== productId(deps.config, { kind: "licence", billing: row.billing })) {
    throw new Error("Licence checkout mismatch");
  }
  if (checkout.status === "completed") {
    const id = checkout.subscriptionId;
    if (!id) throw new Error("Missing licence subscription");
    await inTurn(deps, id, async apply => {
      const sub = await deps.creem.subscription(id);
      // A known subscription can since have switched between monthly and yearly.
      const known = deps.db.get<{ request_id: string }>("SELECT request_id FROM subscriptions WHERE id=?", id);
      if (sub.id !== id || sub.customerId !== checkout.customerId ||
          (known ? known.request_id !== row.request_id : sub.productId !== checkout.productId) ||
          (sub.metadata.kuvoRequestId !== undefined && sub.metadata.kuvoRequestId !== row.request_id)) {
        throw new Error("Licence subscription mismatch");
      }
      apply(sub, row.request_id);
      if (!deps.db.get("SELECT 1 FROM store_subscriptions WHERE id=? AND request_id=?", id, row.request_id))
        throw new Error("Licence could not be matched");
    });
  }
  return checkout;
}

/** Admin recovery even after the app stopped waiting and new sales closed.
 * The input is our request id. Never take a customer, price or status on trust. */
export async function recheckLicence(deps: Deps, request: string): Promise<{ state: CheckoutState }> {
  const row = deps.db.get<LicenceOrder>(
    "SELECT request_id, creem_checkout_id, billing FROM store_checkouts WHERE request_id=? AND kind='licence'", request);
  if (!row) throw new ApiError("not_found");
  try {
    const checkout = await readLicenceCheckout(deps, row);
    return { state: charged(deps, request) ? "paid" : checkout.status === "expired" ? "expired" : "pending" };
  } catch {
    console.error("Licence checkout recheck failed");
    throw new ApiError("payments_unavailable");
  }
}

export type CheckoutState = "pending" | "paid" | "declined" | "cancelled" | "expired";

interface HoldRow { state: string; units: number; created_at: number; expires_at: number }
const HOLD_ROW = "SELECT state, units, created_at, expires_at FROM current_holds WHERE id = ?1 AND account_id = ?2";

/**
 * How one of the buyer's checkouts stands, by a sandbox's hold id or a licence's request id. Only
 * its owner reads it; anyone else's (or none) is not_found. One whose spot ran out is still pending:
 * it can be paid, and older apps go on waiting for it. `reservation` says how its spot stands.
 * One that was charged is never cancelled or expired, even while its sandbox waits for sales to reopen.
 * `askHeard`: it's their first purchase, and the app may ask how they heard about Kuvo (`heard.ts`).
 */
export function checkoutState(deps: Deps, who: Signedin, id: string): { id: string; state: CheckoutState; reservation?: ReservationView; askHeard?: true } {
  const held = deps.db.get<HoldRow>(HOLD_ROW, id, who.accountId);
  if (held) {
    const state: CheckoutState =
      held.state === "sold" ? "paid"
      : charged(deps, id) ? "paid"
      : held.state === "released" ? "cancelled"
      : held.created_at + CHECKOUT_WAIT <= deps.clock.now() ? "expired"
      : "pending";
    return { id, state, ...(state === "pending" ? { reservation: reservationOf(deps, held) } : {}), ...(state === "paid" ? mayAsk(deps, who, id) : {}) };
  }
  const licence = deps.db.get<{ created_at: number }>(
    "SELECT created_at FROM store_checkouts WHERE request_id = ?1 AND account_id = ?2 AND kind = 'licence'", id, who.accountId);
  if (!licence) throw new ApiError("not_found");
  if (charged(deps, id)) return { id, state: "paid", ...mayAsk(deps, who, id) };
  return { id, state: licence.created_at + CHECKOUT_WAIT <= deps.clock.now() ? "expired" : "pending" };
}

const mayAsk = (deps: Deps, who: Signedin, id: string): { askHeard?: true } => asksHeard(deps, who, id) ? { askHeard: true } : {};

/** Whether a checkout was ever paid, by its request id. */
function charged(deps: Deps, requestId: string): boolean {
  return !!deps.db.get("SELECT 1 FROM store_subscriptions WHERE request_id = ?1 AND CASE WHEN kind='sandbox' THEN period_end IS NOT NULL ELSE paid=1 END", requestId);
}

// ---------------------------------------------------------------------------------------------
// Applying Creem's state

interface CheckoutRow {
  request_id: string;
  creem_checkout_id: string;
  account_id: string;
  kind: Kind;
  hold_id: string | null;
}

interface SubscriptionRow {
  id: string;
  account_id: string;
  request_id: string;
  kind: Kind;
  product_id: string;
  status: CreemStatus;
  period_end: number | null;
  units: number | null;
  paid: number;
}

interface SandboxRow {
  id: string;
  plan: PlanId;
  billing: Billing;
  state: "live" | "ended";
  ended_reason: "plan_ended" | "chargeback" | null;
  pending_from: number | null;
  ends_at: number | null;
}

/** A subscription that may be used: paid, being retried, or cancelled but not yet at its period's end. */
export function runs(sub: { status: CreemStatus; periodEnd: number | null }, now: number): boolean {
  if (sub.status === "active" || sub.status === "trialing" || sub.status === "past_due") return true;
  return sub.status === "scheduled_cancel" && sub.periodEnd !== null && now < sub.periodEnd;
}

/** Paid for, and its period goes on: also when it was cancelled before we first heard of it. */
function paidUp(sub: { status: CreemStatus; periodEnd: number | null }, now: number): boolean {
  return sub.status === "active" || (sub.status === "scheduled_cancel" && runs(sub, now));
}

/** A renewal's new period starts where the old one ended; a little slack for Creem's rounding. */
const RENEWAL_SLACK_MS = HOUR;

/**
 * Brings our records in line with a subscription as Creem reports it. `requestId` names our
 * checkout when the caller already matched it (a completed checkout read back). Returns what to do
 * once committed; a subscription that isn't ours is logged and left alone.
 */
function applySubscription(deps: Deps, sub: CreemSubscription, requestId: string | null, payments: ReturnType<typeof ledger> | null = null, reversed = false): Effect[] {
  const now = deps.clock.now();
  const effects: Effect[] = [];
  deps.db.transaction(() => {
    const known = deps.db.get<SubscriptionRow>(
      `SELECT ${SUBSCRIPTION_COLUMNS} FROM subscriptions WHERE id = ?1`,
      sub.id,
    );
    const claimed = known?.request_id ?? requestId ?? (typeof sub.metadata.kuvoRequestId === "string" ? sub.metadata.kuvoRequestId : null);
    const checkout = claimed
      ? deps.db.get<CheckoutRow>("SELECT request_id, creem_checkout_id, account_id, kind, hold_id FROM store_checkouts WHERE request_id = ?1", claimed)
      : undefined;
    const product = productFor(deps.config, sub.productId);
    if (!checkout || !product || product.kind !== checkout.kind) {
      console.warn(`Creem subscription ${sub.id} isn't one of ours (request ${claimed ?? "none"}, product ${sub.productId}): left alone`);
      return;
    }
    const metaAccount = sub.metadata.kuvoAccountId;
    if (typeof metaAccount === "string" && metaAccount !== checkout.account_id) {
      console.warn(`Creem subscription ${sub.id} names account ${metaAccount}, not its checkout's: left alone`);
      return;
    }
    if (!known && deps.db.get("SELECT 1 FROM subscriptions WHERE request_id = ?1", checkout.request_id)) {
      console.warn(`Creem subscription ${sub.id} claims checkout ${checkout.request_id}, which has another: left alone`);
      return;
    }

    const hold = checkout.hold_id ? deps.db.get<{ state: string; quantity: number; offered_in: string | null }>(
      "SELECT state, quantity, offered_in FROM holds WHERE id = ?", checkout.hold_id) : undefined;
    const deferred = known?.period_end != null && hold !== undefined && hold.state !== "sold";
    // A complete ledger with no paid period contains only reversed charges.
    // An empty or delayed list cannot revoke the saved period.
    const returned = deferred && payments?.complete && payments.until === null;
    const rental = product.kind === "sandbox" ? subscriptionTerm(sub, known?.period_end ?? null, now, payments?.until, reversed || returned) : null;
    deps.db.run(
      `INSERT INTO subscriptions (id, account_id, request_id, kind, product_id, status, period_start, period_end, checked_at, created_at, paid, units)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11)
       ON CONFLICT (id) DO UPDATE SET product_id = excluded.product_id, status = excluded.status, paid = MAX(paid, excluded.paid), units = COALESCE(excluded.units, units),
         period_start = excluded.period_start, period_end = excluded.period_end, checked_at = excluded.checked_at`,
      sub.id,
      checkout.account_id,
      checkout.request_id,
      checkout.kind,
      sub.productId,
      sub.status,
      sub.periodStart,
      rental ? rental.periodEnd : sub.periodEnd,
      now,
      // Only licences still use the legacy paid flag for checkout display.
      rental ? Number(rental.periodEnd !== null) : sub.status === "active" || sub.status === "scheduled_cancel" || (sub.status === "canceled" && !known) ? 1 : 0,
      sub.units,
    );
    const customer = customerColumn(deps);
    deps.db.run(`UPDATE accounts SET ${customer} = ?2 WHERE id = ?1 AND ${customer} IS NULL`, checkout.account_id, sub.customerId);

    const wasRunning = known ? runs({ status: known.status, periodEnd: known.period_end }, now) : false;
    const isRunning = rental ? rental.state !== "ended" : runs(sub, now);
    const isPaidUp = rental ? rental.state === "paid" : paidUp(sub, now);
    // Paid for the first time, or for another period, by what we knew.
    const newlyPaid = rental?.renewed ?? false;
    // A change Creem was being asked for has happened, whoever finds out.
    const change = changeOf(deps, sub.id);
    if (change && (happened(change, sub) || !isRunning)) endChange(deps, change, sub);
    let plan: PlanId | null = null;

    if (product.kind === "sandbox" && checkout.hold_id) {
      // The first confirmed payment ends this wait, even if delivery has to wait.
      // Renewals and later notices must leave a new place in line alone.
      if (known?.period_end == null && rental?.periodEnd != null && hold?.state !== "sold") {
        leaveWaitlist(deps, accountRow(deps, checkout.account_id).email);
      }
      // One subscription bills every sandbox its checkout bought (one, or several of one plan).
      const holdSandboxes = () => deps.db.all<SandboxRow>(
        "SELECT id, plan, billing, state, ended_reason, pending_from, ends_at FROM sandboxes WHERE hold_id = ?1 ORDER BY created_at, rowid",
        checkout.hold_id,
      );
      let sandboxes = holdSandboxes();
      const hadLicence = licenceNext(deps, sub.id);
      if (!sandboxes.length && isPaidUp && hold?.state !== "sold") {
        // The payment is confirmed (a trial has paid nothing yet): the hold becomes its sandboxes, over capacity or not.
        // A link given out before closing can still be paid, and gets its sandbox. One that never
        // was waits: commit the subscription and receipt together, and its unsold hold tells the
        // minute job to recheck on reopening. The owner hears of either.
        if (deps.db.get("SELECT 1 FROM disputes WHERE subscription_id = ?", sub.id)) return;
        const closed = !salesOpen(deps, "rentals", checkout.account_id);
        if (closed && (hold?.offered_in == null || hold.offered_in !== promisedMode(deps))) {
          if (newlyPaid) {
            alertLateSale(deps, sub.id, false);
          }
          return;
        }
        // First delivery after a pause needs a current, unreversed charge.
        // A previous receipt alone cannot start a machine.
        if (deferred && (payments?.until ?? 0) <= now) return;
        recordSale(deps, checkout.hold_id);
        deps.db.run("UPDATE sandboxes SET subscription_id = ?2 WHERE hold_id = ?1", checkout.hold_id, sub.id);
        sandboxes = holdSandboxes();
        // (None: what it was to bring back is gone, which the owner hears of below.)
        if (closed && sandboxes.length) alertLateSale(deps, sub.id, true);
      }
      // A sold hold can lose its sandbox to a later subscription, or be paid
      // too late to restore its disk. A renewal after erasure has the same problem.
      const checkCoverage = () => {
        if (!isPaidUp || sub.status === "canceled" || !hold || deps.db.get("SELECT 1 FROM disputes WHERE subscription_id = ?", sub.id)) return;
        const live = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM sandboxes WHERE subscription_id = ? AND state = 'live'", sub.id)!.n;
        const renewing = renewingSandboxes(deps, sub.id).length;
        const billed = sub.units ?? known?.units ?? hold.quantity;
        const first = newlyPaid || hold.state !== "sold";
        if (renewing > billed) {
          raiseAlert(deps, "refund_failed", "A subscription bills fewer sandboxes than it has",
            `Subscription ${sub.id} bills ${billed}, and ${renewing} sandboxes run on it. They all keep running. Set its quantity to ${renewing} in Creem before it renews.`,
            first ? 0 : HOUR);
        }
        if (renewing >= billed) return;
        if (!first && live) return;
        // No rental owns these charges. Earlier periods may have run under a
        // different hold, so a whole-payment refund needs the owner's review.
        raiseAlert(deps, "refund_failed", "A subscription no longer covers all its sandboxes",
          `Check subscription ${sub.id} in Creem and refund any payments for service the buyer did not receive. ` +
          (live ? "Other sandboxes still use this plan. Adjust its quantity before renewal."
            : "No sandbox remains on this plan. Kuvo is requesting immediate cancellation. Check that it ends."), first ? 0 : HOUR);
        if (!live) effects.push({ kind: "end_unmatched", subscriptionId: sub.id });
      };
      if (!sandboxes.length) {
        checkCoverage();
        return;
      }
      let freed = false;
      let ended: string | null = null;
      for (const sandbox of sandboxes) {
        deps.db.run("UPDATE sandboxes SET subscription_id = ?2 WHERE id = ?1 AND subscription_id IS NULL", sandbox.id, sub.id);
        // One cancelled by itself keeps its plan to its own end, and isn't part of what the others renew.
        if (sandbox.ends_at === null) plan = applyPlan(deps, sandbox, product, sub, known?.period_end ?? null);
        else plan ??= sandbox.plan;
        const failed = deps.db.get("SELECT 1 FROM rentals WHERE sandbox_id=? AND refund IN ('due','done','nothing')", sandbox.id);
        const goesOn = isRunning && !failed && (sandbox.ends_at === null || sandbox.ends_at > now);
        if (sandbox.ends_at === null && PLANS[plan].units < PLANS[sandbox.plan].units) freed = true;

        if (sandbox.ended_reason === "chargeback") {
          // Stays stopped whatever Creem says next.
        } else if (goesOn && deps.db.get("SELECT 1 FROM rentals WHERE sandbox_id=? AND (erase_requested=? OR deleted_at IS NOT NULL)", sandbox.id, ERASE.accepted)) {
          // Keep the old disk ended. Check billing once every sibling has been considered.
          endSandbox(deps, sandbox.id, "plan_ended");
        } else if (goesOn && isPaidUp && sandbox.state === "ended") {
          // Record coverage now. A local delete intent still blocks all work
          // until the broker verifies that the original machine survived.
          deps.db.run("UPDATE sandboxes SET state = 'live', ended_at = NULL, ended_reason = NULL WHERE id = ?1", sandbox.id);
        } else if (!goesOn && sandbox.state === "live") {
          endSandbox(deps, sandbox.id, "plan_ended");
          resolved(deps, sandbox.id, "disk");
          freed = true;
          ended ??= sandbox.id;
        }
        // A newly discovered paid period invalidates the old offer even
        // if this read came so late that the period itself is already over.
        if (sandbox.ended_reason !== "chargeback" && ((goesOn && isPaidUp) ||
            (newlyPaid && sandbox.ends_at === null))) {
          resolved(deps, sandbox.id, "disk");
          deps.db.run("UPDATE rentals SET ended_at=NULL, reminder_day=-1, erase_held_at=NULL, erase_hold_mailed=0 WHERE sandbox_id=? AND erase_requested<>? AND deleted_at IS NULL AND ended_at IS NOT NULL",
            sandbox.id, ERASE.accepted);
        }
      }
      checkCoverage();
      // Bought or changed to, it comes with the licence, and its buyer was told that the one they have
      // stops renewing: also one they once turned on again.
      if (!hadLicence && licenceNext(deps, sub.id)) {
        deps.db.run("UPDATE subscriptions SET licence_reactivated = 0 WHERE account_id = ?1 AND kind = 'licence' AND id IN (SELECT id FROM store_subscriptions)", checkout.account_id);
      }
      // Said once for the subscription, however many sandboxes it bills.
      if (freed) effects.push({ kind: "room_freed" });
      if (ended !== null) tellSandboxEnded(deps, checkout.account_id, ended, plan!);
    } else if (wasRunning && !isRunning && !licenceStatus(deps, checkout.account_id).active) {
      post(deps, randomId("plan-ended"), planEndedMail(accountRow(deps, checkout.account_id).email, null), { tells: { of: "licence_ended", account: checkout.account_id } });
    }

    if (product.kind === "licence" && sub.status === "active" && !known?.paid) {
      effects.push({ kind: "licence_active" });
    }
    // Two checkouts were open and both got paid: this one is ended and refunded, once Creem says that the
    // other goes on (refunds.ts).
    if (product.kind === "licence" && isPaidUp && !known?.paid && runningLicences(deps, sub.id).some((one) => one.id !== sub.id)) deps.db.run("INSERT OR IGNORE INTO doubled_licences (subscription_id, created_at) VALUES (?1, ?2)", sub.id, now);

    // Undoing a cancellation in the portal is a choice for this subscription. Remember it
    // even when a later webhook or renewal reports both subscriptions as active again.
    const reactivated = product.kind === "licence" && sub.status === "active" &&
      (known?.status === "scheduled_cancel" || known?.status === "canceled");
    if (reactivated) deps.db.run("UPDATE subscriptions SET licence_reactivated = 1 WHERE id = ?", sub.id);
    if (product.kind === "licence" && (reactivated || !isRunning || sub.status === "scheduled_cancel")) {
      deps.db.run("DELETE FROM pending_licence_cancellations WHERE subscription_id = ?", sub.id);
    } else {
      // Commit the request with the payment. A repeated webhook won't run the effects again. A
      // licence's own first event counts too: a checkout opened before a plan was bought can be
      // paid after it.
      const licences = deps.db.all<{ id: string; period_end: number | null }>(
        `SELECT id, period_end FROM store_subscriptions WHERE account_id = ? AND kind = 'licence'
         AND licence_reactivated = 0 AND status IN ('active', 'trialing', 'past_due')`,
        checkout.account_id,
      );
      for (const { id, period_end } of licences) {
        if (!coversRenewal(deps, checkout.account_id, period_end)) continue;
        if (deps.db.run("INSERT OR IGNORE INTO pending_licence_cancellations (subscription_id) VALUES (?)", id)) {
          effects.push({ kind: "stop_licence_renewal", subscriptionId: id });
        }
      }
    }

    if (sub.status === "past_due" && known?.status !== "past_due") {
      // Its link to the card is asked of Creem after; it waits for that a moment, and goes without it if it doesn't come.
      const account = accountRow(deps, checkout.account_id);
      const key = randomId("payment-failed");
      const link = account.creem_customer_id !== null;
      post(deps, key, paymentFailedMail(account.email, plan, null), { tells: { of: "payment_failed", subscription: sub.id }, after: link ? LINK_WAIT : 0 });
      if (link) effects.push({ kind: "payment_link", accountId: checkout.account_id, plan, key });
    }
  });
  return effects;
}

/**
 * Keeps the plan a sandbox runs in step with the one Creem bills. An upgrade (more units, same
 * billing period) runs at once; a downgrade or a switch of period waits for the renewal after the
 * change. Returns the plan the sandbox runs now.
 */
function applyPlan(deps: Deps, sandbox: SandboxRow, product: Product, sub: CreemSubscription, previousPeriodEnd: number | null): PlanId {
  if (product.kind !== "sandbox") throw new Error("a sandbox billed as a licence");
  const set = (plan: PlanId, billing: Billing) => {
    deps.db.run(
      `UPDATE sandboxes SET licence_kept = CASE WHEN plan = ?2 THEN licence_kept ELSE 0 END,
         plan = ?2, billing = ?3, units = ?4, pending_plan = NULL, pending_billing = NULL, pending_from = NULL
       WHERE id = ?1`,
      sandbox.id,
      plan,
      billing,
      PLANS[plan].units,
    );
    return plan;
  };
  if (product.plan === sandbox.plan && product.billing === sandbox.billing) return set(sandbox.plan, sandbox.billing);
  const upgrade = product.billing === sandbox.billing && PLANS[product.plan].units > PLANS[sandbox.plan].units;
  if (upgrade) return set(product.plan, product.billing);

  const from = sandbox.pending_from ?? previousPeriodEnd ?? sub.periodEnd;
  if (from !== null && sub.periodStart !== null && sub.periodStart >= from - RENEWAL_SLACK_MS) return set(product.plan, product.billing);
  // A bigger plan waiting for the renewal has its room from now on: it's paid for then, whoever buys meanwhile.
  deps.db.run(
    "UPDATE sandboxes SET pending_plan = ?2, pending_billing = ?3, pending_from = ?4, units = ?5 WHERE id = ?1",
    sandbox.id,
    product.plan,
    product.billing,
    from,
    Math.max(PLANS[product.plan].units, PLANS[sandbox.plan].units),
  );
  return sandbox.plan;
}

/** How long a mail about a failed payment waits for its link: longer than asking Creem for it takes. */
const LINK_WAIT = MINUTE;

function alertLateSale(deps: Deps, subscriptionId: string, made: boolean): void {
  raiseAlert(deps, "refund_failed", "A sandbox payment arrived while paid rentals were off",
    made
      ? `Subscription ${subscriptionId} is active. Its checkout was opened while paid rentals were on, so its sandbox is made. If it can't run now, cancel the subscription and refund the payment in Creem.`
      : `Subscription ${subscriptionId} is active. Kuvo will check it again when paid rentals reopen. If sales will stay closed, cancel the subscription and refund the payment in Creem.`, 0);
}

/** With rentals on, the rental's expiry clock owns its mails (also where Creem's event is missed). */
function tellSandboxEnded(deps: Deps, accountId: string, sandboxId: string, plan: PlanId): void {
  if (!deps.providers.enabled()) post(deps, randomId("plan-ended"), planEndedMail(accountRow(deps, accountId).email, { plan, remaining: EXPORT_DAYS }), { tells: { of: "sandbox_ended", sandbox: sandboxId } });
}

async function runEffects(deps: Deps, effects: Effect[]): Promise<void> {
  for (const effect of effects) {
    try {
      switch (effect.kind) {
        case "stop_licence_renewal":
          await stopLicenceRenewal(deps, effect.subscriptionId);
          break;
        case "end_unmatched":
          await endSubscriptionNow(deps, effect.subscriptionId).catch(() =>
            console.error(`Cancellation of unmatched subscription ${effect.subscriptionId} unconfirmed. Will recheck.`));
          break;
        case "licence_active":
          console.info(`Work licence activated (Creem ${deps.config.creem.mode})`);
          break;
        case "room_freed":
          notifyWaitlist(deps);
          break;
        case "payment_link": {
          const account = accountRow(deps, effect.accountId);
          const link = await deps.creem.portalLink(account.creem_customer_id!).catch(() => null);
          // Keep the message unchanged after the first attempt so a retry can reuse its key.
          deps.db.run("UPDATE outbox SET mail = ?2, next_at = ?3 WHERE key = ?1 AND tries = 0", effect.key, JSON.stringify(paymentFailedMail(account.email, effect.plan, link)), deps.clock.now());
          break;
        }
        case "end_disputed":
          // Stop the billing too: a blocked account isn't charged again.
          await endSubscriptionNow(deps, effect.subscriptionId).catch((error) => {
            console.error(`cancelling disputed subscription ${effect.subscriptionId} failed; it's tried again within the hour`, error);
            if (effect.again) {
              raiseAlert(deps, "refund_failed", "A disputed subscription can't be cancelled",
                `Subscription ${effect.subscriptionId} was charged back and still runs at Creem, so it may charge its buyer again. Cancel it in Creem. Kuvo goes on trying every hour.`, DAY, [`disputed:${effect.subscriptionId}`]);
            }
          });
          break;
      }
    } catch (error) {
      console.error(`after a billing change, ${effect.kind} failed`, error);
    }
  }
}

function accountRow(deps: Deps, accountId: string): { email: string; creem_customer_id: string | null } {
  const row = deps.db.get<{ email: string; creem_customer_id: string | null }>(`SELECT email, ${customerColumn(deps)} AS creem_customer_id FROM accounts WHERE id = ?1`, accountId);
  if (!row) throw new Error(`account ${accountId} is gone`);
  return row;
}

/** Whether a subscription's sandboxes come with the licence from their next renewal on, ended ones too. */
function licenceNext(deps: Deps, subscriptionId: string): boolean {
  return !!deps.db.get(`SELECT 1 FROM sandboxes s WHERE s.subscription_id = ?1 AND s.ends_at IS NULL AND ${WITH_LICENCE_NEXT}`, subscriptionId);
}

/** A dispute or chargeback: the account can't buy again, and the disputed sandbox stops at once. */
function applyDispute(deps: Deps, disputeId: string, subscriptionId: string): Effect[] {
  return deps.db.transaction(() => {
    const sub = deps.db.get<{ account_id: string }>("SELECT account_id FROM store_subscriptions WHERE id = ?1", subscriptionId);
    if (!sub) {
      console.warn(`dispute ${disputeId} is on subscription ${subscriptionId}, which isn't ours: left alone`);
      return [];
    }
    const now = deps.clock.now();
    deps.db.run(
      "INSERT OR IGNORE INTO disputes (id, account_id, subscription_id, created_at) VALUES (?1, ?2, ?3, ?4)",
      disputeId,
      sub.account_id,
      subscriptionId,
      now,
    );
    deps.db.run("UPDATE accounts SET blocked_at = ?2, blocked_reason = 'chargeback' WHERE id = ?1 AND blocked_at IS NULL", sub.account_id, now);
    afterDispute(deps);
    const effects: Effect[] = [{ kind: "end_disputed", subscriptionId }];
    let freed = false;
    for (const sandbox of deps.db.all<{ id: string }>("SELECT id FROM sandboxes WHERE subscription_id = ?1", subscriptionId)) {
      if (!endSandbox(deps, sandbox.id, "chargeback")) {
        deps.db.run("UPDATE sandboxes SET ended_reason = 'chargeback' WHERE id = ?1", sandbox.id);
      } else freed = true;
    }
    if (freed) effects.unshift({ kind: "room_freed" });
    return effects;
  });
}

// ---------------------------------------------------------------------------------------------
// Webhooks

type Json = Record<string, unknown>;

function idIn(value: unknown): string | null {
  if (typeof value === "string" && value) return value;
  if (typeof value === "object" && value !== null && typeof (value as Json).id === "string") return (value as Json).id as string;
  return null;
}

/** What an event is about: the subscription to read back, and the checkout or dispute it names. */
function aboutOf(eventType: string, object: Json): { subscriptionId: string | null; checkoutId?: string; disputeId?: string } | null {
  if (eventType === "checkout.completed") return { subscriptionId: idIn(object.subscription), checkoutId: idIn(object.id) ?? undefined };
  if (eventType.startsWith("subscription.")) return { subscriptionId: idIn(object.id) };
  if (eventType === "dispute.created") return { subscriptionId: idIn(object.subscription), disputeId: idIn(object.id) ?? undefined };
  if (eventType === "refund.created") return { subscriptionId: idIn(object.subscription) };
  return null;
}

export type WebhookOutcome = "applied" | "repeat" | "ignored";

export async function handleCreemWebhook(deps: Deps, rawBody: string, signature: string | null): Promise<WebhookOutcome> {
  if (!signatureValid(rawBody, signature, deps.config.creem.webhookSecret)) throw new ApiError("bad_signature");
  let event: Json;
  try {
    event = JSON.parse(rawBody) as Json;
  } catch {
    throw new ApiError("invalid_request");
  }
  const eventId = event.id;
  const eventType = event.eventType;
  const object = event.object;
  if (typeof eventId !== "string" || typeof eventType !== "string" || typeof object !== "object" || object === null) {
    throw new ApiError("invalid_request");
  }
  const mode = deps.config.creem.mode;
  if (deps.db.get("SELECT 1 FROM webhook_events WHERE creem_mode = ? AND id = ?", mode, eventId)) return "repeat";

  const about = aboutOf(eventType, object as Json);
  const record = (): boolean =>
    deps.db.run("INSERT OR IGNORE INTO webhook_events (creem_mode, id, event_type, received_at) VALUES (?, ?, ?, ?)", mode, eventId, eventType, deps.clock.now()) > 0;
  if (!about?.subscriptionId) return record() ? "ignored" : "repeat";
  const { subscriptionId, checkoutId, disputeId } = about;
  // A delayed event must never target a grant or a subscription outside this
  // store, even if the provider reuses an opaque id.
  if (deps.db.get(`SELECT 1 FROM subscriptions WHERE id=?1 AND NOT EXISTS
        (SELECT 1 FROM store_subscriptions WHERE id=?1)`, subscriptionId) ||
      (checkoutId && deps.db.get(`SELECT 1 FROM checkouts WHERE creem_checkout_id=?1 AND NOT EXISTS
        (SELECT 1 FROM store_checkouts WHERE creem_checkout_id=?1)`, checkoutId))) {
    return record() ? "ignored" : "repeat";
  }

  // Read back first (Creem is the truth, and the signature has no timestamp); a failure here
  // answers 503 and Creem tries again later.
  const read = () => oneAtATime(deps, subscriptionId, async (): Promise<Effect[] | null> => {
    let sub: CreemSubscription;
    let requestId: string | null = null;
    let payments: ReturnType<typeof ledger> | null = null;
    try {
      sub = await deps.creem.subscription(subscriptionId);
      if (sub.id !== subscriptionId) throw new Error("Subscription mismatch");
      if (eventType !== "refund.created" && eventType !== "dispute.created") payments = await rentalPayments(deps, sub);
      if (checkoutId) {
        const checkout = await deps.creem.checkout(checkoutId);
        const ours = deps.db.get<{ request_id: string }>("SELECT request_id FROM store_checkouts WHERE creem_checkout_id = ?1", checkout.id);
        if (checkout.status === "completed" && ours && checkout.requestId === ours.request_id && checkout.subscriptionId === sub.id) {
          requestId = ours.request_id;
        }
      }
    } catch (error) {
      console.error(`reading back Creem's state for ${eventType} ${eventId} failed`, error);
      throw new ApiError("payments_unavailable");
    }
    return deps.db.transaction(() => {
      if (!record()) return null;
      const refund = object as Json;
      const transaction = refund.transaction as Json | undefined;
      const fullRefund = eventType === "refund.created" && sub.status === "canceled" && refund.status === "succeeded" &&
          transaction?.subscription === sub.id && transaction.status === "refunded" &&
          typeof transaction.amount_paid === "number" && transaction.amount_paid > 0 &&
          typeof transaction.refunded_amount === "number" && transaction.refunded_amount >= transaction.amount_paid;
      const applied = applySubscription(deps, sub, requestId, payments, fullRefund || eventType === "dispute.created");
      if (eventType === "dispute.created" && disputeId) applied.push(...applyDispute(deps, disputeId, sub.id));
      return applied;
    });
  });
  // A replacement has a new subscription ID, but it still owns the old
  // disk. Join that queue first, before any network read. The event only
  // selects a queue. The checkout and subscription are still read back.
  const request = ((object as Json).metadata as Json | undefined)?.kuvoRequestId;
  const original = deps.db.get<{id:string}>(`SELECT s.subscription_id AS id FROM store_checkouts c
    JOIN holds h ON h.id=c.hold_id JOIN sandboxes s ON s.id=h.resumes
    WHERE h.state<>'sold' AND (c.creem_checkout_id=? OR c.request_id=?)`,
    checkoutId ?? null, typeof request === "string" ? request : null)?.id;
  const effects = await (original && original !== subscriptionId ? oneAtATime(deps, original, read) : read());
  if (effects === null) return "repeat";
  await runEffects(deps, effects);
  return "applied";
}

/** Read-backs of each subscription, per service. */
const readBacks = new WeakMap<Deps, Map<string, Promise<void>>>();

/**
 * Runs `work` (asking Creem about a subscription and applying the answer) after every earlier one
 * for the same subscription has finished. Each ask starts after the last answer was applied, so the
 * last applied is the newest Creem gave, whatever order events and answers arrive in: a slow
 * answer from before a cancel can't land after it and bring the sandbox back.
 */
async function oneAtATime<T>(deps: Deps, subscriptionId: string, work: (last: () => boolean) => Promise<T>): Promise<T> {
  let lines = readBacks.get(deps);
  if (!lines) readBacks.set(deps, (lines = new Map()));
  const mine: Promise<T> = (lines.get(subscriptionId) ?? Promise.resolve()).then(() => work(() => lines.get(subscriptionId) === done));
  const done = mine.then(
    () => {},
    () => {},
  );
  lines.set(subscriptionId, done);
  try {
    return await mine;
  } finally {
    if (lines.get(subscriptionId) === done) lines.delete(subscriptionId);
  }
}

/**
 * The licences paid for that run in the account of licence `id`: itself and any other not being undone.
 * One set to cancel (`ending`) runs to the end of what's paid. (Turned on again once and cancelled since,
 * it's like one that renews: that wasn't about the second.)
 */
function runningLicences(deps: Deps, id: string): { id: string; ending: number }[] {
  return deps.db.all(
    `SELECT o.id, o.status = 'scheduled_cancel' AND o.licence_reactivated = 0 AS ending FROM store_subscriptions s
     JOIN store_subscriptions o ON o.account_id = s.account_id AND o.kind = 'licence' AND o.grant_id IS NULL AND (o.status = 'active' OR (o.status = 'scheduled_cancel' AND o.period_end > ?2))
     WHERE s.id = ?1 AND (o.id = ?1 OR o.id NOT IN (SELECT subscription_id FROM doubled_licences)) ORDER BY o.created_at, o.rowid`, id, deps.clock.now());
}

/**
 * Of a licence that came in while its account had one (`id`, `since`) and that other, the one to undo: the
 * one paid for last, by Creem's payments (words of them may come in any order), or the one its buyer has set to
 * cancel. Null: the other is over, so none was paid for twice. Throws while it can't be told.
 */
export async function licenceToUndo(deps: Deps, id: string, since: number): Promise<string | null> {
  const paidAt = new Map<string, number>();
  for (const one of new Set([id, ...runningLicences(deps, id).map((row) => row.id)])) {
    let customer = "";
    await readBack(deps, one, async () => {
      const sub = await deps.creem.subscription(one);
      customer = sub.customerId;
      return sub;
    });
    const times = (await deps.creem.payments(customer)).filter((payment) => payment.subscriptionId === one && payment.amountPaid > 0)
      .map((payment) => payment.createdAt ?? payment.periodStart).filter((at) => at !== null);
    if (times.length) paidAt.set(one, Math.min(...times));
  }
  const left = runningLicences(deps, id);
  const [it, other] = [left.find((one) => one.id === id), left.find((one) => one.id !== id)];
  if (!other) return null;
  if (!it) return id;
  if (it.ending !== other.ending) return it.ending ? id : other.id;
  const [mine, theirs] = [paidAt.get(id), paidAt.get(other.id)];
  if (mine !== undefined && theirs !== undefined) return mine < theirs ? other.id : id;
  if (deps.clock.now() - since >= DAY) {
    raiseAlert(deps, "refund_failed", "An account has two work licences, and it isn't known which to refund",
      `Subscriptions ${other.id} and ${id} both run, and Creem hasn't listed a payment for each of them for a day. Look at both in Creem. If both were paid for, cancel the later one and refund it. Neither was changed.`, DAY, [`licences:${id}`]);
  }
  throw new Error("Creem doesn't list both payments yet");
}

/**
 * Ends a subscription at once at Creem (unless it has ended already) and applies that, in turn
 * with its other read-backs: as for a rental that can't be made, before it's refunded.
 */
export async function endSubscriptionNow(deps: Deps, subscriptionId: string): Promise<CreemSubscription> {
  let ended: CreemSubscription | null = null;
  await readBack(deps, subscriptionId, async () => {
    const now = await deps.creem.subscription(subscriptionId);
    if (now.id !== subscriptionId) throw new Error("Unexpected subscription");
    ended = now.status === "canceled" ? now : await deps.creem.cancel(subscriptionId, "immediate");
    if (ended.id !== subscriptionId || ended.customerId !== now.customerId || ended.status !== "canceled") {
      throw new Error("Subscription cancellation unconfirmed");
    }
    return ended;
  });
  return ended!;
}

type Apply = (sub: CreemSubscription, requestId?: string, payments?: ReturnType<typeof ledger> | null) => void;

/** `work` on a subscription, in turn. What it applied is followed up, even if it fails after. */
async function inTurn<T>(deps: Deps, subscriptionId: string, work: (apply: Apply, last: () => boolean) => Promise<T>): Promise<T> {
  const effects: Effect[] = [];
  try {
    return await oneAtATime(deps, subscriptionId, last =>
      work((sub, requestId, payments) => { effects.push(...applySubscription(deps, sub, requestId ?? null, payments)); }, last));
  } finally {
    await runEffects(deps, effects);
  }
}

/** Asks Creem (`ask` answers the subscription as it stands after) and applies the answer, in turn. */
async function readBack(deps: Deps, subscriptionId: string, ask: () => Promise<CreemSubscription>): Promise<void> {
  await inTurn(deps, subscriptionId, async (apply) => apply(await ask()));
}

// ---------------------------------------------------------------------------------------------
// Changes Creem is asked for (subscription_changes)

interface Change {
  subscription_id: string;
  product_from: string;
  product_via: string | null;
  product_to: string | null;
  extra_units: number;
  sandbox_id: string | null;
  units_to: number | null;
  /** Until when that sandbox runs then: what was paid for when its owner asked. */
  ends_at: number | null;
}

/** How long after an answer was lost Creem may still be at it. */
const LOST_WAIT = 2 * MINUTE;

function changeOf(deps: Deps, subscriptionId: string): Change | undefined {
  return deps.db.get<Change>("SELECT * FROM subscription_changes WHERE subscription_id = ?1", subscriptionId);
}

function noteChange(deps: Deps, change: Change): void {
  const now = deps.clock.now();
  deps.db.run(
    `INSERT INTO subscription_changes (subscription_id, product_from, product_via, product_to, extra_units, sandbox_id, units_to, ends_at, created_at, retry_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)`,
    change.subscription_id, change.product_from, change.product_via, change.product_to, change.extra_units, change.sandbox_id, change.units_to, change.ends_at, now,
  );
}

function happened(change: Change, sub: CreemSubscription): boolean {
  return change.product_to !== null ? sub.productId === change.product_to : sub.units === change.units_to;
}

/**
 * It's known how a change ended: a sandbox cancelled by itself now runs to the end it was promised, and
 * nothing is held for it. (Found out later, the subscription may be in a period the others alone renewed.)
 */
function endChange(deps: Deps, change: Change, sub: CreemSubscription): void {
  if (change.sandbox_id !== null && happened(change, sub)) {
    deps.db.run("UPDATE sandboxes SET ends_at = ?2, pending_plan = NULL, pending_billing = NULL, pending_from = NULL, units = ?3 WHERE id = ?1 AND state = 'live'",
      change.sandbox_id, change.ends_at ?? sub.periodEnd ?? deps.clock.now(), PLANS[deps.db.get<{ plan: PlanId }>("SELECT plan FROM sandboxes WHERE id = ?1", change.sandbox_id)!.plan].units);
  }
  deps.db.run("DELETE FROM subscription_changes WHERE subscription_id = ?1", change.subscription_id);
}

/**
 * Puts right a change that isn't known to have happened, by how Creem has the subscription now: it did
 * after all, or it didn't, and then a plan that was waiting for the renewal waits for it again.
 */
async function settleChange(deps: Deps, subscriptionId: string, apply: Apply): Promise<void> {
  const change = changeOf(deps, subscriptionId);
  if (!change) return;
  let sub = await deps.creem.subscription(subscriptionId);
  if (!happened(change, sub) && change.product_via !== null && sub.productId === change.product_via && runs(sub, deps.clock.now()) && sub.status !== "scheduled_cancel") {
    sub = await deps.creem.changeProduct(subscriptionId, change.product_from, "proration-none");
  }
  deps.db.transaction(() => {
    apply(sub);
    endChange(deps, change, sub);
  });
}

/** Whether a failed call may have been done all the same: Creem's answer never came, or says nothing about it. */
function mayHaveHappened(error: unknown): boolean {
  const cause = error instanceof ApiError ? error.cause : error;
  if (cause === undefined) return false;
  return !(cause instanceof CreemError && cause.status >= 400 && cause.status < 500 && cause.status !== 408);
}

/** Asks Creem for a change written down (`ask`), and doesn't leave before it's known how it ended or kept for the minute's round. */
async function makeChange(deps: Deps, change: Change, apply: Apply, ask: () => Promise<CreemSubscription>): Promise<void> {
  const id = change.subscription_id;
  let answer: CreemSubscription;
  try {
    answer = await ask();
  } catch (error) {
    try {
      if (!mayHaveHappened(error)) {
        // A refused quantity change was a single write. Nothing needs undoing, even if
        // a later read fails or the billed count was already lower than our own.
        if (change.units_to !== null) deps.db.run("DELETE FROM subscription_changes WHERE subscription_id = ?", id);
        else await settleChange(deps, id, apply);
      } else {
        const sub = await deps.creem.subscription(id);
        if (happened(change, sub)) return apply(sub);
        deps.db.run("UPDATE subscription_changes SET retry_at = ?2 WHERE subscription_id = ?1", id, deps.clock.now() + LOST_WAIT);
      }
    } catch (unread) {
      console.error(`how a change of subscription ${id} ended isn't known yet: Creem is asked again within minutes`, unread);
    }
    throw error;
  }
  // (Creem took it: that stands, also where its answer leaves out how many it bills now.)
  const now = change.units_to === null ? answer : { ...answer, units: change.units_to };
  deps.db.transaction(() => {
    // Renewed between the last look and this answer: that period was charged with this sandbox in it.
    if (change.ends_at !== null && now.periodEnd !== null && now.periodEnd > change.ends_at) {
      deps.db.run("UPDATE subscription_changes SET ends_at = ?2 WHERE subscription_id = ?1", id, now.periodEnd);
    }
    apply(now);
    const left = changeOf(deps, id);
    if (left) endChange(deps, left, now);
  });
}

/** Every minute: the changes a lost answer or a restart left. */
async function settleChanges(deps: Deps, limit: number): Promise<void> {
  const now = deps.clock.now();
  for (const { id } of deps.db.all<{ id: string }>("SELECT subscription_id AS id FROM subscription_changes WHERE subscription_id IN (SELECT id FROM store_subscriptions) AND retry_at <= ?1 ORDER BY retry_at LIMIT ?2", now, limit)) {
    try {
      await inTurn(deps, id, (apply) => settleChange(deps, id, apply));
    } catch (error) {
      deps.db.run("UPDATE subscription_changes SET retry_at = ?2 WHERE subscription_id = ?1", id, now + LOST_WAIT);
      console.error(`how a change of subscription ${id} ended couldn't be read`, error);
      if (deps.db.get("SELECT 1 FROM subscription_changes WHERE subscription_id = ?1 AND created_at <= ?2", id, now - HOUR)) {
        raiseAlert(deps, "refund_failed", "A plan change couldn't be put right",
          `Subscription ${id}: a change of its plan was cut off, and Creem hasn't let Kuvo finish it or put it back for over an hour. Its buyer can't change its plan meanwhile. Check in Creem that it bills the plan its sandboxes show; Kuvo keeps trying.`, DAY, [id]);
      }
    }
  }
}

// ---------------------------------------------------------------------------------------------
// The account's subscriptions

export interface SandboxView {
  id: string;
  plan: PlanId;
  billing: Billing;
  /** `failed`: it couldn't be made, and the admin has been told; a restart of the service tries again. */
  state: "live" | "ended" | "starting" | "ready" | "failed" | "paused";
  /** A joined sandbox keeps its ready subscription while the provider has it asleep. */
  sleeping?: boolean;
  /** Getting ready for longer than it ever should (SLOW_AFTER): it's still being tried. */
  slow?: boolean;
  /** Failed, and Creem confirmed its payment refunded (its plan has ended). */
  refunded?: boolean;
  computerKey?: string | null;
  /** Until when an ended plan's data can be exported (then it's deleted); null while it runs. */
  exportUntil?: string | null;
  /** The plan ended but the joined computer has yet to stop and open its export window. */
  savingFiles?: true;
  /** While its erase is held because it's still its owner's main computer: when it's erased anyway. */
  erasesAt?: string | null;
  /** Ended: whether Resubscribe brings it back now (apart from whether a new one is on sale). */
  resumable?: boolean;
  /** Ended: whether that's on its grant, with nothing to pay. */
  resumesOnGrant?: boolean;
  /** Cancelled by itself, while others go on with the subscription: when it ends. */
  endsAt: string | null;
  pendingPlan: PlanId | null;
  pendingBilling: Billing | null;
  overCapacity: boolean;
}

export interface SubscriptionView {
  id: string;
  kind: Kind;
  status: CreemStatus;
  billing: Billing;
  /** When the paid period ends (and, cancelled, when it stops). */
  periodEnd: string | null;
  /** An admin's grant: no checkout and no renewal charge. It can be cancelled (it runs to its period's end), not changed. */
  granted: boolean;
  /** Its first sandbox, as before a subscription could bill several. */
  sandbox: SandboxView | null;
  /** Every sandbox it bills: one, or several of one plan bought in one checkout. */
  sandboxes: SandboxView[];
  /**
   * Which plans all its sandboxes can change to now: `room`, or why not. Only what a change adds needs
   * room. Said of a subscription that can be changed.
   */
  changes?: Record<PlanId, "room" | "sold_out" | "sales_paused">;
}

/**
 * Whether Resubscribe brings the account's ended sandbox back now: its machine kept and its old plan
 * over for good, and room for it: on its grant while that stands (sales paused or not), else on sale.
 */
function resumableNow(deps: Deps, accountId: string, sandboxId: string, plan: PlanId): { resumable: boolean; resumesOnGrant: boolean } {
  const no = { resumable: false, resumesOnGrant: false };
  let grantId: string | null;
  try { grantId = resumable(deps, accountId, sandboxId, plan).grantId; } catch (error) { if (error instanceof ApiError) return no; throw error; }
  const state = salesState(deps);
  const onGrant = grantStands(deps, grantId, plan);
  const comesBack = onGrant ? PLANS[plan].units <= state.freeUnits : salesOpen(deps, "rentals", accountId) && planFits(state, plan);
  return { resumable: comesBack, resumesOnGrant: comesBack && onGrant };
}

function subscriptionView(deps: Deps, row: SubscriptionRow): SubscriptionView {
  const granted = isGranted(deps, row.id);
  const product = granted ? null : productFor(deps.config, row.product_id);
  const rentals = deps.providers.enabled();
  const sandboxes = deps.db.all<{
    id: string;
    plan: PlanId;
    billing: Billing;
    state: "live" | "ended";
    pending_plan: PlanId | null;
    pending_billing: Billing | null;
    over_capacity: number;
    created_at: number;
    ends_at: number | null;
  }>("SELECT id, plan, billing, state, pending_plan, pending_billing, over_capacity, created_at, ends_at FROM sandboxes WHERE subscription_id = ?1 ORDER BY created_at, rowid", row.id)
    .map((sandbox): SandboxView => {
      const rental = rentals ? deps.db.get<{ phase: string; guest_key: string | null; joined_at: number | null; erase_requested: number; deleted_at: number | null; ended_at: number | null; erase_held_at: number | null; is_main: number; making_since: number | null; failure: string | null; refund: string | null }>(
        "SELECT phase, guest_key, joined_at, erase_requested, deleted_at, ended_at, erase_held_at, is_main, making_since, failure, refund FROM rentals WHERE sandbox_id=?", sandbox.id) : undefined;
      // One that couldn't be made and was refunded (its plan ended with it) still says it couldn't be made.
      const neverMade = rental?.failure != null && rental.joined_at === null && rental.refund !== null && rental.refund !== "manual";
      // The data window runs from the plan's end (as the rental lifecycle keeps it), not its last stop.
      const exportUntil = rental && rental.ended_at !== null && !rental.erase_requested && rental.deleted_at === null
        ? new Date(rental.ended_at + EXPORT_WINDOW).toISOString() : null;
      // (Held as the admin overview's main holds are.)
      const erasesAt = rental && rental.ended_at !== null && rental.erase_held_at !== null && rental.is_main === 1 && !rental.erase_requested && rental.deleted_at === null
        ? new Date(rental.ended_at + EXPORT_WINDOW + MAIN_HOLD).toISOString() : null;
      const term = rentalTerm(row.status, row.period_end, deps.clock.now(), sandbox.ends_at);
      // A canceled subscription can still have paid time. The buyer uses
      // endsAt to show the last paid day without promising another renewal.
      const endsAt = sandbox.ends_at ?? (row.status === "canceled" && sandbox.state === "live" ? row.period_end : null);
      const state: SandboxView["state"] = !rentals ? sandbox.state
        : neverMade ? "failed"
        : sandbox.state === "ended" || rental?.erase_requested || rental?.deleted_at != null ? "ended"
        : term !== "paid" ? (row.status === "past_due" ? "paused" : "live")
        : rental?.joined_at != null ? "ready" : rental?.phase === "failed" ? "failed" : "starting";
      // (A rental row is written at the first minute after the sale: until then, from the sale.)
      const making = rental?.making_since ?? sandbox.created_at;
      return {
        id: sandbox.id,
        plan: sandbox.plan,
        billing: sandbox.billing,
        state,
        ...(state === "ready" && rental ? { sleeping: rental.phase === "sleeping" } : {}),
        ...(state === "ended" && rental?.joined_at != null && rental.ended_at === null &&
          !rental.erase_requested && rental.deleted_at === null ? { savingFiles: true as const } : {}),
        ...(state === "starting" && rentals && deps.clock.now() - making > SLOW_AFTER ? { slow: true } : {}),
        ...(state === "failed" && rental?.refund === "done" ? { refunded: true } : {}),
        ...(rentals ? { computerKey: rental?.joined_at != null ? rental.guest_key : null, exportUntil, erasesAt,
          ...(sandbox.state === "ended" ? resumableNow(deps, row.account_id, sandbox.id, sandbox.plan) : { resumable: false }) } : {}),
        endsAt: endsAt === null ? null : new Date(endsAt).toISOString(),
        pendingPlan: sandbox.pending_plan,
        pendingBilling: sandbox.pending_billing,
        overCapacity: sandbox.over_capacity === 1,
      };
    });
  return {
    id: row.id,
    kind: row.kind,
    status: row.status,
    billing: product?.billing ?? sandboxes[0]?.billing ?? "monthly",
    periodEnd: row.period_end === null ? null : new Date(row.period_end).toISOString(),
    granted,
    // (For apps that show one: rather one that goes on.)
    sandbox: sandboxes.find((s) => s.state !== "ended" && s.endsAt === null) ?? sandboxes[0] ?? null,
    sandboxes,
    ...(row.kind === "sandbox" && !granted && (row.status === "active" || row.status === "trialing") ? { changes: changesOf(deps, row) } : {}),
  };
}

function changesOf(deps: Deps, row: SubscriptionRow): SubscriptionView["changes"] {
  return Object.fromEntries(PLAN_IDS.map((plan) => {
    const { refusal } = upgradeRoom(deps, row.account_id, row.id, plan);
    return [plan, refusal === null ? "room" : refusal === "sold_out" ? "sold_out" : "sales_paused"];
  })) as SubscriptionView["changes"];
}

const SUBSCRIPTION_COLUMNS = "id, account_id, request_id, kind, product_id, status, period_end, units, paid";

export function listSubscriptions(deps: Deps, who: Signedin): SubscriptionView[] {
  return deps.db
    .all<SubscriptionRow>(`SELECT ${SUBSCRIPTION_COLUMNS} FROM current_subscriptions WHERE account_id = ?1 ORDER BY created_at`, who.accountId)
    .map((row) => subscriptionView(deps, row));
}

function ownSubscription(deps: Deps, who: Signedin, id: string): SubscriptionRow {
  const row = deps.db.get<SubscriptionRow>(`SELECT ${SUBSCRIPTION_COLUMNS} FROM current_subscriptions WHERE id = ?1 AND account_id = ?2`, id, who.accountId);
  if (!row) throw new ApiError("not_found");
  return row;
}

// Check at dispatch, after waiting in the subscription queue and again
// between the two provider calls an upgrade can need.
async function callCreem<T>(deps: Deps, who: Signedin, work: () => Promise<T>, action?: "cancel" | "change"): Promise<T> {
  requireActiveSession(deps, who);
  try {
    return await work();
  } catch (error) {
    console.error("a Creem call failed", error);
    let code: ErrorCode = "payments_unavailable";
    if (action && error instanceof CreemError && error.status >= 400 && error.status < 500 && ![408, 425, 429].includes(error.status)) {
      // Older apps already explain a missing item, product or price on the cancel-one route.
      code = action === "cancel" && error.status === 404 ? "not_found" : "subscription_change_refused";
    }
    throw Object.assign(new ApiError(code), { cause: error });
  }
}

/**
 * Cancels at the end of the paid period; renewing in the portal before then undoes it. A granted
 * plan ends the same way, at the end of its period, as a revoke would (the grant stays, for Resubscribe).
 * With several sandboxes on it, which one is meant has to be said (cancelSandbox): also when only one of
 * them goes on, as an older app offers this on those cancelled already too.
 */
export async function cancelSubscription(deps: Deps, who: Signedin, id: string): Promise<SubscriptionView> {
  ownSubscription(deps, who, id);
  await inTurn(deps, id, async (apply) => {
    const { n } = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM sandboxes WHERE subscription_id = ?1 AND state = 'live' AND (ends_at IS NULL OR ends_at > ?2)", id, deps.clock.now())!;
    if (n > 1) throw new ApiError("several_sandboxes");
    await cancelWhole(deps, who, id, apply);
  });
  return subscriptionView(deps, ownSubscription(deps, who, id));
}

async function cancelWhole(deps: Deps, who: Signedin, id: string, apply: Apply): Promise<void> {
  const { status } = ownSubscription(deps, who, id);
  if (isGranted(deps, id)) {
    if (status !== "active") throw new ApiError("subscription_ended");
    cancelGrantedSubscription(deps, id);
    return;
  }
  if (status === "canceled") throw new ApiError("subscription_ended");
  const sub = await callCreem(deps, who, () => deps.creem.cancel(id, "scheduled"), "cancel");
  deps.db.transaction(() => {
    apply(sub);
    // (It isn't renewed, so a change that was cut off needn't be put back.)
    const change = changeOf(deps, id);
    if (change) endChange(deps, change, sub);
  });
}

/**
 * Cancels one of the sandboxes a subscription bills: it runs to the end of what's paid, and the others
 * renew without it. Nothing is charged or refunded now. The last one left takes its subscription along.
 */
export async function cancelSandbox(deps: Deps, who: Signedin, id: string, sandboxId: string): Promise<SubscriptionView> {
  ownSubscription(deps, who, id);
  await inTurn(deps, id, async (apply) => {
    const billed = deps.db.get<{ state: string; ends_at: number | null }>("SELECT state, ends_at FROM sandboxes WHERE id = ?1 AND subscription_id = ?2", sandboxId, id);
    if (!billed) throw new ApiError("not_found");
    const granted = isGranted(deps, id);
    const alone = () => {
      const [first, ...others] = renewingSandboxes(deps, id);
      return first?.id === sandboxId && !others.length;
    };
    if (alone() && ownSubscription(deps, who, id).status !== "scheduled_cancel") return cancelWhole(deps, who, id, apply);
    if (!granted) await callCreem(deps, who, () => settleChange(deps, id, apply), "change");
    const renewing = renewingSandboxes(deps, id);
    const row = ownSubscription(deps, who, id);
    if (!renewing.some((s) => s.id === sandboxId)) {
      // Cancelled already, also by an ask whose answer was lost: as asked.
      if (billed.state === "live") return;
      throw new ApiError("subscription_ended");
    }
    if (row.status === "scheduled_cancel") return;
    if (alone()) return cancelWhole(deps, who, id, apply);
    if (!runs({ status: row.status, periodEnd: row.period_end }, deps.clock.now())) throw new ApiError("subscription_ended");
    if (granted) return cancelGrantedSandbox(deps, id, sandboxId);
    const units = renewing.length - 1;
    const { item, periodEnd } = await callCreem(deps, who, () => deps.creem.subscription(id), "cancel");
    // (Its renewal is being charged, for all of them: what's paid for, and so until when it runs, isn't known.)
    if (item === null || periodEnd === null || periodEnd <= deps.clock.now()) throw new ApiError("payments_unavailable");
    const change: Change = { subscription_id: id, product_from: row.product_id, product_via: null, product_to: null, extra_units: 0, sandbox_id: sandboxId, units_to: units, ends_at: periodEnd };
    noteChange(deps, change);
    await makeChange(deps, change, apply, () => callCreem(deps, who, () => deps.creem.setUnits(id, item, units), "cancel"));
  });
  return subscriptionView(deps, ownSubscription(deps, who, id));
}

/** Every minute: a sandbox cancelled by itself ends when what was paid for it does. */
export async function endCancelledSandboxes(deps: Deps): Promise<void> {
  const ended = deps.db.transaction(() => {
    const rows = deps.db.all<{ id: string; account_id: string; plan: PlanId }>(
      "SELECT id, account_id, plan FROM sandboxes WHERE state = 'live' AND ends_at <= ?1 AND subscription_id IN (SELECT id FROM current_subscriptions)", deps.clock.now());
    for (const row of rows) {
      endSandbox(deps, row.id, "plan_ended");
      tellSandboxEnded(deps, row.account_id, row.id, row.plan);
    }
    return rows.length;
  });
  if (ended) await runEffects(deps, [{ kind: "room_freed" }]);
}

/**
 * Changes what a subscription buys, for every sandbox that renews with it. A bigger sandbox plan on the
 * same period runs at once and Creem charges the prorated difference; anything else (smaller, or
 * monthly↔yearly) starts at the next renewal and costs nothing now, so there's never a partial refund. A
 * bigger plan, now or at the renewal, takes the room it adds before anything is charged, and is refused
 * where there's none or sales are paused; a smaller one or another billing period never is. Where it's for
 * several, all of them have to be `named`: an app that names none may have shown its buyer only one.
 */
export async function changeSubscription(deps: Deps, who: Signedin, id: string, plan: PlanId | null, billing: Billing, named: string[] = []): Promise<SubscriptionView> {
  const { kind } = ownSubscription(deps, who, id);
  if (isGranted(deps, id)) throw new ApiError("granted_plan");
  const target: Product = kind === "sandbox" ? { kind: "sandbox", plan: plan ?? invalid(), billing } : { kind: "licence", billing };
  const targetId = productId(deps.config, target);
  await inTurn(deps, id, async (apply) => {
    const earlier = changeOf(deps, id);
    await callCreem(deps, who, () => settleChange(deps, id, apply), "change");
    const row = ownSubscription(deps, who, id);
    if (row.status !== "active" && row.status !== "trialing") throw new ApiError("subscription_ended");
    if (targetId === row.product_id) {
      // Asked again after a lost answer, and it had gone through.
      if (earlier?.product_to === targetId) return;
      throw new ApiError("same_plan");
    }
    // Every sandbox it bills runs the same plan; the first stands for them.
    const billed = deps.db.all<{ id: string; state: string; plan: PlanId; billing: Billing; provider: string | null }>(
      `SELECT s.id, s.state, s.plan, s.billing, COALESCE(r.provider, h.provider) AS provider FROM sandboxes s
       JOIN holds h ON h.id = s.hold_id LEFT JOIN rentals r ON r.sandbox_id = s.id WHERE s.subscription_id = ?1 AND s.ends_at IS NULL ORDER BY s.created_at, s.rowid`, id);
    const sandbox = billed[0];
    const live = billed.filter((s) => s.state === "live");
    if (live.length > 1 && !live.every((s) => named.includes(s.id))) throw new ApiError("several_sandboxes");
    // A machine whose provider can't change its size keeps its plan; the billing period can still change.
    if (target.kind === "sandbox" && sandbox && target.plan !== sandbox.plan &&
        billed.some((s) => s.provider !== null && deps.providers.get(s.provider)?.capabilities.resize === false)) throw new ApiError("plan_change_unsupported");
    const upgrade = target.kind === "sandbox" && sandbox !== undefined && target.billing === sandbox.billing && PLANS[target.plan].units > PLANS[sandbox.plan].units;
    // A downgrade waiting for renewal is undone first, so the prorated charge starts from the plan in use.
    const running = upgrade ? productId(deps.config, { kind: "sandbox", plan: sandbox.plan, billing: sandbox.billing }) : row.product_id;
    const change = deps.db.transaction((): Change => {
      const { extra, refusal } = target.kind === "sandbox" ? upgradeRoom(deps, who.accountId, id, target.plan) : { extra: 0, refusal: null as ErrorCode | null };
      if (refusal) throw new ApiError(refusal);
      const change: Change = { subscription_id: id, product_from: row.product_id, product_via: running === row.product_id ? null : running, product_to: targetId,
        extra_units: extra, sandbox_id: null, units_to: null, ends_at: null };
      noteChange(deps, change);
      return change;
    });
    await makeChange(deps, change, apply, async () => {
      if (change.product_via !== null) await callCreem(deps, who, () => deps.creem.changeProduct(id, running, "proration-none"), "change");
      return callCreem(deps, who, () => deps.creem.changeProduct(id, targetId, upgrade ? "proration-charge-immediately" : "proration-none"), "change");
    });
  });
  return subscriptionView(deps, ownSubscription(deps, who, id));
}

function invalid(): never {
  throw new ApiError("invalid_request");
}

/** A link to Creem's portal for the account: card, invoices, cancel and renew. */
export async function portalLink(deps: Deps, who: Signedin): Promise<string> {
  const customer = accountRow(deps, who.accountId).creem_customer_id;
  if (!customer) throw new ApiError("no_billing_account");
  return callCreem(deps, who, () => deps.creem.portalLink(customer));
}

export interface LicenceStatus {
  active: boolean;
  /** A licence bought on its own, or the one a live sandbox includes. */
  via: "subscription" | "plan" | null;
  subscriptionId: string | null;
}

function licencePlan(deps: Deps, accountId: string) {
  return deps.db.get<{ subscription_id: string | null }>(
    `SELECT s.subscription_id FROM sandboxes s JOIN current_subscriptions b ON b.id=s.subscription_id WHERE s.account_id = ? AND s.state = 'live' AND ${WITH_LICENCE} LIMIT 1`,
    accountId,
  );
}

// A renewing plan has no scheduled end. A plan on its last paid period, or its last with the
// licence before it changes to one without, must still cover the licence renewal. Grants
// provide access without changing paid subscriptions.
function coversRenewal(deps: Deps, accountId: string, renewal: number | null): boolean {
  return !!deps.db.get(
    `SELECT 1 FROM sandboxes s JOIN store_subscriptions b ON b.id = s.subscription_id AND b.account_id = s.account_id
     JOIN accounts a ON a.id = s.account_id
     WHERE s.account_id = ?1 AND a.blocked_at IS NULL AND s.state = 'live' AND ${WITH_LICENCE}
       AND b.kind = 'sandbox' AND b.grant_id IS NULL
       AND ((b.status = 'active' AND s.ends_at IS NULL AND ${WITH_LICENCE_NEXT}) OR
         (b.status IN ('active', 'scheduled_cancel') AND COALESCE(s.ends_at, b.period_end) > ?2 AND COALESCE(s.ends_at, b.period_end) >= ?3))
     LIMIT 1`,
    accountId, deps.clock.now(), renewal,
  );
}

async function stopLicenceRenewal(deps: Deps, id: string): Promise<void> {
  const effects = await oneAtATime(deps, id, async () => {
    const pending = deps.db.get<{ account_id: string }>(
      `SELECT b.account_id FROM pending_licence_cancellations p JOIN store_subscriptions b ON b.id = p.subscription_id
       WHERE p.subscription_id = ? AND b.licence_reactivated = 0`, id,
    );
    if (!pending) return [];
    // A previous request might have succeeded even if its response never reached us.
    const current = await deps.creem.subscription(id);
    if (current.id !== id) throw new Error("Unexpected licence subscription");
    if (!runs(current, deps.clock.now()) || current.status === "scheduled_cancel") {
      return applySubscription(deps, current, null);
    }
    // A refund or cancellation can finish while Creem reads the licence. Check the
    // latest sandbox state against Creem's renewal date immediately before cancelling.
    if (!coversRenewal(deps, pending.account_id, current.periodEnd)) {
      deps.db.run("DELETE FROM pending_licence_cancellations WHERE subscription_id = ?", id);
      return [];
    }
    const result = await deps.creem.cancel(id, "scheduled");
    if (result.id !== id) throw new Error("Unexpected licence cancellation");
    return applySubscription(deps, result, null);
  });
  await runEffects(deps, effects);
}

export function licenceStatus(deps: Deps, accountId: string): LicenceStatus {
  const now = deps.clock.now();
  if (deps.db.get("SELECT 1 FROM accounts WHERE id = ?1 AND blocked_at IS NOT NULL", accountId)) {
    return { active: false, via: null, subscriptionId: null };
  }
  const bought = deps.db
    .all<{ id: string; status: CreemStatus; period_end: number | null }>(
      "SELECT id, status, period_end FROM store_subscriptions WHERE account_id = ?1 AND kind = 'licence'",
      accountId,
    )
    .find((s) => runs({ status: s.status, periodEnd: s.period_end }, now));
  const withPlan = licencePlan(deps, accountId);
  if (withPlan && (!bought || bought.status === "scheduled_cancel")) {
    return { active: true, via: "plan", subscriptionId: withPlan.subscription_id };
  }
  if (bought) return { active: true, via: "subscription", subscriptionId: bought.id };
  return { active: false, via: null, subscriptionId: null };
}

// ---------------------------------------------------------------------------------------------
// The minute job

async function rentalPayments(deps: Deps, sub: CreemSubscription) {
  if (productFor(deps.config, sub.productId)?.kind !== "sandbox") return null;
  // Active normally suffices. For a paid checkout still awaiting delivery
  // the charge can have been reversed while the subscription still says active.
  if (sub.status === "active" && sub.periodEnd !== null && !deps.db.get(
    `SELECT 1 FROM subscriptions s JOIN holds h ON h.id=s.request_id
     WHERE s.id=? AND s.period_end IS NOT NULL AND h.state<>'sold'`, sub.id)) return null;
  return ledger(await deps.creem.payments(sub.customerId), sub.id);
}

// An expired reservation says nothing about the checkout. Even a very old
// checkout must have a final answer. After 14 days the operator is alerted.
async function checkReplacements(deps: Deps, sandbox: string, original: string) {
  const rows = deps.db.all<{id:string; checkout:string|null}>(
    `SELECT h.id,c.creem_checkout_id AS checkout FROM holds h LEFT JOIN store_checkouts c ON c.request_id=h.id
     WHERE h.resumes=? AND h.state<>'sold' AND h.grant_id IS NULL`, sandbox);
  let clear = true;
  for (const row of rows) {
    const checkout = row.checkout && await deps.creem.checkout(row.checkout).catch(() => null);
    if (!checkout || checkout.id !== row.checkout || checkout.requestId !== row.id) { clear = false; continue; }
    if (checkout.status === "expired" && !checkout.subscriptionId) continue;
    clear = false;
    const id = checkout.subscriptionId;
    if (checkout.status === "completed" && id && id !== original) {
      await inTurn(deps, id, async apply => {
        const current = await deps.creem.subscription(id);
        if (current.id === id) apply(current, row.id, await rentalPayments(deps, current));
      });
    }
  }
  return clear;
}

// No permission escapes the queue. The last-reader test, disk check and
// durable decision are synchronous inside one SQLite transaction.
export async function confirmRentalEnd(deps: Deps, sandbox: string, id: string, decide: (started: number) => boolean) {
  return inTurn(deps, id, async (apply, last) => {
    const started = deps.clock.now();
    const plan = deps.db.get<{grant_id:string|null; ends_at:number|null; account_id:string; status:CreemStatus; period_end:number|null}>(
      `SELECT sub.grant_id,s.ends_at,s.account_id,sub.status,sub.period_end FROM sandboxes s
       JOIN current_subscriptions sub ON sub.id=s.subscription_id WHERE s.id=? AND sub.id=? AND s.state='ended'`, sandbox, id);
    if (!plan || !await checkReplacements(deps, sandbox, id)) return false;
    if (plan.grant_id === null) {
      const current = await deps.creem.subscription(id);
      if (current.id !== id || productFor(deps.config, current.productId)?.kind !== "sandbox" ||
          (current.metadata.kuvoAccountId !== undefined && current.metadata.kuvoAccountId !== plan.account_id)) return false;
      const charges = ledger(await deps.creem.payments(current.customerId), id);
      apply(current, undefined, charges);
      if (!charges.complete) return false;
      const term = subscriptionTerm(current, plan.period_end, deps.clock.now(), charges.until);
      // A continuing shared subscription only covers the remaining units.
      if (term.state !== "ended" && (plan.ends_at === null || plan.ends_at > started ||
          current.units === null || current.units !== renewingSandboxes(deps, id).length)) return false;
    } else if (rentalTerm(plan.status, plan.period_end, started, plan.ends_at) !== "ended") return false;
    return deps.db.transaction(() => last() && decide(started));
  });
}

/** Check renewing sandboxes at the end of their paid period, then retry hourly, a few per minute. */
export async function reconcileSubscriptions(deps: Deps, limit = 20): Promise<void> {
  await settleChanges(deps, limit);
  const now = deps.clock.now();
  const pending = deps.db.all<{ subscription_id: string }>(
    "SELECT subscription_id FROM pending_licence_cancellations WHERE subscription_id IN (SELECT id FROM store_subscriptions) ORDER BY rowid LIMIT ?", limit,
  );
  await runEffects(deps, pending.map(row => ({ kind: "stop_licence_renewal", subscriptionId: row.subscription_id })));
  // (A disputed one that couldn't be ended when its dispute came.)
  const disputed = deps.db.all<{ id: string }>(
    `SELECT id FROM store_subscriptions WHERE status <> 'canceled' AND checked_at < ?1 AND id IN (SELECT subscription_id FROM disputes) LIMIT ?2`, now - HOUR, limit);
  for (const { id } of disputed) deps.db.run("UPDATE subscriptions SET checked_at = ?2 WHERE id = ?1", id, now);
  await runEffects(deps, disputed.map(({ id }) => ({ kind: "end_disputed", subscriptionId: id, again: true })));
  const due = deps.db.all<{ id: string }>(
    `SELECT s.id FROM store_subscriptions s
     WHERE (s.kind='sandbox' OR s.status<>'canceled')
       AND NOT EXISTS (SELECT 1 FROM sandboxes b JOIN rental_checks c ON c.sandbox_id=b.id
         WHERE b.subscription_id=s.id AND c.task='disk' AND c.next_at>?4)
       AND (s.status<>'canceled' OR s.period_end IS NULL OR s.period_end > ?4 OR EXISTS
         (SELECT 1 FROM sandboxes b WHERE b.subscription_id=s.id AND b.state='live'))
       AND (
       (s.period_end < ?1 AND s.checked_at < ?1) OR
       (s.kind = 'sandbox' AND ((s.period_end <= ?4 AND s.checked_at < s.period_end) OR (s.period_end IS NULL AND s.checked_at < ?1))) OR
       (s.kind = 'sandbox' AND (s.status = 'active' OR (s.status IN ('scheduled_cancel','canceled') AND s.period_end > ?4)) AND (?3 = 'all' OR s.account_id = ?3)
        AND EXISTS (SELECT 1 FROM holds h WHERE h.id = s.request_id AND h.state <> 'sold')
        AND NOT EXISTS (SELECT 1 FROM disputes d WHERE d.subscription_id = s.id)) OR
       (s.kind = 'sandbox' AND (s.status = 'active' OR (s.status = 'scheduled_cancel' AND s.period_end > ?4)) AND s.checked_at < ?1
        AND EXISTS (SELECT 1 FROM holds h WHERE h.id = s.request_id AND h.state = 'sold')
        AND NOT EXISTS (SELECT 1 FROM disputes d WHERE d.subscription_id = s.id)
        AND NOT EXISTS (SELECT 1 FROM sandboxes b WHERE b.subscription_id = s.id AND b.state = 'live')))
     ORDER BY s.checked_at LIMIT ?2`,
    now - HOUR,
    limit,
    salesAudience(deps, "rentals"),
    now,
  );
  for (const { id } of due) {
    try {
      await inTurn(deps, id, async apply => {
        const current = await deps.creem.subscription(id);
        if (current.id !== id) throw new Error("Subscription mismatch");
        apply(current, undefined, await rentalPayments(deps, current));
      });
    } catch (error) {
      deps.db.run("UPDATE subscriptions SET checked_at = ?2 WHERE id = ?1", id, now);
      console.error(`reading back subscription ${id} failed`, error);
    }
  }
}
