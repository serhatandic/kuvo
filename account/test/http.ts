// Calls into the Worker as the app and the website would.
import { createExecutionContext, createScheduledController } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { expect } from "vitest";
import { mail } from "./worker.ts";

export interface Answer {
  status: number;
  headers: Headers;
  json: any;
}

export interface CallOptions {
  body?: unknown;
  token?: string;
  ip?: string;
  headers?: Record<string, string>;
}

export async function call(method: string, path: string, options: CallOptions = {}): Promise<Answer> {
  const headers = new Headers(options.headers);
  headers.set("cf-connecting-ip", options.ip ?? "198.51.100.1");
  if (options.token) headers.set("authorization", `Bearer ${options.token}`);
  if (options.body !== undefined) headers.set("content-type", "application/json");
  const res = await exports.default.fetch(`https://account.test${path}`, {
    method,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
  const textBody = await res.text();
  return { status: res.status, headers: res.headers, json: textBody ? JSON.parse(textBody) : null };
}

export const admin = (method: string, path: string, body?: unknown) =>
  call(method, `/v1/admin${path}`, { body, token: env.ADMIN_KEY });

let keys = 0;
export const freshKey = () => `test-key-${String(++keys).padStart(12, "0")}`;

let ips = 0;
/** A different IP for each account, so the per-IP rules don't get in the way of tests about other things. */
export const freshIp = () => `203.0.113.${(++ips % 250) + 1}`;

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
  expect(started.status).toBe(202);
  const verified = await verify(started.json.challengeId, mail.codeFor(email), ip);
  expect(verified.status).toBe(200);
  return verified.json.token;
}

export async function setCapacity(units: number): Promise<void> {
  expect((await admin("PUT", "/capacity", { units })).status).toBe(200);
}

export async function overview(): Promise<any> {
  const answer = await admin("GET", "/overview");
  expect(answer.status).toBe(200);
  return answer.json;
}

export const hold = (token: string, plan: string, billing = "monthly") =>
  call("POST", "/v1/holds", { token, body: { plan, billing } });

/** Runs the minute cron the way Cloudflare does. */
export async function minuteCron(): Promise<void> {
  const worker = (await import("./worker.ts")).default;
  await worker.scheduled!(createScheduledController({ cron: "* * * * *" }), env, createExecutionContext());
}
