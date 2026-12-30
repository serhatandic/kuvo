// The service: HTTP routes over the modules, and the minute job. Requests and answers are the
// web's Request and Response; http.ts carries them over node:http.

import { paidPage } from "./paid-page.ts";
import { html } from "./html.ts";
import { browserSession, ownerPage, webSignIn } from "./admin.ts";
import { initPaymentStore } from "./payment-store.ts";
import { initOwnerSettings } from "./owner-settings.ts";
import {
  cancelSandbox,
  cancelSubscription,
  changeSubscription,
  checkoutState,
  confirmRentalEnd,
  endCancelledSandboxes,
  handleCreemWebhook,
  licenceStatus,
  listSubscriptions,
  portalLink,
  reconcileSubscriptions,
  recheckLicence,
  startLicenceCheckout,
  startSandboxCheckout,
} from "./billing.ts";
import { SANDBOX_PAID_PATH } from "./config.ts";
import { mainComputerSeen, Rentals } from "./rentals.ts";
import { alertOverdue } from "./rental-checks.ts";
import { refundFailedRentals, undoDoubledLicences } from "./refunds.ts";
import { Analytics } from "./analytics.ts";
import { secretsEqual, sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ERASE } from "./rental-term.ts";
import { ApiError } from "./errors.ts";
import { checkProviderAccess, checkProviderAlarms, endPause, openPause, openProviderPause } from "./pauses.ts";
import { parseBilling, parsePlanId, type Billing, type PlanId } from "./plans.ts";
import { acceptFeedback, retryFeedback } from "./feedback.ts";
import { pruneRateCounters, spend } from "./rate-limits.ts";
import { sendNext } from "./release-mail.ts";
import { sendPost } from "./outbox.ts";
import {
  answerToken,
  eraseReleaseLists,
  joinReleaseList,
  parseAnswerSystem,
  parseReleaseList,
  pruneAnswerTokens,
  saveAnswers,
  unsubscribe,
  type Answers,
  type ReleaseList,
} from "./release-lists.ts";
import { countHeard } from "./heard.ts";
import { availability, expireHolds, overview, releaseHold, setCapacity } from "./sales.ts";
import { authenticate, listSessions, revokeSession, WEB_LIFETIME, type Signedin } from "./sessions.ts";
import { checkIdempotencyKey, normalizeEmail, pruneSignIn, startSignIn, verifySignIn } from "./signin.ts";
import { endFlag, pruneSpikeData } from "./spikes.ts";
import { joinWaitlist, leaveWaitlist, notifyWaitlist } from "./waitlist.ts";
import { createGrant, grantTestPlan, grantedPlans, listGrants, renewGrants, revokeGrant } from "./grants.ts";

type Body = Record<string, unknown>;

/** The only routes the website's pages call from the browser: the waitlist form, and its two questions after. */
const WEBSITE_PATHS = new Set(["/v1/waitlist", "/v1/waitlist/answers"]);

/**
 * All a rented computer may ask of the service, through the broker host: its own claim and
 * heartbeat. Anything else asked on that host is not found, whatever key comes with it.
 */
const BROKER_ROUTE = /^\/v1\/rentals\/sbx_[A-Za-z0-9_]{1,76}\/(claim|heartbeat)$/;

/** Headers a proxy in front sets: a request that has one didn't come over the private network. */
const PROXIED = ["x-real-ip", "x-forwarded-for", "cf-connecting-ip", "forwarded"];

class Ctx {
  readonly deps: Deps;
  readonly request: Request;
  readonly url: URL;
  readonly params: Record<string, string>;
  readonly #clientIp: string | null;

  constructor(deps: Deps, request: Request, url: URL, params: Record<string, string>, clientIp: string | null) {
    this.deps = deps;
    this.request = request;
    this.url = url;
    this.params = params;
    this.#clientIp = clientIp;
  }

  header(name: string): string | null {
    return this.request.headers.get(name);
  }

  param(name: string): string {
    const value = this.params[name];
    if (value === undefined) throw new Error(`route has no :${name}`);
    return value;
  }

