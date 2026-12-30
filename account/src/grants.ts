// Admin grants: sandboxes with no payment, for the owner's own account (testing real machines
// while sales are paused for everyone else). A grant names an email, a plan and how many
// sandboxes it covers. The grantee rents through the normal flow (POST /holds): the hold is taken
// under capacity like any other (a grant skips only the pause) and becomes a sandbox at once,
// with a subscription the service keeps itself instead of Creem. From there it runs the same
// lifecycle as a paid one. Revoking ends it like a plan that ended: the export window, then deletion.
// The grantee may cancel too: it ends at its period's end, and while its machine is still kept,
// Resubscribe brings the same sandbox back on the same grant.

import { DAY, iso } from "./clock.ts";
import { productId } from "./config.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { salesOpen } from "./owner-settings.ts";
import { PLANS, type Billing, type PlanId } from "./plans.ts";
import { createHold, endSandbox, recordSale, type HoldView, type Resume } from "./sales.ts";
import type { Signedin } from "./sessions.ts";
import { notifyWaitlist } from "./waitlist.ts";

/** A granted subscription's period, renewed by the minute job while the grant stands. */
const PERIOD = 30 * DAY;
/** At most this many sandboxes per grant (as many as an account may have live). */
export const MAX_GRANT_COUNT = 10;

interface GrantRow { id: string; email: string; plan: PlanId; count: number; note: string | null; created_at: number; revoked_at: number | null }

export interface GrantView {
  id: string;
  email: string;
  plan: PlanId;
  count: number;
  /** Places in use, including disks kept for resubscription. Revoked grants retain their final count. */
  used: number;
  note: string | null;
  createdAt: string;
  revokedAt: string | null;
  sandboxes: { id: string; state: "live" | "ended"; phase: string | null }[];
}

// A resubscribe moves the sandbox to a new hold. Count each disk under
// its current hold, including the export window until deletion is confirmed.
const USED = `(SELECT COUNT(*) FROM sandboxes s JOIN holds h ON h.id = s.hold_id
  LEFT JOIN rentals r ON r.sandbox_id = s.id WHERE h.grant_id = g.id
  AND (g.revoked_at IS NOT NULL OR s.state = 'live' OR r.deleted_at IS NULL))`;

function view(deps: Deps, row: GrantRow): GrantView {
  const used = deps.db.get<{ n: number }>(`SELECT ${USED} AS n FROM grants g WHERE g.id = ?1`, row.id)?.n ?? 0;
  const sandboxes = deps.db.all<{ id: string; state: "live" | "ended"; phase: string | null }>(
    `SELECT s.id, s.state, r.phase FROM sandboxes s JOIN holds h ON h.id = s.hold_id
     LEFT JOIN rentals r ON r.sandbox_id = s.id WHERE h.grant_id = ?1 ORDER BY s.created_at`,
    row.id,
  );
  return {
    id: row.id, email: row.email, plan: row.plan, count: row.count, used, note: row.note,
    createdAt: iso(row.created_at), revokedAt: row.revoked_at === null ? null : iso(row.revoked_at), sandboxes,
  };
}

