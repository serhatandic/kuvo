// "How did you hear about Kuvo?": the app may ask it once, after an account's first purchase. Only
// totals are kept (`heard_from`): nothing says who answered what, or when.
import { DAY } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import type { PlanId } from "./plans.ts";
import type { Signedin } from "./sessions.ts";

export const HEARD_ANSWERS = ["assistant", "search", "x", "youtube", "github", "friend", "other"] as const;
export type HeardAnswer = (typeof HEARD_ANSWERS)[number];
type Product = PlanId | "licence";

/** How long after a purchase it may be asked and answered: what the app sends can come late. */
export const HEARD_WINDOW = DAY;
const LONGEST = 60;

/** A subscription somebody paid for: not one that was given, nor one that only waits for its payment. */
const PAID = "(b.grant_id IS NULL AND CASE WHEN b.kind='sandbox' THEN b.period_end IS NOT NULL ELSE b.paid=1 END)";

interface First { product: Product; heard: number }

/** A purchase by its request id, if it's the account's first paid one and recent: never one that brings a sandbox back. */
function firstPurchase(deps: Deps, who: Signedin, id: string): First | undefined {
  return deps.db.get<First>(
    `SELECT COALESCE(c.plan, 'licence') AS product, c.heard FROM checkouts c
      JOIN store_subscriptions b ON b.request_id = c.request_id LEFT JOIN holds h ON h.id = c.hold_id
      WHERE c.request_id = ?1 AND c.account_id = ?2 AND ${PAID} AND b.created_at > ?3 AND h.resumes IS NULL
        AND NOT EXISTS (SELECT 1 FROM store_subscriptions o WHERE o.account_id = c.account_id AND o.id <> b.id
          AND o.grant_id IS NULL AND (o.paid = 1 OR o.period_end IS NOT NULL))`,
    id, who.accountId, deps.clock.now() - HEARD_WINDOW);
}

/** Whether the app may ask after this purchase. */
export function asksHeard(deps: Deps, who: Signedin, id: string): boolean {
  return firstPurchase(deps, who, id)?.heard === 0;
}

/** Typed words as they're counted: "The  Changelog Podcast " and "the changelog podcast" are one answer. */
export function heardWords(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value !== "string" || Array.from(value).length > LONGEST || /[\uD800-\uDFFF]/u.test(value)) throw new ApiError("invalid_request");
  const words = Array.from(value.normalize("NFKC").replace(/[\p{C}\s]+/gu, " ").trim().toLowerCase()).slice(0, LONGEST).join("");
  // (An email address says who somebody is: only "somewhere else" is counted.)
  return /\S@\S+\.\S/.test(words) ? "" : words;
}

/**
 * Counts one answer for an account's first purchase, once. Asked again (its answer got lost on the
 * way), or for a purchase that isn't asked about, it counts nothing and says nothing of it.
 */
export function countHeard(deps: Deps, who: Signedin, id: string, answer: unknown, typed: unknown): void {
  if (!HEARD_ANSWERS.includes(answer as HeardAnswer)) throw new ApiError("invalid_request");
  const words = heardWords(typed);
  if (words && answer !== "other") throw new ApiError("invalid_request");
  deps.db.transaction(() => {
    const first = firstPurchase(deps, who, id);
    if (!first || !deps.db.run("UPDATE checkouts SET heard = 1 WHERE request_id = ?1 AND heard = 0", id)) return;
    deps.db.run(`INSERT INTO heard_from (answer, words, product, count) VALUES (?1, ?2, ?3, 1)
      ON CONFLICT (answer, words, product) DO UPDATE SET count = count + 1`, answer as string, words, first.product);
  });
}

export interface HeardTotal { answer: HeardAnswer; words?: string; product: Product; count: number }

export function heardTotals(deps: Deps): HeardTotal[] {
  return deps.db.all<{ answer: HeardAnswer; words: string; product: Product; count: number }>(
    "SELECT answer, words, product, count FROM heard_from ORDER BY count DESC, answer, words, product",
  ).map(({ words, ...row }) => ({ ...row, ...(words ? { words } : {}) }));
}

export interface DaySales { day: string; product: Product; sales: number }

/** Paid purchases of the last 90 days by UTC day and product, a checkout with several sandboxes as one; not those that bring one back. */
export function salesByDay(deps: Deps): DaySales[] {
  return deps.db.all<DaySales>(
    `SELECT strftime('%Y-%m-%d', b.created_at / 1000, 'unixepoch') AS day, COALESCE(c.plan, 'licence') AS product, COUNT(*) AS sales
      FROM store_subscriptions b JOIN checkouts c ON c.request_id = b.request_id LEFT JOIN holds h ON h.id = c.hold_id
      WHERE ${PAID} AND h.resumes IS NULL AND b.created_at > ?1 GROUP BY day, product ORDER BY day DESC, product`,
    deps.clock.now() - 90 * DAY);
}
