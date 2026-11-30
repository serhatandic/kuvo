// The service: HTTP routes over the modules, and the minute job. Requests and answers are the
// web's Request and Response; http.ts carries them over node:http.

import {
  cancelSubscription,
  changeSubscription,
  handleCreemWebhook,
  licenceStatus,
  listSubscriptions,
  portalLink,
  reconcileSubscriptions,
  startLicenceCheckout,
  startSandboxCheckout,
} from "./billing.ts";
import { secretsEqual } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { checkBoatAlarms, endPause, openPause } from "./pauses.ts";
import { parseBilling, parsePlanId, type Billing, type PlanId } from "./plans.ts";
import { pruneRateCounters, spend } from "./rate-limits.ts";
import {
  RELEASE_LISTS,
  confirmReleaseList,
  isReleaseToken,
  joinReleaseList,
  parseReleaseList,
  pruneReleaseLists,
  releaseListOfToken,
  type ReleaseList,
} from "./release-lists.ts";
import { availability, expireHolds, overview, releaseHold, setCapacity } from "./sales.ts";
import { authenticate, listSessions, revokeSession, type Signedin } from "./sessions.ts";
import { checkIdempotencyKey, normalizeEmail, pruneSignIn, startSignIn, verifySignIn } from "./signin.ts";
import { endFlag, pruneSpikeData } from "./spikes.ts";
import { confirmWaitlist, joinWaitlist, leaveWaitlist, pruneWaitlist } from "./waitlist.ts";

type Body = Record<string, unknown>;

