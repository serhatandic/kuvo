// The browser gets a revocable, short-lived session. The automation key never enters a page.
import { randomId, secretsEqual } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { isOwner, setSales, type Sale } from "./owner-settings.ts";
import { spend } from "./rate-limits.ts";
import { authenticate, revokeSession, WEB_LIFETIME, type Signedin } from "./sessions.ts";
import { normalizeEmail, startSignIn, verifySignIn } from "./signin.ts";
import { notifyWaitlist } from "./waitlist.ts";
import { loginPage, panel } from "./admin-pages.ts";
import { goOnSending, pauseSending, releaseMailState, retryRefused, sendTest, startSending } from "./release-mail.ts";

const COOKIE = "__Secure-kuvo-owner";
const LOGIN = "/v1/signin/web";

function refuse(): never {
  throw new ApiError("not_found");
}

function redirect(location: string, token: string): Response {
  const age = token ? WEB_LIFETIME / 1000 : 0;
  return new Response(null, { status: 303, headers: {
    location, "set-cookie": `${COOKIE}=${token}; Max-Age=${age}; Path=/admin; HttpOnly; Secure; SameSite=Strict`,
  } });
}

async function form(deps: Deps, request: Request): Promise<URLSearchParams> {
  if (request.method !== "POST" || request.headers.get("origin") !== deps.config.publicBaseUrl.origin ||
      !/^application\/x-www-form-urlencoded(?:;|$)/i.test(request.headers.get("content-type") ?? "")) refuse();
  return new URLSearchParams(await request.text());
}

export async function webSignIn(deps: Deps, request: Request, ip: string): Promise<Response> {
  const { config } = deps;
  if (!config.ownerEmail || !config.turnstileSecret || !config.turnstileSiteKey || config.mailer !== "resend") refuse();
  spend(deps, "admin_ip", ip);
  if (request.method === "GET") return loginPage(config.turnstileSiteKey);
  const fields = await form(deps, request);
  const challenge = fields.get("challenge");
  if (!challenge) {
    const email = normalizeEmail(fields.get("email"));
    if (!await deps.humanCheck.verify(fields.get("cf-turnstile-response"), ip, [config.publicBaseUrl.hostname])) {
      return loginPage(config.turnstileSiteKey, null, "The human check failed. Try again.");
    }
    // Return an indistinguishable random challenge even for unknown addresses, limits
    // and mail failures. Do not expose the mail provider's round trip in the response time.
    const id = randomId("web");
    if (email && isOwner(deps, email)) {
      void startSignIn(deps, { email, ip, browserChallenge: id, idempotencyKey: randomId("web") }).catch(() => {});
    } else {
      try { spend(deps, "signin_start_ip", ip); } catch (error) {
        if (!(error instanceof ApiError)) throw error;
      }
    }
    return loginPage(config.turnstileSiteKey, id);
  }
  try {
    const signed = verifySignIn(deps, { browser: true, ip, challengeId: challenge, code: fields.get("code") ?? "",
      label: "Kuvo Admin", setupId: null, holder: null, replacement: null });
    if (!isOwner(deps, signed.account.email)) refuse();
    return redirect("/admin", signed.token);
  } catch (error) {
    if (!(error instanceof ApiError)) throw error;
    return loginPage(config.turnstileSiteKey, challenge, "That code didn’t work. Try again or request a new one.");
  }
}

export function browserSession(deps: Deps, request: Request): Signedin {
  const cookies = request.headers.get("cookie")?.split(";").map(c => c.trim()).filter(c => c.startsWith(COOKIE + "="));
  if (cookies?.length !== 1) refuse();
  const who = authenticate(deps, "Bearer " + cookies[0]!.slice(COOKIE.length + 1), true);
  if (!isOwner(deps, who.email)) refuse();
  return who;
}

export async function ownerPage(deps: Deps, request: Request, url: URL, owner: Signedin): Promise<Response> {
  // A form rendered for owner-only testing must never open live sales after a restart.
  const csrf = deps.hasher.hmac("csrf", `${owner.sessionId}:${deps.config.creem.mode}`);
  if (request.method === "GET") {
    if (url.pathname === "/admin" || url.pathname === "/admin/") return panel(deps, owner, csrf, "Overview");
    if (url.pathname === "/admin/rentals") return panel(deps, owner, csrf, "Sales", url.searchParams.get("page"));
    if (url.pathname === "/admin/release") {
      const page = panel(deps, owner, csrf, "Release email", url.searchParams.get("page"));
      // The numbers move while it's being sent, and the panel has no scripts.
      if (releaseMailState(deps).phase === "sending") page.headers.set("refresh", "15");
      return page;
    }
    if (url.pathname === "/admin/health") return panel(deps, owner, csrf, "Health");
    refuse();
  }
  const fields = await form(deps, request);
  if (!secretsEqual(fields.get("csrf") ?? "", csrf) || browserSession(deps, request).sessionId !== owner.sessionId) refuse();
  if (url.pathname === "/admin/signout") {
    revokeSession(deps, owner, owner.sessionId);
    return redirect(LOGIN, "");
  }
  if (url.pathname === "/admin/release") {
    const problem = await releaseAction(deps, fields);
    return problem ? panel(deps, owner, csrf, "Release email", null, 409, problem)
      : new Response(null, { status: 303, headers: { location: "/admin/release" } });
  }
  const enabled = fields.get("enabled");
  const sale: Sale | undefined = ({ "/admin/rentals": "rentals", "/admin/licence": "licence" } as const)[url.pathname];
  if (!sale || (enabled !== "on" && enabled !== "off")) refuse();
  const seenRun = fields.get("failureRun");
  if (!setSales(deps, sale, enabled === "on", seenRun)) return panel(deps, owner, csrf, "Sales", null, 409);
  if (sale === "rentals" && enabled === "on" && seenRun) {
    // Reopening has already committed. Don't report a failed save or log private details.
    try { await notifyWaitlist(deps); }
    catch { console.error("Paid rentals reopened but waitlist notification failed"); }
  }
  return new Response(null, { status: 303, headers: { location: "/admin/rentals" } });
}

/** One press on Release email: null once it's done, or why it wasn't. */
async function releaseAction(deps: Deps, fields: URLSearchParams): Promise<string | null> {
  const stale = "Nothing changed. This is how it stands now.";
  switch (fields.get("do")) {
    case "test": return sendTest(deps);
    case "send": return startSending(deps, Number(fields.get("until") ?? NaN)) ? null : stale;
    case "pause": return pauseSending(deps) ? null : stale;
    case "go-on": return goOnSending(deps) ? null : stale;
    case "retry": return retryRefused(deps) ? null : stale;
    default: refuse();
  }
}