export function createGrant(deps: Deps, email: string, plan: PlanId, count: number, note: string | null): GrantView {
  if (!Number.isSafeInteger(count) || count < 1 || count > MAX_GRANT_COUNT) throw new ApiError("invalid_request");
  const id = randomId("grt");
  deps.db.run("INSERT INTO grants (id, email, plan, count, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    id, email, plan, count, note, deps.clock.now());
  return view(deps, deps.db.get<GrantRow>("SELECT * FROM grants WHERE id = ?1", id)!);
}

/**
 * An explicit handover, once per test subscription, with live payments
 * configured. Keep the original hold (the setup's enrollment receipt), every
 * sandbox and the provider machines. Only the source of renewal changes.
 * Never repurpose a live charge, an ended disk or an unresolved refund.
 */
export function grantTestPlan(deps: Deps, id: string): GrantView {
  const { db, config: { ownerEmail, creem } } = deps;
  if (!ownerEmail || creem.mode !== "live") throw new ApiError("not_found");
  return db.transaction(() => {
    const plan = db.get<{ hold_id: string; plan: PlanId; quantity: number }>(
      `SELECT h.id AS hold_id, s.plan, h.quantity FROM subscriptions b
       JOIN checkouts c ON c.request_id=b.request_id JOIN holds h ON h.id=c.hold_id
       JOIN accounts a ON a.id=b.account_id JOIN sandboxes s ON s.subscription_id=b.id
       WHERE b.id=? AND b.kind='sandbox' AND b.grant_id IS NULL AND c.creem_mode='test'
         AND c.grant_id IS NULL AND h.grant_id IS NULL AND h.state='sold'
         AND a.email=? AND a.blocked_at IS NULL AND b.period_end IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM subscription_changes WHERE subscription_id=b.id)
         AND NOT EXISTS (SELECT 1 FROM disputes WHERE subscription_id=b.id)
         AND NOT EXISTS (SELECT 1 FROM sandboxes t LEFT JOIN rentals r ON r.sandbox_id=t.id
           WHERE t.subscription_id=b.id AND (t.state<>'live' OR t.plan<>s.plan OR t.hold_id<>h.id
             OR r.erase_requested<>0 OR r.deleted_at IS NOT NULL OR r.refund IS NOT NULL))
         AND h.quantity=(SELECT COUNT(*) FROM sandboxes WHERE subscription_id=b.id)`, id, ownerEmail);
    if (!plan) throw new ApiError("not_found");
    const grant = createGrant(deps, ownerEmail, plan.plan, plan.quantity, null);
    const now = deps.clock.now();
    db.run("UPDATE holds SET grant_id=? WHERE id=?", grant.id, plan.hold_id);
    db.run("UPDATE checkouts SET grant_id=? WHERE hold_id=?", grant.id, plan.hold_id);
    db.run(`UPDATE subscriptions SET grant_id=?, status='active', period_start=?, period_end=?, checked_at=?
            WHERE id=?`, grant.id, now, now + PERIOD, now, id);
    db.run(`UPDATE sandboxes SET ends_at=NULL, pending_plan=NULL, pending_billing=NULL, pending_from=NULL, units=?
            WHERE subscription_id=?`, PLANS[plan.plan].units, id);
    db.run("DELETE FROM rental_checks WHERE task='disk' AND sandbox_id IN (SELECT id FROM sandboxes WHERE subscription_id=?)", id);
    return view(deps, db.get<GrantRow>("SELECT * FROM grants WHERE id=?", grant.id)!);
  });
}

export function listGrants(deps: Deps): GrantView[] {
  return deps.db.all<GrantRow>("SELECT * FROM grants ORDER BY created_at").map((row) => view(deps, row));
}

/** The account's standing grant for `plan` with `quantity` sandboxes left on it, if any. */
function standingGrant(deps: Deps, email: string, plan: PlanId, quantity = 1): string | null {
  return deps.db.get<{ id: string }>(
    `SELECT g.id FROM grants g WHERE g.email = ?1 AND g.plan = ?2 AND g.revoked_at IS NULL AND ${USED} + ?3 <= g.count
     ORDER BY g.created_at LIMIT 1`,
    email, plan, quantity,
  )?.id ?? null;
}

/**
 * The plans the account may take on a grant right now (shown on sale to it, even while paused), each
 * with the most sandboxes one grant still has room for (what one rent can take on it at once).
 */
export function grantedPlans(deps: Deps, who: Signedin): Map<PlanId, number> {
  const room = new Map<PlanId, number>();
  for (const row of deps.db.all<{ plan: PlanId; room: number }>(
    `SELECT g.plan, MAX(g.count - ${USED}) AS room FROM grants g WHERE g.email = ?1 AND g.revoked_at IS NULL GROUP BY g.plan`, who.email)) {
    if (row.room > 0) room.set(row.plan, row.room);
  }
  return room;
}

/** Whether `grantId` still stands for `plan`: a sandbox made on it comes back on it again. */
export function grantStands(deps: Deps, grantId: string | null, plan: PlanId): boolean {
  return grantId !== null && deps.db.get("SELECT 1 FROM grants WHERE id = ?1 AND plan = ?2 AND revoked_at IS NULL", grantId, plan) !== undefined;
}

/**
 * The rent flow for a granted plan: hold it (capacity, the account's limits and blocks apply; the
 * pause doesn't), and make the sandbox at once with a subscription that has no Creem behind it.
 * Null when the account has no grant for the plan, so the caller opens a Creem checkout instead.
 * The app opens `checkoutUrl` as it would Creem's: here it's the page a buyer lands on after paying,
 * and the hold already reads `paid`.
 */
export function takeGrant(deps: Deps, who: Signedin, plan: PlanId, billing: Billing, rentalSetup: string | null,
  resumes: Resume | null = null, quantity = 1): (HoldView & { checkoutUrl: string; state: "paid" }) | null {
  return deps.db.transaction(() => {
    // A sandbox coming back uses its own grant again, if that still stands for this plan; else it's paid for.
    const grant = resumes
      ? (grantStands(deps, resumes.grantId, plan) ? resumes.grantId : null)
      : standingGrant(deps, who.email, plan, quantity);
    if (!grant) {
      // A larger quantity must never silently convert a grant into a paid order.
      if (!resumes && quantity > 1 && standingGrant(deps, who.email, plan)) {
        throw new ApiError(salesOpen(deps, "rentals", who.accountId) ? "sandbox_limit" : "sales_paused");
      }
      return null;
    }
    const now = deps.clock.now();
    const hold = createHold(deps, who, plan, billing, "", rentalSetup, grant, resumes, quantity);
    recordSale(deps, hold.id);
    deps.db.run(
      `INSERT INTO checkouts (request_id, creem_checkout_id, account_id, kind, hold_id, plan, billing, ip_hash, created_at, grant_id)
       VALUES (?1, ?2, ?3, 'sandbox', ?1, ?4, ?5, '', ?6, ?7)`,
      hold.id, `grant_${hold.id}`, who.accountId, plan, billing, now, grant,
    );
    const subscription = randomId("grs");
    deps.db.run(
      `INSERT INTO subscriptions (id, account_id, request_id, kind, product_id, status, period_start, period_end, checked_at, created_at, grant_id)
       VALUES (?1, ?2, ?3, 'sandbox', ?4, 'active', ?5, ?6, ?5, ?5, ?7)`,
      subscription, who.accountId, hold.id, productId(deps.config, { kind: "sandbox", plan, billing }), now, now + PERIOD, grant,
    );
    deps.db.run("UPDATE sandboxes SET subscription_id = ?2 WHERE hold_id = ?1", hold.id, subscription);
    return { ...hold, checkoutUrl: deps.config.creem.successUrl, state: "paid" as const };
  });
}

/**
 * Ends a grant and every sandbox made from it, as a plan ends: the subscription is cancelled now,
 * the sandbox stops being live (its units free up), and the rental broker stops the machine, keeps
 * it for the export window with the usual mails, then deletes it. Older clients can still
 * send `erase`, but cannot shorten the export window.
 */
export async function revokeGrant(deps: Deps, id: string, _erase = false): Promise<GrantView> {
  const now = deps.clock.now();
  const freed = deps.db.transaction(() => {
    const row = deps.db.get<GrantRow>("SELECT * FROM grants WHERE id = ?1", id);
    if (!row) throw new ApiError("not_found");
    deps.db.run("UPDATE grants SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL", id, now);
    deps.db.run(
      `UPDATE subscriptions SET status = 'canceled', period_end = MIN(COALESCE(period_end, ?2), ?2), checked_at = ?2
       WHERE grant_id = ?1 AND status <> 'canceled'`,
      id, now,
    );
    let freed = false;
    for (const sandbox of deps.db.all<{ id: string }>("SELECT s.id FROM sandboxes s JOIN holds h ON h.id = s.hold_id WHERE h.grant_id = ?1", id)) {
      if (endSandbox(deps, sandbox.id, "plan_ended")) freed = true;
    }
    return freed;
  });
  if (freed) notifyWaitlist(deps);
  return view(deps, deps.db.get<GrantRow>("SELECT * FROM grants WHERE id = ?1", id)!);
}

/** The grantee cancels: it stops renewing and ends at its period's end. */
export function cancelGrantedSubscription(deps: Deps, subscriptionId: string): void {
  deps.db.run("UPDATE subscriptions SET status = 'scheduled_cancel', checked_at = ?2 WHERE id = ?1 AND grant_id IS NOT NULL AND status = 'active'",
    subscriptionId, deps.clock.now());
}

/** The grantee cancels one of several: it ends at the period's end, and the others run on. */
export function cancelGrantedSandbox(deps: Deps, subscriptionId: string, sandboxId: string): void {
  deps.db.run("UPDATE sandboxes SET ends_at = (SELECT period_end FROM subscriptions WHERE id = ?1) WHERE id = ?2 AND subscription_id = ?1",
    subscriptionId, sandboxId);
}

/**
 * The minute job: a standing grant's subscription runs on, a period at a time, so its lease never
 * lapses; one its grantee cancelled ends at its period's end, as a revoke would end it.
 */
export async function renewGrants(deps: Deps): Promise<void> {
  const now = deps.clock.now();
  const freed = deps.db.transaction(() => {
    deps.db.run(
      `UPDATE subscriptions SET period_start = ?1, period_end = ?1 + ?2, checked_at = ?1
       WHERE grant_id IS NOT NULL AND status = 'active' AND period_end < ?1 + ?2 - ?3
         AND (SELECT revoked_at FROM grants WHERE id = subscriptions.grant_id) IS NULL`,
      now, PERIOD, DAY,
    );
    let freed = false;
    for (const sub of deps.db.all<{ id: string }>(
      "SELECT id FROM subscriptions WHERE grant_id IS NOT NULL AND status = 'scheduled_cancel' AND period_end <= ?1", now)) {
      deps.db.run("UPDATE subscriptions SET status = 'canceled', checked_at = ?2 WHERE id = ?1", sub.id, now);
      for (const sandbox of deps.db.all<{ id: string }>("SELECT id FROM sandboxes WHERE subscription_id = ?1", sub.id)) {
        if (endSandbox(deps, sandbox.id, "plan_ended")) freed = true;
      }
    }
    return freed;
  });
  if (freed) notifyWaitlist(deps);
}

/** Whether a subscription is a grant's: Creem has never heard of it, so nothing asks Creem about it. */
export function isGranted(deps: Deps, subscriptionId: string): boolean {
  return deps.db.get("SELECT 1 FROM subscriptions WHERE id = ?1 AND grant_id IS NOT NULL", subscriptionId) !== undefined;
}
