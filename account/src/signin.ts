// Sign-in by email code. Sign-up is the same flow: the account is made only once a code checks out,
// and starting answers the same whether or not the email has an account.

import { iso } from "./clock.ts";
import { normalizeCode, randomCode, randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError, secondsUntil } from "./errors.ts";
import { signInCodeMail } from "./mail.ts";
import { spend } from "./rate-limits.ts";
import { createSession, type SessionInput } from "./sessions.ts";

export const SIGNIN_RULES = {
  codeLifetimeMs: 10 * 60_000,
  wrongTries: 5,
  resendAfterMs: 60_000,
} as const;

/** Challenges older than this are deleted. */
const KEEP_MS = 24 * 60 * 60_000;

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

function latestCodeSentAt(deps: Deps, email: string, browser: number): number | null {
  return deps.db.get<{ at: number | null }>("SELECT MAX(created_at) AS at FROM signin_challenges WHERE email = ?1 AND (id GLOB 'web_*') = ?2", email, browser)?.at ?? null;
}

function tooSoon(lastSentAt: number, now: number): ApiError {
  return new ApiError("code_recently_sent", {
    retryAfterSeconds: secondsUntil(lastSentAt + SIGNIN_RULES.resendAfterMs, now),
  });
}

export async function startSignIn(deps: Deps, input: StartInput): Promise<StartAnswer> {
  const { email, idempotencyKey, ip } = input;
  const prior = challengeByKey(deps, idempotencyKey);
  if (prior) return replay(prior, email);

  spend(deps, "signin_start_ip", ip);
  const now = deps.clock.now();
  // Browser challenges are verified separately. An app request must neither invalidate
  // one nor spend the panel's allowance. A space cannot occur in a normalized email.
  const browser = input.browserChallenge ? 1 : 0;
  const recipient = browser ? `web ${email}` : email;
  const lastSentAt = latestCodeSentAt(deps, email, browser);
  if (lastSentAt !== null && now - lastSentAt < SIGNIN_RULES.resendAfterMs) throw tooSoon(lastSentAt, now);
  spend(deps, "signin_start_email", recipient);
  spend(deps, "signin_start_email_day", recipient);

  const id = input.browserChallenge ?? randomId("chl");
  const code = randomCode();
  // One statement, so two starts at once can't both send: the resend wait and the idempotency key are both checked here.
  const inserted = deps.db.get<ChallengeRow>(
    `INSERT INTO signin_challenges (id, email, code_hmac, idempotency_key, created_at, expires_at)
     SELECT ?1, ?2, ?3, ?4, ?5, ?6
     WHERE NOT EXISTS (SELECT 1 FROM signin_challenges WHERE email = ?2 AND (id GLOB 'web_*') = ?8 AND created_at > ?7)
     ON CONFLICT (idempotency_key) DO NOTHING
     RETURNING id, email, created_at, expires_at`,
    id,
    email,
    deps.hasher.hmac("code", `${id}:${code}`),
    idempotencyKey,
    now,
    now + SIGNIN_RULES.codeLifetimeMs,
    now - SIGNIN_RULES.resendAfterMs,
    browser,
  );
  if (!inserted) {
    const raced = challengeByKey(deps, idempotencyKey);
    if (raced) return replay(raced, email);
    throw tooSoon(latestCodeSentAt(deps, email, browser) ?? now, now);
  }

  try {
    await deps.mailer.send(signInCodeMail(email, code));
  } catch (error) {
    // Nothing was sent: forget the code so a retry (same key or not) sends a fresh one at once.
    deps.db.run("DELETE FROM signin_challenges WHERE id = ?1", id);
    if (!input.browserChallenge) console.error("sign-in mail failed", error);
    throw new ApiError("mail_unavailable");
  }
  // Replace only older codes in this flow, even if mail deliveries finish out of order.
  deps.db.run(
    `UPDATE signin_challenges SET ended_at = ?1, end_reason = 'replaced'
     WHERE email = ?2 AND (id GLOB 'web_*') = ?3 AND created_at < ?1 AND ended_at IS NULL`,
    now,
    email,
    browser,
  );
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
  deps.db.run("DELETE FROM signin_challenges WHERE created_at < ?1", deps.clock.now() - KEEP_MS);
}
