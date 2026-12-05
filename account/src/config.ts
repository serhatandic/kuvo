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
  /** Why rentals are off although some BOAT_* setting is set: logged once at start. */
  boatProblem: string | null;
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

  const { boat, problem: boatProblem } = parseBoat(env, { signinSecret, adminKey, publicBaseUrl });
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
    boatProblem,
  };
}

/** Every setting the rental broker reads. Any of them set turns the broker on, if they all check out. */
export const BOAT_SETTINGS = ["BOAT_LIVE", "BOAT_API_BASE", "BOAT_API_KEY", "BOAT_TEMPLATE", "BOAT_NETWORK_ALLOW",
  "BOAT_BROKER_URL", "BOAT_BROKER_SECRET", "BOAT_RELAY_WAKE_SECRET", "BOAT_EXPORT_HOSTS"] as const;

const LOOPBACK = new Set(["127.0.0.1", "localhost"]);
const DOMAIN = /^(?:\*\.)?(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$/;
const TEMPLATE = /^(?:[a-z0-9][a-z0-9-]{0,62}|bsh_[A-Za-z0-9_-]{4,120})$/;
const RESERVED_TEMPLATES = new Set(["latest", "tree", "pull", "rm", "save", "current", "self", "new"]);

/** Whether a host-enforced allowlist entry (`host` or `*.host`) lets a guest reach `host`. */
export function allowCovers(entry: string, host: string): boolean {
  if (!entry.startsWith("*.")) return entry === host;
  const apex = entry.slice(2);
  return host === apex || host.endsWith(`.${apex}`);
}

/**
 * The rental broker's settings. Never fatal: with none set, rentals are off; with any set but not
 * all valid, rentals are off too and `problem` says why in one line, so a stray variable can't stop
 * sign-in and billing. A real provider (anything but a loopback stand-in) also needs BOAT_LIVE=1.
 */
export function parseBoat(env: Env, account: { signinSecret: string; adminKey: string; publicBaseUrl: URL | null }): { boat: BoatConfig | null; problem: string | null } {
  if (!BOAT_SETTINGS.some((name) => env[name])) return { boat: null, problem: null };
  const problems: string[] = [];
  const live = env.BOAT_LIVE === "1";
  if (env.BOAT_LIVE && env.BOAT_LIVE !== "1" && env.BOAT_LIVE !== "0") problems.push('BOAT_LIVE must be "1" or "0"');
  const cleanUrl = (name: string): URL | null => {
    let value: URL;
    try { value = new URL(env[name] ?? ""); } catch { problems.push(`${name} must be a URL`); return null; }
    const loopback = value.protocol === "http:" && LOOPBACK.has(value.hostname);
    if ((value.protocol !== "https:" && !loopback) || value.username || value.password || value.search || value.hash) {
      problems.push(`${name} must be an https URL without credentials, query or fragment`);
      return null;
    }
    return value;
  };
  const secret = (name: string): string => {
    const value = env[name] ?? "";
    if (value.length < MIN_SECRET_LENGTH) problems.push(`${name} must be at least ${MIN_SECRET_LENGTH} characters`);
    return value;
  };

  const base = cleanUrl("BOAT_API_BASE");
  const standIn = base !== null && LOOPBACK.has(base.hostname);
  if (base && !standIn && !live) problems.push("a real boat API needs BOAT_LIVE=1 (only a loopback stand-in runs without it)");
  const apiKey = env.BOAT_API_KEY ?? "";
  if (!/^\S{16,512}$/.test(apiKey)) problems.push("BOAT_API_KEY is missing");
  else if (!standIn && !/^(boat|box)_/.test(apiKey)) problems.push("BOAT_API_KEY isn't a boat key (boat_…)");
  const template = env.BOAT_TEMPLATE ?? "";
  if (!TEMPLATE.test(template) || RESERVED_TEMPLATES.has(template)) problems.push("BOAT_TEMPLATE must be a saved snapshot's name (a-z, 0-9, -)");

  const brokerUrl = cleanUrl("BOAT_BROKER_URL");
  if (brokerUrl && brokerUrl.pathname !== "/") problems.push("BOAT_BROKER_URL must be an origin, like https://sandbox-broker.kuvo.run");
  if (brokerUrl && account.publicBaseUrl && brokerUrl.hostname === account.publicBaseUrl.hostname) problems.push("BOAT_BROKER_URL must use a separate guest-only host");
  const brokerSecret = secret("BOAT_BROKER_SECRET");
  const relayWakeSecret = secret("BOAT_RELAY_WAKE_SECRET");
  if (new Set([account.signinSecret, account.adminKey, brokerSecret, relayWakeSecret]).size !== 4) problems.push("BOAT_BROKER_SECRET and BOAT_RELAY_WAKE_SECRET must differ from each other and from the account's secrets");

  // Host-enforced outbound allowlist. Only names: boat opens every port to an IP or CIDR entry,
  // port 25 included, while a name opens only 80 and 443.
  const allow = (env.BOAT_NETWORK_ALLOW ?? "").split(",").map((entry) => entry.trim().toLowerCase()).filter(Boolean);
  if (!allow.length) problems.push("BOAT_NETWORK_ALLOW must list the hosts a sandbox may reach");
  if (allow.length > 100) problems.push("BOAT_NETWORK_ALLOW takes at most 100 entries");
  for (const entry of allow) {
    if (!DOMAIN.test(entry)) problems.push(`BOAT_NETWORK_ALLOW: ${entry} must be a host name or *.name (no IPs, ports or paths: they would open every port)`);
    else if (account.publicBaseUrl && allowCovers(entry, account.publicBaseUrl.hostname)) problems.push(`BOAT_NETWORK_ALLOW: ${entry} would let a sandbox reach the account API`);
    else if (base && !standIn && allowCovers(entry, base.hostname)) problems.push(`BOAT_NETWORK_ALLOW: ${entry} would let a sandbox reach boat's API`);
  }
  if (brokerUrl && !allow.includes(brokerUrl.hostname)) problems.push("BOAT_NETWORK_ALLOW must list the broker's host exactly");

  // Where snapshot downloads may point. Unset: exports are refused until it's set (the stand-in's own host locally).
  const exportHosts = (env.BOAT_EXPORT_HOSTS ?? (standIn ? base!.hostname : "")).split(",").map((host) => host.trim().toLowerCase()).filter(Boolean);
  for (const host of exportHosts) if (!DOMAIN.test(host) && !(standIn && LOOPBACK.has(host))) problems.push(`BOAT_EXPORT_HOSTS: ${host} must be a host name`);

  if (problems.length || !base || !brokerUrl) return { boat: null, problem: `Rentals are off: ${problems.join("; ")}` };
  return { boat: { live: !standIn, base, apiKey, template, allow, brokerUrl, brokerSecret, relayWakeSecret, exportHosts }, problem: null };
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
