// Creem (the merchant of record): the calls the service makes, their answers read into our own
// types in one place, and the webhook signature. Docs: https://docs.creem.io (read 11-28).

import { timingSafeEqual } from "node:crypto";
import type { CreemMode } from "./config.ts";
import { hmacHex } from "./crypto.ts";

export const CREEM_STATUSES = ["active", "trialing", "past_due", "unpaid", "paused", "scheduled_cancel", "canceled"] as const;
export type CreemStatus = (typeof CREEM_STATUSES)[number];

export interface CreemSubscription {
  id: string;
  status: CreemStatus;
  productId: string;
  customerId: string;
  periodStart: number | null;
  periodEnd: number | null;
  metadata: Record<string, unknown>;
}

export interface CreemCheckout {
  id: string;
  status: "pending" | "processing" | "completed" | "expired";
  requestId: string | null;
  productId: string;
  customerId: string | null;
  subscriptionId: string | null;
  metadata: Record<string, unknown>;
}

export interface NewCheckout {
  productId: string;
  /** Echoed back on the checkout and its events: the hold's id for a sandbox. */
  requestId: string;
  email: string;
  successUrl: string;
  /** How many of the product: the subscription bills its price that many times. Unset: one. */
  units?: number;
  metadata: Record<string, string>;
}

/** Upgrades charge the prorated difference now; downgrades and period switches charge nothing until renewal. */
export type ChangeBehavior = "proration-charge-immediately" | "proration-none";

export interface Creem {
  createCheckout(input: NewCheckout): Promise<{ id: string; url: string }>;
  checkout(id: string): Promise<CreemCheckout>;
  subscription(id: string): Promise<CreemSubscription>;
  changeProduct(subscriptionId: string, productId: string, behavior: ChangeBehavior): Promise<CreemSubscription>;
  /** `scheduled` runs to the end of the paid period; `immediate` ends it now. */
  cancel(subscriptionId: string, mode: "scheduled" | "immediate"): Promise<CreemSubscription>;
  /** A link to Creem's portal: card, invoices, cancel and renew. */
  portalLink(customerId: string): Promise<string>;
}

export class CreemError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export const CREEM_BASE_URLS: Record<CreemMode, string> = {
  test: "https://test-api.creem.io",
  live: "https://api.creem.io",
};

type Json = Record<string, unknown>;

function object(value: unknown, what: string): Json {
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw new Error(`Creem sent ${what} that isn't an object`);
  return value as Json;
}

function string(value: unknown, what: string): string {
  if (typeof value !== "string" || value === "") throw new Error(`Creem sent no ${what}`);
  return value;
}

/** Creem nests some objects in some answers and gives only their id in others. */
function idOf(value: unknown): string | null {
  if (typeof value === "string" && value !== "") return value;
  if (typeof value === "object" && value !== null && typeof (value as Json).id === "string") return (value as Json).id as string;
  return null;
}

function time(value: unknown): number | null {
  if (typeof value !== "string") return null;
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? null : ms;
}

function metadata(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Json) : {};
}

export function parseSubscription(value: unknown): CreemSubscription {
  const j = object(value, "a subscription");
  const status = j.status;
  if (!CREEM_STATUSES.includes(status as CreemStatus)) throw new Error(`Creem sent an unknown subscription status: ${String(status)}`);
  const items = Array.isArray(j.items) ? j.items : [];
  return {
    id: string(j.id, "subscription id"),
    status: status as CreemStatus,
    productId: string(idOf(j.product) ?? idOf((items[0] as Json | undefined)?.product_id), "subscription product"),
    customerId: string(idOf(j.customer), "subscription customer"),
    periodStart: time(j.current_period_start_date),
    periodEnd: time(j.current_period_end_date),
    metadata: metadata(j.metadata),
  };
}

export function parseCheckout(value: unknown): CreemCheckout {
  const j = object(value, "a checkout");
  const status = j.status;
  if (status !== "pending" && status !== "processing" && status !== "completed" && status !== "expired") {
    throw new Error(`Creem sent an unknown checkout status: ${String(status)}`);
  }
  return {
    id: string(j.id, "checkout id"),
    status,
    requestId: typeof j.request_id === "string" ? j.request_id : null,
    productId: string(idOf(j.product) ?? idOf(j.product_id), "checkout product"),
    customerId: idOf(j.customer),
    subscriptionId: idOf(j.subscription),
    metadata: metadata(j.metadata),
  };
}

/** Creem's REST API. */
export class CreemClient implements Creem {
  readonly #base: string;
  readonly #apiKey: string;

  constructor(base: string, apiKey: string) {
    this.#base = base;
    this.#apiKey = apiKey;
  }

  async #call(method: "GET" | "POST", path: string, body?: Json): Promise<unknown> {
    const response = await fetch(new URL(path, this.#base), {
      method,
      headers: { "x-api-key": this.#apiKey, ...(body ? { "content-type": "application/json" } : {}) },
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(15_000),
    });
    const text = await response.text();
    if (!response.ok) throw new CreemError(response.status, `Creem ${method} ${path} answered ${response.status}: ${text.slice(0, 200)}`);
    return JSON.parse(text);
  }

  async createCheckout(input: NewCheckout): Promise<{ id: string; url: string }> {
    const answer = object(
      await this.#call("POST", "/v1/checkouts", {
        product_id: input.productId,
        request_id: input.requestId,
        customer: { email: input.email },
        success_url: input.successUrl,
        ...(input.units === undefined ? {} : { units: input.units }),
        metadata: input.metadata,
      }),
      "a checkout",
    );
    return { id: string(answer.id, "checkout id"), url: string(answer.checkout_url, "checkout_url") };
  }

  async checkout(id: string): Promise<CreemCheckout> {
    return parseCheckout(await this.#call("GET", `/v1/checkouts?checkout_id=${encodeURIComponent(id)}`));
  }

  async subscription(id: string): Promise<CreemSubscription> {
    return parseSubscription(await this.#call("GET", `/v1/subscriptions?subscription_id=${encodeURIComponent(id)}`));
  }

  async changeProduct(subscriptionId: string, productId: string, behavior: ChangeBehavior): Promise<CreemSubscription> {
    return parseSubscription(
      await this.#call("POST", `/v1/subscriptions/${encodeURIComponent(subscriptionId)}/upgrade`, {
        product_id: productId,
        update_behavior: behavior,
      }),
    );
  }

  async cancel(subscriptionId: string, mode: "scheduled" | "immediate"): Promise<CreemSubscription> {
    return parseSubscription(await this.#call("POST", `/v1/subscriptions/${encodeURIComponent(subscriptionId)}/cancel`, { mode }));
  }

  async portalLink(customerId: string): Promise<string> {
    const answer = object(await this.#call("POST", "/v1/customers/billing", { customer_id: customerId }), "billing links");
    return string(answer.customer_portal_link, "customer_portal_link");
  }
}

/** `creem-signature` is the hex HMAC-SHA256 of the raw body with the webhook secret. It has no timestamp. */
export function signatureValid(rawBody: string, signature: string | null, secret: string): boolean {
  if (!signature || !/^[0-9a-f]{64}$/i.test(signature)) return false;
  return timingSafeEqual(Buffer.from(hmacHex(secret, rawBody), "hex"), Buffer.from(signature, "hex"));
}
