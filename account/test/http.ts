// The real service as the tests run it: its HTTP server on a local port, over a fresh SQLite file
// in a temp folder for each test, with a clock the tests move, a mail catcher they read, a fake
// Creem on another port and a human check they can turn down. Calls go over HTTP as the app, the
// website and Creem make them.

import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach } from "node:test";
import { createService, type Service } from "../src/app.ts";
import type { Clock } from "../src/clock.ts";
import { parseConfig, type Config, type Env } from "../src/config.ts";
import { CreemClient } from "../src/creem.ts";
import { Hasher, hmacHex } from "../src/crypto.ts";
import { Db, databasePath } from "../src/db.ts";
import type { Deps } from "../src/deps.ts";
import { createHttpServer } from "../src/http.ts";
import type { HumanCheck } from "../src/human-check.ts";
import type { Mail, Mailer } from "../src/mail.ts";
import { PRODUCTS, productKey } from "../src/plans.ts";
import { buildProviders, type SandboxProvider } from "../src/providers.ts";
import { FakeBoat } from "./fake-boat.ts";
import { FakeCreem } from "./fake-creem.ts";

export const START = Date.parse("2026-12-01T09:00:00Z");
export const MINUTE = 60_000;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

export class TestClock implements Clock {
  at = START;
  now(): number {
    return this.at;
  }
  advance(ms: number): void {
    this.at += ms;
  }
}

export class MailCatcher implements Mailer {
  readonly keyLifetimeMs = 0;
  sent: Mail[] = [];
  failing = false;
  async send(mail: Mail): Promise<void> {
    if (this.failing) throw new Error("the catcher was told to fail");
    this.sent.push(mail);
  }
  to(address: string): Mail[] {
    return this.sent.filter((m) => m.to === address);
  }
  /** The code in the newest sign-in mail to `address`. */
  codeFor(address: string): string {
    const mail = this.to(address).findLast((m) => m.subject.endsWith("is your Kuvo sign-in code"));
    const code = mail?.subject.split(" ")[0];
    if (!code) throw new Error(`no sign-in code was sent to ${address}`);
    return code;
  }
}

export class TestHumanCheck implements HumanCheck {
  /** Tokens that pass; null lets every join through. */
  accepted: Set<string> | null = null;
  async verify(token: string | null): Promise<boolean> {
    return this.accepted === null || (token !== null && this.accepted.has(token));
  }
}

export const ADMIN_KEY = "test-admin-key-0123456789abcdef01234567";
export const WEBHOOK_SECRET = "whsec_test_0123456789abcdef0123456789abcdef";
export const ADMIN_EMAIL = "admin@kuvo.test";

/** Our product names with made-up Creem ids: prod_starter_monthly, …, prod_licence_yearly. */
export const PRODUCT_IDS = Object.fromEntries(PRODUCTS.map((p) => [productKey(p), `prod_${productKey(p)}`]));

export function testEnv(overrides: Env = {}): Env {
  return {
    SIGNIN_SECRET: "test-signin-secret-0123456789abcdef0123",
    ADMIN_KEY,
    ADMIN_EMAIL,
    PUBLIC_BASE_URL: "http://localhost:8791",
    MAILER: "console",
    MAIL_FROM: "Kuvo <no-reply@mail.kuvo.run>",
    CREEM_MODE: "test",
    CREEM_API_KEY: overrides.CREEM_MODE === "live" ? "creem_fake_key" : "creem_test_fake_key",
    CREEM_WEBHOOK_SECRET: WEBHOOK_SECRET,
    CREEM_PRODUCTS: Object.entries(PRODUCT_IDS).map(([k, v]) => `${k}=${v}`).join(","),
    ...overrides,
  };
}

export const clock = new TestClock();
export const mail = new MailCatcher();
export const humanCheck = new TestHumanCheck();

interface Running {
  folder: string;
  db: Db;
  deps: Deps;
  service: Service;
  server: Server;
  base: string;
  creem: FakeCreem;
  boat: FakeBoat | null;
}

let running: Running | null = null;

function current(): Running {
  if (!running) throw new Error("the service isn't running: call useService() in the test file");
  return running;
}

/**
 * Starts a fresh service before each test in the file (with `env` overrides) and stops it after.
 * `extraProviders` makes stand-in providers for each test, tried after the configured ones.
 */
