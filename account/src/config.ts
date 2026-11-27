// The Worker's settings, read once from its bindings and checked; a missing or weak value stops the request.

export interface Env {
  DB: D1Database;
  SIGNIN_SECRET?: string;
  ADMIN_KEY?: string;
  PUBLIC_BASE_URL?: string;
  MAILER?: string;
  MAIL_FROM?: string;
}

export type MailerKind = "console" | "cloudflare";

export interface Config {
  /** Keys the HMACs of codes, IPs and rate-limit subjects. */
  signinSecret: string;
  adminKey: string;
  /** Where the service is reached; later slices give it to checkouts and sandboxes. */
  publicBaseUrl: URL;
  mailer: MailerKind;
  mailFrom: string;
}

export class ConfigError extends Error {}

const MIN_SECRET_LENGTH = 32;

export function parseConfig(env: Env): Config {
  const problems: string[] = [];
  const secret = (name: "SIGNIN_SECRET" | "ADMIN_KEY"): string => {
    const value = env[name] ?? "";
    if (value.length < MIN_SECRET_LENGTH) problems.push(`${name} must be at least ${MIN_SECRET_LENGTH} characters`);
    return value;
  };
  const signinSecret = secret("SIGNIN_SECRET");
  const adminKey = secret("ADMIN_KEY");

  let publicBaseUrl: URL | null = null;
  try {
    publicBaseUrl = new URL(env.PUBLIC_BASE_URL ?? "");
    const local = publicBaseUrl.hostname === "localhost" || publicBaseUrl.hostname === "127.0.0.1";
    if (publicBaseUrl.protocol !== "https:" && !local) problems.push("PUBLIC_BASE_URL must be https");
  } catch {
    problems.push("PUBLIC_BASE_URL must be a URL");
  }

  const mailer = env.MAILER;
  if (mailer !== "console" && mailer !== "cloudflare") problems.push('MAILER must be "console" or "cloudflare"');
  const mailFrom = env.MAIL_FROM ?? "";
  if (!mailFrom) problems.push("MAIL_FROM is missing");

  if (problems.length > 0 || !publicBaseUrl) throw new ConfigError(problems.join("; "));
  return { signinSecret, adminKey, publicBaseUrl, mailer: mailer as MailerKind, mailFrom };
}