/** The one route the website's pages call from the browser (the waitlist form). */
const WEBSITE_PATH = "/v1/waitlist";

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
    return authenticate(this.deps, this.header("authorization"));
  }

  requireAdmin(): void {
    const key = this.header("authorization")?.match(/^Bearer (\S+)$/)?.[1];
    if (!key || !secretsEqual(key, this.deps.config.adminKey)) throw new ApiError("not_admin");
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

function noContent(): Response {
  return new Response(null, { status: 204 });
}

function html(body: string, status = 200): Response {
  const page = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Kuvo</title></head><body>${body}</body></html>`;
  return new Response(page, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      // The pages load nothing, post only here, can't be framed, and never pass their link (it holds a token) on.
      "content-security-policy": "default-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
      "referrer-policy": "no-referrer",
    },
  });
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

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

export interface Service {
  /** Answers one request; `clientIp` is null when the address it should come from is missing. */
  handle(request: Request, clientIp: string | null): Promise<Response>;
  /** The minute job: holds that ran out, subscriptions to read back, boat's alarms, old rows. */
  everyMinute(): Promise<void>;
}

export function createService(deps: Deps): Service {
  const routes: Route[] = [];
  const route = (method: string, path: string, handler: Handler) => routes.push({ method, segments: path.split("/").filter(Boolean), handler });
  const admin = (method: string, path: string, handler: Handler) =>
    route(method, `/v1/admin${path}`, (c) => {
      c.requireAdmin();
      return handler(c);
    });

  route("GET", "/health", () => {
    deps.db.get("SELECT 1");
    return new Response("ok");
  });

  // Public.
  route("GET", "/v1/availability", () => json(availability(deps)));

  route("POST", "/v1/signin/start", async (c) => {
    const input = await c.body();
    const answer = await startSignIn(deps, {
      email: email(input.email),
      idempotencyKey: checkIdempotencyKey(c.header("idempotency-key")),
      ip: c.ip(),
    });
    return json(answer, 202);
  });

  route("POST", "/v1/signin/verify", async (c) => {
    const input = await c.body();
    return json(
      verifySignIn(deps, {
        challengeId: text(input.challengeId, 100),
        code: text(input.code, 40),
        label: optionalText(input.label, 100) ?? "Kuvo",
        ip: c.ip(),
      }),
    );
  });

  // Joins the sandbox waitlist (`plan`) or a release list (`list`: launch, windows, linux), never
  // both. Joining needs an email: the session's own (already proven), or one typed on the website,
  // which passes the human check and then confirms by mail.
  route("POST", "/v1/waitlist", async (c) => {
    const input = await c.body();
    if (input.list !== undefined && input.plan !== undefined) invalid();
    const join = async (address: string, proven: boolean) => {
      if (input.list !== undefined) await joinReleaseList(deps, address, releaseList(input.list), proven);
      else await joinWaitlist(deps, address, plan(input.plan), proven);
    };
    const who = c.header("authorization") ? c.signedIn() : null;
    if (who) {
      await join(who.email, true);
      return json({ joined: true, confirmed: true }, 202);
    }
    const ip = c.ip();
    spend(deps, "waitlist_join_ip", ip);
    const address = email(input.email);
    if (input.list !== undefined) releaseList(input.list);
    else plan(input.plan);
    if (!(await deps.humanCheck.verify(optionalText(input.turnstileToken, 4096), ip))) throw new ApiError("human_check_failed");
    // The same answer whether or not the address was on the list already: the mail says which.
    await join(address, false);
    return json({ joined: true, confirmed: false }, 202);
  });

  // The link in the confirmation mail opens a page with one button, so a mail scanner that
  // follows links doesn't confirm for the person.
  route("GET", "/v1/waitlist/confirm", (c) => {
    const token = c.url.searchParams.get("token") ?? "";
    const asked = isReleaseToken(token)
      ? `a mail when ${RELEASE_LISTS[releaseListOfToken(deps, token) ?? "launch"]} is out`
      : "a mail when a Kuvo sandbox is available";
    return html(
      `<form method="post" action="/v1/waitlist/confirm"><input type="hidden" name="token" value="${escapeHtml(token)}">` +
        `<p>Confirm you'd like ${asked}.</p><button type="submit">Confirm</button></form>`,
    );
  });

  route("POST", "/v1/waitlist/confirm", async (c) => {
    const form = (c.header("content-type") ?? "").startsWith("application/x-www-form-urlencoded");
    const raw = form ? (await c.request.formData()).get("token") : (await c.body()).token;
    let thanks: string;
    try {
      const token = text(raw, 200);
      if (isReleaseToken(token)) thanks = `We'll mail you once, when ${RELEASE_LISTS[confirmReleaseList(deps, token)]} is out.`;
      else {
        await confirmWaitlist(deps, token);
        thanks = "We'll mail you when there's room.";
      }
    } catch (error) {
      if (form && error instanceof ApiError) return html("<p>That link has already been used or has expired.</p>", error.status);
      throw error;
    }
    return form ? html(`<p>Thanks: you're on the list. ${thanks}</p>`) : json({ confirmed: true });
  });

  // Creem's webhooks: the raw body, so its signature can be checked.
  route("POST", "/v1/webhooks/creem", async (c) => {
    const outcome = await handleCreemWebhook(deps, await c.request.text(), c.header("creem-signature"));
    return json({ received: true, outcome });
  });

  // Signed in.
  route("GET", "/v1/me", (c) => {
    const who = c.signedIn();
    return json({ account: { id: who.accountId, email: who.email }, sessionId: who.sessionId });
  });

  route("GET", "/v1/sessions", (c) => json({ sessions: listSessions(deps, c.signedIn()) }));

  route("DELETE", "/v1/sessions/:id", (c) => {
    revokeSession(deps, c.signedIn(), c.param("id"));
    return noContent();
  });

  // Holding a plan opens its checkout: the answer carries Creem's link for the browser.
  route("POST", "/v1/holds", async (c) => {
    const who = c.signedIn();
    const input = await c.body();
    return json(await startSandboxCheckout(deps, who, plan(input.plan), billing(input.billing), c.ip()), 201);
  });

  route("DELETE", "/v1/holds/:id", async (c) => {
    await releaseHold(deps, c.signedIn(), c.param("id"));
    return noContent();
  });

  route("DELETE", "/v1/waitlist", (c) => {
    leaveWaitlist(deps, c.signedIn().email);
    return noContent();
  });

  route("GET", "/v1/subscriptions", (c) => json({ subscriptions: listSubscriptions(deps, c.signedIn()) }));

  route("POST", "/v1/subscriptions/:id/cancel", async (c) => json(await cancelSubscription(deps, c.signedIn(), c.param("id"))));

  route("POST", "/v1/subscriptions/:id/change", async (c) => {
    const who = c.signedIn();
    const input = await c.body();
    const wanted = input.plan === undefined ? null : plan(input.plan);
    return json(await changeSubscription(deps, who, c.param("id"), wanted, billing(input.billing)));
  });

  route("POST", "/v1/billing/portal", async (c) => json({ url: await portalLink(deps, c.signedIn()) }));

  route("GET", "/v1/licence", (c) => json(licenceStatus(deps, c.signedIn().accountId)));

  route("POST", "/v1/licence/checkout", async (c) => {
    const who = c.signedIn();
    const input = await c.body();
    return json(await startLicenceCheckout(deps, who, billing(input.billing), c.ip()), 201);
  });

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

  admin("POST", "/pauses/:id/end", async (c) => {
    await endPause(deps, c.param("id"));
    return json(overview(deps));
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
    try {
      const found = match(request.method, url.pathname.split("/").filter(Boolean));
      if (found === null) return json({ error: "not_found" }, 404);
      if (found === "wrong_method") return json({ error: "method_not_allowed" }, 405);
      return await found.route.handler(new Ctx(deps, request, url, found.params, clientIp));
    } catch (error) {
      if (error instanceof ApiError) return error.toResponse();
      console.error(`${request.method} ${url.pathname} failed`, error);
      return json({ error: "internal" }, 500);
    }
  }

  return {
    async handle(request, clientIp) {
      const url = new URL(request.url);
      if (url.pathname !== WEBSITE_PATH) return answer(request, url, clientIp);
      // The website's form posts here from kuvo.run (CORS): its origins, and only this route.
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

    async everyMinute() {
      await expireHolds(deps);
      await reconcileSubscriptions(deps);
      await checkBoatAlarms(deps);
      pruneRateCounters(deps);
      pruneSignIn(deps);
      pruneWaitlist(deps);
      pruneReleaseLists(deps);
      pruneSpikeData(deps);
    },
  };
}
