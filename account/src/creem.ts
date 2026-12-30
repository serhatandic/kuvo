// Creem (the merchant of record): the calls the service makes, their answers read into our own
// types in one place, and the webhook signature. Docs: https://docs.creem.io (read 11-28).

import { timingSafeEqual } from "node:crypto";
import { creemWebhookConfigured, type CreemMode } from "./config.ts";
import { hmacHex } from "./crypto.ts";

export const CREEM_STATUSES = ["active", "trialing", "past_due", "unpaid", "paused", "scheduled_cancel", "canceled"] as const;
export type CreemStatus = (typeof CREEM_STATUSES)[number];

interface SubscriptionItem {
  id: string;
  priceId: string | null;
  productId: string;
}

export interface CreemSubscription {
  id: string;
  status: CreemStatus;
  productId: string;
  /** Its one item, and how many of the product it bills. Null: Creem didn't say. */
  item: SubscriptionItem | null;
  units: number | null;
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

/** A payment (Creem's transaction), as the refunds read it. Amounts in the currency's minor units. */
export interface CreemPayment {
  id: string;
  /** `paid`, `refunded`, `partialRefund`, `pending`, `chargedBack`, `declined`, `void`, … */
  status: string;
  subscriptionId: string | null;
  amountPaid: number;
  periodStart: number | null;
  periodEnd: number | null;
  /** When it was made. */
  createdAt: number | null;
}

/** What Creem says of a refund it was asked for: `succeeded`, or `pending`/`requiresAction` on its way, or `failed`/`canceled`. */
export type CreemRefundStatus = "pending" | "requiresAction" | "succeeded" | "failed" | "canceled";

/** Upgrades charge the prorated difference now; downgrades and period switches charge nothing until renewal. */
export type ChangeBehavior = "proration-charge-immediately" | "proration-none";

export interface Creem {
  checkKey(): Promise<void>;
  readonly keyRejected: boolean;
  createCheckout(input: NewCheckout): Promise<{ id: string; url: string }>;
  checkout(id: string): Promise<CreemCheckout>;
  subscription(id: string): Promise<CreemSubscription>;
  changeProduct(subscriptionId: string, productId: string, behavior: ChangeBehavior): Promise<CreemSubscription>;
  /** Bills `units` of the product from the next renewal. Nothing is charged or refunded now. */
  setUnits(subscriptionId: string, item: SubscriptionItem, units: number): Promise<CreemSubscription>;
  /** `scheduled` runs to the end of the paid period; `immediate` ends it now. */
  cancel(subscriptionId: string, mode: "scheduled" | "immediate"): Promise<CreemSubscription>;
  /** A link to Creem's portal: card, invoices, cancel and renew. */
  portalLink(customerId: string): Promise<string>;
  /** The customer's payments (Creem lists them by customer, not by subscription). */
  payments(customerId: string): Promise<CreemPayment[]>;
  /**
   * Refunds a payment in full (Creem's API refunds only whole payments, what's left of one). It
   * takes no idempotency key: ask once per payment, and read the payment back before asking again.
   */
  refund(transactionId: string): Promise<CreemRefundStatus>;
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
  const item = (Array.isArray(j.items) ? j.items[0] : undefined) as Json | undefined;
  const itemId = idOf(item);
  const productId = string(idOf(j.product) ?? idOf(item?.product_id), "subscription product");
  return {
    id: string(j.id, "subscription id"),
    status: status as CreemStatus,
    productId,
    item: itemId ? { id: itemId, priceId: idOf(item?.price_id), productId } : null,
    units: typeof item?.units === "number" && Number.isSafeInteger(item.units) && item.units > 0 ? item.units : null,
    customerId: string(idOf(j.customer), "subscription customer"),
    periodStart: time(j.current_period_start_date),
    periodEnd: time(j.current_period_end_date),
    metadata: metadata(j.metadata),
  };
}

const REFUND_STATUSES: readonly CreemRefundStatus[] = ["pending", "requiresAction", "succeeded", "failed", "canceled"];

function millis(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : time(value);
}

export function parsePayment(value: unknown): CreemPayment {
  const j = object(value, "a transaction");
  return {
    id: string(j.id, "transaction id"),
    status: string(j.status, "transaction status"),
    subscriptionId: idOf(j.subscription),
    amountPaid: typeof j.amount_paid === "number" && Number.isFinite(j.amount_paid) ? j.amount_paid : 0,
    periodStart: millis(j.period_start),
    periodEnd: millis(j.period_end),
    createdAt: millis(j.created_at),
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
  #keyRejected = false;

  constructor(base: string, apiKey: string) {
    this.#base = base;
    this.#apiKey = apiKey;
  }

  get keyRejected(): boolean {
    return this.#keyRejected;
  }

  /** One bounded read before serving requests. Only an explicit refusal closes sales. */
  async checkKey(): Promise<void> {
    this.#keyRejected = false;
    try {
      const response = await this.#request("GET", "/v1/products/search?page_size=1", undefined, 3_000);
      this.#keyRejected = response.status === 401 || response.status === 403;
      if (!response.ok) console.error(`Creem API key check returned HTTP ${response.status}`);
      await response.body?.cancel();
    } catch {
      console.error("Could not reach Creem to check the API key at startup.");
    }
  }

  /** The operator checks all eight configured products before opening sales. */
  async catalogue(): Promise<Json[]> {
    const products: Json[] = [];
    for (let page = 1; page <= 20; page++) {
      const data = object(await this.#call("GET", `/v1/products/search?page_size=50&page_number=${page}`), "products");
      if (!Array.isArray(data.items)) throw new Error("Missing product list");
      products.push(...data.items.map(item => object(item, "product")));
      const pagination = object(data.pagination, "product pagination");
      if (pagination.current_page !== page) throw new Error("Unexpected product page");
      if (pagination.next_page == null) return products;
      if (pagination.next_page !== page + 1) throw new Error("Missing product page");
    }
    throw new Error("Too many product pages");
  }

  #request(method: "GET" | "POST", path: string, body?: Json, timeout = 15_000): Promise<Response> {
    return fetch(new URL(path, this.#base), {
      method,
      headers: { "x-api-key": this.#apiKey, ...(body ? { "content-type": "application/json" } : {}) },
      body: body ? JSON.stringify(body) : undefined,
      redirect: "error",
      signal: AbortSignal.timeout(timeout),
    });
  }

  async #call(method: "GET" | "POST", path: string, body?: Json): Promise<unknown> {
    const response = await this.#request(method, path, body);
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

  async setUnits(subscriptionId: string, item: SubscriptionItem, units: number): Promise<CreemSubscription> {
    // Keep the price this item already bills, even if the product's default price has changed.
    const reference = item.priceId === null ? { product_id: item.productId } : { price_id: item.priceId };
    return parseSubscription(
      await this.#call("POST", `/v1/subscriptions/${encodeURIComponent(subscriptionId)}`, {
        items: [{ id: item.id, ...reference, units }],
        update_behavior: "proration-none",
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

  async payments(customerId: string): Promise<CreemPayment[]> {
    const found: CreemPayment[] = [];
    for (let page = 1; page <= 20; page++) {
      const query = new URLSearchParams({ customer_id: customerId, page_number: String(page), page_size: "50" });
      const answer = object(await this.#call("GET", `/v1/transactions/search?${query}`), "transactions");
      if (!Array.isArray(answer.items)) throw new Error("Creem sent transactions without items");
      found.push(...answer.items.map(parsePayment));
      const pages = object(answer.pagination, "transaction pagination");
      if (pages.current_page !== page) throw new Error("Unexpected transaction page");
      if (pages.next_page == null) {
        if (pages.total_records !== found.length || new Set(found.map(p => p.id)).size !== found.length) {
          throw new Error("Incomplete transaction list");
        }
        return found;
      }
      if (pages.next_page !== page + 1) throw new Error("Missing transaction page");
    }
    throw new Error("Creem's transactions did not end");
  }

  async refund(transactionId: string): Promise<CreemRefundStatus> {
    const answer = object(await this.#call("POST", "/v1/refunds", { transaction_id: transactionId }), "a refund");
    const status = answer.status as CreemRefundStatus;
    if (!REFUND_STATUSES.includes(status)) throw new Error("Creem sent an unknown refund status");
    return status;
  }
}

/** `creem-signature` is the hex HMAC-SHA256 of the raw body with the webhook secret. It has no timestamp. */
export function signatureValid(rawBody: string, signature: string | null, secret: string): boolean {
  if (!creemWebhookConfigured(secret) || !signature || !/^[0-9a-f]{64}$/i.test(signature)) return false;
  return timingSafeEqual(Buffer.from(hmacHex(secret, rawBody), "hex"), Buffer.from(signature, "hex"));
}
