// Release lists: people who asked for one mail when Kuvo (launch), or its Windows or Linux app, is
// out. Apart from the sandbox waitlist (waitlist.ts): no plan, no place in line, and never mailed
// when room opens. A join from the website counts once its address confirms (a link by mail); one
// from the app is confirmed already, since signing in proved the address.

import { DAY, MINUTE } from "./clock.ts";
import { randomToken, sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { alreadyOnReleaseListMail, confirmReleaseListMail, type Mail } from "./mail.ts";
import { trySpend } from "./rate-limits.ts";

export type ReleaseList = "launch" | "windows" | "linux";

/** Each list, and what it waits for, in mail and on the confirmation page. */
export const RELEASE_LISTS: Record<ReleaseList, string> = {
  launch: "Kuvo",
  windows: "Kuvo for Windows",
  linux: "Kuvo for Linux",
};

/** The confirmation links' tokens start with this, so one confirm route can tell them from the sandbox waitlist's. */
export const RELEASE_TOKEN_PREFIX = "rlc";

/** A confirmation link is mailed again for the same entry only after this long. */
const RESEND_AFTER_MS = 10 * MINUTE;
/** Entries never confirmed are deleted after this long. */
const UNCONFIRMED_KEEP_MS = 7 * DAY;

export function parseReleaseList(value: unknown): ReleaseList | null {
  return typeof value === "string" && Object.hasOwn(RELEASE_LISTS, value) ? (value as ReleaseList) : null;
}

/** Whether a confirmation token is a release list's (otherwise it's the sandbox waitlist's). */
export function isReleaseToken(token: string): boolean {
  return token.startsWith(`${RELEASE_TOKEN_PREFIX}_`);
}

/**
 * Joins `list`. `proven`: the address is already proven (a signed-in join), so it counts at once.
 * An unproven join answers the same whether or not the address was on the list: the mail says
 * which (a link to confirm, or that it's on already). One inbox gets a few mails a day at most,
 * whoever asks, shared with the sandbox waitlist's links.
 */
export async function joinReleaseList(deps: Deps, email: string, list: ReleaseList, proven: boolean): Promise<void> {
  const now = deps.clock.now();
  const entry = deps.db.get<{ confirmed_at: number | null; confirm_sent_at: number | null }>(
    proven
      ? `INSERT INTO release_lists (email, list, created_at, confirmed_at) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (email, list) DO UPDATE SET confirmed_at = COALESCE(confirmed_at, ?3)
         RETURNING confirmed_at, confirm_sent_at`
      : `INSERT INTO release_lists (email, list, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (email, list) DO UPDATE SET email = email
         RETURNING confirmed_at, confirm_sent_at`,
    email,
    list,
    now,
  );
  if (!entry) throw new Error("release list upsert returned nothing");
  if (proven) return;
  if (entry.confirm_sent_at !== null && now - entry.confirm_sent_at < RESEND_AFTER_MS) return;
  if (!trySpend(deps, "waitlist_confirm_email", email)) return;

  const what = RELEASE_LISTS[list];
  if (entry.confirmed_at !== null) {
    deps.db.run("UPDATE release_lists SET confirm_sent_at = ?3 WHERE email = ?1 AND list = ?2", email, list, now);
    try {
      await send(deps, alreadyOnReleaseListMail(email, what));
    } catch (error) {
      // As for a new address below, so a failed mail doesn't tell which one this was.
      deps.db.run("UPDATE release_lists SET confirm_sent_at = ?3 WHERE email = ?1 AND list = ?2", email, list, entry.confirm_sent_at);
      throw error;
    }
    return;
  }
  // Any older link stops working.
  const token = randomToken(RELEASE_TOKEN_PREFIX);
  deps.db.run(
    "UPDATE release_lists SET confirm_hash = ?3, confirm_sent_at = ?4 WHERE email = ?1 AND list = ?2",
    email,
    list,
    sha256Hex(token),
    now,
  );
  const link = new URL("/v1/waitlist/confirm", deps.config.publicBaseUrl);
  link.searchParams.set("token", token);
  try {
    await send(deps, confirmReleaseListMail(email, what, link.toString()));
  } catch (error) {
    deps.db.run("UPDATE release_lists SET confirm_hash = NULL, confirm_sent_at = NULL WHERE email = ?1 AND list = ?2", email, list);
    throw error;
  }
}

async function send(deps: Deps, mail: Mail): Promise<void> {
  try {
    await deps.mailer.send(mail);
  } catch (error) {
    console.error("release list mail failed", error);
    throw new ApiError("mail_unavailable");
  }
}

/** The link in the confirmation mail was followed: the entry counts. Returns the list it was for. */
export function confirmReleaseList(deps: Deps, token: string): ReleaseList {
  const row = deps.db.get<{ list: ReleaseList }>(
    `UPDATE release_lists SET confirmed_at = COALESCE(confirmed_at, ?2), confirm_hash = NULL
     WHERE confirm_hash = ?1 RETURNING list`,
    sha256Hex(token),
    deps.clock.now(),
  );
  if (!row) throw new ApiError("unknown_confirmation");
  return row.list;
}

/** What a confirmation link is for, for its page; null if it's unknown or used. */
export function releaseListOfToken(deps: Deps, token: string): ReleaseList | null {
  return deps.db.get<{ list: ReleaseList }>("SELECT list FROM release_lists WHERE confirm_hash = ?1", sha256Hex(token))?.list ?? null;
}

export type ReleaseListCounts = Record<ReleaseList, { confirmed: number; unconfirmed: number }>;

export function releaseListCounts(deps: Deps): ReleaseListCounts {
  const counts = Object.fromEntries(Object.keys(RELEASE_LISTS).map((list) => [list, { confirmed: 0, unconfirmed: 0 }])) as ReleaseListCounts;
  for (const row of deps.db.all<{ list: ReleaseList; confirmed: number; unconfirmed: number }>(
    `SELECT list, COUNT(confirmed_at) AS confirmed, COUNT(*) - COUNT(confirmed_at) AS unconfirmed
     FROM release_lists GROUP BY list`,
  ))
    counts[row.list] = { confirmed: row.confirmed, unconfirmed: row.unconfirmed };
  return counts;
}

/** Entries never confirmed go after a week. */
export function pruneReleaseLists(deps: Deps): void {
  deps.db.run("DELETE FROM release_lists WHERE confirmed_at IS NULL AND created_at < ?1", deps.clock.now() - UNCONFIRMED_KEEP_MS);
}
