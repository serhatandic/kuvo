// Release lists: people who asked for one mail when Kuvo (launch), or its Windows or Linux app, is
// out. Apart from the sandbox waitlist (waitlist.ts): no plan, no place in line, and never mailed
// when room opens. Single opt-in: a sign-up counts at once and nothing is mailed for it; the one
// mail each person gets (release-mail.ts), however many lists they're on, carries a link (and
// List-Unsubscribe headers) that takes the address off.

import { randomToken, secretsEqual, sha256Hex } from "./crypto.ts";
import { DAY } from "./clock.ts";
import type { Deps } from "./deps.ts";

export type ReleaseList = "launch" | "windows" | "linux";

/** Each list, and what it waits for, in mail. */
export const RELEASE_LISTS: Record<ReleaseList, string> = {
  launch: "Kuvo",
  windows: "Kuvo for Windows",
  linux: "Kuvo for Linux",
};

export function parseReleaseList(value: unknown): ReleaseList | null {
  return typeof value === "string" && Object.hasOwn(RELEASE_LISTS, value) ? (value as ReleaseList) : null;
}

/** Adds `email` to `list`: true if it wasn't on it. Nothing changes if it's on already. */
export function joinReleaseList(deps: Deps, email: string, list: ReleaseList): boolean {
  return deps.db.run("INSERT INTO release_lists (email, list, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email, list) DO NOTHING", email, list, deps.clock.now()) > 0;
}

// Answers. Right after joining the launch list on the website, the page asks two optional things:
// which system the person uses, and whether sandboxes interest them too. Every website join to a
// release list hands the page an answer token, alike whether or not the address was new; only a
// join that added the address to the launch list keeps its hash. So a token for an address that
// was on the list already saves nothing, and joining with someone else's address can't change
// their answers.

export type AnswerSystem = "mac" | "windows" | "linux";

/** How long a join's answer token works: the page asks right away. */
export const ANSWER_TOKEN_MS = 24 * 60 * 60_000;

export function parseAnswerSystem(value: unknown): AnswerSystem | null {
  return value === "mac" || value === "windows" || value === "linux" ? value : null;
}

/** A website join's answer token. `keep`: the join added the address to the launch list, so the token may save answers. */
export function answerToken(deps: Deps, email: string, keep: boolean): string {
  const token = randomToken("wla");
  if (keep) {
    const now = deps.clock.now();
    deps.db.run(
      `INSERT INTO waitlist_answers (email, token_hash, token_expires_at, created_at) VALUES (?1, ?2, ?3, ?4)
       ON CONFLICT (email) DO UPDATE SET token_hash = excluded.token_hash, token_expires_at = excluded.token_expires_at`,
      email,
      sha256Hex(token),
      now + ANSWER_TOKEN_MS,
      now,
    );
  }
  return token;
}

export interface Answers {
  /** null: taken back. */
  system?: AnswerSystem | null;
  sandboxes?: boolean;
}

/**
 * Saves what `token`'s join was asked afterwards; only the answers given change. A token that
 * saves nothing (unknown, run out, or from a join that didn't add the address) is no error: the
 * page can't tell, so it can't learn whether an address was on the list.
 */
export function saveAnswers(deps: Deps, token: string, answers: Answers): void {
  const now = deps.clock.now();
  const row = deps.db.get<{ email: string }>("SELECT email FROM waitlist_answers WHERE token_hash = ?1 AND token_expires_at > ?2", sha256Hex(token), now);
  if (!row) return;
  deps.db.transaction(() => {
    if (answers.system !== undefined) deps.db.run("UPDATE waitlist_answers SET system = ?1, answered_at = ?2 WHERE email = ?3", answers.system, now, row.email);
    if (answers.sandboxes !== undefined)
      deps.db.run("UPDATE waitlist_answers SET sandboxes = ?1, answered_at = ?2 WHERE email = ?3", answers.sandboxes ? 1 : 0, now, row.email);
  });
}

/** Clears answer tokens that ran out; the answers stay. */
export function pruneAnswerTokens(deps: Deps): void {
  deps.db.run("UPDATE waitlist_answers SET token_hash = NULL, token_expires_at = NULL WHERE token_expires_at <= ?1", deps.clock.now());
}

export interface AnswerCounts {
  system: Record<AnswerSystem, number>;
  sandboxes: number;
}

