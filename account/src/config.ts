// The service's settings, read once from the environment at start and checked: a missing or weak
// value stops the service from starting, with every problem listed.

import type { BoatConfig } from "./boat.ts";
import type { OpenPanelConfig } from "./analytics.ts";
import { PRODUCTS, productKey, type Product } from "./plans.ts";

export type Env = Record<string, string | undefined>;

export type MailerKind = "console" | "resend";
export type CreemMode = "test" | "live";

/** The spike and dispute rules (the lead's 11-28 decisions), each overridable from the environment. */
export interface Thresholds {
  /** Above this many new accounts starting a checkout in an hour: the admin is alerted. */
  newAccountsPerHour: number;
  /** Above this many Creem checkouts created in an hour: the admin is alerted. */
  checkoutsPerHour: number;
  /** This many accounts starting checkouts from one IP in a day flags that IP and those accounts. */
  accountsPerIpPerDay: number;
  /** This many disputes in 24 hours pauses new sales. */
  disputesPerDay: number;
}

export interface Config {
  port: number;
  host: string;
  /** Holds the database file. */
  dataDir: string;
  /** Behind nginx on this host: the client's address is in X-Real-IP. */
  trustProxy: boolean;
  /** Keys the HMACs of codes, IPs and rate-limit subjects. */
  signinSecret: string;
  adminKey: string;
  /** Where alerts go; without one they are only logged and shown on the admin overview. */
  adminEmail: string | null;
  /** Where the service is reached: links in mail use it. */
  publicBaseUrl: URL;
  mailer: MailerKind;
  mailFrom: string;
  resendApiKey: string | null;
  creem: {
    mode: CreemMode;
    apiKey: string;
    webhookSecret: string;
    /** Creem's product id for each thing we sell. */
    products: Map<string, string>;
    /** Where Creem sends the buyer after paying. */
    successUrl: string;
  };
  /** Cloudflare Turnstile's secret, checking website waitlist joins; none: no check. */
  turnstileSecret: string | null;
  /** The website's origins, whose pages may post a waitlist join here (CORS). */
  websiteOrigins: Set<string>;
  /** The website itself: links in mail, and the page an unsubscribe link lands on. */
  websiteUrl: URL;
  thresholds: Thresholds;
  /** Optional, write-only client on our private OpenPanel network. */
  openPanel: OpenPanelConfig | null;
  boat: BoatConfig | null;
}

export class ConfigError extends Error {}

const MIN_SECRET_LENGTH = 32;

/** The website, for links in mail. */
export const DEFAULT_WEBSITE_URL = "https://www.kuvo.run";

/** kuvo.run and www.kuvo.run: where the website's waitlist form is. */
export const DEFAULT_WEBSITE_ORIGINS = "https://kuvo.run,https://www.kuvo.run";

export const DEFAULT_THRESHOLDS: Thresholds = {
  newAccountsPerHour: 20,
  checkoutsPerHour: 10,
  accountsPerIpPerDay: 3,
  disputesPerDay: 3,
};

/** Reads `name=prod_…` pairs, separated by commas, for every product we sell. */
function parseProducts(value: string, problems: string[]): Map<string, string> {
  const products = new Map<string, string>();
  for (const pair of value.split(",").map((p) => p.trim()).filter(Boolean)) {
    const [name, id] = pair.split("=").map((s) => s.trim());
    if (!name || !id) problems.push(`CREEM_PRODUCTS has a malformed entry: ${pair}`);
    else products.set(name, id);
  }
  const wanted = PRODUCTS.map(productKey);
  for (const name of wanted) if (!products.has(name)) problems.push(`CREEM_PRODUCTS is missing ${name}`);
  for (const name of products.keys()) if (!wanted.includes(name)) problems.push(`CREEM_PRODUCTS names an unknown product ${name}`);
  if (new Set(products.values()).size !== products.size) problems.push("CREEM_PRODUCTS uses one Creem product twice");
  return products;
}