export function useService(env: Env = {}, withBoat = false, trustProxy = true, extraProviders: () => SandboxProvider[] = () => [], salesOpen = true): void {
  beforeEach(async () => {
    clock.at = START;
    mail.sent = [];
    mail.failing = false;
    post.held = false;
    humanCheck.accepted = null;
    const boat = withBoat ? new FakeBoat() : null;
    await boat?.start();
    // The account key first, so a scenario can leave it out (BOAT_ACCOUNT_KEY: "").
    const config: Config = parseConfig(testEnv({ CREEM_MODE: "live", ...(boat ? { BOAT_ACCOUNT_KEY: boat.accountKey } : {}), ...env, ...(boat ? { BOAT_API_BASE: boat.base,
      BOAT_API_KEY: boat.key, BOAT_TEMPLATE: "kuvo-test",
      BOAT_BROKER_URL: "https://broker.test", BOAT_BROKER_SECRET: "test-broker-secret-0123456789abcdefgh", BOAT_RELAY_WAKE_SECRET: "test-wake-secret-0123456789abcdefgh" } : {}) }));
    const folder = mkdtempSync(join(tmpdir(), "kuvo-account-test-"));
    const db = new Db(databasePath(folder));
    const creem = new FakeCreem(clock, config.creem.apiKey, Object.entries(PRODUCT_IDS).filter(([k]) => k.endsWith("_yearly")).map(([, v]) => v));
    await creem.start();
    const deps: Deps = {
      db,
      clock,
      mailer: mail,
      config,
      hasher: new Hasher(config.signinSecret),
      providers: buildProviders(config.rentals, { db }, extraProviders()),
      creem: new CreemClient(creem.base, config.creem.apiKey),
      humanCheck,
    };
    const service = await createService(deps);
    // Existing scenarios exercise sales, including legacy sales without a provider.
    if (salesOpen) db.run("UPDATE owner_settings SET new_rentals = 'live', licence_sales = 'live'");
    const server = createHttpServer(service, { trustProxy });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    running = { folder, db, deps, service, server, base: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, creem, boat };
  });
  afterEach(async () => {
    const r = current();
    running = null;
    await new Promise<void>((resolve) => r.server.close(() => resolve()));
    r.server.closeAllConnections();
    await r.creem.stop();
    await r.boat?.stop();
    r.db.close();
    rmSync(r.folder, { recursive: true, force: true });
  });
}

/** The service starts again on the same database and stand-ins, as after its settings are changed. */
export async function restart(): Promise<void> {
  const r = current();
  // Whatever was under way stops where it is, and nothing the old process kept in memory goes on.
  const closed = new Promise<void>((resolve) => r.server.close(() => resolve()));
  r.server.closeAllConnections();
  await closed;
  r.deps = { ...r.deps };
  r.service = await createService(r.deps);
  r.server = createHttpServer(r.service, { trustProxy: true });
  await new Promise<void>((resolve) => r.server.listen(0, "127.0.0.1", resolve));
  r.base = `http://127.0.0.1:${(r.server.address() as AddressInfo).port}`;
}

export const db = () => current().db;
export const deps = () => current().deps;
export const boat = () => current().boat!;
export const creem = () => current().creem;
export const serviceBase = () => current().base;
export const dataFolder = () => current().folder;

export interface Answer {
  status: number;
  headers: Headers;
  json: any;
  text: string;
}

export interface CallOptions {
  body?: unknown;
  rawBody?: string;
  token?: string;
  ip?: string;
  headers?: Record<string, string>;
}

export async function call(method: string, path: string, options: CallOptions = {}): Promise<Answer> {
  const headers = new Headers(options.headers);
  if (!headers.has("x-real-ip")) headers.set("x-real-ip", options.ip ?? "198.51.100.1");
  if (headers.get("x-real-ip") === "") headers.delete("x-real-ip");
  if (options.token) headers.set("authorization", `Bearer ${options.token}`);
  const body = options.rawBody ?? (options.body === undefined ? undefined : JSON.stringify(options.body));
  if (body !== undefined && !headers.has("content-type")) headers.set("content-type", "application/json");
  // Redirects are answers to check, not to follow.
  const res = await fetch(`${current().base}${path}`, { method, headers, body, redirect: "manual" });
  const text = await res.text();
  await sendPost();
  let json: any = null;
  if (text && (res.headers.get("content-type") ?? "").includes("json")) json = JSON.parse(text);
  return { status: res.status, headers: res.headers, json, text };
}

export const admin = (method: string, path: string, body?: unknown) => call(method, `/v1/admin${path}`, { body, token: ADMIN_KEY });

let keys = 0;
export const freshKey = () => `test-key-${String(++keys).padStart(12, "0")}`;

let ips = 0;
/** A different IP for each account, so the per-IP rules don't get in the way of tests about other things. */
export const freshIp = () => `203.0.${Math.floor(++ips / 250) % 250}.${(ips % 250) + 1}`;

export function startSignIn(email: string, options: { ip?: string; key?: string } = {}) {
  return call("POST", "/v1/signin/start", {
    body: { email },
    ip: options.ip,
    headers: { "idempotency-key": options.key ?? freshKey() },
  });
}

export function verify(challengeId: string, code: string, ip?: string) {
  return call("POST", "/v1/signin/verify", { body: { challengeId, code, label: "Test Mac" }, ip });
}

/** Signs `email` in through the real flow and returns the session token. */
export async function signIn(email: string, ip = freshIp()): Promise<string> {
  const started = await startSignIn(email, { ip });
  assert.equal(started.status, 202, started.text);
  const verified = await verify(started.json.challengeId, mail.codeFor(email), ip);
  assert.equal(verified.status, 200, verified.text);
  return verified.json.token;
}

