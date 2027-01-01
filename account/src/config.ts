// The service's settings, read once from the environment at start. Missing payment setup can
// disable paid rentals while leaving the owner panel available to explain why.

import { mailbox } from "./feedback.ts";
import { ADAPTERS } from "./adapters.ts";
import type { OpenPanelConfig } from "./analytics.ts";
import type { ProviderAdapter, ProviderSetup, RentalsConfig } from "./providers.ts";
import { PRODUCTS, productKey, type Product } from "./plans.ts";

export type Env = Record<string, string | undefined>;

export type MailerKind = "console" | "resend" | "ses";
export type CreemMode = "test" | "live";

export interface SesConfig {
  region: string;
  accessKeyId: string;
  secretAccessKey: string;
}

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

/** How fast the "Kuvo is out" email goes, leaving room for sign-in codes. */
export interface ReleaseMailPace {
  perMinute: number;
  /** Since midnight UTC with Resend, over the last 24 hours with SES. */
  perDay: number;
  /** The same over 31 days, longer than any billing month. */
  perMonth: number;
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
  ownerEmail: string | null;
  ownerTestRentals: boolean;
  turnstileSiteKey: string | null;
  /** Where alerts go; without one they are only logged and shown on the admin overview. */
  adminEmail: string | null;
  /** Where the service is reached: links in mail use it. */
  publicBaseUrl: URL;
  mailer: MailerKind;
  signinBackupMailer: "resend" | "ses" | null;
  mailFrom: string;
  feedbackTo: string | null;
  resendApiKey: string | null;
  ses: SesConfig | null;
  creem: {
    mode: CreemMode;
    apiKey: string;
    webhookSecret: string;
    /** Creem's product id for each thing we sell. */
    products: Map<string, string>;
    /** Where Creem sends the buyer after paying: by default the service's own page (SANDBOX_PAID_PATH). */
    successUrl: string;
  };
  /** Cloudflare Turnstile's secret, checking website waitlist joins; none: no check. */
  turnstileSecret: string | null;
  /** The website's origins, whose pages may post a waitlist join here (CORS). */
  websiteOrigins: Set<string>;
  /** The website itself: links in mail, and the page an unsubscribe link lands on. */
  websiteUrl: URL;
  thresholds: Thresholds;
  releaseMail: ReleaseMailPace;
  /** Optional, write-only client on our private OpenPanel network. */
  openPanel: OpenPanelConfig | null;
  /** Rented computers: null when off. */
  rentals: RentalsConfig | null;
  /** Why rentals, or one provider, are off although some of their settings are set: logged once at start. */
  rentalsProblem: string | null;
}

export class ConfigError extends Error {}

const MIN_GENERATED_SECRET_LENGTH = 32;

function creemWebhookStatus(secret: string): "unset" | "invalid" | "configured" {
  if (secret.trim() === "" || /placeholder/i.test(secret)) return "unset";
  return /^whsec_\S{16,}$/.test(secret) ? "configured" : "invalid";
}

export function creemWebhookConfigured(secret: string): boolean {
  return creemWebhookStatus(secret) === "configured";
}

export function creemProductConfigured(id: string | undefined): id is string {
  return !!id && !/^prod_unset_|placeholder/i.test(id);
}

/** Payment settings that can pass parsing but cannot be used for a checkout of this kind. */
export function creemSetupProblem({ mode, apiKey, products, webhookSecret }: Config["creem"], kind: Product["kind"]): string | null {
  const problems: string[] = [];
  const prefix = mode === "test" ? "creem_test_" : "creem_";
  if (!apiKey.startsWith(prefix) || apiKey.length === prefix.length || /\s|placeholder/i.test(apiKey)
    || (mode === "live" && apiKey.startsWith("creem_test_"))) {
    problems.push(`Set a ${mode} Creem API key.`);
  }
  if (PRODUCTS.some(product => product.kind === kind && !creemProductConfigured(products.get(productKey(product))))) {
    problems.push("Replace the placeholder Creem product IDs.");
  }
  if (!creemWebhookConfigured(webhookSecret)) problems.push("Set the Creem webhook secret.");
  return problems.length ? problems.join(" ") + " Then restart the account service." : null;
}

/** The website, for links in mail. */
export const DEFAULT_WEBSITE_URL = "https://www.kuvo.run";

/** The service's own after-payment page, on PUBLIC_BASE_URL: CHECKOUT_SUCCESS_URL's default. */
export const SANDBOX_PAID_PATH = "/v1/sandbox/paid";

/** kuvo.run and www.kuvo.run: where the website's waitlist form is. */
export const DEFAULT_WEBSITE_ORIGINS = "https://kuvo.run,https://www.kuvo.run";

export const DEFAULT_THRESHOLDS: Thresholds = {
  newAccountsPerHour: 20,
  checkoutsPerHour: 10,
  accountsPerIpPerDay: 3,
  disputesPerDay: 3,
};

/** One a second, with caps based on half of Resend's free plan. SES quotas vary by account and region. */
export const DEFAULT_RELEASE_MAIL: ReleaseMailPace = { perMinute: 60, perDay: 50, perMonth: 1500 };

