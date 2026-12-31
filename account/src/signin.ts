// Sign-in by email code. Sign-up is the same flow: the account is made only once a code checks out,
// and starting answers the same whether or not the email has an account.

import { addressGroup } from "../../relay/src/address.ts";
import { DAY, MINUTE, iso } from "./clock.ts";
import { normalizeCode, randomCode, randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil } from "./errors.ts";
import { type Mail, type Mailer, mailFailure, MailRefused, signInCodeMail } from "./mail.ts";
import { noteSignInMail, spend } from "./rate-limits.ts";
import { createSession, type SessionInput } from "./sessions.ts";

export const SIGNIN_RULES = {
  codeLifetimeMs: 10 * 60_000,
  wrongTries: 5,
  resendAfterMs: MINUTE,
  perQuarterHour: 5,
  perDay: 10,
  // Each guess checks only its own challenge. At most 30 × 5 / 32^8
  // (less than one in 7 billion) for all codes issued to an inbox in 24 hours.
  inboxMaximum: 30,
} as const;

export interface StartInput {
  email: string;
  idempotencyKey: string;
  browserChallenge?: string;
  ip: string;
}

export interface StartAnswer {
  challengeId: string;
  expiresAt: string;
  resendAt: string;
}

export interface VerifyInput extends SessionInput {
  challengeId: string;
  code: string;
  ip: string;
}

export interface VerifyAnswer {
  token: string;
  sessionId: string;
  account: { id: string; email: string; created: boolean };
}

const EMAIL_SHAPE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const IDEMPOTENCY_KEY_SHAPE = /^[A-Za-z0-9_-]{16,128}$/;

/** The email as it is stored and compared: trimmed and lowercase. Null when it isn't an address. */
export function normalizeEmail(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const email = value.trim().toLowerCase();
  return email.length <= 254 && EMAIL_SHAPE.test(email) ? email : null;
}

export function checkIdempotencyKey(value: string | null): string {
  if (!value) throw new ApiError("missing_idempotency_key");
  if (!IDEMPOTENCY_KEY_SHAPE.test(value)) throw new ApiError("invalid_request");
  return value;
}

interface ChallengeRow {
  id: string;
  email: string;
  created_at: number;
  expires_at: number;
}

function startAnswer(row: ChallengeRow): StartAnswer {
  return {
    challengeId: row.id,
    expiresAt: iso(row.expires_at),
    resendAt: iso(row.created_at + SIGNIN_RULES.resendAfterMs),
  };
}

function challengeByKey(deps: Deps, key: string): ChallengeRow | undefined {
  return deps.db.get<ChallengeRow>(
    "SELECT id, email, created_at, expires_at FROM signin_challenges WHERE idempotency_key = ?1",
    key,
  );
}

/** A retry with the same key gets the first answer back; the same key for another email is refused. */
function replay(row: ChallengeRow, email: string): StartAnswer {
  if (row.email !== email) throw new ApiError("idempotency_key_reused");
  return startAnswer(row);
}

// Count actual challenges, including sends in flight. A failed send releases its place.
// At most 30 rows per inbox. The index on (email, created_at) covers the rolling day.
function checkMailAllowance(deps: Deps, email: string, network: string, browser: boolean, now: number): void {
  const rows = deps.db.all<{ created_at: number; network_hmac: string | null; browser: number }>(
    `SELECT created_at, network_hmac, id GLOB 'web_*' AS browser FROM signin_challenges
     WHERE email = ? AND created_at > ? ORDER BY created_at DESC`,
    email, now - DAY,
  );
  const { resendAfterMs, perQuarterHour, perDay, inboxMaximum } = SIGNIN_RULES;
  const flow = rows.filter(row => !!row.browser === browser);
  const last = flow.find(row => row.network_hmac === network);
  if (last && last.created_at + resendAfterMs > now) {
    throw new ApiError("code_recently_sent", { retryAfterSeconds: secondsUntil(last.created_at + resendAfterMs, now) });
  }

  // A network with no send yet keeps one even when both shared windows are full.
  // Keep owner panel challenges separate up to the hard limit on the whole inbox.
  const full = rows[inboxMaximum - 1];
  let retryAt = full ? full.created_at + DAY : 0;
  if (last) {
    const short = flow[perQuarterHour - 1];
    const long = flow[perDay - 1];
    const shared = Math.max(short ? short.created_at + 15 * MINUTE : 0, long ? long.created_at + DAY : 0);
    retryAt = Math.max(retryAt, Math.min(shared, last.created_at + DAY));
  }
  if (retryAt > now) throw new ApiError("rate_limited", { retryAfterSeconds: secondsUntil(retryAt, now) });
}

