// A single delivery through the selected sender, without starting the service or opening its database.
import { parseConfig, type Env } from "./config.ts";
import { mailbox } from "./feedback.ts";
import { mailerFor, mailFailure } from "./mail.ts";

export async function checkMail(env: Env, args: string[]): Promise<boolean> {
  const [which, to] = args;
  if (args.length !== 2 || (which !== "main" && which !== "backup") || !mailbox(to)) {
    console.error("Usage: node src/check-mail.ts main|backup address");
    return false;
  }
  let config;
  try {
    config = parseConfig(env);
  } catch {
    console.error("Check the account service settings before testing mail.");
    return false;
  }
  const sender = which === "main" ? config.mailer : config.signinBackupMailer;
  if (!sender || sender === "console") {
    console.error(sender ? "Set MAILER to ses or resend." : "No sign-in backup is configured.");
    return false;
  }
  try {
    await mailerFor(config, sender).send({
      to, subject: "Kuvo mail check", text: "This is a test of email delivery from Kuvo Account.",
    });
    console.log(`${sender} accepted`);
    return true;
  } catch (error) {
    console.error(mailFailure(sender, error));
    return false;
  }
}

if (import.meta.main && !await checkMail(process.env, process.argv.slice(2))) process.exitCode = 1;
