// Sign-in by email code. Sign-up is the same flow: the account is made only once a code checks out,
// and starting answers the same whether or not the email has an account.

import { normalizeCode, randomCode, randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil } from "./errors.ts";
import { signInCodeMail } from "./mail.ts";
import { checkSignupSpikes } from "./pauses.ts";
import { spend } from "./rate-limits.ts";
import { createSession } from "./sessions.ts";

export const SIGNIN_RULES = {
  codeLifetimeMs: 10 * 60_000,
  wrongTries: 5,
  resendAfterMs: 60_000,
} as const;

/** Challenges and signup sources older than this are deleted. */
const KEEP_MS = 24 * 60 * 60_000;

export interface StartInput {
  email: string;
  idempotencyKey: string;
  ip: string;
}

export interface StartAnswer {
  challengeId: string;
  expiresAt: string;
  resendAt: string;
}

export interface VerifyInput {
  challengeId: string;
  code: string;
  label: string;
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

export function checkIdempotencyKey(value: string | undefined): string {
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
    expiresAt: new Date(row.expires_at).toISOString(),
    resendAt: new Date(row.created_at + SIGNIN_RULES.resendAfterMs).toISOString(),
  };
}

async function challengeByKey(deps: Deps, key: string): Promise<ChallengeRow | null> {
  return deps.db
    .prepare("SELECT id, email, created_at, expires_at FROM signin_challenges WHERE idempotency_key = ?1")
    .bind(key)
    .first<ChallengeRow>();
}

/** A retry with the same key gets the first answer back; the same key for another email is refused. */
function replay(row: ChallengeRow, email: string): StartAnswer {
  if (row.email !== email) throw new ApiError("idempotency_key_reused");
  return startAnswer(row);
}

async function latestCodeSentAt(deps: Deps, email: string): Promise<number | null> {
  const row = await deps.db
    .prepare("SELECT MAX(created_at) AS at FROM signin_challenges WHERE email = ?1")
    .bind(email)
    .first<{ at: number | null }>();
  return row?.at ?? null;
}

function tooSoon(lastSentAt: number, now: number): ApiError {
  return new ApiError("code_recently_sent", {
    retryAfterSeconds: secondsUntil(lastSentAt + SIGNIN_RULES.resendAfterMs, now),
  });
}

export async function startSignIn(deps: Deps, input: StartInput): Promise<StartAnswer> {
  const { email, idempotencyKey, ip } = input;
  const prior = await challengeByKey(deps, idempotencyKey);
  if (prior) return replay(prior, email);

  await spend(deps, "signin_start_ip", ip);
  const now = deps.clock.now();
  const lastSentAt = await latestCodeSentAt(deps, email);
  if (lastSentAt !== null && now - lastSentAt < SIGNIN_RULES.resendAfterMs) throw tooSoon(lastSentAt, now);
  await spend(deps, "signin_start_email", email);

  const id = randomId("chl");
  const code = randomCode();
  // One statement, so two starts at once can't both send: the resend wait and the idempotency key are both checked here.
  const inserted = await deps.db
    .prepare(
      `INSERT INTO signin_challenges (id, email, code_hmac, idempotency_key, created_at, expires_at)
       SELECT ?1, ?2, ?3, ?4, ?5, ?6
       WHERE NOT EXISTS (SELECT 1 FROM signin_challenges WHERE email = ?2 AND created_at > ?7)
       ON CONFLICT (idempotency_key) DO NOTHING
       RETURNING id, email, created_at, expires_at`,
    )
    .bind(
      id,
      email,
      await deps.hasher.hmac("code", `${id}:${code}`),
      idempotencyKey,
      now,
      now + SIGNIN_RULES.codeLifetimeMs,
      now - SIGNIN_RULES.resendAfterMs,
    )
    .first<ChallengeRow>();
  if (!inserted) {
    const raced = await challengeByKey(deps, idempotencyKey);
    if (raced) return replay(raced, email);
    throw tooSoon((await latestCodeSentAt(deps, email)) ?? now, now);
  }

  try {
    await deps.mailer.send(signInCodeMail(email, code));
  } catch (error) {
    // Nothing was sent: forget the code so a retry (same key or not) sends a fresh one at once.
    await deps.db.prepare("DELETE FROM signin_challenges WHERE id = ?1").bind(id).run();
    console.error("sign-in mail failed", error);
    throw new ApiError("mail_unavailable");
  }
  // Older codes for this email stop working once a newer one is out.
  await deps.db
    .prepare(
      `UPDATE signin_challenges SET ended_at = ?1, end_reason = 'replaced'
       WHERE email = ?2 AND id <> ?3 AND ended_at IS NULL`,
    )
    .bind(now, email, id)
    .run();
  return startAnswer(inserted);
}