export function parseConfig(env: Env): Config {
  const problems: string[] = [];
  const secret = (name: string): string => {
    const value = env[name] ?? "";
    if (value.length < MIN_SECRET_LENGTH) problems.push(`${name} must be at least ${MIN_SECRET_LENGTH} characters`);
    return value;
  };
  const required = (name: string): string => {
    const value = env[name] ?? "";
    if (!value) problems.push(`${name} is missing`);
    return value;
  };
  const whole = (name: string, fallback: number, min = 0): number => {
    const raw = env[name];
    if (raw === undefined || raw === "") return fallback;
    const value = Number(raw);
    if (!Number.isSafeInteger(value) || value < min) problems.push(`${name} must be a whole number of at least ${min}`);
    return value;
  };
  const url = (name: string, fallback?: string): URL | null => {
    try {
      const value = new URL(env[name] || fallback || "");
      const local = value.hostname === "localhost" || value.hostname === "127.0.0.1";
      if (value.protocol !== "https:" && !local) problems.push(`${name} must be https`);
      return value;
    } catch {
      problems.push(`${name} must be a URL`);
      return null;
    }
  };

  const signinSecret = secret("SIGNIN_SECRET");
  const adminKey = secret("ADMIN_KEY");
  const publicBaseUrl = url("PUBLIC_BASE_URL");

  const mailer = env.MAILER;
  if (mailer !== "console" && mailer !== "resend") problems.push('MAILER must be "console" or "resend"');
  const mailFrom = required("MAIL_FROM");
  const resendApiKey = mailer === "resend" ? required("RESEND_API_KEY") : null;

  const creemMode = env.CREEM_MODE ?? "test";
  if (creemMode !== "test" && creemMode !== "live") problems.push('CREEM_MODE must be "test" or "live"');
  const creemApiKey = required("CREEM_API_KEY");
  const creemWebhookSecret = secret("CREEM_WEBHOOK_SECRET");
  const products = parseProducts(env.CREEM_PRODUCTS ?? "", problems);
  const successUrl = url("CHECKOUT_SUCCESS_URL");
  const websiteUrl = url("WEBSITE_URL", DEFAULT_WEBSITE_URL);

  const thresholds: Thresholds = {
    newAccountsPerHour: whole("SPIKE_NEW_ACCOUNTS_PER_HOUR", DEFAULT_THRESHOLDS.newAccountsPerHour),
    checkoutsPerHour: whole("SPIKE_CHECKOUTS_PER_HOUR", DEFAULT_THRESHOLDS.checkoutsPerHour),
    accountsPerIpPerDay: whole("SPIKE_ACCOUNTS_PER_IP_PER_DAY", DEFAULT_THRESHOLDS.accountsPerIpPerDay, 1),
    disputesPerDay: whole("DISPUTES_PAUSE_PER_DAY", DEFAULT_THRESHOLDS.disputesPerDay, 1),
  };

  const websiteOrigins = new Set<string>();
  for (const origin of (env.WEBSITE_ORIGINS || DEFAULT_WEBSITE_ORIGINS).split(",").map((o) => o.trim()).filter(Boolean)) {
    try {
      const parsed = new URL(origin);
      const local = parsed.hostname === "localhost" || parsed.hostname === "127.0.0.1";
      if ((parsed.protocol !== "https:" && !local) || parsed.origin !== origin) throw new Error();
      websiteOrigins.add(origin);
    } catch {
      problems.push(`WEBSITE_ORIGINS: ${origin} must be an https origin, like https://kuvo.run`);
    }
  }

  let openPanel: OpenPanelConfig | null = null;
  if (env.OPENPANEL_TRACK_URL || env.OPENPANEL_CLIENT_ID || env.OPENPANEL_CLIENT_SECRET) {
    const clientId = required("OPENPANEL_CLIENT_ID");
    const clientSecret = required("OPENPANEL_CLIENT_SECRET");
    try {
      const trackUrl = new URL(required("OPENPANEL_TRACK_URL"));
      if (!["http:", "https:"].includes(trackUrl.protocol) || trackUrl.username || trackUrl.password ||
          trackUrl.search || trackUrl.hash) throw new Error();
      openPanel = { trackUrl, clientId, clientSecret };
    } catch {
      problems.push("OPENPANEL_TRACK_URL must be an HTTP(S) track endpoint without credentials, query or fragment");
    }
  }

  let boat: BoatConfig | null = null;
  if (env.BOAT_API_KEY || env.BOAT_API_BASE || env.BOAT_TEMPLATE || env.BOAT_NETWORK_ALLOW || env.BOAT_BROKER_SECRET || env.BOAT_BROKER_URL || env.BOAT_RELAY_WAKE_SECRET || env.BOAT_EXPORT_HOSTS) {
    const base = url("BOAT_API_BASE");
    const apiKey = required("BOAT_API_KEY");
    const template = required("BOAT_TEMPLATE");
    const brokerUrl = url("BOAT_BROKER_URL");
    const brokerSecret = secret("BOAT_BROKER_SECRET");
    const relayWakeSecret = secret("BOAT_RELAY_WAKE_SECRET");
    if (new Set([signinSecret, adminKey, brokerSecret, relayWakeSecret]).size !== 4) problems.push("Boat broker and relay wake secrets must be distinct from account secrets");
    if (brokerUrl && publicBaseUrl && brokerUrl.hostname === publicBaseUrl.hostname) problems.push("BOAT_BROKER_URL must use a separate guest-only host");
    const allow = required("BOAT_NETWORK_ALLOW").split(",").map(s => s.trim()).filter(Boolean);
    if (!allow.length) problems.push("BOAT_NETWORK_ALLOW must contain host-enforced allowlist entries");
    const clean = (u: URL | null): u is URL => u !== null && !u.username && !u.password && !u.search && !u.hash &&
      (u.protocol === "https:" || (u.protocol === "http:" && ["127.0.0.1", "localhost"].includes(u.hostname)));
    // Provider activation remains loopback-only until real peer enrollment, stop fencing and custody land.
    if (base && !["127.0.0.1", "localhost"].includes(base.hostname)) problems.push("Boat lifecycle development broker accepts only a loopback provider stand-in");
    const exportHosts = (env.BOAT_EXPORT_HOSTS ?? base?.hostname ?? "").split(",").map(value => value.trim()).filter(Boolean);
    if (clean(base) && clean(brokerUrl) && allow.length && allow.includes(brokerUrl.hostname) && exportHosts.length) boat = { base, apiKey, template, allow, brokerUrl, brokerSecret, relayWakeSecret, exportHosts };
    else problems.push("BOAT_API_BASE and BOAT_BROKER_URL must be clean HTTPS or loopback HTTP URLs; the network allowlist must include the broker host");
  }
  const port = whole("PORT", 8791);
  if (problems.length > 0 || !publicBaseUrl || !successUrl || !websiteUrl) throw new ConfigError(problems.join("; "));
  return {
    port,
    host: env.HOST || "0.0.0.0",
    dataDir: env.DATA_DIR || "./data",
    trustProxy: env.TRUST_PROXY === "1",
    signinSecret,
    adminKey,
    adminEmail: env.ADMIN_EMAIL || null,
    publicBaseUrl,
    mailer: mailer as MailerKind,
    mailFrom,
    resendApiKey,
    creem: {
      mode: creemMode as CreemMode,
      apiKey: creemApiKey,
      webhookSecret: creemWebhookSecret,
      products,
      successUrl: successUrl.toString(),
    },
    turnstileSecret: env.TURNSTILE_SECRET || null,
    websiteOrigins,
    websiteUrl,
    thresholds,
    openPanel,
    boat,
  };
}

/** Creem's product id for `product`. */
export function productId(config: Config, product: Product): string {
  const id = config.creem.products.get(productKey(product));
  if (!id) throw new Error(`no Creem product for ${productKey(product)}`);
  return id;
}

/** What a Creem product id sells, or null for a product that isn't ours. */
export function productFor(config: Config, creemProductId: string): Product | null {
  for (const product of PRODUCTS) if (config.creem.products.get(productKey(product)) === creemProductId) return product;
  return null;
}