// The box waits 15 seconds for Account. With a backup, give each sender five and leave
// five for the rest of the request. A second copy of the same one-use code is harmless.
const SIGNIN_SEND_MS = 5_000;

/** Both sign-in routes use this. Returns a safe reason if neither attempt worked. */
async function sendCode({ config, mailer, signinBackup }: Deps, mail: Mail): Promise<string | null> {
  const backup = config.signinBackupMailer && signinBackup;
  const send = (sender: Mailer) => sender.send(mail, backup ? AbortSignal.timeout(SIGNIN_SEND_MS) : undefined);
  try {
    await send(mailer);
    return null;
  } catch (error) {
    const kind = error instanceof MailRefused ? error.kind : "unclear";
    const why = mailFailure(config.mailer, error);
    // Without a backup, only a lost or unclear answer warrants a second try.
    if (kind === "refused" || (!backup && kind !== "unclear")) return why;
    try {
      await send(backup ?? mailer);
    } catch (second) {
      return `${why}, ${mailFailure(config.signinBackupMailer ?? config.mailer, second)}`;
    }
    if (backup) console.error(`sign-in mail sent by backup ${config.signinBackupMailer} after ${why}`);
    else console.error(`sign-in mail sent on retry after ${why}`);
    return null;
  }
}

export async function startSignIn(deps: Deps, input: StartInput): Promise<StartAnswer> {
  const { email, idempotencyKey, ip } = input;
  const prior = challengeByKey(deps, idempotencyKey);
  if (prior) return replay(prior, email);

  spend(deps, "signin_start_ip", ip);
  const now = deps.clock.now();
  const id = input.browserChallenge ?? randomId("chl");
  const code = randomCode();
  const network = deps.hasher.hmac("rate", `signin:${addressGroup(ip, 48)} ${email}`);
  const inserted = deps.db.transaction(() => {
    const raced = challengeByKey(deps, idempotencyKey);
    if (raced) return raced;
    checkMailAllowance(deps, email, network, !!input.browserChallenge, now);
    const expires = now + SIGNIN_RULES.codeLifetimeMs;
    deps.db.run(
      `INSERT INTO signin_challenges (id, email, code_hmac, idempotency_key, created_at, expires_at, network_hmac)
       VALUES (?, ?, ?, ?, ?, ?, ?)`,
      id, email, deps.hasher.hmac("code", `${id}:${code}`), idempotencyKey, now, expires, network,
    );
    return { id, email, created_at: now, expires_at: expires };
  });
  if (inserted.id !== id) return replay(inserted, email);

  const mail = { ...signInCodeMail(email, code), idempotencyKey: `signin-${id}` };
  const failure = await sendCode(deps, mail);
  if (failure) {
    // Release the place so a new request can send a fresh code at once.
    deps.db.run("DELETE FROM signin_challenges WHERE id = ?1", id);
    console.error(`sign-in mail failed: ${failure}`);
    throw new ApiError("mail_unavailable");
  }
  noteSignInMail(deps);
  return startAnswer(inserted);
}

/** Why a challenge no longer takes codes. */
type ClosedChallenge = "unknown_challenge" | "code_used" | "code_replaced" | "code_expired" | "too_many_attempts";

