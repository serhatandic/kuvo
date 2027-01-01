// Sending mail: one small interface, the messages the service sends, and the senders.

import type { Config, MailerKind } from "./config.ts";
import { DAY } from "./clock.ts";
import { LICENCE, PLANS, type PlanId } from "./plans.ts";
import { RELEASE_LISTS, type ReleaseList } from "./release-lists.ts";
import { SesMailer } from "./ses.ts";

export interface Mail {
  to: string;
  subject: string;
  replyTo?: string;
  idempotencyKey?: string;
  text: string;
  /** The same message for mail apps that show HTML; `text` is always there too. */
  html?: string;
  /** Headers of its own, such as List-Unsubscribe. */
  headers?: Record<string, string>;
}

/** Emails the whole Resend account has used, as it says with each answer; null: not said. */
export interface MailUse {
  /** Since midnight UTC. Said only on the free plan, the only one with a daily limit. */
  day: number | null;
  month: number | null;
}

export interface Mailer {
  /** How long the sender remembers an idempotencyKey. Zero means every call can deliver a copy. */
  readonly keyLifetimeMs: number;
  /** Resolves once the mail is accepted for delivery; rejects otherwise. */
  send(mail: Mail, signal?: AbortSignal): Promise<MailUse | void>;
}

/** Only "refused" is a permanent failure of this particular address or message.
 * A timeout, server error or lost connection can mean the message already went out. */
type Failure = "refused" | "retry" | "pause" | "quota" | "key_reused" | "unclear";

export class MailRefused extends Error {
  readonly status: number;
  readonly kind: Failure;
  /** Only known provider error names and resource kinds can go into a log. */
  readonly errorType: string;
  /** Safe to show on the owner panel. */
  readonly detail: string;
  readonly retryAfterSeconds: number;

  constructor(status: number, kind: Failure, detail: string, retryAfter: string | null = null, errorType = "unknown") {
    super(`Mail provider answered ${status}`);
    this.status = status;
    this.kind = kind;
    this.errorType = errorType;
    this.detail = detail;
    this.retryAfterSeconds = retryAfter && /^\d{1,8}$/.test(retryAfter) ? Number(retryAfter) : 0;
  }
}

