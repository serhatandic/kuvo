// Sessions: a random token for the client, only its hash in the database. Listable and revocable.

import { randomId, randomToken, sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";

/** last_used_at is only rewritten when it is this stale, so reads don't each cost a write. */
const LAST_USED_GRANULARITY_MS = 5 * 60_000;

export interface Signedin {
  sessionId: string;
  accountId: string;
  email: string;
}

export interface SessionView {
  id: string;
  label: string;
  createdAt: string;
  lastUsedAt: string;
  current: boolean;
}

export async function createSession(
  deps: Deps,
  accountId: string,
  label: string,
): Promise<{ token: string; sessionId: string }> {
  const token = randomToken();
  const sessionId = randomId("ses");
  const now = deps.clock.now();
  await deps.db
    .prepare(
      `INSERT INTO sessions (id, account_id, token_hash, label, created_at, last_used_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?5)`,
    )
    .bind(sessionId, accountId, await sha256Hex(token), label, now)
    .run();
  return { token, sessionId };
}

/** The session an `Authorization: Bearer` header names, or signed_out. */
export async function authenticate(deps: Deps, authorization: string | undefined): Promise<Signedin> {
  const token = authorization?.match(/^Bearer (\S+)$/)?.[1];
  if (!token) throw new ApiError("signed_out");
  const row = await deps.db
    .prepare(
      `SELECT s.id, s.account_id, s.last_used_at, a.email FROM sessions s JOIN accounts a ON a.id = s.account_id
       WHERE s.token_hash = ?1 AND s.revoked_at IS NULL`,
    )
    .bind(await sha256Hex(token))
    .first<{ id: string; account_id: string; last_used_at: number; email: string }>();
  if (!row) throw new ApiError("signed_out");
  const now = deps.clock.now();
  if (now - row.last_used_at >= LAST_USED_GRANULARITY_MS) {
    await deps.db.prepare("UPDATE sessions SET last_used_at = ?1 WHERE id = ?2").bind(now, row.id).run();
  }
  return { sessionId: row.id, accountId: row.account_id, email: row.email };
}

export async function listSessions(deps: Deps, who: Signedin): Promise<SessionView[]> {
  const { results } = await deps.db
    .prepare(
      `SELECT id, label, created_at, last_used_at FROM sessions
       WHERE account_id = ?1 AND revoked_at IS NULL ORDER BY created_at DESC`,
    )
    .bind(who.accountId)
    .all<{ id: string; label: string; created_at: number; last_used_at: number }>();
  return results.map((r) => ({
    id: r.id,
    label: r.label,
    createdAt: new Date(r.created_at).toISOString(),
    lastUsedAt: new Date(r.last_used_at).toISOString(),
    current: r.id === who.sessionId,
  }));
}

/** Ends one of the account's own sessions (the current one signs out). */
export async function revokeSession(deps: Deps, who: Signedin, sessionId: string): Promise<void> {
  const row = await deps.db
    .prepare(
      `UPDATE sessions SET revoked_at = ?1 WHERE id = ?2 AND account_id = ?3 AND revoked_at IS NULL RETURNING id`,
    )
    .bind(deps.clock.now(), sessionId, who.accountId)
    .first();
  if (!row) throw new ApiError("not_found");
}
