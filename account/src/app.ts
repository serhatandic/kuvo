// The Worker: HTTP routes over the modules, and the minute cron.

import { Hono, type Context } from "hono";
import { noBoatWatch } from "./boat.ts";
import { systemClock } from "./clock.ts";
import { ConfigError, parseConfig, type Env } from "./config.ts";
import { Hasher, secretsEqual } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { mailerFor } from "./mail.ts";
import { checkBoatAlarms, endPause, openPause } from "./pauses.ts";
import { parseBilling, parsePlanId } from "./plans.ts";
import { pruneRateCounters, spend } from "./rate-limits.ts";
import { availability, createHold, expireHolds, overview, releaseHold, setCapacity } from "./sales.ts";
import { authenticate, listSessions, revokeSession, type Signedin } from "./sessions.ts";
import { checkIdempotencyKey, normalizeEmail, pruneSignIn, startSignIn, verifySignIn } from "./signin.ts";
import { joinWaitlist, leaveWaitlist } from "./waitlist.ts";

export type MakeDeps = (env: Env) => Deps;

/** The real wiring: the clock, mailer and boat watch the service runs with. */
export function realDeps(env: Env): Deps {
  const config = parseConfig(env);
  return {
    db: env.DB,
    clock: systemClock,
    mailer: mailerFor(config),
    config,
    hasher: new Hasher(config.signinSecret),
    boat: noBoatWatch,
  };
}

type App = { Bindings: Env; Variables: { deps: Deps } };
type Ctx = Context<App>;

type Body = Record<string, unknown>;

async function body(c: Ctx): Promise<Body> {
  const value: unknown = await c.req.json().catch(() => null);
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw new ApiError("invalid_request");
  return value as Body;
}

function text(value: unknown, maxLength: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > maxLength) throw new ApiError("invalid_request");
  return value;
}

function optionalText(value: unknown, maxLength: number): string | null {
  return value === undefined ? null : text(value, maxLength);
}

function email(value: unknown): string {
  const normalized = normalizeEmail(value);
  if (!normalized) throw new ApiError("invalid_email");
  return normalized;
}

function plan(value: unknown) {
  const id = parsePlanId(value);
  if (!id) throw new ApiError("invalid_request");
  return id;
}

/** Cloudflare sets this on every request it passes on; without it no per-IP limit could hold. */
function clientIp(c: Ctx): string {
  const ip = c.req.header("cf-connecting-ip");
  if (!ip) throw new ApiError("no_client_address");
  return ip;
}

function signedIn(c: Ctx): Promise<Signedin> {
  return authenticate(c.var.deps, c.req.header("authorization"));
}

async function requireAdmin(c: Ctx): Promise<void> {
  const key = c.req.header("authorization")?.match(/^Bearer (\S+)$/)?.[1];
  if (!key || !(await secretsEqual(key, c.var.deps.config.adminKey))) throw new ApiError("not_admin");
}

export function createApp(makeDeps: MakeDeps): Hono<App> {
  const app = new Hono<App>();

  app.use(async (c, next) => {
    c.set("deps", makeDeps(c.env));
    await next();
  });

  app.onError((error, c) => {
    if (error instanceof ApiError) return error.toResponse();
    if (error instanceof ConfigError) {
      console.error("misconfigured:", error.message);
      return new ApiError("misconfigured").toResponse();
    }
    console.error(`${c.req.method} ${c.req.path} failed`, error);
    return c.json({ error: "internal" }, 500);
  });

  app.notFound((c) => c.json({ error: "not_found" }, 404));

  // Public.
  app.get("/v1/availability", async (c) => c.json(await availability(c.var.deps)));

  app.post("/v1/signin/start", async (c) => {
    const input = await body(c);
    const answer = await startSignIn(c.var.deps, {
      email: email(input.email),
      idempotencyKey: checkIdempotencyKey(c.req.header("idempotency-key")),
      ip: clientIp(c),
    });
    return c.json(answer, 202);
  });

  app.post("/v1/signin/verify", async (c) => {
    const input = await body(c);
    const answer = await verifySignIn(c.var.deps, {
      challengeId: text(input.challengeId, 100),
      code: text(input.code, 40),
      label: optionalText(input.label, 100) ?? "Kuvo",
      ip: clientIp(c),
    });
    return c.json(answer);
  });

  // Joining needs an email: the session's own, or (from the website) one typed in.
  app.post("/v1/waitlist", async (c) => {
    const input = await body(c);
    const deps = c.var.deps;
    const who = c.req.header("authorization") ? await signedIn(c) : null;
    if (!who) await spend(deps, "waitlist_join_ip", clientIp(c));
    await joinWaitlist(deps, who ? who.email : email(input.email), plan(input.plan));
    return c.json({ joined: true }, 202);
  });

  // Signed in.
  app.get("/v1/me", async (c) => {
    const who = await signedIn(c);
    return c.json({ account: { id: who.accountId, email: who.email }, sessionId: who.sessionId });
  });

  app.get("/v1/sessions", async (c) => {
    const who = await signedIn(c);
    return c.json({ sessions: await listSessions(c.var.deps, who) });
  });

  app.delete("/v1/sessions/:id", async (c) => {
    await revokeSession(c.var.deps, await signedIn(c), c.req.param("id"));
    return c.body(null, 204);
  });

  app.post("/v1/holds", async (c) => {
    const who = await signedIn(c);
    const input = await body(c);
    const billing = parseBilling(input.billing);
    if (!billing) throw new ApiError("invalid_request");
    return c.json(await createHold(c.var.deps, who, plan(input.plan), billing), 201);
  });

  app.delete("/v1/holds/:id", async (c) => {
    await releaseHold(c.var.deps, await signedIn(c), c.req.param("id"));
    return c.body(null, 204);
  });

  app.delete("/v1/waitlist", async (c) => {
    const who = await signedIn(c);
    await leaveWaitlist(c.var.deps, who.email);
    return c.body(null, 204);
  });

  // Admin: an admin key; Cloudflare Access stands in front in production.
  app.use("/v1/admin/*", async (c, next) => {
    await requireAdmin(c);
    await next();
  });

  app.get("/v1/admin/overview", async (c) => c.json(await overview(c.var.deps)));

  app.put("/v1/admin/capacity", async (c) => {
    const units = (await body(c)).units;
    if (typeof units !== "number" || !Number.isSafeInteger(units) || units < 0) throw new ApiError("invalid_request");
    await setCapacity(c.var.deps, units);
    return c.json(await overview(c.var.deps));
  });

  app.post("/v1/admin/pauses", async (c) => {
    await openPause(c.var.deps, "admin", text((await body(c)).reason, 500));
    return c.json(await overview(c.var.deps), 201);
  });

  app.post("/v1/admin/pauses/:id/end", async (c) => {
    await endPause(c.var.deps, c.req.param("id"));
    return c.json(await overview(c.var.deps));
  });

  return app;
}

/** The minute cron: holds that ran out, boat's alarms, and old rows. */
export async function everyMinute(deps: Deps): Promise<void> {
  await expireHolds(deps);
  await checkBoatAlarms(deps);
  await pruneRateCounters(deps);
  await pruneSignIn(deps);
}

export function createWorker(makeDeps: MakeDeps): ExportedHandler<Env> {
  const app = createApp(makeDeps);
  return {
    fetch: (request, env, ctx) => app.fetch(request, env, ctx),
    scheduled: async (_controller, env) => everyMinute(makeDeps(env)),
  };
}
