// Spikes, by the lead's rules of 11-28:
// - Only real checkouts count (one created at Creem), never sign-ins.
// - Many accounts keeping spots from one network in a day and not paying flag that network and
//   those accounts: for a day their checkouts keep no spot (sales.ts). They can all still buy: a
//   network can be an office or a mobile carrier.
// - A rush overall (new accounts checking out, or checkouts an hour) only alerts the admin: a
//   sandbox exists only after Creem confirms a payment, and capacity caps how many there can be.
// - Disputes are the real signal: enough of them in 24 hours pause new sales.

import { DAY, HOUR, iso } from "./clock.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { adminAlertMail } from "./mail.ts";
import { openPause } from "./pauses.ts";

/**
 * `provider_scope`: a provider refuses a key, or it may not make a call the service uses; `provider_paused`: a
 * provider was paused automatically (both pauses.ts); `refund_failed`: a refund for a rental that
 * couldn't be made failed or is slow (refunds.ts).
 */
export type AlertKind = "volume_spike" | "disputes" | "provider_scope" | "provider_paused" | "refund_failed";

export interface FlagView {
  id: string;
  subjectKind: "ip" | "account";
  /** An account id, or the first characters of an IP's HMAC (IPs themselves aren't kept). */
  subject: string;
  reason: string;
  createdAt: string;
  expiresAt: string;
}

export interface AlertView {
  kind: AlertKind;
  summary: string;
  seenAt: string;
}

const FLAG_LIFETIME_MS = DAY;

/** Alerts that are open in this process and the summary last logged, so a minute check logs nothing new. */
const logged = new WeakMap<Deps, Map<AlertKind, string>>();

/** Logs an alert line when it opens or its message changes; the same alert again is silent. */
function logAlert(deps: Deps, kind: AlertKind, summary: string): void {
  let open = logged.get(deps);
  if (!open) logged.set(deps, open = new Map());
  if (open.get(kind) === summary) return;
  open.set(kind, summary);
  console.warn(`alert (${kind}): ${summary}`);
}

/** The alert's cause has passed: logs that once, so it logs again if it re-opens. */
export function clearAlert(deps: Deps, kind: AlertKind): void {
  if (logged.get(deps)?.delete(kind)) console.warn(`alert (${kind}): cleared`);
}

/**
 * Notes the alert and mails the admin, at most once an hour (`every`) while it goes on. It is
 * logged when it opens or changes, not on every check. Not `mailed`: only noted, and the next one
 * that is mailed goes out at once.
 */
export async function raiseAlert(deps: Deps, kind: AlertKind, summary: string, text: string, every = HOUR, causes: string[] = [], mailed = true): Promise<void> {
  const now = deps.clock.now();
  const due = deps.db.get<{ kind: string }>(
    `INSERT INTO alerts (kind, summary, seen_at) VALUES (?1, ?2, ?3)
     ON CONFLICT (kind) DO UPDATE SET summary = excluded.summary, seen_at = excluded.seen_at
     RETURNING CASE WHEN mailed_at IS NULL OR mailed_at <= ?3 - ?4 THEN kind END AS kind`,
    kind,
    summary,
    now,
    every,
  )?.kind;
  logAlert(deps, kind, summary);
  if (!mailed) return;
  // The overview shows the latest alert of each kind. Provider mail limits
  // apply separately to each cause, including several in one startup report.
  const rule = `alert_${kind}`;
  const subjects = [...new Set(causes)].map(cause => deps.hasher.hmac("rate", `${rule}:${cause}`));
  if (subjects.length ? subjects.every(subject => deps.db.get(
    "SELECT 1 FROM rate_counters WHERE rule = ? AND subject = ? AND window_start > ?", rule, subject, now - every,
  )) : !due) return;
  const to = deps.config.adminEmail;
  if (!to) return;
  deps.db.run("UPDATE alerts SET mailed_at = ?2 WHERE kind = ?1", kind, now);
  for (const subject of subjects) {
    deps.db.run("INSERT OR IGNORE INTO rate_counters (rule, subject, window_start, count) VALUES (?, ?, ?, 1)", rule, subject, now);
  }
  try {
    await deps.mailer.send(adminAlertMail(to, summary, text));
  } catch (error) {
    deps.db.run("UPDATE alerts SET mailed_at = NULL WHERE kind = ?1 AND mailed_at = ?2", kind, now);
    for (const subject of subjects) {
      deps.db.run("DELETE FROM rate_counters WHERE rule = ? AND subject = ? AND window_start = ?", rule, subject, now);
    }
    console.error("alert mail failed", error);
  }
}

/** Alerts seen in the last hour, for the admin overview. */
export function activeAlerts(deps: Deps): AlertView[] {
  return deps.db
    .all<{ kind: AlertKind; summary: string; seen_at: number }>(
      "SELECT kind, summary, seen_at FROM alerts WHERE seen_at > ?1 ORDER BY seen_at DESC",
      deps.clock.now() - HOUR,
    )
    .map((r) => ({ kind: r.kind, summary: r.summary, seenAt: iso(r.seen_at) }));
}

function flag(deps: Deps, subjectKind: "ip" | "account", subject: string, reason: string): void {
  const now = deps.clock.now();
  deps.db.run(
    `INSERT INTO flags (id, subject_kind, subject, reason, created_at, expires_at)
     SELECT ?1, ?2, ?3, ?4, ?5, ?6
     WHERE NOT EXISTS (SELECT 1 FROM flags WHERE subject_kind = ?2 AND subject = ?3 AND ended_at IS NULL AND expires_at > ?5)`,
    randomId("flg"),
    subjectKind,
    subject,
    reason,
    now,
    now + FLAG_LIFETIME_MS,
  );
}