/** A challenge takes codes while this holds; ?1 is its id, ?2 the time now. */
const OPEN_CHALLENGE = `id = ?1 AND ended_at IS NULL AND expires_at > ?2 AND failed_attempts < ${SIGNIN_RULES.wrongTries}`;

function whyClosed(deps: Deps, challengeId: string, now: number): ClosedChallenge {
  const row = deps.db.get<{ end_reason: "used" | "replaced" | null; expires_at: number; failed_attempts: number }>(
    "SELECT end_reason, expires_at, failed_attempts FROM signin_challenges WHERE id = ?1",
    challengeId,
  );
  if (!row) return "unknown_challenge";
  if (row.end_reason === "used") return "code_used";
  if (row.end_reason === "replaced") return "code_replaced";
  if (row.failed_attempts >= SIGNIN_RULES.wrongTries) return "too_many_attempts";
  if (row.expires_at <= now) return "code_expired";
  throw new Error(`challenge ${challengeId} is open but took no code`);
}

export function verifySignIn(deps: Deps, input: VerifyInput): VerifyAnswer {
  spend(deps, "signin_check_ip", input.ip);
  if (input.challengeId.startsWith("web_") !== !!input.browser) throw new ApiError("unknown_challenge");
  const now = deps.clock.now();
  const mac = deps.hasher.hmac("code", `${input.challengeId}:${normalizeCode(input.code)}`);

  // Using the code and counting a wrong one are each a single statement, so parallel checks can't
  // use one code twice or get more than five tries.
  const used = deps.db.get<{ email: string }>(
    `UPDATE signin_challenges SET ended_at = ?2, end_reason = 'used' WHERE ${OPEN_CHALLENGE} AND code_hmac = ?3 RETURNING email`,
    input.challengeId,
    now,
    mac,
  );
  if (!used) {
    const wrong = deps.db.get<{ failed_attempts: number }>(
      `UPDATE signin_challenges SET failed_attempts = failed_attempts + 1 WHERE ${OPEN_CHALLENGE} RETURNING failed_attempts`,
      input.challengeId,
      now,
    );
    if (wrong) throw new ApiError("wrong_code", { attemptsLeft: SIGNIN_RULES.wrongTries - wrong.failed_attempts });
    throw new ApiError(whyClosed(deps, input.challengeId, now));
  }

  return deps.db.transaction(() => {
    const { setupId, replacement } = input;
    const previous = setupId && deps.db.get<{ id: string; account_id: string; email: string }>(
      `SELECT s.id, s.account_id, a.email FROM sessions s JOIN accounts a ON s.account_id = a.id
       WHERE s.setup_id = ?1 AND s.revoked_at IS NULL`, setupId,
    );
    let account: { id: string; created: boolean };
    if (replacement) {
      // The code proves mailbox access, never which setup a legacy session
      // belongs to. Only an authenticated holder can register that binding.
      if (!previous || previous.email !== used.email) throw new ApiError("account_mismatch");
      account = { id: previous.account_id, created: false };
      deps.db.run("UPDATE sessions SET revoked_at = ?1 WHERE id = ?2", now, previous.id);
    } else {
      if (previous) throw new ApiError("account_mismatch");
      account = accountFor(deps, used.email, now);
    }
    const session = createSession(deps, account.id, input);
    return { ...session, account: { ...account, email: used.email } };
  });
}

function accountFor(deps: Deps, email: string, now: number): { id: string; created: boolean } {
  const made = deps.db.get<{ id: string }>(
    "INSERT INTO accounts (id, email, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email) DO NOTHING RETURNING id",
    randomId("acc"),
    email,
    now,
  );
  if (made) return { id: made.id, created: true };
  const existing = deps.db.get<{ id: string }>("SELECT id FROM accounts WHERE email = ?1", email);
  if (!existing) throw new Error("account vanished between insert and read");
  return { id: existing.id, created: false };
}

/** Deletes challenges older than a day. */
export function pruneSignIn(deps: Deps): void {
  deps.db.run("DELETE FROM signin_challenges WHERE created_at < ?1", deps.clock.now() - DAY);
}
