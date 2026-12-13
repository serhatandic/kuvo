// Sending mail: one small interface, the messages the service sends, and the senders.

import type { Config } from "./config.ts";
import { EXPORT_DAYS, LICENCE, PLANS, type PlanId } from "./plans.ts";
import { RELEASE_LISTS, type ReleaseList } from "./release-lists.ts";

export interface Mail {
  to: string;
  subject: string;
  text: string;
  /** The same message for mail apps that show HTML; `text` is always there too. */
  html?: string;
  /** Headers of its own, such as List-Unsubscribe. */
  headers?: Record<string, string>;
}

export interface Mailer {
  /** Resolves once the mail is accepted for delivery; rejects otherwise. */
  send(mail: Mail): Promise<void>;
}

export function signInCodeMail(to: string, code: string): Mail {
  return {
    to,
    subject: `${code} is your Kuvo sign-in code`,
    text: `Your Kuvo sign-in code is ${code}\n\nIt works once, for 10 minutes. If you didn't ask for it, you can ignore this mail.\n`,
  };
}

export function roomOnWaitlistMail(to: string, plan: PlanId): Mail {
  const name = PLANS[plan].name;
  return {
    to,
    subject: `There's room for a Kuvo ${name} sandbox`,
    text: `A Kuvo ${name} sandbox is available now.\n\nOpen Kuvo, then Computers › Add › Rent a sandbox. Room goes to whoever pays first.\n`,
  };
}

/** Where a list's mail sends people: the website's download page for that release. */
const DOWNLOAD_PATHS: Record<ReleaseList, string> = { launch: "/download/", windows: "/download/windows/", linux: "/download/linux/" };

/** What each list's mail says, after its subject (`<what> is out`). */
const RELEASE_NEWS: Record<ReleaseList, string> = {
  launch: "You asked us to tell you when Kuvo was ready, and it is.",
  windows: "You asked us to tell you when Kuvo ran on Windows, and now it does.",
  linux: "You asked us to tell you when Kuvo ran on Linux, and now it does.",
};

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

/**
 * The one mail a release list gets, when its release is out: what's out, where to get it, and how
 * to unsubscribe (a link, and List-Unsubscribe headers for the mail app's own button, RFC 8058).
 * `website`: the website's origin; `unsubscribe`: this address's link (release-lists.ts).
 * Rendering only: sending it to a list isn't built yet.
 */
export function releaseOutMail(to: string, list: ReleaseList, links: { website: URL; unsubscribe: string }): Mail {
  const what = RELEASE_LISTS[list];
  const download = new URL(DOWNLOAD_PATHS[list], links.website).toString();
  const icon = new URL("/code/icon.png", links.website).toString();
  const news = RELEASE_NEWS[list];
  const pitch = "All your agents, all your computers, one app. Free for personal use.";
  const help = "Questions, or something not working? Write to hello@kuvo.run.";
  const why = "You signed up at kuvo.run for this one mail.";

  const text = [
    `${what} is out.`,
    `${news} ${pitch}`,
    `Download it:\n${download}`,
    `Thanks for waiting. ${help}`,
    `Kuvo`,
    `--\n${why} To unsubscribe and have your address deleted from this list:\n${links.unsubscribe}`,
  ].join("\n\n");

  const e = escapeHtml;
  const font = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Inter, Helvetica, Arial, sans-serif";
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light">
<title>${e(what)} is out</title>
</head>
<body style="margin:0;padding:0;background:#f5f5f7;">
<div style="display:none;max-height:0;overflow:hidden;">${e(news)}</div>
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="background:#f5f5f7;">
<tr><td align="center" style="padding:40px 16px;">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="max-width:520px;background:#ffffff;border:1px solid #e4e4e9;border-radius:14px;">
<tr><td style="padding:36px 36px 8px;font-family:${font};color:#111114;">
<img src="${e(icon)}" width="44" height="44" alt="Kuvo" style="display:block;border:0;border-radius:10px;">
<h1 style="margin:24px 0 0;font-size:24px;line-height:1.25;font-weight:650;letter-spacing:-0.01em;">${e(what)} is out.</h1>
<p style="margin:14px 0 0;font-size:15.5px;line-height:1.55;color:#3f3f46;">${e(news)} ${e(pitch)}</p>
</td></tr>
<tr><td style="padding:24px 36px 4px;">
<a href="${e(download)}" style="display:inline-block;padding:11px 20px;border-radius:8px;background:#0a7aff;color:#ffffff;font-family:${font};font-size:15px;font-weight:600;text-decoration:none;">Download ${e(what)}</a>
</td></tr>
<tr><td style="padding:24px 36px 36px;font-family:${font};font-size:15px;line-height:1.55;color:#3f3f46;">
<p style="margin:0;">Thanks for waiting. Questions, or something not working? Write to <a href="mailto:hello@kuvo.run" style="color:#0a7aff;text-decoration:none;">hello@kuvo.run</a>.</p>
<p style="margin:16px 0 0;color:#111114;">Kuvo</p>
</td></tr>
</table>
<p style="max-width:520px;margin:18px auto 0;font-family:${font};font-size:12.5px;line-height:1.5;color:#868694;">${e(why)} <a href="${e(links.unsubscribe)}" style="color:#868694;text-decoration:underline;">Unsubscribe</a> and we'll delete your address from this list.</p>
</td></tr>
</table>
</body>
</html>
`;

  return {
    to,
    subject: `${what} is out`,
    text,
    html,
    headers: { "List-Unsubscribe": `<${links.unsubscribe}>`, "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" },
  };
}

/** What a subscription pays for, in mail. */
export function subscriptionName(plan: PlanId | null): string {
  return plan ? `Kuvo ${PLANS[plan].name} sandbox` : `Kuvo ${LICENCE.name.toLowerCase()}`;
}

export function paymentFailedMail(to: string, plan: PlanId | null, portalLink: string | null): Mail {
  const name = subscriptionName(plan);
  const where = portalLink ? `Update your card here:\n${portalLink}` : "Update your card in Kuvo: Your settings › Billing.";
  return {
    to,
    subject: `Payment failed for your ${name}`,
    text: `The last payment for your ${name} didn't go through. ${plan ? "It keeps working through the time already paid for; renew to keep it running." : "It keeps working while the payment is retried."}\n\n${where}\n`,
  };
}

