// Release lists: people who asked for one mail when Kuvo (launch), or its Windows or Linux app, is
// out. Apart from the sandbox waitlist (waitlist.ts): no plan, no place in line, and never mailed
// when room opens. Single opt-in: a sign-up counts at once and nothing is mailed for it; the one
// mail each list gets carries a link (and List-Unsubscribe headers) that takes the address off.

import { secretsEqual } from "./crypto.ts";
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

/** Adds `email` to `list`. Nothing changes, and nothing is said, if it's on already. */
export function joinReleaseList(deps: Deps, email: string, list: ReleaseList): void {
  deps.db.run("INSERT INTO release_lists (email, list, created_at) VALUES (?1, ?2, ?3) ON CONFLICT (email, list) DO NOTHING", email, list, deps.clock.now());
}

export type ReleaseListCounts = Record<ReleaseList, number>;

export function releaseListCounts(deps: Deps): ReleaseListCounts {
  const counts = Object.fromEntries(Object.keys(RELEASE_LISTS).map((list) => [list, 0])) as ReleaseListCounts;
  for (const row of deps.db.all<{ list: ReleaseList; n: number }>("SELECT list, COUNT(*) AS n FROM release_lists GROUP BY list"))
    counts[row.list] = row.n;
  return counts;
}

// Unsubscribing. A link's token names one address and one list, signed with the server secret, so
// nothing about it is stored and it keeps working for as long as that secret does. It only ever
// takes that address off that list: each list gets one mail, so a mail scanner opening the link
// after delivery takes off nothing that was still to come.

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

/** Takes the address a token names off its list: that list, or null for a token that isn't ours. A good token works again (nothing to take off). */
export function unsubscribe(deps: Deps, token: string): ReleaseList | null {
  const named = readUnsubscribeToken(deps, token);
  if (!named) return null;
  deps.db.run("DELETE FROM release_lists WHERE email = ?1 AND list = ?2", named.email, named.list);
  return named.list;
}