  /** The client's address, as nginx in front gives it (or the socket's, locally). */
  ip(): string {
    if (!this.#clientIp) throw new ApiError("no_client_address");
    return this.#clientIp;
  }

  /** A JSON body. It must say it's JSON: a browser can send other types from any site without asking first. */
  async body(): Promise<Body> {
    if (!/^application\/json\s*(;|$)/i.test(this.header("content-type") ?? "")) throw new ApiError("invalid_request");
    const value: unknown = await this.request.json().catch(() => null);
    if (typeof value !== "object" || value === null || Array.isArray(value)) throw new ApiError("invalid_request");
    return value as Body;
  }

  signedIn(): Signedin {
    const who = authenticate(this.deps, this.header("authorization"));
    mainComputerSeen(this.deps, who.accountId, this.header("kuvo-main-computer"));
    return who;
  }

  requireAdmin(browser: boolean): Signedin | null {
    spend(this.deps, "admin_ip", this.ip());
    if (browser) return browserSession(this.deps, this.request);
    const key = this.header("authorization")?.match(/^Bearer (\S+)$/)?.[1];
    if (!key || !secretsEqual(key, this.deps.config.adminKey)) throw new ApiError("not_found");
    return null;
  }
}

type Handler = (c: Ctx) => Promise<Response> | Response;

interface Route {
  method: string;
  segments: string[];
  handler: Handler;
}

function json(value: unknown, status = 200): Response {
  return Response.json(value, { status });
}

// A holder already checks whether its session was retired. Tell it if it also missed
// a change (for example, a refund while its sandbox slept). Room to switch to a
// different plan matters only when opening Plans, never to a computer at rest.
const PLAN_REVISION = "kuvo-plan-revision";
function withPlanRevision(deps: Deps, account: string, response: Response, subscriptions: ReturnType<typeof listSubscriptions>): Response {
  // The holder must invite a claimed machine before it can join, and remove it
  // once deletion is accepted. Neither transition need change a displayed row.
  const connections = deps.db.all(
    `SELECT r.sandbox_id, r.setup_id, r.guest_key, r.joined_at IS NOT NULL AS joined,
            r.erase_requested = ?2 OR r.deleted_at IS NOT NULL AS revoke
       FROM sandboxes s JOIN rentals r ON r.sandbox_id = s.id
      WHERE s.account_id = ?1 AND s.subscription_id IS NOT NULL ORDER BY r.sandbox_id`,
    account, ERASE.accepted,
  );
  const state = JSON.stringify([subscriptions, connections], (name, value) => name === "changes" ? undefined : value);
  response.headers.set(PLAN_REVISION, sha256Hex(state));
  return response;
}

function noContent(): Response {
  return new Response(null, { status: 204 });
}

function noStore(response: Response): Response {
  response.headers.set("cache-control", "no-store");
  return response;
}

function text(value: unknown, maxLength: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > maxLength) throw new ApiError("invalid_request");
  return value;
}

function optionalText(value: unknown, maxLength: number): string | null {
  return value === undefined || value === null ? null : text(value, maxLength);
}

function email(value: unknown): string {
  const normalized = normalizeEmail(value);
  if (!normalized) throw new ApiError("invalid_email");
  return normalized;
}

function sandboxIds(value: unknown): string[] {
  if (value === undefined) return [];
  return Array.isArray(value) && value.length <= 100 ? value.map((id) => text(id, 100)) : invalid();
}

function plan(value: unknown): PlanId {
  return parsePlanId(value) ?? invalid();
}

function releaseList(value: unknown): ReleaseList {
  return parseReleaseList(value) ?? invalid();
}

function billing(value: unknown): Billing {
  return parseBilling(value) ?? invalid();
}

function invalid(): never {
  throw new ApiError("invalid_request");
}

function safeDecode(part: string): string | null {
  try {
    return decodeURIComponent(part);
  } catch {
    return null;
  }
}

export interface Service {
  /** Answers one request; `clientIp` is null when the address it should come from is missing. */
  handle(request: Request, clientIp: string | null): Promise<Response>;
  /** The minute job: holds that ran out, subscriptions to read back, providers' alarms, old rows. */
  everyMinute(): Promise<void>;
  pendingRentalWakes(): Promise<void>;
  /** The release email's next one, if the owner has started it and its limits allow (release-mail.ts). */
  releaseMail(): Promise<void>;
  /** One round of the mail waiting to go out: how many it tried. */
  sendPost(): Promise<number>;
  /** At start, with rentals on: what each provider's key may not read that the service uses. */
  checkAccess(): Promise<void>;
}

