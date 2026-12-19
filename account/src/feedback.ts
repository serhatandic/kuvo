// A private outbox. Only the server chooses the recipient. Never log the message,
// the reply address or the provider's response, including on the last failure.
import { DAY, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { spend } from "./rate-limits.ts";
import { checkIdempotencyKey } from "./signin.ts";

type Body = Record<string, unknown>;
interface Pending {
  id: string;
  body: string;
  reply_email: string | null;
  attempts: number;
  expires: number;
}

const delays = [1, 5, 30, 120];

function invalid(): never {
  throw new ApiError("invalid_request");
}

export function mailbox(value: unknown): value is string {
  if (typeof value !== "string" || value.length > 254 || /[^!-~]/.test(value)) return false;
  const [local, domain, extra] = value.split("@");
  if (!local || local.length > 64 || !domain || extra !== undefined || !domain.includes(".")) return false;
  return /^[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*$/i.test(local)
    && domain.split(".").every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label));
}

function content(input: Body): string {
  if (Object.keys(input).some(key => !["message", "replyEmail", "environment"].includes(key))) invalid();
  if (typeof input.message !== "string" || input.message.includes("\0") || /[\uD800-\uDFFF]/u.test(input.message)) invalid();
  const text = input.message.trim();
  const length = Array.from(text).length;
  if (length < 10 || length > 5000) invalid();
  if (input.replyEmail !== undefined && !mailbox(input.replyEmail)) throw new ApiError("invalid_email");
  if (input.environment === undefined) return text;
  const env = input.environment as Body;
  if (!env || typeof env !== "object" || Object.keys(env).length !== 2
    || typeof env.version !== "string" || !/^(dev|[0-9][a-zA-Z0-9.+-]{0,63})$/.test(env.version)
    || typeof env.os !== "string" || !["macOS", "Linux", "Windows"].includes(env.os)) invalid();
  return text + "\n\nKuvo " + env.version + " · " + env.os;
}

export async function acceptFeedback(deps: Deps, input: Body, ip: string, install: string | null, key: string | null) {
  if (!deps.config.feedbackTo) throw new ApiError("mail_unavailable");
  if (!install || !/^[0-9a-f]{32}$/.test(install)) invalid();
  const body = content(input);
  const id = deps.hasher.hmac("rate", "feedback:" + install + ":" + checkIdempotencyKey(key));
  const now = deps.clock.now();
  const { db } = deps;
  if (db.get("SELECT 1 FROM feedback_receipts WHERE id = ?", id)) return;
  spend(deps, "feedback_ip", ip);
  spend(deps, "feedback_install", install);
  const row = { id, body, reply_email: (input.replyEmail as string | undefined) ?? null, attempts: 0, expires: now + DAY };
  db.transaction(() => {
    // One anonymous counter per minute. No link to a receipt, installation or mailbox.
    db.run(`INSERT INTO rate_counters VALUES ('feedback_received', '', ?, 1)
      ON CONFLICT (rule, subject, window_start) DO UPDATE SET count = count + 1`, now - now % MINUTE);
    db.run("INSERT INTO feedback_receipts VALUES (?, ?)", id, row.expires);
    db.run("INSERT INTO feedback (id, body, reply_email, next_attempt, expires) VALUES (?, ?, ?, ?, ?)",
      id, body, row.reply_email, now, row.expires);
  });
  await deliver(deps, row);
}

async function deliver(deps: Deps, row: Pending) {
  const { db, clock, mailer, config } = deps;
  // Claim before awaiting the provider. A restart leaves the same provider key for a retry.
  if (!db.run("UPDATE feedback SET next_attempt = ? WHERE id = ? AND next_attempt <= ?", clock.now() + MINUTE, row.id, clock.now())) return;
  if (clock.now() < row.expires) {
    try {
      if (!config.feedbackTo) throw new ApiError("mail_unavailable");
      await mailer.send({
        to: config.feedbackTo, subject: "Kuvo feedback", text: row.body,
        replyTo: row.reply_email ?? undefined, idempotencyKey: "feedback-" + row.id,
      });
      db.run("DELETE FROM feedback WHERE id = ?", row.id);
      return;
    } catch {
      const delay = delays[row.attempts];
      if (delay !== undefined) {
        db.run("UPDATE feedback SET attempts = attempts + 1, next_attempt = ? WHERE id = ?",
          Math.min(clock.now() + delay * MINUTE, row.expires), row.id);
        return;
      }
    }
  }
  db.transaction(() => {
    db.run("DELETE FROM feedback WHERE id = ?", row.id);
    db.run("DELETE FROM feedback_receipts WHERE id = ?", row.id);
  });
  console.error("Feedback mail delivery exhausted its retries.");
}

export async function retryFeedback(deps: Deps) {
  const now = deps.clock.now();
  const due = deps.db.all<Pending>("SELECT * FROM feedback WHERE next_attempt <= ? ORDER BY next_attempt LIMIT 20", now);
  await Promise.all(due.map(row => deliver(deps, row)));
  deps.db.run("DELETE FROM feedback_receipts WHERE expires <= ? AND id NOT IN (SELECT id FROM feedback)", now);
}
