// Kuvo Account, held by the setup, never by the desktop client.
import { BYTES, bool, list, literal, nullable, number, object, string, words, type RouteShape } from "../shape";

export const PLAN = words("starter", "pro", "max");
export const BILLING = words("monthly", "yearly");
const PRICE = { name: string, currency: literal("USD"), monthlyCents: number, yearlyCents: number };
const SIZE = { "cpus?": number, "memoryGb?": number, "diskGb?": number };
const IDENTITY = object({ id: string, email: string, "created?": bool });
export const RENTAL = object({
  id: string, plan: PLAN, billing: BILLING, state: words("starting", "ready", "failed", "renewal_failed", "paused", "live", "ended"),
  "name?": string, "computerKey?": nullable(string), "region?": string, ...SIZE,
  pendingPlan: nullable(PLAN), pendingBilling: nullable(BILLING), overCapacity: bool,
});
const SUBSCRIPTION = object({ id: string, kind: words("sandbox", "licence"), status: string, billing: BILLING, periodEnd: nullable(string), sandbox: nullable(RENTAL) });
export const COMPUTER_SANDBOX = object({
  ...RENTAL.object, subscriptionId: string, renews: nullable(string), status: string,
});
const CHECKOUT = object({ id: string, plan: PLAN, billing: BILLING, units: number, expiresAt: string, checkoutUrl: string, "state?": words("pending", "paid", "declined", "cancelled", "expired") });
const CHECKOUT_STATUS = object({ id: string, state: words("pending", "paid", "declined", "cancelled", "expired") });
const ACCOUNT_ERROR = object({ "message?": string, "reason?": string, "retryAfterSeconds?": number, "attemptsLeft?": number });
const ACCOUNT_ERRORS = Object.fromEntries([400, 401, 403, 404, 409, 413, 429, 500, 502, 503].map(status => [status, ACCOUNT_ERROR]));
export const ACCOUNT_ROUTES: RouteShape[] = [
  { route: "GET kuvo/account/availability", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({
    sales: words("open", "paused"), "sandboxLimit?": number,
    plans: list(object({ ...PRICE, ...SIZE, id: PLAN, units: number, available: bool, includesLicence: bool })),
    licence: object(PRICE),
  }) } },
  { route: "POST kuvo/account/signin/start", feature: "account.plans", body: object({ email: string, "idempotencyKey?": string }), answers: { ...ACCOUNT_ERRORS, 202: object({ challengeId: string, expiresAt: string, resendAt: string }) } },
  { route: "POST kuvo/account/signin/verify", feature: "account.plans", body: object({ challengeId: string, code: string }), answers: { ...ACCOUNT_ERRORS, 200: object({ account: IDENTITY, sessionId: string }) } },
  { route: "GET kuvo/account/me", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({ account: nullable(IDENTITY), sessionId: nullable(string) }) } },
  { route: "GET kuvo/account/sessions", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({ sessions: list(object({ id: string, label: string, createdAt: string, lastUsedAt: string, current: bool })) }) } },
  { route: "DELETE kuvo/account/sessions/:id", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 204: BYTES } },
  { route: "POST kuvo/account/holds", feature: "account.plans", body: object({ plan: PLAN, billing: BILLING }), answers: { ...ACCOUNT_ERRORS, 201: CHECKOUT } },
  { route: "GET kuvo/account/holds/:id", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: CHECKOUT_STATUS } },
  { route: "DELETE kuvo/account/holds/:id", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 204: BYTES } },
  { route: "GET kuvo/account/subscriptions", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({ subscriptions: list(SUBSCRIPTION) }) } },
  { route: "POST kuvo/account/subscriptions/:id/change", feature: "account.plans", body: object({ "plan?": PLAN, billing: BILLING }), answers: { ...ACCOUNT_ERRORS, 200: SUBSCRIPTION } },
  { route: "POST kuvo/account/subscriptions/:id/cancel", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: SUBSCRIPTION } },
  { route: "POST kuvo/account/billing/portal", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({ url: string }) } },
  { route: "GET kuvo/account/licence", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 200: object({ active: bool, via: nullable(words("subscription", "plan")), subscriptionId: nullable(string) }) } },
  { route: "POST kuvo/account/licence/checkout", feature: "account.plans", body: object({ billing: BILLING }), answers: { ...ACCOUNT_ERRORS, 201: object({ requestId: string, checkoutUrl: string }) } },
  { route: "POST kuvo/account/waitlist", feature: "account.plans", body: object({ plan: PLAN, "email?": string, "turnstileToken?": string }), answers: { ...ACCOUNT_ERRORS, 202: object({ joined: bool }) } },
  { route: "DELETE kuvo/account/waitlist", feature: "account.plans", answers: { ...ACCOUNT_ERRORS, 204: BYTES } },
];
