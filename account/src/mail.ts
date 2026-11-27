// Sending mail: one small interface, the messages the service sends, and the senders.

import type { Config } from "./config.ts";
import { PLANS, type PlanId } from "./plans.ts";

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

export function roomOnWaitlistMail(to: string, plan: PlanId): Mail {
  const name = PLANS[plan].name;
  return {
    to,
    subject: `There's room for a Kuvo ${name} sandbox`,
    text: `A Kuvo ${name} sandbox is available now.\n\nOpen Kuvo, then Computers › Add › Rent a sandbox. Room goes to whoever pays first.\n`,
  };
}

/** Prints mail to the log: for `wrangler dev` on your own computer only. */
export class ConsoleMailer implements Mailer {
  async send(mail: Mail): Promise<void> {
    console.log(`[mail] to ${mail.to}: ${mail.subject}\n${mail.text}`);
  }
}

/** Cloudflare Email Service, with Resend as the fallback: built in a later slice. */
export class CloudflareMailer implements Mailer {
  constructor(readonly from: string) {}

  async send(_mail: Mail): Promise<void> {
    throw new Error("the Cloudflare Email Service sender isn't built yet");
  }
}

export function mailerFor(config: Config): Mailer {
  switch (config.mailer) {
    case "console":
      return new ConsoleMailer();
    case "cloudflare":
      return new CloudflareMailer(config.mailFrom);
  }
}