/** Shared by sign-in and the operator's mail check. Never print error messages or panel details. */
export function mailFailure(sender: MailerKind, error: unknown): string {
  if (error instanceof MailRefused) return `${sender} HTTP ${error.status} ${error.errorType}`;
  const why = error instanceof Error && error.name === "TimeoutError" ? "timeout" : "network error";
  return `${sender} no response (${why})`;
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

interface Card {
  kind: "sign-in" | "waitlist" | "release" | "payment-failed" | "licence-paid-twice" | "plan-ended" | "export-reminder" | "main-computer-held" | "admin-alert";
  heading?: string;
  code?: string;
  body: string;
  action?: { label: string; href: string };
  contact?: { message: string; email: string };
  footer?: string;
  unsubscribe?: string;
}

/** Content is plain text. Keep the light theme inline for clients that strip the style block. */
function cardMail(mail: Omit<Mail, "html">, card: Card): Mail {
  const { kind, heading = mail.subject, code, body, action, contact, footer, unsubscribe } = card;
  const e = escapeHtml;
  const lines = (text: string) => e(text).replace(/\r?\n/g, "<br>");
  const font = "-apple-system,BlinkMacSystemFont,'Segoe UI',Inter,Helvetica,Arial,sans-serif";
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<meta name="supported-color-schemes" content="light dark">
<title>${e(mail.subject)}</title>
<style>
:root { color-scheme:light dark; supported-color-schemes:light dark; }
@media only screen and (max-width:540px) {
  .outer { padding:24px 12px !important; }
  .content { padding:30px 18px 0 !important; }
  .code { font-size:28px !important; line-height:38px !important; letter-spacing:3px !important; }
  .footer { padding:16px 10px 0 !important; }
  h1 { font-size:24px !important; line-height:30px !important; }
}
@media (prefers-color-scheme:dark) {
  .canvas { background-color:#111113 !important; }
  .sheet { background-color:#1c1c21 !important; border-color:#2b2b30 !important; }
  .ink { color:#f4f4f6 !important; }
  .muted { color:#a1a1aa !important; }
  img.kuvo { content:url("https://kuvo.run/code/icon-dark.png"); }
}
</style>
</head>
<body class="canvas" style="margin:0;padding:0;background-color:#f5f5f7;-webkit-text-size-adjust:100%;">
<div style="display:none;max-height:0;overflow:hidden;mso-hide:all;">${e(body.split("\n")[0] ?? "")}</div>
<table role="presentation" cellpadding="0" cellspacing="0" border="0" class="canvas" width="100%" style="background-color:#f5f5f7;">
<tr><td class="outer" align="center" style="padding:44px 20px;">
<!--[if mso]><table role="presentation" width="520" cellpadding="0" cellspacing="0"><tr><td><![endif]-->
<table role="presentation" cellpadding="0" cellspacing="0" border="0" width="100%" style="max-width:520px;">
<tr><td class="sheet content" data-kuvo-mail="${kind}" style="background-color:#ffffff;padding:36px 36px 0;border:1px solid #e6e6ea;border-radius:16px;overflow-wrap:anywhere;">
<table role="presentation" cellpadding="0" cellspacing="0" border="0" width="100%">
<tr><td align="center" style="padding:0 0 30px;font-family:${font};"><table role="presentation" cellpadding="0" cellspacing="0" border="0" align="center">
<tr><td width="36"><img class="kuvo" width="36" height="36" alt="" src="https://kuvo.run/code/icon.png" style="display:block;border:0;border-radius:8px;"></td>
<td valign="middle" class="ink" style="padding-left:10px;font-weight:600;font-size:20px;line-height:26px;font-family: ${font};letter-spacing:-0.5px;color:#111114;">Kuvo</td></tr>
</table></td></tr>
<tr><td align="center" style="padding:0;font-family:${font};"><h1 class="ink" style="margin:0;font-size:27px;line-height:34px;letter-spacing:-0.75px;font-weight:600;color:#111114;">${e(heading)}</h1></td></tr>
${code ? `<tr><td align="center" style="padding:20px 0 0;font-family:${font};"><table role="presentation" cellpadding="0" cellspacing="0" border="0" align="center">
<tr><td class="code ink" dir="ltr" style="font-family:ui-monospace,'SF Mono',Menlo,Consolas,monospace;font-size:38px;font-weight:600;line-height:44px;letter-spacing:4px;color:#111114;white-space:nowrap;-webkit-user-select:all;user-select:all;">${e(code)}</td></tr>
</table></td></tr>` : ""}
<tr><td align="${kind === "admin-alert" ? "left" : "center"}" class="muted" style="padding:${code ? "16px" : "12px"} 0 ${action ? "24px" : "34px"};font-family:${font};font-size:16px;line-height:25px;color:#52525b;">${lines(body)}</td></tr>
${action ? `<tr><td align="center" style="padding:0 0 36px;font-family:${font};">
<table role="presentation" cellpadding="0" cellspacing="0" border="0" align="center">
<tr><td bgcolor="#0066e0" style="background-color:#0066e0;border-radius:8px;mso-padding-alt:12px 22px;">
<a href="${e(action.href)}" style="display:inline-block;background-color:#0066e0;border-radius:8px;padding:12px 22px;color:#ffffff;font-family:${font};font-size:16px;line-height:22px;font-weight:600;text-decoration:none;">${e(action.label)}</a>
</td></tr></table></td></tr>` : ""}
${contact ? `<tr><td align="center" class="muted" style="padding:0 0 34px;font-family:${font};font-size:16px;line-height:25px;color:#52525b;">
${e(contact.message)} <a class="muted" style="color:#52525b;" href="mailto:${e(contact.email)}">${e(contact.email)}</a>.
</td></tr>` : ""}
</table>
</td></tr>
${footer ? `<tr><td align="center" class="muted footer" style="padding:18px 28px 0;font-family:${font};font-size:13px;line-height:20px;color:#52525b;">${lines(footer)}${unsubscribe ? ` <a class="muted" style="color:#52525b;" href="${e(unsubscribe)}">Unsubscribe</a> and we’ll delete your address from this list.` : ""}</td></tr>` : ""}
</table>
<!--[if mso]></td></tr></table><![endif]-->
</td></tr></table>
</body>
</html>`;
  return { ...mail, html };
}

export function signInCodeMail(to: string, code: string): Mail {
  const body = "This code expires in 10 minutes and works only once.";
  const footer = "Someone asked to sign in with this email address.\nIf it wasn’t you, you can ignore this email.";
  return cardMail({
    to,
    subject: `${code} is your Kuvo sign-in code`,
    text: `Your Kuvo sign-in code is ${code}\n\n${body}\n\n${footer}\n`,
  }, { kind: "sign-in", heading: "Your sign-in code", code, body, footer });
}

export function roomOnWaitlistMail(to: string, plan: PlanId | null): Mail {
  const sandbox = plan === null ? "Kuvo sandbox" : `Kuvo ${PLANS[plan].name} sandbox`;
  const body = "Open Kuvo, then Computers › Add › Rent a sandbox. Room goes to whoever pays first.";
  return cardMail({
    to,
    subject: `There's room for a ${sandbox}`,
    text: `A ${sandbox} is available now.\n\n${body}\n`,
  }, { kind: "waitlist", body, footer: `You joined the waitlist for a ${sandbox}.` });
}

/** Where a list's mail sends people: the website's download page for that release. */
const DOWNLOAD_PATHS: Record<ReleaseList, string> = { launch: "/download/", windows: "/download/windows/", linux: "/download/linux/" };

export function downloadLink(list: ReleaseList, website: URL): string {
  return new URL(DOWNLOAD_PATHS[list], website).toString();
}

/** What each list's mail says, after its subject (`<what> is out`). */
const RELEASE_NEWS: Record<ReleaseList, string> = {
  launch: "You asked us to tell you when Kuvo was ready, and it is.",
  windows: "You asked us to tell you when Kuvo ran on Windows, and now it does.",
  linux: "You asked us to tell you when Kuvo ran on Linux, and now it does.",
};

/**
 * The one mail someone on a release list gets, when it's out: what's out, where to get it, and how
 * to unsubscribe (a link, and List-Unsubscribe headers for the mail app's own button, RFC 8058).
 * `website`: the website's origin; `unsubscribe`: this address's link (release-lists.ts).
 * release-mail.ts sends it.
 */
export function releaseOutMail(to: string, list: ReleaseList, links: { website: URL; unsubscribe: string }): Mail {
  const what = RELEASE_LISTS[list];
  const download = downloadLink(list, links.website);
  const news = RELEASE_NEWS[list];
  const pitch = "All your agents, all your computers, one app. Free for personal use.";
  const contact = { message: "Thanks for waiting. Questions, or something not working? Write to", email: "hello@kuvo.run" };
  const why = "You signed up at kuvo.run for this one mail.";

  const text = [
    `${what} is out.`,
    `${news} ${pitch}`,
    `Download it:\n${download}`,
    `${contact.message} ${contact.email}.`,
    `Kuvo`,
    `--\n${why} To unsubscribe and have your address deleted from this list:\n${links.unsubscribe}`,
  ].join("\n\n");

  return cardMail({
    to,
    subject: `${what} is out`,
    text,
    headers: { "List-Unsubscribe": `<${links.unsubscribe}>`, "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" },
  }, {
    kind: "release",
    body: `${news} ${pitch}`,
    action: { label: `Download ${what}`, href: download },
    contact,
    footer: why,
    unsubscribe: links.unsubscribe,
  });
}

/** What a subscription pays for, in mail. */
export function subscriptionName(plan: PlanId | null): string {
  return plan ? `Kuvo ${PLANS[plan].name} sandbox` : `Kuvo ${LICENCE.name.toLowerCase()}`;
}

export function paymentFailedMail(to: string, plan: PlanId | null, portalLink: string | null): Mail {
  const name = subscriptionName(plan);
  const body = plan
    ? `Your ${name} keeps working through the time already paid for. Renew to keep it running.`
    : `Your ${name} stays active while we retry the payment. Check that your card details are up to date.`;
  const fallback = "Update your card in Kuvo: Your settings › Billing.";
  const action = portalLink && URL.parse(portalLink)?.protocol === "https:" ? { label: "Update card", href: portalLink } : undefined;
  return cardMail({
    to,
    subject: `Payment failed for your ${name}`,
    text: `The last payment for your ${name} didn't go through. ${body}\n\n${action ? `Update your card here:\n${action.href}` : fallback}\n`,
  }, {
    kind: "payment-failed",
    heading: "Your payment failed",
    body: action ? body : `${body}\n\n${fallback}`,
    action,
  });
}

/** Two licence checkouts were open and both got paid: the second is undone. */
export function licencePaidTwiceMail(to: string): Mail {
  const name = LICENCE.name.toLowerCase();
  const body = `You paid for two ${name}s, and you only need one. We ended one of them and are refunding what you paid for it in full. ` +
    `Your bank may take a few days to show it. Your other ${name} stays as it is, and there's nothing for you to do.`;
  return cardMail({ to, subject: `You paid for your ${name} twice: one payment is being refunded`, text: `${body}\n` }, {
    kind: "licence-paid-twice", heading: "We're refunding one of your payments", body,
  });
}

const days = (count: number) => `${count} day${count === 1 ? "" : "s"}`;

/** `remaining`: the days a sandbox is still kept for, as it's sent; none for a licence, which keeps nothing. */
export function planEndedMail(to: string, ended: { plan: PlanId; remaining: number } | null): Mail {
  const plan = ended?.plan ?? null;
  const name = subscriptionName(plan);
  const subject = `Your ${name} has ended`;
  const body = ended
    ? `Everything on it is kept for ${days(ended.remaining)}. Resubscribe in Kuvo in that time and it comes back as it was, or export your files. After that, it's deleted.`
    : "You can still use Kuvo for free for personal projects.";
  return cardMail({ to, subject, text: `${subject}.\n\n${body}\n` }, {
    kind: "plan-ended", body,
  });
}

export function rentalExportReminderMail(to: string, plan: PlanId, remaining: number): Mail {
  const name = subscriptionName(plan);
  const subject = `${days(remaining)} left to export your ${name}`;
  const body = `Everything on it is kept for ${days(remaining)} more. Resubscribe in Kuvo and it comes back as it was, or export your files. After that, it's deleted.`;
  return cardMail({ to, subject, text: `${subject}.\n\n${body}\n` }, {
    kind: "export-reminder", body,
  });
}

/** Its export window is over, but it was still the owner's main computer: its erase waits until another takes over, or `erasesAt`. */
export function mainComputerHeldMail(to: string, plan: PlanId, erasesAt: number): Mail {
  const name = subscriptionName(plan);
  const day = new Date(erasesAt).toISOString().slice(0, 10);
  const body = `Your sandbox was still your main computer when its plan ended. Open Kuvo on another of your computers and it takes over; the sandbox is then deleted. ` +
    `If not, it's deleted on ${day}.`;
  return cardMail({ to, subject: `Your ${name} is still your main computer`, text: `${body}\n` }, {
    kind: "main-computer-held", body,
  });
}

export function adminAlertMail(to: string, subject: string, text: string): Mail {
  return cardMail({ to, subject: `Kuvo Account: ${subject}`, text }, {
    kind: "admin-alert", heading: subject, body: text, footer: "You receive admin alerts for Kuvo Account.",
  });
}

/** Prints mail to the log: for running on your own computer only. */
export class ConsoleMailer implements Mailer {
  readonly keyLifetimeMs = 0;
  async send(mail: Mail): Promise<void> {
    console.log(`[mail] to ${mail.to}: ${mail.subject}\n${mail.text}`);
  }
}

/** Resend's HTTP API (https://resend.com/docs/api-reference/emails/send-email). */
export class ResendMailer implements Mailer {
  readonly keyLifetimeMs = DAY;
  readonly #apiKey: string;
  readonly #from: string;
  readonly #endpoint: string;

  constructor(apiKey: string, from: string, endpoint = "https://api.resend.com/emails") {
    this.#apiKey = apiKey;
    this.#from = from;
    this.#endpoint = endpoint;
  }

  async send(mail: Mail, signal = AbortSignal.timeout(15_000)): Promise<MailUse> {
    const response = await fetch(this.#endpoint, {
      method: "POST",
      headers: { authorization: `Bearer ${this.#apiKey}`, "content-type": "application/json",
        ...(mail.idempotencyKey ? { "Idempotency-Key": mail.idempotencyKey } : {}) },
      body: JSON.stringify({ from: this.#from, to: [mail.to], reply_to: mail.replyTo, subject: mail.subject, text: mail.text, html: mail.html, headers: mail.headers }),
      signal,
    });
    if (!response.ok) throw await resendFailure(response);
    const used = (name: string) => {
      const value = response.headers.get(name);
      return value !== null && /^\d{1,12}$/.test(value) ? Number(value) : null;
    };
    return { day: used("x-resend-daily-quota"), month: used("x-resend-monthly-quota") };
  }
}

const RESEND_ERRORS = new Set([
  "validation_error", "missing_required_field", "invalid_parameter", "invalid_from_address",
  "invalid_access", "invalid_api_key", "missing_api_key", "restricted_api_key", "not_found",
  "method_not_allowed", "invalid_idempotent_request", "concurrent_idempotent_requests",
  "daily_quota_exceeded", "monthly_quota_exceeded", "rate_limit_exceeded", "security_error",
  "application_error", "internal_server_error",
]);

async function resendFailure(response: Response): Promise<MailRefused> {
  const { status } = response;
  let body: { name?: unknown; type?: unknown; message?: unknown } | null = null;
  try { body = JSON.parse(await response.text()); } catch { /* a proxy's page, say */ }
  const name = body?.name ?? body?.type;
  const code = typeof name === "string" ? name : "";
  const errorType = RESEND_ERRORS.has(code) ? code : "unknown";
  const failure = (kind: Failure, detail: string) =>
    new MailRefused(status, kind, detail, kind === "retry" ? response.headers.get("retry-after") : null, errorType);
  const reason = `${status} ${code}: ${body?.message ?? ""}`.replace(/[^\s@"'`(<]+@[^\s@"'`)>]+/g, "(an address)").replace(/\s+/g, " ").trim();
  const detail = `Resend answered: ${reason.length > 240 ? `${reason.slice(0, 240)}…` : reason}`;
  if (code === "invalid_idempotent_request") return failure("key_reused", detail);
  if (status >= 500 || status === 408 || status === 409) return failure("unclear", detail);
  if (status === 429) {
    if (code.endsWith("_quota_exceeded")) return failure("quota", `Resend’s limit for the ${code.startsWith("daily") ? "day" : "month"} is reached.`);
    return failure("retry", "Resend asked for a slower pace.");
  }
  return failure(status === 401 || status === 403 ? "pause" : "refused", detail);
}

export function mailerFor(config: Config, sender = config.mailer): Mailer {
  switch (sender) {
    case "console":
      return new ConsoleMailer();
    case "resend":
      return new ResendMailer(config.resendApiKey ?? "", config.mailFrom);
    case "ses":
      return new SesMailer(config.ses!, config.mailFrom);
  }
}