export function answerCounts(deps: Deps): AnswerCounts {
  const counts: AnswerCounts = { system: { mac: 0, windows: 0, linux: 0 }, sandboxes: 0 };
  for (const row of deps.db.all<{ system: AnswerSystem; n: number }>("SELECT system, COUNT(*) AS n FROM waitlist_answers WHERE system IS NOT NULL GROUP BY system"))
    counts.system[row.system] = row.n;
  counts.sandboxes = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM waitlist_answers WHERE sandboxes = 1")?.n ?? 0;
  return counts;
}

export type ReleaseListCounts = Record<ReleaseList, number>;

export function releaseListCounts(deps: Deps): ReleaseListCounts {
  const counts = Object.fromEntries(Object.keys(RELEASE_LISTS).map((list) => [list, 0])) as ReleaseListCounts;
  for (const row of deps.db.all<{ list: ReleaseList; n: number }>("SELECT list, COUNT(*) AS n FROM release_lists GROUP BY list"))
    counts[row.list] = row.n;
  return counts;
}

// Unsubscribing. A link's token names one address and one list, signed with the server secret, so
// nothing about it is stored and it keeps working for as long as that secret does. It takes the
// address off every release list: they share one mail, so nothing on another could still be to come,
// and a mail scanner opening the link after delivery takes off nothing either.

/** The token in an unsubscribe link: `<list:email, base64url>.<its HMAC, base64url>`. */
export function unsubscribeToken(deps: Deps, email: string, list: ReleaseList): string {
  const named = `${list}:${email}`;
  return `${Buffer.from(named).toString("base64url")}.${signature(deps, named)}`;
}

function signature(deps: Deps, named: string): string {
  return Buffer.from(deps.hasher.hmac("unsubscribe", named), "hex").toString("base64url");
}

/** The link in a list's mail, on this service: opening it (GET) or posting to it (RFC 8058) unsubscribes. */
export function unsubscribeLink(deps: Deps, email: string, list: ReleaseList): string {
  const link = new URL("/v1/unsubscribe", deps.config.publicBaseUrl);
  link.searchParams.set("token", unsubscribeToken(deps, email, list));
  return link.toString();
}

/** What a token names, if its signature checks out. */
export function readUnsubscribeToken(deps: Deps, token: string): { email: string; list: ReleaseList } | null {
  const [encoded, signed, extra] = token.split(".");
  if (!encoded || !signed || extra !== undefined) return null;
  const named = Buffer.from(encoded, "base64url").toString();
  if (!secretsEqual(signed, signature(deps, named))) return null;
  const colon = named.indexOf(":");
  const list = parseReleaseList(named.slice(0, colon));
  const email = named.slice(colon + 1);
  return list && email ? { email, list } : null;
}

/** Takes the address a token names off the release lists: the list it names, or null for a token that isn't ours. A good token works again (nothing to take off). */
export function unsubscribe(deps: Deps, token: string): ReleaseList | null {
  const named = readUnsubscribeToken(deps, token);
  if (!named) return null;
  deps.db.transaction(() => {
    deps.db.run("DELETE FROM release_lists WHERE email = ?1", named.email);
    deps.db.run("DELETE FROM waitlist_answers WHERE email = ?1", named.email);
    deps.db.run("DELETE FROM release_mail WHERE email = ?1 AND outcome IS NULL", named.email);
    deps.db.run(`UPDATE release_mail SET ${NAMELESS} WHERE email = ?1`, named.email);
  });
  return named.list;
}

/** What's left of someone's mail once their address goes: that it was sent, for the counts. */
const NAMELESS = "email = 'gone_' || hex(randomblob(16))";

/** The privacy page's promise: sign-ups' addresses are kept at most 12 months after launch, the day the mail was first sent. */
export const KEEP_RELEASE_LISTS_MS = 365 * DAY;

/** Deletes every address on the release lists, and what came with it, once those 12 months are over. */
export function eraseReleaseLists(deps: Deps): void {
  if (!deps.db.get("SELECT 1 FROM release_run WHERE started_at <= ?1", deps.clock.now() - KEEP_RELEASE_LISTS_MS)) return;
  deps.db.transaction(() => {
    deps.db.run("DELETE FROM release_lists");
    deps.db.run("DELETE FROM waitlist_answers");
    deps.db.run("DELETE FROM release_mail WHERE outcome IS NULL");
    deps.db.run(`UPDATE release_mail SET ${NAMELESS} WHERE email LIKE '%@%'`);
  });
}