/** After a checkout was created at Creem: the network limit, then the overall rush. */
export async function afterCheckout(deps: Deps, ipHash: string): Promise<void> {
  const now = deps.clock.now();
  const { accountsPerIpPerDay, newAccountsPerHour, checkoutsPerHour } = deps.config.thresholds;

  const fromIp = deps.db
    .all<{ account_id: string }>(
      `SELECT DISTINCT c.account_id FROM checkouts c JOIN holds h ON h.id = c.hold_id
       WHERE c.ip_hash = ?1 AND c.created_at > ?2 AND h.state <> 'sold' AND h.expires_at > h.created_at`,
      ipHash,
      now - DAY,
    )
    .map((r) => r.account_id);
  if (fromIp.length >= accountsPerIpPerDay) {
    const reason = `${fromIp.length} accounts reserved from one network in a day without paying`;
    deps.db.transaction(() => {
      flag(deps, "ip", ipHash, reason);
      for (const account of fromIp) flag(deps, "account", account, reason);
    });
  }

  const hourAgo = now - HOUR;
  const checkouts = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM checkouts WHERE created_at > ?1 AND grant_id IS NULL", hourAgo)?.n ?? 0;
  const newAccounts =
    deps.db.get<{ n: number }>(
      `SELECT COUNT(DISTINCT c.account_id) AS n FROM checkouts c JOIN accounts a ON a.id = c.account_id
       WHERE c.created_at > ?1 AND a.created_at > ?1 AND c.grant_id IS NULL`,
      hourAgo,
    )?.n ?? 0;
  if (checkouts <= checkoutsPerHour && newAccounts <= newAccountsPerHour) return;

  const topIps = deps.db.all<{ ip_hash: string; n: number }>(
    `SELECT ip_hash, COUNT(*) AS n FROM checkouts WHERE created_at > ?1 AND grant_id IS NULL GROUP BY ip_hash ORDER BY n DESC LIMIT 5`,
    hourAgo,
  );
  const topAccounts = deps.db.all<{ id: string; email: string; n: number }>(
    `SELECT a.id, a.email, COUNT(*) AS n FROM checkouts c JOIN accounts a ON a.id = c.account_id
     WHERE c.created_at > ?1 AND c.grant_id IS NULL GROUP BY a.id ORDER BY n DESC LIMIT 5`,
    hourAgo,
  );
  const summary = `${checkouts} checkouts and ${newAccounts} new accounts checking out in the last hour`;
  const text = [
    `${summary} (alert above ${checkoutsPerHour} checkouts or ${newAccountsPerHour} new accounts an hour).`,
    "Nothing was paused: use the admin pause if this looks wrong.",
    "",
    "Top networks (hashed)",
    ...topIps.map((r) => `  ${r.ip_hash.slice(0, 12)}  ${r.n} checkouts`),
    "",
    "Top accounts:",
    ...topAccounts.map((r) => `  ${r.id} ${r.email}  ${r.n} checkouts`),
    "",
  ].join("\n");
  await raiseAlert(deps, "volume_spike", summary, text);
}

/** After a dispute was recorded: enough in 24 hours pause new sales. */
export async function afterDispute(deps: Deps): Promise<void> {
  const { disputesPerDay } = deps.config.thresholds;
  const lastDay = deps.db.get<{ n: number }>("SELECT COUNT(*) AS n FROM disputes WHERE created_at > ?1", deps.clock.now() - DAY)?.n ?? 0;
  if (lastDay < disputesPerDay) return;
  const summary = `${lastDay} disputes in 24 hours`;
  openPause(deps, "disputes", summary);
  await raiseAlert(deps, "disputes", summary, `${summary}: new sales are paused. Each disputed account is blocked from buying.\nEnd the pause on the admin page once it's understood.\n`);
}

export function listFlags(deps: Deps): FlagView[] {
  return deps.db
    .all<{ id: string; subject_kind: "ip" | "account"; subject: string; reason: string; created_at: number; expires_at: number }>(
      `SELECT id, subject_kind, subject, reason, created_at, expires_at FROM flags
       WHERE ended_at IS NULL AND expires_at > ?1 ORDER BY created_at DESC LIMIT 100`,
      deps.clock.now(),
    )
    .map((r) => ({
      id: r.id,
      subjectKind: r.subject_kind,
      subject: r.subject_kind === "ip" ? r.subject.slice(0, 12) : r.subject,
      reason: r.reason,
      createdAt: iso(r.created_at),
      expiresAt: iso(r.expires_at),
    }));
}

/** The admin clears a flag before its day is up. */
export function endFlag(deps: Deps, flagId: string): void {
  const now = deps.clock.now();
  if (deps.db.run("UPDATE flags SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL AND expires_at > ?1", now, flagId) > 0) return;
  throw new ApiError(deps.db.get("SELECT 1 FROM flags WHERE id = ?1", flagId) ? "flag_ended" : "not_found");
}

/** Flags past their day are deleted a day later; checkouts and holds keep a network digest for one day. */
export function pruneSpikeData(deps: Deps): void {
  const dayAgo = deps.clock.now() - DAY;
  deps.db.run("DELETE FROM flags WHERE expires_at < ?1", dayAgo);
  deps.db.run("UPDATE checkouts SET ip_hash = '' WHERE created_at < ?1 AND ip_hash <> ''", dayAgo);
  deps.db.run("UPDATE holds SET ip_hash = NULL WHERE created_at < ?1 AND ip_hash IS NOT NULL", dayAgo);
}
