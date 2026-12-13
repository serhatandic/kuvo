// Sessions: a random token for the client, only its hash in the database. Listable and revocable.
// They don't expire: a computer stays signed in until the person signs it out from any of them.

import { iso } from "./clock.ts";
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

export interface SessionInput {
  label: string;
  setupId: string | null;
  holder: string | null;
  replacement: string | null;
}

export function createSession(deps: Deps, accountId: string, input: SessionInput): { token: string; sessionId: string } {
  const { label, setupId, holder, replacement } = input;
  const token = replacement ?? randomToken("kas");
  const sessionId = randomId("ses");
  deps.db.run(
    `INSERT INTO sessions (id, account_id, token_hash, label, created_at, last_used_at, setup_id, holder)
     VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)`,
    sessionId,
    accountId,
    sha256Hex(token),
    label,
    deps.clock.now(),
    setupId,
    holder,
  );
  return { token, sessionId };
}

/** The session an `Authorization: Bearer` header names, or signed_out. */
export function authenticate(deps: Deps, authorization: string | null): Signedin {
  const token = authorization?.match(/^Bearer (\S+)$/)?.[1];
  if (!token) throw new ApiError("signed_out");
  const row = deps.db.get<{ id: string; account_id: string; last_used_at: number; email: string }>(
    `SELECT s.id, s.account_id, s.last_used_at, a.email FROM sessions s JOIN accounts a ON a.id = s.account_id
     WHERE s.token_hash = ?1 AND s.revoked_at IS NULL`,
    sha256Hex(token),
  );
  if (!row) throw new ApiError("signed_out");
  const now = deps.clock.now();
  if (now - row.last_used_at >= LAST_USED_GRANULARITY_MS) {
    deps.db.run("UPDATE sessions SET last_used_at = ?1 WHERE id = ?2", now, row.id);
  }
  return { sessionId: row.id, accountId: row.account_id, email: row.email };
}

/** A queued operation may outlive the session that requested it. */
export function requireActiveSession(deps: Deps, who: Signedin): void {
  if (!deps.db.get(
    "SELECT 1 FROM sessions WHERE id = ?1 AND account_id = ?2 AND revoked_at IS NULL",
    who.sessionId, who.accountId,
  )) throw new ApiError("signed_out");
}

export function listSessions(deps: Deps, who: Signedin): SessionView[] {
  return deps.db
    .all<{ id: string; label: string; created_at: number; last_used_at: number }>(
      `SELECT id, label, created_at, last_used_at FROM sessions
       WHERE account_id = ?1 AND revoked_at IS NULL ORDER BY created_at DESC`,
      who.accountId,
    )
    .map((r) => ({
      id: r.id,
      label: r.label,
      createdAt: iso(r.created_at),
      lastUsedAt: iso(r.last_used_at),
      current: r.id === who.sessionId,
    }));
}

/** Ends one of the account's own sessions (the current one signs out). */
export function revokeSession(deps: Deps, who: Signedin, sessionId: string): void {
  const changed = deps.db.run(
    "UPDATE sessions SET revoked_at = ?1 WHERE id = ?2 AND account_id = ?3 AND revoked_at IS NULL",
    deps.clock.now(),
    sessionId,
    who.accountId,
  );
  if (changed === 0) throw new ApiError("not_found");
}
