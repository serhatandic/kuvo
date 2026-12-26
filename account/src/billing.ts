// Payments through Creem: checkouts, webhooks, the subscriptions they keep current, plan changes,
// cancelling, the portal and the work licence.
//
// A webhook is only a nudge. Its signature is checked and a repeated event id is ignored, but what
// it says is never acted on: the subscription is read back from Creem's API, and that state is
// applied (applySubscription). The minute job reads back any subscription whose period ended
// without word, so a lost webhook only delays things.

import { addressGroup } from "../../relay/src/address.ts";
import { promisedMode, salesAudience, salesOpen } from "./owner-settings.ts";
import { HOUR } from "./clock.ts";
import { productFor, productId } from "./config.ts";
import { signatureValid, type CreemStatus, type CreemSubscription } from "./creem.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { paymentFailedMail, planEndedMail } from "./mail.ts";
import { PLANS, WITH_LICENCE, WITH_LICENCE_NEXT, type Billing, type PlanId, type Product } from "./plans.ts";
import { spend } from "./rate-limits.ts";
import { CHECKOUT_WAIT, createHold, endSandbox, licenceOnSale, planFits, recordSale, requestErase, reservationOf, resumable, salesState, takeUpgrade, type HoldView, type ReservationView } from "./sales.ts";
import { requireActiveSession, type Signedin } from "./sessions.ts";
import { cancelGrantedSubscription, grantStands, isGranted, takeGrant } from "./grants.ts";
import { EXPORT_WINDOW, MAIN_HOLD, SLOW_AFTER } from "./rentals.ts";
import { afterCheckout, afterDispute, raiseAlert } from "./spikes.ts";
import { notifyWaitlist } from "./waitlist.ts";

type Kind = Product["kind"];

/** What follows a change, done once its transaction has committed. */
type Effect =
  | { kind: "payment_failed"; accountId: string; plan: PlanId | null }
  | { kind: "plan_ended"; accountId: string; plan: PlanId | null }
  | { kind: "stop_licence_renewal"; subscriptionId: string }
  | { kind: "room_freed" }
  | { kind: "late_sale"; subscriptionId: string; made: boolean }
  | { kind: "unmatched_sale"; subscriptionId: string; cancel: boolean; first: boolean }
  | { kind: "dispute"; subscriptionId: string };

// ---------------------------------------------------------------------------------------------
// Checkouts

function ipHashOf(deps: Deps, ip: string): string {
  return deps.hasher.hmac("ip", addressGroup(ip));
}

