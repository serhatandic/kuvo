// A stand-in for Creem's API on a local port, so the real Creem client runs against it. Objects
// and webhook events are Creem's documented samples (test/creem-samples, from
// docs.creem.io/code/webhooks) with their ids and states set; the tests move it as Creem would
// (a payment, a renewal, a failed payment, a dispute) and deliver the events it would send.

import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import type { CreemStatus } from "../src/creem.ts";
import type { Clock } from "../src/clock.ts";

type Json = Record<string, any>;

const DAY = 24 * 60 * 60_000;

export function sample(eventType: string): Json {
  return JSON.parse(readFileSync(new URL(`./creem-samples/${eventType}.json`, import.meta.url), "utf8"));
}

const rid = (prefix: string) => `${prefix}_${randomBytes(9).toString("base64url")}`;
const iso = (ms: number) => new Date(ms).toISOString();
/** Done, or not: its answer is lost (502). */
const LOST = Symbol("lost");
const NO_PRICE = Symbol("unknown product or price");
const LIMITED = Symbol("rate limited");

interface Checkout {
  id: string;
  productId: string;
  requestId: string;
  email: string;
  units: number;
  metadata: Json;
  status: "pending" | "processing" | "completed" | "expired";
  subscriptionId: string | null;
  customerId: string | null;
}

interface Subscription {
  id: string;
  productId: string;
  priceId: string | null;
  units: number;
  customerId: string;
  email: string;
  status: CreemStatus;
  periodStart: number;
  periodEnd: number;
  canceledAt: number | null;
  metadata: Json;
  periodMs: number;
}

export interface Call {
  method: string;
  path: string;
  body: Json | null;
}

export class FakeCreem {
  readonly apiKey: string;
  productSearch: number | "disconnect" = 200;
  catalogue: Json[] = [];
  readonly checkouts = new Map<string, Checkout>();
  readonly subscriptions = new Map<string, Subscription>();
  readonly calls: Call[] = [];
  /** Creem's API answers 500 to everything while set. */
  failing = false;
  ignoreImmediateCancel = false;
  /**
   * What happens to the next changes of a subscription (upgrades and quantities), in turn: "refused" (HTTP 400,
   * nothing done), "limited" (HTTP 429), "lost" (done, but answered 502), "dropped" (answered 502,
   * nothing done), "ok"; then each is done.
   */
  changeAnswers: ("ok" | "refused" | "limited" | "lost" | "dropped")[] = [];
  /** Each payment (Creem's transaction), as its search lists them, by id. */
  omitPeriodEnd = false;
  readonly payments = new Map<string, Json>();
  /**
   * How the next refunds are answered, in turn ("error": HTTP 400, nothing refunded; "pending": on
   * its way, the payment still reads paid until `settleRefunds()`; "lost": on its way too, but
   * answered 502, as an answer lost on the way back); then each succeeds.
   */
  refundAnswers: ("error" | "pending" | "failed" | "lost")[] = [];
  /** Payments per page of the search (Creem's default is 10). */
  paymentsPageSize = 10;
  incompletePayments = false;
  #slowRead: { received: () => void; released: Promise<void> } | null = null;
  #server: Server | null = null;
  #base = "";
  readonly #clock: Clock;
  /** Product ids that bill yearly, for the length of a period. */
  readonly #yearly: Set<string>;

  constructor(clock: Clock, apiKey: string, yearlyProducts: string[]) {
    this.#clock = clock;
    this.apiKey = apiKey;
    this.#yearly = new Set(yearlyProducts);
  }

  get base(): string {
    return this.#base;
  }