/** Our ceiling. Also check the regional rate before raising the pace with SES. */
const MAX_RELEASE_MAIL_PER_MINUTE = 300;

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
  const generatedSecret = (name: string): string => {
    const value = env[name] ?? "";
    if (value.length < MIN_GENERATED_SECRET_LENGTH) problems.push(`${name} must be at least ${MIN_GENERATED_SECRET_LENGTH} characters`);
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

  const signinSecret = generatedSecret("SIGNIN_SECRET");
  const adminKey = generatedSecret("ADMIN_KEY");
  const publicBaseUrl = url("PUBLIC_BASE_URL");

  const mailer = env.MAILER;
  if (mailer !== "console" && mailer !== "resend" && mailer !== "ses") problems.push('MAILER must be "console", "resend" or "ses"');
  const signinBackupMailer = env.SIGNIN_BACKUP_MAILER || null;
  if (signinBackupMailer && signinBackupMailer !== "resend" && signinBackupMailer !== "ses") {
    problems.push('SIGNIN_BACKUP_MAILER must be "resend", "ses" or empty');
  } else if (signinBackupMailer === mailer) {
    problems.push("SIGNIN_BACKUP_MAILER must be different from MAILER");
  }
  const mailFrom = required("MAIL_FROM");
  const feedbackTo = env.FEEDBACK_TO?.trim() || null;
  if (feedbackTo && mailer === "console") problems.push("FEEDBACK_TO requires MAILER=resend or MAILER=ses");
  if (feedbackTo && !mailbox(feedbackTo)) problems.push("FEEDBACK_TO must be one email address");
  const resendApiKey = mailer === "resend" || signinBackupMailer === "resend" ? required("RESEND_API_KEY") : null;
  const ses = mailer === "ses" || signinBackupMailer === "ses" ? {
    region: required("SES_REGION"),
    accessKeyId: required("SES_ACCESS_KEY_ID"),
    secretAccessKey: required("SES_SECRET_ACCESS_KEY"),
  } : null;
  if (ses) {
    if (ses.region && !/^[a-z]{2}(-[a-z]+)+-\d+$/.test(ses.region)) problems.push("SES_REGION must be an AWS region such as eu-north-1");
    if (/[^a-zA-Z0-9]/.test(ses.accessKeyId)) problems.push("SES_ACCESS_KEY_ID must contain only letters A–Z and numbers");
    if (/[^!-~]/.test(ses.secretAccessKey)) problems.push("SES_SECRET_ACCESS_KEY must contain only printable ASCII without spaces");
  }

  const creemMode = env.CREEM_MODE ?? "test";
  if (creemMode !== "test" && creemMode !== "live") problems.push('CREEM_MODE must be "test" or "live"');
  const creemApiKey = required("CREEM_API_KEY");
  const webhookSecret = env.CREEM_WEBHOOK_SECRET ?? "";
  const webhookStatus = creemWebhookStatus(webhookSecret);
  if (webhookStatus === "invalid") {
    problems.push("CREEM_WEBHOOK_SECRET must start with whsec_ followed by at least 16 non-whitespace characters");
  }
  const products = parseProducts(env.CREEM_PRODUCTS ?? "", problems);
  // Unset: the service's own after-payment page.
  const successUrl = url("CHECKOUT_SUCCESS_URL", publicBaseUrl ? new URL(SANDBOX_PAID_PATH, publicBaseUrl).toString() : undefined);
  const websiteUrl = url("WEBSITE_URL", DEFAULT_WEBSITE_URL);

  const thresholds: Thresholds = {
    newAccountsPerHour: whole("SPIKE_NEW_ACCOUNTS_PER_HOUR", DEFAULT_THRESHOLDS.newAccountsPerHour),
    checkoutsPerHour: whole("SPIKE_CHECKOUTS_PER_HOUR", DEFAULT_THRESHOLDS.checkoutsPerHour),
    accountsPerIpPerDay: whole("SPIKE_ACCOUNTS_PER_IP_PER_DAY", DEFAULT_THRESHOLDS.accountsPerIpPerDay, 1),
    disputesPerDay: whole("DISPUTES_PAUSE_PER_DAY", DEFAULT_THRESHOLDS.disputesPerDay, 1),
  };

  const releaseMail: ReleaseMailPace = {
    perMinute: whole("RELEASE_MAIL_PER_MINUTE", DEFAULT_RELEASE_MAIL.perMinute, 1),
    perDay: whole("RELEASE_MAIL_PER_DAY", DEFAULT_RELEASE_MAIL.perDay, 1),
    perMonth: whole("RELEASE_MAIL_PER_MONTH", DEFAULT_RELEASE_MAIL.perMonth, 1),
  };
  if (releaseMail.perMinute > MAX_RELEASE_MAIL_PER_MINUTE) problems.push(`RELEASE_MAIL_PER_MINUTE must be at most ${MAX_RELEASE_MAIL_PER_MINUTE}`);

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

  const { rentals, problem: rentalsProblem } = parseRentals(env, { signinSecret, adminKey, publicBaseUrl });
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
    ownerEmail: mailbox(env.OWNER_EMAIL?.trim()) ? env.OWNER_EMAIL!.trim().toLowerCase() : null,
    ownerTestRentals: env.OWNER_TEST_RENTALS === "1",
    turnstileSiteKey: env.TURNSTILE_SITE_KEY || null,
    publicBaseUrl,
    mailer: mailer as MailerKind,
    signinBackupMailer: signinBackupMailer as Config["signinBackupMailer"],
    mailFrom,
    feedbackTo,
    resendApiKey,
    ses,
    creem: {
      mode: creemMode as CreemMode,
      apiKey: creemApiKey,
      webhookSecret: webhookStatus === "configured" ? webhookSecret : "",
      products,
      successUrl: successUrl.toString(),
    },
    turnstileSecret: env.TURNSTILE_SECRET || null,
    websiteOrigins,
    websiteUrl,
    thresholds,
    releaseMail,
    openPanel,
    rentals,
    rentalsProblem,
  };
}

