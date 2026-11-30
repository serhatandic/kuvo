// Sending mail: one small interface, the messages the service sends, and the senders.

import type { Config } from "./config.ts";
import { LICENCE, PLANS, type PlanId } from "./plans.ts";

export interface Mail {
  to: string;
  subject: string;
  text: string;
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

export function confirmWaitlistMail(to: string, plan: PlanId, link: string): Mail {
  return {
    to,
    subject: "Confirm your place on Kuvo's sandbox waitlist",
    text: `Someone asked to hear when a Kuvo ${PLANS[plan].name} sandbox is available, for this address.\n\nTo get that mail, confirm here:\n${link}\n\nIf it wasn't you, ignore this mail and nothing more will be sent.\n`,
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

/** `what`: what the list waits for, as release-lists.ts names it ("Kuvo", "Kuvo for Windows"). */
export function confirmReleaseListMail(to: string, what: string, link: string): Mail {
  return {
    to,
    subject: `Confirm you'd like to hear when ${what} is out`,
    text: `Someone asked us to mail this address once, when ${what} is out.\n\nTo get that mail, confirm here:\n${link}\n\nIf it wasn't you, ignore this mail and nothing more will be sent.\n`,
  };
}

export function alreadyOnReleaseListMail(to: string, what: string): Mail {
  return {
    to,
    subject: `You're already on the list for ${what}`,
    text: `This address is already on the list: we'll mail you once, when ${what} is out.\n\nIf you didn't ask, you can ignore this mail.\n`,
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
    text: `The last payment for your ${name} didn't go through. It keeps working while the payment is retried.\n\n${where}\n`,
  };
}

export function planEndedMail(to: string, plan: PlanId | null): Mail {
  const name = subscriptionName(plan);
  const data = plan ? "\n\nThe sandbox is stopped. Its files are kept for 14 days: renew in that time and it comes back as it was.\n" : "\n";
  return { to, subject: `Your ${name} has ended`, text: `Your ${name} has ended.${data}` };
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
      body: JSON.stringify({ from: this.#from, to: [mail.to], subject: mail.subject, text: mail.text }),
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