export function planEndedMail(to: string, plan: PlanId | null): Mail {
  const name = subscriptionName(plan);
  const data = plan ? `\n\nThe sandbox is stopped. Its files are kept for ${EXPORT_DAYS} days: renew in that time and it comes back as it was.\n` : "\n";
  return { to, subject: `Your ${name} has ended`, text: `Your ${name} has ended.${data}` };
}

export function rentalExportReminderMail(to: string, plan: PlanId, remaining: number): Mail {
  const name = subscriptionName(plan);
  return { to, subject: `${remaining} day${remaining === 1 ? "" : "s"} left to export your ${name}`,
    text: `Your ${name} is stopped. Its data window ends in ${remaining} day${remaining === 1 ? "" : "s"}. Renew or export your files before it ends.\n` };
}

/** Its export window is over, but it's still the owner's main computer: its erase waits until `erasesAt`. */
export function mainComputerHeldMail(to: string, plan: PlanId, erasesAt: number): Mail {
  const name = subscriptionName(plan);
  const day = new Date(erasesAt).toISOString().slice(0, 10);
  return { to, subject: `Your ${name} is still your main computer`,
    text: `Your ${name} has ended, but it's still your main computer in Kuvo. Open Kuvo on your Mac so it can take over as your main computer. ` +
      `The sandbox and its files are kept until then, and are deleted on ${day} either way.\n` };
}

export function adminAlertMail(to: string, subject: string, text: string): Mail {
  return { to, subject: `Kuvo Account: ${subject}`, text };
}

/** Prints mail to the log: for running on your own computer only. */
export class ConsoleMailer implements Mailer {
  async send(mail: Mail): Promise<void> {
    console.log(`[mail] to ${mail.to}: ${mail.subject}\n${mail.text}`);
  }
}

/** Resend's HTTP API (https://resend.com/docs/api-reference/emails/send-email). */
export class ResendMailer implements Mailer {
  readonly #apiKey: string;
  readonly #from: string;
  readonly #endpoint: string;

  constructor(apiKey: string, from: string, endpoint = "https://api.resend.com/emails") {
    this.#apiKey = apiKey;
    this.#from = from;
    this.#endpoint = endpoint;
  }

  async send(mail: Mail): Promise<void> {
    const response = await fetch(this.#endpoint, {
      method: "POST",
      headers: { authorization: `Bearer ${this.#apiKey}`, "content-type": "application/json" },
      body: JSON.stringify({ from: this.#from, to: [mail.to], subject: mail.subject, text: mail.text, html: mail.html, headers: mail.headers }),
      signal: AbortSignal.timeout(15_000),
    });
    if (!response.ok) throw new Error(`Resend refused the mail: ${response.status} ${(await response.text()).slice(0, 200)}`);
  }
}

export function mailerFor(config: Config): Mailer {
  switch (config.mailer) {
    case "console":
      return new ConsoleMailer();
    case "resend":
      return new ResendMailer(config.resendApiKey ?? "", config.mailFrom);
  }
}