/** The broker's own settings, whichever providers are on. */
export const BROKER_SETTINGS = { url: "RENTAL_BROKER_URL", secret: "RENTAL_BROKER_SECRET", relayWakeSecret: "RENTAL_RELAY_WAKE_SECRET" } as const;

const LOOPBACK = new Set(["127.0.0.1", "localhost"]);

/**
 * Rentals' settings. Never fatal: with none set, rentals are off; a provider whose settings don't
 * all check out is off and `problem` says why in one line, and so is every rental without a valid
 * broker, so a stray variable can't stop sign-in and billing. The broker's settings may still use
 * a provider's older names (its `brokerAliases`) when the new ones aren't set.
 */
export function parseRentals(env: Env, account: { signinSecret: string; adminKey: string; publicBaseUrl: URL | null },
  adapters: readonly ProviderAdapter[] = ADAPTERS): { rentals: RentalsConfig | null; problem: string | null } {
  const names = (key: keyof typeof BROKER_SETTINGS) => [BROKER_SETTINGS[key], ...adapters.flatMap((a) => a.brokerAliases ? [a.brokerAliases[key]] : [])];
  const read = (key: keyof typeof BROKER_SETTINGS) => {
    const name = names(key).find((n) => env[n]) ?? BROKER_SETTINGS[key];
    return { name, value: env[name] ?? "" };
  };
  const brokerSet = (Object.keys(BROKER_SETTINGS) as (keyof typeof BROKER_SETTINGS)[]).some((key) => names(key).some((n) => env[n]));
  const wanted = adapters.filter((a) => a.settings.some((name) => env[name]));
  if (!brokerSet && wanted.length === 0) return { rentals: null, problem: null };

  const providers: ProviderSetup[] = [];
  const off: string[] = [];
  for (const adapter of wanted) {
    const { config, problem } = adapter.parse(env);
    if (config) providers.push({ adapter, config });
    else off.push(`${adapter.id}: ${problem}`);
  }

  const problems: string[] = [];
  const url = read("url");
  let brokerUrl: URL | null = null;
  try {
    brokerUrl = new URL(url.value);
    const loopback = brokerUrl.protocol === "http:" && LOOPBACK.has(brokerUrl.hostname);
    if ((brokerUrl.protocol !== "https:" && !loopback) || brokerUrl.username || brokerUrl.password || brokerUrl.search || brokerUrl.hash) {
      problems.push(`${url.name} must be an https URL without credentials, query or fragment`);
      brokerUrl = null;
    }
  } catch { problems.push(`${url.name} must be a URL`); }
  if (brokerUrl && brokerUrl.pathname !== "/") problems.push(`${url.name} must be an origin, like https://sandbox-broker.kuvo.run`);
  if (brokerUrl && account.publicBaseUrl && brokerUrl.hostname === account.publicBaseUrl.hostname) problems.push(`${url.name} must use a separate guest-only host`);
  const secret = read("secret");
  const wake = read("relayWakeSecret");
  for (const { name, value } of [secret, wake]) {
    if (value.length < MIN_GENERATED_SECRET_LENGTH) problems.push(`${name} must be at least ${MIN_GENERATED_SECRET_LENGTH} characters`);
  }
  if (new Set([account.signinSecret, account.adminKey, secret.value, wake.value]).size !== 4) problems.push(`${secret.name} and ${wake.name} must differ from each other and from the account's secrets`);
  if (!providers.length && !off.length) problems.push("no provider is set up");

  if (problems.length || !brokerUrl || !providers.length) return { rentals: null, problem: `Rentals are off: ${[...off, ...problems].join("; ")}` };
  return {
    rentals: { brokerUrl, brokerSecret: secret.value, relayWakeSecret: wake.value,
      hostOnly: providers.some((p) => p.adapter.live(p.config)), providers },
    problem: off.length ? `Some rental providers are off: ${off.join("; ")}` : null,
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