export async function createService(deps: Deps): Promise<Service> {
  initPaymentStore(deps);
  await deps.creem.checkKey();
  initOwnerSettings(deps);
  const websiteHosts = Array.from(deps.config.websiteOrigins, origin => new URL(origin).hostname);
  const routes: Route[] = [];
  const rentals = deps.config.rentals && deps.providers.enabled() ? new Rentals(deps, confirmRentalEnd) : null;
  const requireRentals = () => { if (!rentals) throw new ApiError("not_found"); return rentals; };
  const analytics = deps.config.openPanel ? new Analytics(deps.config.openPanel, deps.clock) : null;
  const route = (method: string, path: string, handler: Handler) => routes.push({ method, segments: path.split("/").filter(Boolean), handler });
  const admin = (method: string, path: string, handler: Handler) =>
    route(method, `/v1/admin${path}`, handler);

  route("GET", "/health", () => {
    deps.db.get("SELECT 1");
    return new Response("ok");
  });

  // Public, anonymous and separate from account identity and its database.
  route("POST", "/analytics/v1/batch", async (c) => {
    if (c.url.pathname !== "/analytics/v1/batch") return json({ error: "not_found" }, 404);
    if (!analytics) return json({ error: "analytics_unavailable" }, 503);
    try {
      return await analytics.batch(await c.body(), c.ip());
    } catch (error) {
      if (error instanceof ApiError) return error.toResponse();
      console.error("analytics: request failed");
      return json({ error: "internal" }, 500);
    }
  });

  // Public. Signed in (the box sends its session when it has one), an admin's grant shows its
  // plans on sale to that account; a session that doesn't check out just sees what anyone sees.
  route("GET", "/v1/availability", (c) => {
    let granted = new Map<PlanId, number>();
    let accountId: string | null = null;
    if (c.header("authorization")) {
      try {
        const who = c.signedIn();
        accountId = who.accountId;
        granted = grantedPlans(deps, who);
      } catch (error) { if (!(error instanceof ApiError)) throw error; }
    }
    return json(availability(deps, granted, accountId));
  });

  route("POST", "/v1/feedback", async (c) => {
    await acceptFeedback(deps, await c.body(), c.ip(), c.header("kuvo-feedback-install"), c.header("idempotency-key"));
    return json({ accepted: true }, 202);
  });

  route("POST", "/v1/signin/start", async (c) => {
    const input = await c.body();
    const answer = await startSignIn(deps, {
      email: email(input.email),
      idempotencyKey: checkIdempotencyKey(c.header("idempotency-key")),
      ip: c.ip(),
    });
    return json(answer, 202);
  });

  // A setup can recognise its own computer without learning any account details.
  route("POST", "/v1/signin/holder", async (c) => {
    const setupId = text((await c.body()).setupId, 26);
    if (!/^set_[A-Za-z0-9_-]{22}$/.test(setupId)) invalid();
    const session = deps.db.get<{ holder: string }>(
      "SELECT holder FROM sessions WHERE setup_id = ?1 AND revoked_at IS NULL", setupId,
    );
    return json({ holder: session?.holder ?? null });
  });

  for (const recover of [false, true]) route("POST", recover ? "/v1/signin/recover" : "/v1/signin/verify", async (c) => {
    const input = await c.body();
    const setupId = recover || input.setupId !== undefined ? text(input.setupId, 26) : null;
    const holder = setupId ? text(input.holder, 43) : null;
    const replacement = recover ? text(input.token, 47) : null;
    if (setupId !== null && !/^set_[A-Za-z0-9_-]{22}$/.test(setupId)) invalid();
    if (holder !== null && !/^[A-Za-z0-9_-]{43}$/.test(holder)) invalid();
    if (replacement !== null && !/^kas_[A-Za-z0-9_-]{43}$/.test(replacement)) invalid();
    return json(
      verifySignIn(deps, {
        setupId, holder, replacement,
        challengeId: text(input.challengeId, 100),
        code: text(input.code, 40),
        label: optionalText(input.label, 100) ?? "Kuvo",
        ip: c.ip(),
      }),
    );
  });

  // Joins the sandbox waitlist (`plan`) or a release list (`list`: launch, windows, linux), never
  // both. Joining needs an email: the session's own, or one typed on the website, which passes the
  // human check. Single opt-in: it counts at once and nothing is mailed for it.
  route("POST", "/v1/waitlist", async (c) => {
    const input = await c.body();
    if (input.list !== undefined && input.plan !== undefined) invalid();
    const who = c.header("authorization") ? c.signedIn() : null;
    if (who) {
      if (input.list !== undefined) joinReleaseList(deps, who.email, releaseList(input.list));
      else joinWaitlist(deps, who.email, plan(input.plan), true);
      return json({ joined: true }, 202);
    }
    const ip = c.ip();
    spend(deps, "waitlist_join_ip", ip);
    const address = email(input.email);
    const list = input.list !== undefined ? releaseList(input.list) : null;
    const planId = list ? null : plan(input.plan);
    if (!(await deps.humanCheck.verify(optionalText(input.turnstileToken, 4096), ip, websiteHosts))) throw new ApiError("human_check_failed");
    // The same answer whether or not the address was on the list already: a release list's join
    // gets an answer token either way (release-lists.ts › Answers).
    if (!list) {
      joinWaitlist(deps, address, planId!, false);
      return json({ joined: true }, 202);
    }
    const added = joinReleaseList(deps, address, list);
    return json({ joined: true, answerToken: answerToken(deps, address, added && list === "launch") }, 202);
  });

  // The two optional things the website asks right after a launch-list join: `system` (mac,
  // windows, linux, or null to take it back) and `sandboxes` (true or false). The join's answer
  // token is all it needs; one that saves nothing gets the same answer.
  route("POST", "/v1/waitlist/answers", async (c) => {
    const input = await c.body();
    spend(deps, "waitlist_answers_ip", c.ip());
    const token = text(input.answerToken, 100);
    const answers: Answers = {};
    if (input.system !== undefined) answers.system = input.system === null ? null : (parseAnswerSystem(input.system) ?? invalid());
    if (input.sandboxes !== undefined) {
      if (typeof input.sandboxes !== "boolean") invalid();
      answers.sandboxes = input.sandboxes;
    }
    if (answers.system === undefined && answers.sandboxes === undefined) invalid();
    saveAnswers(deps, token, answers);
    return json({ saved: true }, 202);
  });

  // The unsubscribe link in a release list's mail. Opening it unsubscribes at once and lands on the
  // website's page saying so; posting to it is the mail app's own button (RFC 8058: List-Unsubscribe-Post,
  // body `List-Unsubscribe=One-Click`). The token in the link is all it needs.
  route("GET", "/v1/unsubscribe", (c) => {
    const list = unsubscribe(deps, c.url.searchParams.get("token") ?? "");
    if (!list) return html(`<p>That unsubscribe link doesn't work. Write to hello@kuvo.run and we'll take you off the list.</p>`, 404);
    return new Response(null, { status: 303, headers: { location: new URL("/unsubscribed/", deps.config.websiteUrl).toString(), "referrer-policy": "no-referrer" } });
  });

  route("POST", "/v1/unsubscribe", (c) => {
    if (!unsubscribe(deps, c.url.searchParams.get("token") ?? "")) throw new ApiError("not_found");
    return json({ unsubscribed: true });
  });

  // Where Creem sends the buyer's browser once a sandbox is paid (CHECKOUT_SUCCESS_URL's default).
  // Anyone may open it: it reads nothing from the request (Creem's query included) and says
  // nothing about the purchase. The app shows the sandbox itself.
  route("GET", SANDBOX_PAID_PATH, paidPage);

  // Creem's webhooks: the raw body, so its signature can be checked.
  route("POST", "/v1/webhooks/creem", async (c) => {
    const outcome = await handleCreemWebhook(deps, await c.request.text(), c.header("creem-signature"));
    return json({ received: true, outcome });
  });

  // Signed in.
  route("GET", "/v1/me", (c) => {
    const who = c.signedIn();
    // Bind a pre-upgrade session, or refresh the routing hint after an online handover.
    const info = c.header("kuvo-account-holder")?.match(/^(set_[A-Za-z0-9_-]{22}) ([A-Za-z0-9_-]{43})$/);
    if (info) deps.db.run(
      `UPDATE OR IGNORE sessions SET setup_id = ?1, holder = ?2
       WHERE id = ?3 AND (setup_id IS NULL OR setup_id = ?1) AND holder IS NOT ?2`,
      info[1]!, info[2]!, who.sessionId,
    );
    const answer = json({ account: { id: who.accountId, email: who.email }, sessionId: who.sessionId });
    return c.header(PLAN_REVISION) === "1" ? withPlanRevision(deps, who.accountId, answer, listSubscriptions(deps, who)) : answer;
  });

  route("GET", "/v1/sessions", (c) => json({ sessions: listSessions(deps, c.signedIn()) }));

  route("DELETE", "/v1/sessions/:id", (c) => {
    revokeSession(deps, c.signedIn(), c.param("id"));
    return noContent();
  });

  // Holding a plan opens its checkout: the answer carries Creem's link for the browser.
  route("POST", "/v1/holds", async (c) => {
    const input = await c.body();
    const who = c.signedIn();
    const setup = input.setupId === undefined ? null : text(input.setupId, 26);
    if (setup !== null && !/^set_[A-Za-z0-9_-]{22}$/.test(setup)) invalid();
    // An ended sandbox of the account's to bring back, with its machine, instead of a new one.
    const resubscribe = input.resubscribe === undefined ? null : text(input.resubscribe, 100);
    // Several sandboxes of the plan in one checkout (1 to 10).
    const count = input.count === undefined ? 1 : input.count;
    if (typeof count !== "number" || !Number.isSafeInteger(count) || count < 1 || count > 10) invalid();
    const checkout = await startSandboxCheckout(deps, who, plan(input.plan), billing(input.billing), c.ip(), setup, resubscribe, count);
    if (checkout.state === "paid" && setup && !resubscribe) rentals?.startGranted(checkout.id);
    return json(checkout, 201);
  });

  // How a checkout stands: a sandbox's hold, or a licence's request id. The owner's only.
  route("GET", "/v1/holds/:id", (c) => json(checkoutState(deps, c.signedIn(), c.param("id"))));

  // How they heard about Kuvo, asked once after a first purchase: counted, with no word of whose it is.
  route("POST", "/v1/holds/:id/heard", async (c) => {
    const who = c.signedIn();
    const input = await c.body();
    countHeard(deps, who, c.param("id"), input.answer, input.words);
    return noContent();
  });

  route("DELETE", "/v1/holds/:id", async (c) => {
    await releaseHold(deps, c.signedIn(), c.param("id"));
    return noContent();
  });

  route("DELETE", "/v1/waitlist", (c) => {
    leaveWaitlist(deps, c.signedIn().email);
    return noContent();
  });

  route("GET", "/v1/subscriptions", (c) => {
    const who = c.signedIn();
    const subscriptions = listSubscriptions(deps, who);
    const answer = json({ subscriptions });
    return c.header(PLAN_REVISION) === "1" ? withPlanRevision(deps, who.accountId, answer, subscriptions) : answer;
  });

  route("POST", "/v1/subscriptions/:id/cancel", async (c) => json(await cancelSubscription(deps, c.signedIn(), c.param("id"))));

  // One of the sandboxes it bills.
  route("POST", "/v1/subscriptions/:id/sandboxes/:sandbox/cancel", async (c) =>
    json(await cancelSandbox(deps, c.signedIn(), c.param("id"), c.param("sandbox"))));

  route("POST", "/v1/subscriptions/:id/change", async (c) => {
    const input = await c.body();
    const who = c.signedIn();
    const wanted = input.plan === undefined ? null : plan(input.plan);
    return json(await changeSubscription(deps, who, c.param("id"), wanted, billing(input.billing), sandboxIds(input.sandboxes)));
  });

  route("POST", "/v1/billing/portal", async (c) => json({ url: await portalLink(deps, c.signedIn()) }));

  route("GET", "/v1/licence", (c) => json(licenceStatus(deps, c.signedIn().accountId)));

  route("POST", "/v1/licence/checkout", async (c) => {
    const input = await c.body();
    const who = c.signedIn();
    return json(await startLicenceCheckout(deps, who, billing(input.billing), c.ip()), 201);
  });

  // A buyer requests its export format explicitly. Only v2 can open sealed snapshots.
  route("GET", "/v1/rentals/:id/export", async c => json(await requireRentals().exportManifest(c.signedIn(), c.param("id"), c.url.searchParams.get("format"))));
  route("GET", "/v1/rentals/:id", c => json(requireRentals().view(c.signedIn(), c.param("id"), c.header("kuvo-rental-cancel"))));
  route("POST", "/v1/rentals/:id/bind", async c => json(requireRentals().bind(c.signedIn(), c.param("id"), await c.body())));
  route("POST", "/v1/rentals/:id/joined", async c => json(requireRentals().confirm(c.signedIn(), c.param("id"), await c.body())));
  // Only the relay, over the private custody network: never anything that came through a proxy.
  route("POST", "/v1/rentals/wake-from-relay", async c => {
    if (c.url.pathname !== "/v1/rentals/wake-from-relay" || PROXIED.some((name) => c.header(name) !== null)) throw new ApiError("not_found");
    return json(requireRentals().wakeFromRelay(c.header("authorization"), await c.body()), 202);
  });
  // (A body is optional: `{handover: true}` asks to start an ended one only to hand main over.)
  route("POST", "/v1/rentals/:id/wake", async c => {
    const who = c.signedIn();
    const body = c.header("content-type") === null ? {} : await c.body();
    return json(await requireRentals().wake(who, c.param("id"), body), 202);
  });
  // A rented computer's own two routes: exactly these paths, and with a real provider only on the
  // broker's host (the account API's name never answers them).
  const guestRoute = (c: Ctx) => {
    const host = c.header("host")?.toLowerCase().replace(/:\d+$/, "").replace(/\.$/, "");
    if (!BROKER_ROUTE.test(c.url.pathname) || (deps.config.rentals?.hostOnly && host !== deps.config.rentals.brokerUrl.hostname)) throw new ApiError("not_found");
  };
  route("POST", "/v1/rentals/:id/claim", async c => { guestRoute(c); return json(requireRentals().register(c.param("id"), await c.body())); });
  route("POST", "/v1/rentals/:id/heartbeat", async c => { guestRoute(c); return json(requireRentals().heartbeat(c.param("id"), await c.body())); });

  // Admin: the admin key; nginx lets only Cloudflare in, and Cloudflare Access can stand in front of /v1/admin.
  admin("GET", "/overview", () => json(overview(deps)));

  admin("PUT", "/capacity", async (c) => {
    const units = (await c.body()).units;
    if (typeof units !== "number" || !Number.isSafeInteger(units) || units < 0) invalid();
    await setCapacity(deps, units);
    return json(overview(deps));
  });

  admin("POST", "/pauses", async (c) => {
    openPause(deps, "admin", text((await c.body()).reason, 500));
    return json(overview(deps), 201);
  });

  // Pauses one provider: new rentals go to another, or wait if none is left.
  admin("POST", "/providers/:id/pauses", async (c) => {
    const reason = text((await c.body()).reason, 500);
    if (!deps.providers.get(c.param("id"))) throw new ApiError("not_found");
    openProviderPause(deps, c.param("id"), "admin", reason);
    return json(overview(deps), 201);
  });

  admin("POST", "/pauses/:id/end", async (c) => {
    await endPause(deps, c.param("id"));
    return json(overview(deps));
  });

  // Sandboxes with no payment, for the owner's own account: {email, plan, count?, note?}.
  admin("POST", "/grants", async (c) => {
    const input = await c.body();
    const count = input.count === undefined ? 1 : input.count;
    if (typeof count !== "number") invalid();
    return json(createGrant(deps, email(input.email), plan(input.plan), count, optionalText(input.note, 200)), 201);
  });

  admin("POST", "/grants/from-test/:id", (c) => json(grantTestPlan(deps, c.param("id")), 201));
  admin("POST", "/licences/:id/recheck", async (c) => json(await recheckLicence(deps, c.param("id"))));

  admin("GET", "/grants", () => json({ grants: listGrants(deps) }));

  // `{erase: true}` deletes its machines now instead of after the export window.
  admin("POST", "/grants/:id/revoke", async (c) => {
    const input = c.header("content-type") ? await c.body() : {};
    if (input.erase !== undefined && typeof input.erase !== "boolean") invalid();
    return json(await revokeGrant(deps, c.param("id"), input.erase === true));
  });

  admin("POST", "/flags/:id/end", (c) => {
    endFlag(deps, c.param("id"));
    return json(overview(deps));
  });

  function match(method: string, path: string[]): { route: Route; params: Record<string, string> } | "wrong_method" | null {
    let pathMatched = false;
    for (const candidate of routes) {
      if (candidate.segments.length !== path.length) continue;
      const params: Record<string, string> = {};
      const fits = candidate.segments.every((segment, i) => {
        const part = path[i]!;
        if (segment.startsWith(":")) {
          const decoded = safeDecode(part);
          if (decoded === null) return false;
          params[segment.slice(1)] = decoded;
          return true;
        }
        return segment === part;
      });
      if (!fits) continue;
      if (candidate.method === method) return { route: candidate, params };
      pathMatched = true;
    }
    return pathMatched ? "wrong_method" : null;
  }

  async function answer(request: Request, url: URL, clientIp: string | null): Promise<Response> {
    const parts = url.pathname.split("/").filter(Boolean);
    const browser = parts[0] === "admin";
    const api = parts[0] === "v1" && parts[1] === "admin";
    const login = url.pathname === "/v1/signin/web";
    try {
      if (browser || api || login) {
        const c = new Ctx(deps, request, url, {}, clientIp);
        if (login) return noStore(await webSignIn(deps, request, c.ip()));
        const owner = c.requireAdmin(browser);
        if (owner) return noStore(await ownerPage(deps, request, url, owner));
      }
      const found = match(request.method, parts);
      if (found === null) return json({ error: "not_found" }, 404);
      if (found === "wrong_method") return json({ error: "method_not_allowed" }, 405);
      return await found.route.handler(new Ctx(deps, request, url, found.params, clientIp));
    } catch (error) {
      if (browser || api || login) {
        if (error instanceof ApiError) return api && !["not_found", "no_client_address", "rate_limited"].includes(error.code)
          ? error.toResponse() : json({ error: "not_found" }, 404);
        return json({ error: "internal" }, 500);
      }
      if (error instanceof ApiError) return error.toResponse();
      console.error(`${request.method} ${url.pathname} failed`, error);
      return json({ error: "internal" }, 500);
    }
  }

  // The broker's host, as nginx passes it on (Host: sandbox-broker.kuvo.run).
  const brokerHost = deps.config.rentals?.brokerUrl.hostname.toLowerCase() ?? null;

  return {
    async handle(request, clientIp) {
      const url = new URL(request.url);
      const host = request.headers.get("host")?.toLowerCase().replace(/:\d+$/, "").replace(/\.$/, "");
      if (brokerHost !== null && host === brokerHost &&
          !(request.method === "POST" && BROKER_ROUTE.test(url.pathname))) return json({ error: "not_found" }, 404);
      if (!WEBSITE_PATHS.has(url.pathname)) return answer(request, url, clientIp);
      // The website's form posts here from kuvo.run (CORS): its origins, and only these routes.
      const origin = request.headers.get("origin");
      const allowed = origin !== null && deps.config.websiteOrigins.has(origin);
      const headers = new Headers({ vary: "Origin" });
      if (allowed) headers.set("access-control-allow-origin", origin);
      if (request.method === "OPTIONS") {
        if (allowed) {
          headers.set("access-control-allow-methods", "POST");
          headers.set("access-control-allow-headers", "content-type");
          headers.set("access-control-max-age", "7200");
        }
        return new Response(null, { status: 204, headers });
      }
      if (allowed) headers.set("access-control-expose-headers", "retry-after");
      const response = await answer(request, url, clientIp);
      const merged = new Headers(response.headers);
      headers.forEach((value, name) => merged.set(name, value));
      return new Response(response.body, { status: response.status, headers: merged });
    },

    async pendingRentalWakes() { await rentals?.tickDemand(); },

    releaseMail: () => sendNext(deps),

    sendPost: () => sendPost(deps),

    async checkAccess() {
      if (rentals) await checkProviderAccess(deps);
    },
    async everyMinute() {
      analytics?.prune();
      expireHolds(deps);
      notifyWaitlist(deps);
      await renewGrants(deps);
      await endCancelledSandboxes(deps);
      alertOverdue(deps);
      await reconcileSubscriptions(deps);
      await rentals?.tick();
      if (rentals) await refundFailedRentals(deps);
      await undoDoubledLicences(deps);
      await checkProviderAlarms(deps);
      pruneRateCounters(deps);
      pruneAnswerTokens(deps);
      eraseReleaseLists(deps);
      pruneSignIn(deps);
      deps.db.run("UPDATE sessions SET revoked_at = ? WHERE token_hash GLOB 'web:*' AND created_at <= ? AND revoked_at IS NULL",
        deps.clock.now(), deps.clock.now() - WEB_LIFETIME);
      pruneSpikeData(deps);
      await retryFeedback(deps);
    },
  };
}