  async start(): Promise<void> {
    this.#server = createServer(async (req, res) => {
      const chunks: Buffer[] = [];
      for await (const c of req) chunks.push(c as Buffer);
      const raw = Buffer.concat(chunks).toString("utf8");
      const url = new URL(req.url ?? "/", "http://creem.local");
      const body = raw ? (JSON.parse(raw) as Json) : null;
      this.calls.push({ method: req.method ?? "", path: url.pathname, body });
      const answer = (status: number, value: unknown) => {
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(value));
      };
      if (req.headers["x-api-key"] !== this.apiKey) return answer(401, { error: "Unauthorized" });
      if (this.failing) return answer(500, { error: "Internal" });
      if (req.method === "GET" && url.pathname === "/v1/products/search") {
        if (this.productSearch === "disconnect") return res.destroy();
        const size = Number(url.searchParams.get("page_size"));
        const page = Number(url.searchParams.get("page_number") ?? 1);
        return answer(this.productSearch, this.productSearch === 200 ? {
          items: this.catalogue.slice((page - 1) * size, page * size),
          pagination: { current_page: page, next_page: this.catalogue.length > page * size ? page + 1 : null },
        } : { error: "private response" });
      }
      try {
        const result = this.#route(req.method ?? "", url, body);
        const slow = req.method === "GET" && url.pathname === "/v1/subscriptions" ? this.#slowRead : null;
        if (slow) {
          // Answered as things stand now, but only once the test lets it go.
          this.#slowRead = null;
          slow.received();
          await slow.released;
        }
        if (result === LOST) return answer(502, { error: "Bad Gateway" });
        if (result === NO_PRICE) return answer(404, { error: "Bad Request", message: ["Could not find product or price"] });
        if (result === LIMITED) return answer(429, { error: "Too Many Requests" });
        return result === null ? answer(404, { error: "Not Found" }) : answer(200, result);
      } catch (error) {
        return answer(400, { error: String(error) });
      }
    });
    await new Promise<void>((resolve) => this.#server!.listen(0, "127.0.0.1", resolve));
    this.#base = `http://127.0.0.1:${(this.#server!.address() as AddressInfo).port}`;
  }

  /**
   * The next subscription read is answered with the state at the moment it's asked, held back
   * until `release()`: a slow answer, overtaken by later changes.
   */
  slowNextRead(): { received: Promise<void>; release: () => void } {
    let received!: () => void;
    let release!: () => void;
    const receivedP = new Promise<void>((resolve) => (received = resolve));
    const released = new Promise<void>((resolve) => (release = resolve));
    this.#slowRead = { received, released };
    return { received: receivedP, release };
  }

  /** The merchant refunds the last payment in full: Creem ends the subscription and says so. */
  refund(id: string, partial = false): Json {
    const sub = this.sub(id);
    sub.status = "canceled";
    sub.canceledAt = this.#clock.now();
    const last = [...this.payments.values()].findLast(p => p.subscription === id);
    if (last) last.status = partial ? "partialRefund" : "refunded";
    const object = sample("refund.created").object;
    object.id = rid("ref");
    object.transaction.subscription = sub.id;
    object.subscription = { ...this.subscriptionObject(sub), product: sub.productId, customer: sub.customerId };
    return this.#event("refund.created", object);
  }

  /** Creem's refunds on their way go through. */
  settleRefunds(): void {
    for (const payment of this.payments.values()) if (payment.refundPending) { payment.status = "refunded"; payment.refunded_amount = payment.amount_paid; delete payment.refundPending; }
  }

  /** The refunds asked for, by payment. */
  refundsAsked(): string[] {
    return this.calls.filter((c) => c.method === "POST" && c.path === "/v1/refunds").map((c) => c.body!.transaction_id);
  }

  #paid(sub: Subscription): void {
    const id = rid("tran");
    this.payments.set(id, { id, object: "transaction", amount: 1000, amount_paid: 1210, currency: "EUR", type: "invoice", status: "paid",
      refunded_amount: null, subscription: sub.id, customer: sub.customerId, description: "Subscription payment",
      period_start: sub.periodStart, period_end: sub.periodEnd, created_at: this.#clock.now(), mode: "test" });
  }

  async stop(): Promise<void> {
    await new Promise<void>((resolve) => (this.#server ? this.#server.close(() => resolve()) : resolve()));
  }

  #route(method: string, url: URL, body: Json | null): unknown {
    const path = url.pathname;
    if (method === "POST" && path === "/v1/checkouts") {
      const checkout: Checkout = {
        id: rid("ch"),
        productId: body!.product_id,
        requestId: body!.request_id,
        email: body!.customer?.email,
        units: body!.units ?? 1,
        metadata: body!.metadata ?? {},
        status: "pending",
        subscriptionId: null,
        customerId: null,
      };
      this.checkouts.set(checkout.id, checkout);
      return {
        id: checkout.id,
        object: "checkout",
        mode: "test",
        status: "pending",
        product: checkout.productId,
        request_id: checkout.requestId,
        metadata: checkout.metadata,
        checkout_url: `https://checkout.creem.io/${checkout.id}`,
      };
    }
    if (method === "GET" && path === "/v1/checkouts") {
      const checkout = this.checkouts.get(url.searchParams.get("checkout_id") ?? "");
      return checkout ? this.checkoutObject(checkout) : null;
    }
    if (method === "GET" && path === "/v1/subscriptions") {
      const sub = this.subscriptions.get(url.searchParams.get("subscription_id") ?? "");
      return sub ? this.subscriptionObject(sub) : null;
    }
    const updated = path.match(/^\/v1\/subscriptions\/([^/]+)$/);
    if (method === "POST" && updated) {
      const sub = this.subscriptions.get(updated[1]!);
      if (!sub) return null;
      const [item, ...others] = body!.items;
      if (others.length || item.id !== `sitem_${sub.id}` || !(item.units > 0) || body!.update_behavior !== "proration-none") throw new Error("not an update this service makes");
      if (item.price_id ? item.price_id !== sub.priceId : item.product_id !== sub.productId) return NO_PRICE;
      return this.#change(sub, () => { sub.units = item.units; });
    }
    const action = path.match(/^\/v1\/subscriptions\/([^/]+)\/(upgrade|cancel)$/);
    if (method === "POST" && action) {
      const sub = this.subscriptions.get(action[1]!);
      if (!sub) return null;
      if (action[2] === "upgrade") {
        return this.#change(sub, () => { sub.productId = body!.product_id; sub.priceId = rid("pprice"); });
      } else if (body?.mode === "immediate") {
        if (this.ignoreImmediateCancel) return this.subscriptionObject(sub);
        sub.status = "canceled";
        sub.canceledAt = this.#clock.now();
      } else {
        sub.status = "scheduled_cancel";
      }
      return this.subscriptionObject(sub);
    }
    if (method === "GET" && path === "/v1/transactions/search") {
      const all = [...this.payments.values()].filter((p) => p.customer === url.searchParams.get("customer_id"));
      const page = Number(url.searchParams.get("page_number") ?? 1);
      const size = Math.min(Number(url.searchParams.get("page_size") ?? 10), this.paymentsPageSize);
      const pages = Math.max(1, Math.ceil(all.length / size));
      return { items: all.slice((page - 1) * size, page * size).map(({ refundPending, ...payment }) => payment),
        pagination: { total_records: all.length + Number(this.incompletePayments), total_pages: pages, current_page: page, next_page: page < pages ? page + 1 : null, prev_page: page > 1 ? page - 1 : null } };
    }
    if (method === "POST" && path === "/v1/refunds") {
      const payment = this.payments.get(body?.transaction_id);
      if (!payment || payment.status === "refunded" || payment.refundPending) throw new Error("nothing to refund");
      const answer = this.refundAnswers.shift();
      if (answer === "error") throw new Error("refunds are down");
      if (answer === "pending" || answer === "lost") payment.refundPending = true;
      if (answer === "lost") return LOST;
      else if (answer !== "failed") { payment.status = "refunded"; payment.refunded_amount = payment.amount_paid; }
      return { status: answer === "pending" ? "pending" : answer === "failed" ? "failed" : "succeeded", transaction_id: payment.id, amount: payment.amount_paid, currency: payment.currency };
    }
    if (method === "POST" && path === "/v1/customers/billing") {
      return { customer_portal_link: `https://creem.io/portal/${body!.customer_id}` };
    }
    return null;
  }

  #change(sub: Subscription, make: () => void): unknown {
    const answer = this.changeAnswers.shift() ?? "ok";
    if (answer === "refused") throw new Error("the change is refused");
    if (answer === "limited") return LIMITED;
    if (answer !== "dropped") make();
    return answer === "ok" ? this.subscriptionObject(sub) : LOST;
  }

  checkoutObject(checkout: Checkout): Json {
    const object = sample("checkout.completed").object;
    const sub = checkout.subscriptionId ? this.subscriptions.get(checkout.subscriptionId) : undefined;
    object.id = checkout.id;
    object.request_id = checkout.requestId;
    object.status = checkout.status;
    object.product.id = checkout.productId;
    object.order.product = checkout.productId;
    object.metadata = checkout.metadata;
    delete object.license_keys;
    if (checkout.customerId) {
      object.customer.id = checkout.customerId;
      object.customer.email = checkout.email;
      object.order.customer = checkout.customerId;
    } else {
      object.customer = null;
    }
    object.subscription = sub ? { ...this.subscriptionObject(sub), product: sub.productId, customer: sub.customerId } : null;
    return object;
  }

  subscriptionObject(sub: Subscription): Json {
    const object = sample("subscription.paid").object;
    object.id = sub.id;
    object.product.id = sub.productId;
    object.customer.id = sub.customerId;
    object.customer.email = sub.email;
    object.items[0].id = `sitem_${sub.id}`;
    object.items[0].product_id = sub.productId;
    if (sub.priceId === null) delete object.items[0].price_id;
    else object.items[0].price_id = sub.priceId;
    object.items[0].units = sub.units;
    object.status = sub.status;
    object.current_period_start_date = iso(sub.periodStart);
    object.current_period_end_date = this.omitPeriodEnd ? null : iso(sub.periodEnd);
    object.next_transaction_date = iso(sub.periodEnd);
    object.canceled_at = sub.canceledAt === null ? null : iso(sub.canceledAt);
    object.last_transaction.subscription = sub.id;
    object.metadata = sub.metadata;
    return object;
  }

  #event(eventType: string, object: Json): Json {
    return { ...sample(eventType), id: rid("evt"), created_at: this.#clock.now(), object };
  }

  /** The buyer pays: Creem completes the checkout, makes the subscription and sends its events. */
  pay(checkoutId: string): { subscriptionId: string; events: Json[] } {
    const checkout = this.checkouts.get(checkoutId);
    if (!checkout) throw new Error(`no checkout ${checkoutId}`);
    const now = this.#clock.now();
    const periodMs = this.#yearly.has(checkout.productId) ? 365 * DAY : 30 * DAY;
    const sub: Subscription = {
      id: rid("sub"),
      productId: checkout.productId,
      priceId: rid("pprice"),
      units: checkout.units,
      customerId: this.customerFor(checkout.email),
      email: checkout.email,
      status: "active",
      periodStart: now,
      periodEnd: now + periodMs,
      canceledAt: null,
      metadata: checkout.metadata,
      periodMs,
    };
    this.subscriptions.set(sub.id, sub);
    this.#paid(sub);
    checkout.status = "completed";
    checkout.subscriptionId = sub.id;
    checkout.customerId = sub.customerId;
    const active = this.subscriptionObject(sub);
    delete active.metadata;
    return {
      subscriptionId: sub.id,
      events: [
        this.#event("checkout.completed", this.checkoutObject(checkout)),
        this.#event("subscription.active", active),
        this.#event("subscription.paid", this.subscriptionObject(sub)),
      ],
    };
  }

  customerFor(email: string): string {
    for (const sub of this.subscriptions.values()) if (sub.email === email) return sub.customerId;
    return rid("cust");
  }

  sub(id: string): Subscription {
    const sub = this.subscriptions.get(id);
    if (!sub) throw new Error(`no subscription ${id}`);
    return sub;
  }

  /** A renewal is paid: the next period starts where the last ended. */
  renew(id: string): Json {
    const sub = this.sub(id);
    sub.status = "active";
    sub.periodMs = this.#yearly.has(sub.productId) ? 365 * DAY : 30 * DAY;
    sub.periodStart = sub.periodEnd;
    sub.periodEnd = sub.periodStart + sub.periodMs;
    this.#paid(sub);
    return this.#event("subscription.paid", this.subscriptionObject(sub));
  }

  /** The subscription moves to `status` on Creem's side, with the event Creem sends for it. */
  setStatus(id: string, status: CreemStatus): Json {
    const sub = this.sub(id);
    sub.status = status;
    if (status === "canceled") sub.canceledAt = this.#clock.now();
    return this.#event(`subscription.${status}`, this.subscriptionObject(sub));
  }

  /** The event Creem sends when it changed something itself (a plan change, a scheduled cancel). */
  updated(id: string): Json {
    const sub = this.sub(id);
    const type = sub.status === "scheduled_cancel" ? "subscription.scheduled_cancel" : "subscription.update";
    return this.#event(type, this.subscriptionObject(sub));
  }

  /** The cardholder disputes the last payment. */
  dispute(id: string): Json {
    const sub = this.sub(id);
    const object = sample("dispute.created").object;
    object.id = rid("disp");
    object.transaction.subscription = sub.id;
    object.transaction.customer = sub.customerId;
    object.subscription.id = sub.id;
    object.subscription.product = sub.productId;
    object.subscription.customer = sub.customerId;
    object.customer.id = sub.customerId;
    object.customer.email = sub.email;
    return this.#event("dispute.created", object);
  }

  /** Upgrade calls made, with the behaviour each asked for. */
  upgrades(): { subscriptionId: string; productId: string; behavior: string }[] {
    return this.calls
      .filter((c) => c.path.endsWith("/upgrade"))
      .map((c) => ({ subscriptionId: c.path.split("/")[3]!, productId: c.body!.product_id, behavior: c.body!.update_behavior }));
  }
}