/** Why a challenge no longer takes codes. */
type ClosedChallenge = "unknown_challenge" | "code_used" | "code_replaced" | "code_expired" | "too_many_attempts";

/** A challenge takes codes while this holds; ?1 is its id, ?2 the time now. */
const OPEN_CHALLENGE = `id = ?1 AND ended_at IS NULL AND expires_at > ?2 AND failed_attempts < ${SIGNIN_RULES.wrongTries}`;

async function whyClosed(deps: Deps, challengeId: string, now: number): Promise<ClosedChallenge> {
  const row = await deps.db
    .prepare("SELECT end_reason, expires_at, failed_attempts FROM signin_challenges WHERE id = ?1")
    .bind(challengeId)
    .first<{ end_reason: "used" | "replaced" | null; expires_at: number; failed_attempts: number }>();
  if (!row) return "unknown_challenge";
  if (row.end_reason === "used") return "code_used";
  if (row.end_reason === "replaced") return "code_replaced";
  if (row.failed_attempts >= SIGNIN_RULES.wrongTries) return "too_many_attempts";
  if (row.expires_at <= now) return "code_expired";
  throw new Error(`challenge ${challengeId} is open but took no code`);
}

export async function verifySignIn(deps: Deps, input: VerifyInput): Promise<VerifyAnswer> {
  await spend(deps, "signin_check_ip", input.ip);
  const now = deps.clock.now();
  const mac = await deps.hasher.hmac("code", `${input.challengeId}:${normalizeCode(input.code)}`);

  // Using the code and counting a wrong one are each a single statement, so parallel checks can't
  // use one code twice or get more than five tries.
  const used = await deps.db
    .prepare(`UPDATE signin_challenges SET ended_at = ?2, end_reason = 'used' WHERE ${OPEN_CHALLENGE} AND code_hmac = ?3 RETURNING email`)
    .bind(input.challengeId, now, mac)
    .first<{ email: string }>();
  if (!used) {
    const wrong = await deps.db
      .prepare(`UPDATE signin_challenges SET failed_attempts = failed_attempts + 1 WHERE ${OPEN_CHALLENGE} RETURNING failed_attempts`)
      .bind(input.challengeId, now)
      .first<{ failed_attempts: number }>();
    if (wrong) throw new ApiError("wrong_code", { attemptsLeft: SIGNIN_RULES.wrongTries - wrong.failed_attempts });
    throw new ApiError(await whyClosed(deps, input.challengeId, now));
  }

  const account = await accountFor(deps, used.email, input.ip, now);
  const session = await createSession(deps, account.id, input.label);
  return { ...session, account: { ...account, email: used.email } };
}

async function accountFor(deps: Deps, email: string, ip: string, now: number): Promise<{ id: string; created: boolean }> {
  const made = await deps.db
    .prepare("INSERT INTO accounts (id, email, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email) DO NOTHING RETURNING id")
    .bind(randomId("acc"), email, now)
    .first<{ id: string }>();
  if (!made) {
    const existing = await deps.db.prepare("SELECT id FROM accounts WHERE email = ?1").bind(email).first<{ id: string }>();
    if (!existing) throw new Error("account vanished between insert and read");
    return { id: existing.id, created: false };
  }
  const ipHash = await deps.hasher.hmac("ip", ip);
  await deps.db
    .prepare("INSERT INTO signup_sources (account_id, ip_hash, created_at) VALUES (?1, ?2, ?3)")
    .bind(made.id, ipHash, now)
    .run();
  await checkSignupSpikes(deps, ipHash);
  return { id: made.id, created: true };
}

/** Deletes challenges and signup sources older than a day. */
export async function pruneSignIn(deps: Deps): Promise<void> {
  const before = deps.clock.now() - KEEP_MS;
  await deps.db.batch([
    deps.db.prepare("DELETE FROM signin_challenges WHERE created_at < ?1").bind(before),
    deps.db.prepare("DELETE FROM signup_sources WHERE created_at < ?1").bind(before),
  ]);
}