function recordCheckout(
  deps: Deps,
  row: { requestId: string; creemCheckoutId: string; accountId: string; kind: Kind; holdId: string | null; plan: PlanId | null; billing: Billing; ipHash: string },
): void {
  deps.db.run(
    `INSERT INTO checkouts (request_id, creem_checkout_id, account_id, kind, hold_id, plan, billing, ip_hash, created_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)`,
    row.requestId,
    row.creemCheckoutId,
    row.accountId,
    row.kind,
    row.holdId,
    row.plan,
    row.billing,
    row.ipHash,
    deps.clock.now(),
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
    await notifyWaitlist(deps);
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

/** Opens a Creem checkout for the work licence. Refused while the account already has one (bought or with its plan). */
export async function startLicenceCheckout(deps: Deps, who: Signedin, billing: Billing, ip: string): Promise<{ requestId: string; checkoutUrl: string }> {
  const ipHash = ipHashOf(deps, ip);
  if (deps.db.get("SELECT 1 FROM accounts WHERE id = ?1 AND blocked_at IS NOT NULL", who.accountId)) throw new ApiError("account_blocked");
  if (!licenceOnSale(deps, who.accountId)) throw new ApiError("sales_paused");
  if (licenceStatus(deps, who.accountId).active) throw new ApiError("licence_active");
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
  recordCheckout(deps, { requestId, creemCheckoutId: checkout.id, accountId: who.accountId, kind: "licence", holdId: null, plan: null, billing, ipHash });
  await afterCheckout(deps, ipHash);
  if (!licenceOnSale(deps, who.accountId)) throw new ApiError("sales_paused");
  return { requestId, checkoutUrl: checkout.url };
}

export type CheckoutState = "pending" | "paid" | "declined" | "cancelled" | "expired";

interface HoldRow { state: string; units: number; created_at: number; expires_at: number }
const HOLD_ROW = "SELECT state, units, created_at, expires_at FROM holds WHERE id = ?1 AND account_id = ?2";

/**
 * How one of the buyer's checkouts stands, by a sandbox's hold id or a licence's request id. Only
 * its owner reads it; anyone else's (or none) is not_found. One whose spot ran out is still pending:
 * it can be paid, and older apps go on waiting for it. `reservation` says how its spot stands.
 * One that was charged is never cancelled or expired, even while its sandbox waits for sales to reopen.
 */
export function checkoutState(deps: Deps, who: Signedin, id: string): { id: string; state: CheckoutState; reservation?: ReservationView } {
  const held = deps.db.get<HoldRow>(HOLD_ROW, id, who.accountId);
  if (held) {
    const state: CheckoutState =
      held.state === "sold" ? "paid"
      : charged(deps, id) ? "paid"
      : held.state === "released" ? "cancelled"
      : held.created_at + CHECKOUT_WAIT <= deps.clock.now() ? "expired"
      : "pending";
    return { id, state, ...(state === "pending" ? { reservation: reservationOf(deps, held) } : {}) };
  }
  const licence = deps.db.get<{ created_at: number }>(
    "SELECT created_at FROM checkouts WHERE request_id = ?1 AND account_id = ?2 AND kind = 'licence'", id, who.accountId);
  if (!licence) throw new ApiError("not_found");
  return { id, state: charged(deps, id) ? "paid" : licence.created_at + CHECKOUT_WAIT <= deps.clock.now() ? "expired" : "pending" };
}

/** Whether a checkout was ever paid, by its request id. */
function charged(deps: Deps, requestId: string): boolean {
  return !!deps.db.get("SELECT 1 FROM subscriptions WHERE request_id = ?1 AND paid = 1", requestId);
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
}

interface SandboxRow {
  id: string;
  plan: PlanId;
  billing: Billing;
  state: "live" | "ended";
  ended_reason: "plan_ended" | "chargeback" | null;
  pending_from: number | null;
}

/** A subscription that may be used: paid, being retried, or cancelled but not yet at its period's end. */
export function runs(sub: { status: CreemStatus; periodEnd: number | null }, now: number): boolean {
  if (sub.status === "active" || sub.status === "trialing" || sub.status === "past_due") return true;
  return sub.status === "scheduled_cancel" && sub.periodEnd !== null && now < sub.periodEnd;
}

/** A renewal's new period starts where the old one ended; a little slack for Creem's rounding. */
const RENEWAL_SLACK_MS = HOUR;

/**
 * Brings our records in line with a subscription as Creem reports it. `requestId` names our
 * checkout when the caller already matched it (a completed checkout read back). Returns what to do
 * once committed; a subscription that isn't ours is logged and left alone.
 */
function applySubscription(deps: Deps, sub: CreemSubscription, requestId: string | null): Effect[] {
  const now = deps.clock.now();
  const effects: Effect[] = [];
  deps.db.transaction(() => {
    const known = deps.db.get<SubscriptionRow>(
      "SELECT id, account_id, request_id, kind, product_id, status, period_end FROM subscriptions WHERE id = ?1",
      sub.id,
    );
    const claimed = known?.request_id ?? requestId ?? (typeof sub.metadata.kuvoRequestId === "string" ? sub.metadata.kuvoRequestId : null);
    const checkout = claimed
      ? deps.db.get<CheckoutRow>("SELECT request_id, creem_checkout_id, account_id, kind, hold_id FROM checkouts WHERE request_id = ?1", claimed)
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

    deps.db.run(
      `INSERT INTO subscriptions (id, account_id, request_id, kind, product_id, status, period_start, period_end, checked_at, created_at, paid)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)
       ON CONFLICT (id) DO UPDATE SET product_id = excluded.product_id, status = excluded.status, paid = MAX(paid, excluded.paid),
         period_start = excluded.period_start, period_end = excluded.period_end, checked_at = excluded.checked_at`,
      sub.id,
      checkout.account_id,
      checkout.request_id,
      checkout.kind,
      sub.productId,
      sub.status,
      sub.periodStart,
      sub.periodEnd,
      now,
      // (Kept once it's so. A trial, or a first payment that failed, has paid nothing, also once it's canceled.
      // One first heard of as canceled may have been charged, so it counts as paid.)
      sub.status === "trialing" || sub.status === "unpaid" || (sub.status === "canceled" && known) ? 0 : 1,
    );
    deps.db.run("UPDATE accounts SET creem_customer_id = ?2 WHERE id = ?1 AND creem_customer_id IS NULL", checkout.account_id, sub.customerId);

    const wasRunning = known ? runs({ status: known.status, periodEnd: known.period_end }, now) : false;
    const isRunning = runs(sub, now);
    let plan: PlanId | null = null;

    if (product.kind === "sandbox" && checkout.hold_id) {
      // One subscription bills every sandbox its checkout bought (one, or several of one plan).
      const holdSandboxes = () => deps.db.all<SandboxRow>(
        "SELECT id, plan, billing, state, ended_reason, pending_from FROM sandboxes WHERE hold_id = ?1 ORDER BY created_at, rowid",
        checkout.hold_id,
      );
      let sandboxes = holdSandboxes();
      const hold = deps.db.get<{ state: string; quantity: number; offered_in: string | null }>("SELECT state, quantity, offered_in FROM holds WHERE id = ?", checkout.hold_id);
      if (!sandboxes.length && sub.status === "active" && hold?.state !== "sold") {
        // The payment is confirmed (a trial has paid nothing yet): the hold becomes its sandboxes, over capacity or not.
        // A link given out before closing can still be paid, and gets its sandbox. One that never
        // was waits: commit the subscription and receipt together, and its unsold hold tells the
        // minute job to recheck on reopening. The owner hears of either.
        if (deps.db.get("SELECT 1 FROM disputes WHERE subscription_id = ?", sub.id)) return;
        const closed = !salesOpen(deps, "rentals", checkout.account_id);
        if (closed && (hold?.offered_in == null || hold.offered_in !== promisedMode(deps))) {
          if (known?.status !== "active" || known.period_end !== sub.periodEnd) {
            effects.push({ kind: "late_sale", subscriptionId: sub.id, made: false });
          }
          return;
        }
        recordSale(deps, checkout.hold_id);
        deps.db.run("UPDATE sandboxes SET subscription_id = ?2 WHERE hold_id = ?1", checkout.hold_id, sub.id);
        sandboxes = holdSandboxes();
        // (None: what it was to bring back is gone, which the owner hears of below.)
        if (closed && sandboxes.length) effects.push({ kind: "late_sale", subscriptionId: sub.id, made: true });
      }
      // A sold hold can lose its sandbox to a later subscription, or be paid
      // too late to restore its disk. A renewal after erasure has the same problem.
      const checkCoverage = () => {
        if (sub.status !== "active" || !hold || deps.db.get("SELECT 1 FROM disputes WHERE subscription_id = ?", sub.id)) return;
        const live = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM sandboxes WHERE subscription_id = ? AND state = 'live'", sub.id)!.n;
        if (live >= hold.quantity) return;
        const first = known?.status !== "active" || known.period_end !== sub.periodEnd || hold.state !== "sold";
        if (first || !live) effects.push({ kind: "unmatched_sale", subscriptionId: sub.id, cancel: !live, first });
      };
      if (!sandboxes.length) {
        checkCoverage();
        return;
      }
      let freed = false;
      let ended = false;
      for (const sandbox of sandboxes) {
        deps.db.run("UPDATE sandboxes SET subscription_id = ?2 WHERE id = ?1 AND subscription_id IS NULL", sandbox.id, sub.id);
        plan = applyPlan(deps, sandbox, product, sub, known?.period_end ?? null);
        if (PLANS[plan].units < PLANS[sandbox.plan].units) freed = true;

        if (sandbox.ended_reason === "chargeback") {
          // Stays stopped whatever Creem says next.
        } else if (isRunning && deps.db.get("SELECT 1 FROM rentals WHERE sandbox_id=? AND (erase_requested=1 OR deleted_at IS NOT NULL OR ended_at<=?)", sandbox.id, now - EXPORT_WINDOW)) {
          // Keep the old disk ended. Check billing once every sibling has been considered.
          endSandbox(deps, sandbox.id, "plan_ended");
        } else if (isRunning && sandbox.state === "ended") {
          // Renewed within the window: it comes back with its data, outside the capacity check.
          deps.db.run("UPDATE sandboxes SET state = 'live', ended_at = NULL, ended_reason = NULL WHERE id = ?1", sandbox.id);
        } else if (!isRunning && sandbox.state === "live") {
          endSandbox(deps, sandbox.id, "plan_ended");
          freed = true;
          ended = true;
        }
        if (isRunning && sub.periodEnd !== null && sub.periodEnd > now) {
          deps.db.run("UPDATE rentals SET ended_at=NULL, reminder_day=-1 WHERE sandbox_id=? AND erase_requested=0 AND deleted_at IS NULL AND ended_at>?",
            sandbox.id, now - EXPORT_WINDOW);
        }
      }
      checkCoverage();
      // Said once for the subscription, however many sandboxes it bills.
      if (freed) effects.push({ kind: "room_freed" });
      if (ended) effects.push({ kind: "plan_ended", accountId: checkout.account_id, plan });
    } else if (wasRunning && !isRunning && !licencePlan(deps, checkout.account_id)) {
      effects.push({ kind: "plan_ended", accountId: checkout.account_id, plan: null });
    }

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
        `SELECT id, period_end FROM subscriptions WHERE account_id = ? AND kind = 'licence' AND grant_id IS NULL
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
      effects.push({ kind: "payment_failed", accountId: checkout.account_id, plan });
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

async function runEffects(deps: Deps, effects: Effect[]): Promise<void> {
  for (const effect of effects) {
    try {
      switch (effect.kind) {
        case "stop_licence_renewal":
          await stopLicenceRenewal(deps, effect.subscriptionId);
          break;
        case "unmatched_sale":
          // No rental owns these charges. Earlier periods may have run under a
          // different hold, so a whole-payment refund needs the owner's review.
          await raiseAlert(deps, "refund_failed", "A subscription no longer covers all its sandboxes",
            `Check subscription ${effect.subscriptionId} in Creem and refund any payments for service the buyer did not receive. ` +
            (effect.cancel ? "No sandbox remains on this plan. Kuvo is requesting immediate cancellation. Check that it ends."
              : "Other sandboxes still use this plan. Adjust its quantity before renewal."), effect.first ? 0 : HOUR);
          if (effect.cancel) {
            await endSubscriptionNow(deps, effect.subscriptionId).catch(() =>
              console.error(`Cancellation of unmatched subscription ${effect.subscriptionId} unconfirmed. Will recheck.`));
          }
          break;
        case "late_sale":
          await raiseAlert(deps, "refund_failed", "A sandbox payment arrived while paid rentals were off",
            effect.made
              ? `Subscription ${effect.subscriptionId} is active. Its checkout was opened while paid rentals were on, so its sandbox is made. If it can't run now, cancel the subscription and refund the payment in Creem.`
              : `Subscription ${effect.subscriptionId} is active. Kuvo will check it again when paid rentals reopen. If sales will stay closed, cancel the subscription and refund the payment in Creem.`, 0);
          break;
        case "room_freed":
          await notifyWaitlist(deps);
          break;
        case "payment_failed": {
          const account = accountRow(deps, effect.accountId);
          const link = account.creem_customer_id ? await deps.creem.portalLink(account.creem_customer_id).catch(() => null) : null;
          await deps.mailer.send(paymentFailedMail(account.email, effect.plan, link));
          break;
        }
        case "plan_ended":
          // With rentals on, the rental's expiry clock owns its export notices (including a missed
          // Creem event). The licence and the service without rentals are unchanged.
          if (!deps.providers.enabled() || effect.plan === null) await deps.mailer.send(planEndedMail(accountRow(deps, effect.accountId).email, effect.plan));
          break;
        case "dispute":
          // Stop the billing too: a blocked account isn't charged again.
          await readBack(deps, effect.subscriptionId, () => deps.creem.cancel(effect.subscriptionId, "immediate")).catch((error) =>
            console.error(`cancelling disputed subscription ${effect.subscriptionId} failed`, error),
          );
          await afterDispute(deps);
          break;
      }
    } catch (error) {
      console.error(`after a billing change, ${effect.kind} failed`, error);
    }
  }
}