export async function accounts(count: number, prefix = "buyer"): Promise<string[]> {
  const tokens: string[] = [];
  for (let i = 0; i < count; i++) tokens.push(await signIn(`${prefix}${i}@example.com`));
  return tokens;
}

export async function setCapacity(units: number): Promise<void> {
  const answer = await admin("PUT", "/capacity", { units });
  assert.equal(answer.status, 200, answer.text);
}

export async function overview(): Promise<any> {
  const answer = await admin("GET", "/overview");
  assert.equal(answer.status, 200, answer.text);
  return answer.json;
}

/** Holds a plan, which opens its Creem checkout. Each hold comes from its own IP unless one is given. */
export const hold = (token: string, plan: string, billing = "monthly", ip = freshIp()) =>
  call("POST", "/v1/holds", { token, body: { plan, billing }, ip });

/** Runs the minute job, and the mail's round after it, as the server's timers do. */
export async function minuteJob(): Promise<void> {
  await current().service.everyMinute();
  await sendPost();
}
/** The mail's own timer. Between calls it's always had its turn, unless a test holds it (`post.held`). */
export const post = { held: false };
export const sendPost = async () => { if (!post.held) await current().service.sendPost(); };
/** What the service checks of its providers' keys as it starts. */
export const checkAccess = async () => { await current().service.checkAccess(); await sendPost(); };

export function sign(body: string, secret = WEBHOOK_SECRET): string {
  return hmacHex(secret, body);
}

/** Expire the last settled period as well as the subscription. */
export function endPeriod(id: string, status: "unpaid" | "canceled" = "canceled") {
  clock.at = Math.max(clock.now(), creem().sub(id).periodEnd);
  return creem().setStatus(id, status);
}

/** Delivers a Creem event to the webhook, signed as Creem signs it. */
export async function deliver(event: unknown, signature?: string): Promise<Answer> {
  const body = JSON.stringify(event);
  return call("POST", "/v1/webhooks/creem", { rawBody: body, headers: { "creem-signature": signature ?? sign(body) } });
}

/** A machine has registered and can wait for its setup past the claim deadline. */
export async function registerMachine(sandboxId: string): Promise<void> {
  const machine = [...boat().machines.values()].find(m => m.env.KUVO_RENTAL_ID === sandboxId);
  const computerKey = generateKeyPairSync("x25519").publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const answer = await call("POST", `/v1/rentals/${sandboxId}/claim`, { body: { claim: machine.env.KUVO_RENTAL_CLAIM, computerKey } });
  assert.equal(answer.status, 200, answer.text);
}

/** The Creem checkout id inside a checkout link. */
export const checkoutIdOf = (url: string) => url.split("/").pop()!;

/** Creem takes the payment for an open checkout and sends its webhooks, in its order. */
export async function pay(checkoutUrl: string): Promise<string> {
  const paid = creem().pay(checkoutIdOf(checkoutUrl));
  for (const event of paid.events) {
    const answer = await deliver(event);
    assert.equal(answer.status, 200, answer.text);
  }
  return paid.subscriptionId;
}

/** Holds, pays and returns the subscription and sandbox ids. */
export async function buy(token: string, plan: string, billing = "monthly"): Promise<{ holdId: string; subscriptionId: string; sandboxId: string; overCapacity: boolean }> {
  const held = await hold(token, plan, billing);
  assert.equal(held.status, 201, held.text);
  return paid(token, held.json);
}

/** Pays for a hold already taken. */
export async function paid(token: string, held: { id: string; checkoutUrl: string }) {
  const subscriptionId = await pay(held.checkoutUrl);
  const subs = await call("GET", "/v1/subscriptions", { token });
  const sub = subs.json.subscriptions.find((s: any) => s.id === subscriptionId);
  assert.ok(sub?.sandbox, `no sandbox for ${subscriptionId}: ${subs.text}`);
  return { holdId: held.id, subscriptionId, sandboxId: sub.sandbox.id as string, overCapacity: sub.sandbox.overCapacity as boolean };
}

/** Asserts `actual` has every field of `expected` (recursively), as vitest's toMatchObject did. */
export function matches(actual: unknown, expected: unknown, path = "value"): void {
  if (expected !== null && typeof expected === "object" && !Array.isArray(expected)) {
    assert.ok(actual !== null && typeof actual === "object", `${path} should be an object, got ${JSON.stringify(actual)}`);
    for (const [key, value] of Object.entries(expected)) matches((actual as any)[key], value, `${path}.${key}`);
  } else if (Array.isArray(expected)) {
    assert.ok(Array.isArray(actual), `${path} should be an array, got ${JSON.stringify(actual)}`);
    assert.equal(actual.length, expected.length, `${path} length`);
    expected.forEach((value, i) => matches(actual[i], value, `${path}[${i}]`));
  } else {
    assert.deepEqual(actual, expected, path);
  }
}