function accountRow(deps: Deps, accountId: string): { email: string; creem_customer_id: string | null } {
  const row = deps.db.get<{ email: string; creem_customer_id: string | null }>("SELECT email, creem_customer_id FROM accounts WHERE id = ?1", accountId);
  if (!row) throw new Error(`account ${accountId} is gone`);
  return row;
}

/** A dispute or chargeback: the account can't buy again, and the disputed sandbox stops at once. */
function applyDispute(deps: Deps, disputeId: string, subscriptionId: string): Effect[] {
  return deps.db.transaction(() => {
    const sub = deps.db.get<{ account_id: string }>("SELECT account_id FROM subscriptions WHERE id = ?1", subscriptionId);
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
    const effects: Effect[] = [{ kind: "dispute", subscriptionId }];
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
  if (deps.db.get("SELECT 1 FROM webhook_events WHERE id = ?1", eventId)) return "repeat";

  const about = aboutOf(eventType, object as Json);
  const record = (): boolean =>
    deps.db.run("INSERT OR IGNORE INTO webhook_events (id, event_type, received_at) VALUES (?1, ?2, ?3)", eventId, eventType, deps.clock.now()) > 0;
  if (!about?.subscriptionId) return record() ? "ignored" : "repeat";
  const { subscriptionId, checkoutId, disputeId } = about;

  // Read back first (Creem is the truth, and the signature has no timestamp); a failure here
  // answers 503 and Creem tries again later.
  const effects = await oneAtATime(deps, subscriptionId, async (): Promise<Effect[] | null> => {
    let sub: CreemSubscription;
    let requestId: string | null = null;
    try {
      sub = await deps.creem.subscription(subscriptionId);
      if (checkoutId) {
        const checkout = await deps.creem.checkout(checkoutId);
        const ours = deps.db.get<{ request_id: string }>("SELECT request_id FROM checkouts WHERE creem_checkout_id = ?1", checkout.id);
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
      const applied = applySubscription(deps, sub, requestId);
      if (eventType === "dispute.created" && disputeId) applied.push(...applyDispute(deps, disputeId, sub.id));
      const refund = object as Json;
      const transaction = refund.transaction as Json | undefined;
      if (eventType === "refund.created" && sub.status === "canceled" && refund.status === "succeeded" &&
          transaction?.subscription === sub.id && transaction.status === "refunded" &&
          typeof transaction.amount_paid === "number" && transaction.amount_paid > 0 &&
          typeof transaction.refunded_amount === "number" && transaction.refunded_amount >= transaction.amount_paid) {
        for (const { id } of deps.db.all<{ id: string }>("SELECT id FROM sandboxes WHERE subscription_id = ?1", sub.id)) requestErase(deps, id);
      }
      return applied;
    });
  });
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
async function oneAtATime<T>(deps: Deps, subscriptionId: string, work: () => Promise<T>): Promise<T> {
  let lines = readBacks.get(deps);
  if (!lines) readBacks.set(deps, (lines = new Map()));
  const mine = (lines.get(subscriptionId) ?? Promise.resolve()).then(work);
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

/** Asks Creem (`ask` answers the subscription as it stands after) and applies the answer, in turn. */
async function readBack(deps: Deps, subscriptionId: string, ask: () => Promise<CreemSubscription>): Promise<void> {
  await runEffects(deps, await oneAtATime(deps, subscriptionId, async () => applySubscription(deps, await ask(), null)));
}

// ---------------------------------------------------------------------------------------------
// The account's subscriptions

export interface SandboxView {
  id: string;
  plan: PlanId;
  billing: Billing;
  /** `failed`: it couldn't be made, and the admin has been told; a restart of the service tries again. */
  state: "live" | "ended" | "starting" | "ready" | "failed";
  /** A joined sandbox keeps its ready subscription while the provider has it asleep. */
  sleeping?: boolean;
  /** Getting ready for longer than it ever should (SLOW_AFTER): it's still being tried. */
  slow?: boolean;
  /** Failed, and Creem confirmed its payment refunded (its plan has ended). */
  refunded?: boolean;
  computerKey?: string | null;
  /** Until when an ended plan's data can be exported (then it's deleted); null while it runs. */
  exportUntil?: string | null;
  /** While its erase is held because it's still its owner's main computer: when it's erased anyway. */
  erasesAt?: string | null;
  /** Ended: whether Resubscribe brings it back now (apart from whether a new one is on sale). */
  resumable?: boolean;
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
}

/**
 * Whether Resubscribe brings the account's ended sandbox back now: its machine kept and its old plan
 * over for good, and room for it: on its grant while that stands (sales paused or not), else on sale.
 */
function resumableNow(deps: Deps, accountId: string, sandboxId: string, plan: PlanId): boolean {
  let grantId: string | null;
  try { grantId = resumable(deps, accountId, sandboxId, plan).grantId; } catch (error) { if (error instanceof ApiError) return false; throw error; }
  const state = salesState(deps);
  return grantStands(deps, grantId, plan) ? PLANS[plan].units <= state.freeUnits : salesOpen(deps, "rentals", accountId) && planFits(state, plan);
}

function subscriptionView(deps: Deps, row: SubscriptionRow): SubscriptionView {
  const product = productFor(deps.config, row.product_id);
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
  }>("SELECT id, plan, billing, state, pending_plan, pending_billing, over_capacity, created_at FROM sandboxes WHERE subscription_id = ?1 ORDER BY created_at, rowid", row.id)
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
      const state: SandboxView["state"] = rentals ? (neverMade ? "failed" : sandbox.state === "ended" || rental?.erase_requested || rental?.deleted_at != null ||
        row.period_end !== null && row.period_end <= deps.clock.now() ? "ended" : rental?.joined_at != null ? "ready"
        : rental?.phase === "failed" ? "failed" : "starting") : sandbox.state;
      // (A rental row is written at the first minute after the sale: until then, from the sale.)
      const making = rental?.making_since ?? sandbox.created_at;
      return {
        id: sandbox.id,
        plan: sandbox.plan,
        billing: sandbox.billing,
        state,
        ...(state === "ready" && rental ? { sleeping: rental.phase === "sleeping" } : {}),
        ...(state === "starting" && rentals && deps.clock.now() - making > SLOW_AFTER ? { slow: true } : {}),
        ...(state === "failed" && rental?.refund === "done" ? { refunded: true } : {}),
        ...(rentals ? { computerKey: rental?.joined_at != null ? rental.guest_key : null, exportUntil, erasesAt,
          resumable: sandbox.state === "ended" && resumableNow(deps, row.account_id, sandbox.id, sandbox.plan) } : {}),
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
    granted: isGranted(deps, row.id),
    sandbox: sandboxes[0] ?? null,
    sandboxes,
  };
}

const SUBSCRIPTION_COLUMNS = "id, account_id, request_id, kind, product_id, status, period_end";

export function listSubscriptions(deps: Deps, who: Signedin): SubscriptionView[] {
  return deps.db
    .all<SubscriptionRow>(`SELECT ${SUBSCRIPTION_COLUMNS} FROM subscriptions WHERE account_id = ?1 ORDER BY created_at`, who.accountId)
    .map((row) => subscriptionView(deps, row));
}

function ownSubscription(deps: Deps, who: Signedin, id: string): SubscriptionRow {
  const row = deps.db.get<SubscriptionRow>(`SELECT ${SUBSCRIPTION_COLUMNS} FROM subscriptions WHERE id = ?1 AND account_id = ?2`, id, who.accountId);
  if (!row) throw new ApiError("not_found");
  return row;
}

// Check at dispatch, after waiting in the subscription queue and again
// between the two provider calls an upgrade can need.
async function callCreem<T>(deps: Deps, who: Signedin, work: () => Promise<T>): Promise<T> {
  requireActiveSession(deps, who);
  try {
    return await work();
  } catch (error) {
    console.error("a Creem call failed", error);
    throw new ApiError("payments_unavailable");
  }
}

/**
 * Cancels at the end of the paid period; renewing in the portal before then undoes it. A granted
 * plan ends the same way, at the end of its period, as a revoke would (the grant stays, for Resubscribe).
 */
export async function cancelSubscription(deps: Deps, who: Signedin, id: string): Promise<SubscriptionView> {
  const row = ownSubscription(deps, who, id);
  if (isGranted(deps, id)) {
    if (row.status !== "active") throw new ApiError("subscription_ended");
    cancelGrantedSubscription(deps, id);
    return subscriptionView(deps, ownSubscription(deps, who, id));
  }
  if (row.status === "canceled") throw new ApiError("subscription_ended");
  await readBack(deps, id, () => callCreem(deps, who, () => deps.creem.cancel(id, "scheduled")));
  return subscriptionView(deps, ownSubscription(deps, who, id));
}

/**
 * Changes what a subscription buys. A bigger sandbox plan on the same period runs at once and
 * Creem charges the prorated difference; anything else (smaller, or monthly↔yearly) starts at the
 * next renewal and costs nothing now, so there's never a partial refund. A bigger plan, now or at the
 * renewal, takes the room it adds before anything is charged, and is refused where there's none or
 * sales are paused; a smaller one or another billing period never is.
 */
export async function changeSubscription(deps: Deps, who: Signedin, id: string, plan: PlanId | null, billing: Billing): Promise<SubscriptionView> {
  const row = ownSubscription(deps, who, id);
  if (isGranted(deps, id)) throw new ApiError("granted_plan");
  if (row.status !== "active" && row.status !== "trialing") throw new ApiError("subscription_ended");
  const target: Product = row.kind === "sandbox" ? { kind: "sandbox", plan: plan ?? invalid(), billing } : { kind: "licence", billing };
  const targetId = productId(deps.config, target);
  if (targetId === row.product_id) throw new ApiError("same_plan");

  // Every sandbox it bills runs the same plan; the first stands for them.
  const billed = deps.db.all<{ plan: PlanId; billing: Billing; provider: string | null }>(
    `SELECT s.plan, s.billing, COALESCE(r.provider, h.provider) AS provider FROM sandboxes s
     JOIN holds h ON h.id = s.hold_id LEFT JOIN rentals r ON r.sandbox_id = s.id WHERE s.subscription_id = ?1 ORDER BY s.created_at, s.rowid`, id);
  const sandbox = billed[0];
  // A machine whose provider can't change its size keeps its plan; the billing period can still change.
  if (target.kind === "sandbox" && sandbox && target.plan !== sandbox.plan &&
      billed.some((s) => s.provider !== null && deps.providers.get(s.provider)?.capabilities.resize === false)) throw new ApiError("plan_change_unsupported");
  const upgrade = target.kind === "sandbox" && sandbox !== undefined && target.billing === sandbox.billing && PLANS[target.plan].units > PLANS[sandbox.plan].units;
  await readBack(deps, id, async () => {
    const giveBack = target.kind === "sandbox" ? takeUpgrade(deps, who, id, target.plan) : () => {};
    try {
      if (upgrade && sandbox) {
        // A downgrade waiting for renewal is undone first, so the prorated charge starts from the plan in use.
        const running = productId(deps.config, { kind: "sandbox", plan: sandbox.plan, billing: sandbox.billing });
        if (running !== row.product_id) await callCreem(deps, who, () => deps.creem.changeProduct(id, running, "proration-none"));
        return await callCreem(deps, who, () => deps.creem.changeProduct(id, targetId, "proration-charge-immediately"));
      }
      return await callCreem(deps, who, () => deps.creem.changeProduct(id, targetId, "proration-none"));
    } catch (error) {
      giveBack();
      throw error;
    }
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
    `SELECT s.subscription_id FROM sandboxes s WHERE s.account_id = ? AND s.state = 'live' AND ${WITH_LICENCE} LIMIT 1`,
    accountId,
  );
}

// A renewing plan has no scheduled end. A plan on its last paid period, or its last with the
// licence before it changes to one without, must still cover the licence renewal. Grants
// provide access without changing paid subscriptions.
function coversRenewal(deps: Deps, accountId: string, renewal: number | null): boolean {
  return !!deps.db.get(
    `SELECT 1 FROM sandboxes s JOIN subscriptions b ON b.id = s.subscription_id AND b.account_id = s.account_id
     JOIN accounts a ON a.id = s.account_id
     WHERE s.account_id = ?1 AND a.blocked_at IS NULL AND s.state = 'live' AND ${WITH_LICENCE}
       AND b.kind = 'sandbox' AND b.grant_id IS NULL
       AND ((b.status = 'active' AND ${WITH_LICENCE_NEXT}) OR (b.status IN ('active', 'scheduled_cancel') AND b.period_end > ?2 AND b.period_end >= ?3))
     LIMIT 1`,
    accountId, deps.clock.now(), renewal,
  );
}

async function stopLicenceRenewal(deps: Deps, id: string): Promise<void> {
  const effects = await oneAtATime(deps, id, async () => {
    const pending = deps.db.get<{ account_id: string }>(
      `SELECT b.account_id FROM pending_licence_cancellations p JOIN subscriptions b ON b.id = p.subscription_id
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
      "SELECT id, status, period_end FROM subscriptions WHERE account_id = ?1 AND kind = 'licence'",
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

/** Subscriptions whose period ended over an hour ago without word from Creem are read back (a few a minute). */
export async function reconcileSubscriptions(deps: Deps, limit = 20): Promise<void> {
  const now = deps.clock.now();
  const pending = deps.db.all<{ subscription_id: string }>(
    "SELECT subscription_id FROM pending_licence_cancellations ORDER BY rowid LIMIT ?", limit,
  );
  await runEffects(deps, pending.map(row => ({ kind: "stop_licence_renewal", subscriptionId: row.subscription_id })));
  const due = deps.db.all<{ id: string }>(
    `SELECT s.id FROM subscriptions s
     WHERE s.grant_id IS NULL AND s.status <> 'canceled' AND (
       (s.period_end < ?1 AND s.checked_at < ?1) OR
       (s.kind = 'sandbox' AND s.status = 'active' AND (?3 = 'all' OR s.account_id = ?3)
        AND EXISTS (SELECT 1 FROM holds h WHERE h.id = s.request_id AND h.state <> 'sold')
        AND NOT EXISTS (SELECT 1 FROM disputes d WHERE d.subscription_id = s.id)) OR
       (s.kind = 'sandbox' AND s.status = 'active' AND s.checked_at < ?1
        AND EXISTS (SELECT 1 FROM holds h WHERE h.id = s.request_id AND h.state = 'sold')
        AND NOT EXISTS (SELECT 1 FROM disputes d WHERE d.subscription_id = s.id)
        AND NOT EXISTS (SELECT 1 FROM sandboxes b WHERE b.subscription_id = s.id AND b.state = 'live')))
     ORDER BY s.checked_at LIMIT ?2`,
    now - HOUR,
    limit,
    salesAudience(deps, "rentals"),
  );
  for (const { id } of due) {
    try {
      await readBack(deps, id, () => deps.creem.subscription(id));
    } catch (error) {
      deps.db.run("UPDATE subscriptions SET checked_at = ?2 WHERE id = ?1", id, now);
      console.error(`reading back subscription ${id} failed`, error);
    }
  }
}
