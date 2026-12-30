// Pauses stop all new sales while any is open, so they're kept for what threatens every sale: the
// admin's switch and a run of disputes. A provider's own trouble (its alarms, or the admin's switch
// for that provider) pauses only that provider: new rentals go to another, and sales pause only
// when none is left; paid sandboxes failing for two accounts in a day pause every provider
// (checkFailureRun). Only the admin ends either. Spikes from one place don't pause anything: they
// flag that place (spikes.ts).

import { DAY, HOUR, iso, isoOrNull } from "./clock.ts";
import { randomId } from "./crypto.ts";
import type { Deps } from "./deps.ts";
import { ApiError } from "./errors.ts";
import { adminAlertMail } from "./mail.ts";
import { post } from "./outbox.ts";
import { salesAudience } from "./owner-settings.ts";
import type { KeyAlarm, ProviderAlarm, ProviderPauseKind } from "./providers.ts";
import { clearAlert, raiseAlert } from "./spikes.ts";
import { notifyWaitlist } from "./waitlist.ts";

export type PauseKind = "admin" | "disputes";

// Older schemas allow machine alarms in pauses too. Only global reasons
// stop a licence. It needs no capacity, provider or machine funds.
const GLOBAL_PAUSE = "kind IN ('admin','disputes')";
export function licencePaused(deps: Deps): boolean {
  return !!deps.db.get(`SELECT 1 FROM pauses WHERE ended_at IS NULL AND ${GLOBAL_PAUSE}`);
}

export interface PauseView {
  id: string;
  kind: PauseKind;
  reason: string;
  startedAt: string;
  endedAt: string | null;
}

export interface ProviderPauseView {
  id: string;
  provider: string;
  kind: ProviderPauseKind;
  reason: string;
  startedAt: string;
  endedAt: string | null;
}

/** Opens a pause. An automatic kind that is already open isn't opened twice; true if this opened one. */
export function openPause(deps: Deps, kind: PauseKind, reason: string): boolean {
  const opened =
    deps.db.run(
      "INSERT OR IGNORE INTO pauses (id, kind, reason, started_at) VALUES (?1, ?2, ?3, ?4)",
      randomId("pau"),
      kind,
      reason,
      deps.clock.now(),
    ) > 0;
  if (opened && kind !== "admin") console.warn(`sales paused automatically (${kind}): ${reason}`);
  return opened;
}

/**
 * Pauses one provider. An automatic kind already open for it isn't opened twice; true if this
 * opened one. With a `cause`, it ends by itself once a check no longer raises it (checkProviderAlarms).
 */
export function openProviderPause(deps: Deps, provider: string, kind: ProviderPauseKind, reason: string, cause: string | null = null): boolean {
  // A persistent refusal takes precedence over a self-ending pause of
  // the same kind. The next limits check must not clear the refusal.
  if (kind !== "admin" && cause === null && deps.db.run(
    `UPDATE provider_pauses SET cause = NULL, reason = ?, started_at = ?
     WHERE provider = ? AND kind = ? AND ended_at IS NULL AND cause IS NOT NULL`,
    reason, deps.clock.now(), provider, kind,
  )) return true;
  const opened =
    deps.db.run(
      "INSERT OR IGNORE INTO provider_pauses (id, provider, kind, reason, started_at, cause) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
      randomId("pau"),
      provider,
      kind,
      reason,
      deps.clock.now(),
      cause,
    ) > 0;
  if (opened && kind !== "admin") console.warn(`provider ${provider} paused automatically (${kind}): ${reason}`);
  return opened;
}

/**
 * Pauses one provider automatically, and tells the admin when this opened the pause: what it says,
 * and how it ends. One that ends by itself (a `cause`) is mailed at most hourly, as it may come and
 * go; one only the admin ends, every time it opens.
 */
export async function pauseProvider(deps: Deps, provider: string, kind: Exclude<ProviderPauseKind, "admin">, reason: string, cause: string | null = null): Promise<boolean> {
  const opened = openProviderPause(deps, provider, kind, reason, cause);
  // A failed mail must not silence a persistent outage. Recheck the
  // cooldown while this exact cause remains open.
  if (!opened && (!cause || !deps.db.get(
    "SELECT 1 FROM provider_pauses WHERE provider = ? AND kind = ? AND cause = ? AND ended_at IS NULL",
    provider, kind, cause,
  ))) return false;
  const text = [`New sandboxes are no longer sold at ${provider} (${kind}): ${reason}`.replace(/\.?$/, "."),
    cause ? "It ends by itself once its cause has passed." : `Only you end it: fix the cause, then end ${provider}'s pause on the overview.`,
    "Sandboxes already sold keep running."].join("\n\n");
  raiseAlert(deps, "provider_paused", `${provider} is paused (${kind})`, text, cause ? (opened ? HOUR : DAY) : 0, cause ? [`${provider}:${kind}:${cause}`] : []);
  return opened;
}

/** Different accounts whose paid rental couldn't be made, within FAILURE_RUN_WINDOW, that pause every provider. */
export const FAILURE_RUN_ACCOUNTS = 2;
export const FAILURE_RUN_WINDOW = DAY;

/**
 * A run of failures: paid rentals that couldn't be made for FAILURE_RUN_ACCOUNTS different accounts
 * within a day (one of ours, or a provider that can't make machines, would fail every sale, each
 * refunded at a fee). Every provider is paused, so no sandbox is sold, until the admin ends it; the
 * ones already sold keep running, and the admin is mailed them, once. Counted: a rental failed for
 * good (after its own tries) that's paid (a refund owed or made), never a grant, never one still
 * being made or cancelled by its buyer. Failures from before the last such pause ended don't count
 * again, so ending it doesn't trip it again at once. True if this opened it.
 */
export async function checkFailureRun(deps: Deps): Promise<boolean> {
  const last = deps.db.get<{ open: number; ended: number | null }>(
    "SELECT COUNT(*) FILTER (WHERE ended_at IS NULL) AS open, MAX(ended_at) AS ended FROM provider_pauses WHERE kind = 'failures'")!;
  if (last.open > 0) return false;
  const since = Math.max(deps.clock.now() - FAILURE_RUN_WINDOW, last.ended ?? 0);
  const failed = deps.db.all<{ sandbox_id: string; account_id: string; provider: string; failure: string; detail: string | null; failed_at: number }>(
    `SELECT r.sandbox_id, s.account_id, r.provider, r.failure, r.failure_detail AS detail, r.failed_at FROM rentals r
     JOIN sandboxes s ON s.id = r.sandbox_id JOIN store_subscriptions b ON b.id=s.subscription_id
     WHERE r.failure IS NOT NULL AND r.refund IS NOT NULL AND r.failed_at > ?1 ORDER BY r.failed_at`, since);
  if (new Set(failed.map((f) => f.account_id)).size < FAILURE_RUN_ACCOUNTS) return false;
  const reason = `Paid sandboxes couldn't be made for ${FAILURE_RUN_ACCOUNTS} different accounts within a day. Find out why, then end this pause`;
  const paused = deps.providers.all().filter((provider) => openProviderPause(deps, provider.id, "failures", reason));
  if (!paused.length) return false;
  const to = deps.config.adminEmail;
  if (to) {
    const text = [
      `Paid sandboxes couldn't be made for ${FAILURE_RUN_ACCOUNTS} different accounts within a day, so no more are sold (${paused.map((p) => p.id).join(", ")} paused) until you end the pause on the overview. Sandboxes already sold keep running, and each one that failed is refunded by itself.`,
      ...failed.map((f) => `- ${f.sandbox_id} (account ${f.account_id}, at ${f.provider}, ${iso(f.failed_at)}): ${f.failure}${f.detail ? `: ${f.detail}` : ""}`),
      "Find out why (a provider that can't make machines, or a fault of ours), fix it, then end the pause.",
    ].join("\n\n");
    post(deps, randomId("alert"), adminAlertMail(to, "Sandbox sales are paused: a run of failures", text));
  }
  return true;
}

/** Ends a sales pause or a provider's pause, by its id. */
export async function endPause(deps: Deps, pauseId: string): Promise<void> {
  const now = deps.clock.now();
  const ended =
    deps.db.run("UPDATE pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", now, pauseId) +
    deps.db.run("UPDATE provider_pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", now, pauseId);
  if (ended === 0) {
    const exists = deps.db.get("SELECT 1 FROM pauses WHERE id = ?1 UNION ALL SELECT 1 FROM provider_pauses WHERE id = ?1", pauseId);
    throw new ApiError(exists ? "pause_ended" : "not_found");
  }
  // With the last pause gone, the people waiting may fit again.
  notifyWaitlist(deps);
}

export function listPauses(deps: Deps, limit = 50, sale: "rentals" | "licence" = "rentals"): PauseView[] {
  return deps.db
    .all<{ id: string; kind: PauseKind; reason: string; started_at: number; ended_at: number | null }>(
      `SELECT id, kind, reason, started_at, ended_at FROM pauses ${sale === "licence" ? `WHERE ${GLOBAL_PAUSE}` : ""}
       ORDER BY ended_at IS NOT NULL, started_at DESC LIMIT ?1`,
      limit,
    )
    .map((r) => ({ id: r.id, kind: r.kind, reason: r.reason, startedAt: iso(r.started_at), endedAt: isoOrNull(r.ended_at) }));
}

export function listProviderPauses(deps: Deps, limit = 50): ProviderPauseView[] {
  return deps.db
    .all<{ id: string; provider: string; kind: ProviderPauseKind; reason: string; started_at: number; ended_at: number | null }>(
      `SELECT id, provider, kind, reason, started_at, ended_at FROM provider_pauses
       ORDER BY ended_at IS NOT NULL, started_at DESC LIMIT ?1`,
      limit,
    )
    .map((r) => ({ id: r.id, provider: r.provider, kind: r.kind, reason: r.reason, startedAt: iso(r.started_at), endedAt: isoOrNull(r.ended_at) }));
}

/**
 * Every minute: each provider's alarms pause that provider, and a pause whose cause a check no
 * longer raises ends by itself. One that can't be asked is paused as unreachable (until the admin
 * ends it). A key that may not make a call the service uses alerts the admin and pauses nothing.
 */
export async function checkProviderAlarms(deps: Deps): Promise<void> {
  let scopeOpen = false;
  let unknown = false;
  for (const provider of deps.providers.all()) {
    let alarms: ProviderAlarm[];
    let asked = true;
    try { alarms = await provider.alarms(); }
    catch { alarms = [{ kind: "unreachable", reason: "Its limits could not be checked" }]; asked = false; unknown = true; }
    if (await alertScope(deps, provider.id, alarms)) scopeOpen = true;
    const pausing = alarms.flatMap((alarm) => alarm.kind === "scope" ? [] : [{ ...alarm, kind: alarm.kind }]);
    for (const alarm of pausing) await pauseProvider(deps, provider.id, alarm.kind, alarm.reason, alarm.cause ?? null);
    if (asked) await endPassed(deps, provider.id, new Set(pausing.flatMap((alarm) => alarm.cause ? [alarm.cause] : [])));
  }
  if (!scopeOpen && !unknown) clearAlert(deps, "provider_scope");
}

/**
 * At start: what each provider's key may not read that the service uses, in the log (one line
 * each) and as the admin's alert. Never turns rentals off: making machines may still work.
 */
export async function checkProviderAccess(deps: Deps): Promise<void> {
  for (const provider of deps.providers.all()) {
    let found: KeyAlarm[];
    try { found = await provider.checkAccess?.() ?? []; }
    catch { console.error(`Provider ${provider.id}: its key's access couldn't be checked at start`); continue; }
    for (const alarm of found) console.error(`Provider ${provider.id}: ${alarm.reason}`);
    await alertScope(deps, provider.id, found);
  }
}

/**
 * A key the provider refuses, or without a permission the service uses: on the overview, and the
 * admin is mailed (at most daily while it lasts). What only our checks need isn't mailed while
 * paid rentals are off and nothing runs at the provider; it is once either changes.
 */
async function alertScope(deps: Deps, provider: string, alarms: ProviderAlarm[]): Promise<boolean> {
  const scope = alarms.flatMap((alarm) => alarm.kind === "scope" ? [alarm] : []);
  if (!scope.length) return false;
  const selling = salesAudience(deps, "rentals") !== null;
  const text = [...scope.map((alarm) => `${alarm.reason}.`.replace(/\.\.$/, ".")),
    selling ? "Nothing is paused for it: sales go on." : "Nothing is paused for it. New paid rentals are off."].join("\n\n");
  const felt = scope.find((alarm) => !alarm.checksOnly);
  const mailed = felt !== undefined || selling || deps.db.get(
    "SELECT 1 FROM sandboxes s JOIN holds h ON h.id = s.hold_id WHERE s.state = 'live' AND h.provider = ?", provider) !== undefined;
  raiseAlert(deps, "provider_scope", (felt ?? scope[0]!).summary, text, DAY, scope.map(alarm => `${provider}:${alarm.cause}`), mailed);
  return true;
}

/** Ends the provider's automatic pauses whose cause its latest check no longer raises. */
async function endPassed(deps: Deps, provider: string, raised: Set<string>): Promise<void> {
  const open = deps.db.all<{ id: string; kind: string; cause: string }>(
    "SELECT id, kind, cause FROM provider_pauses WHERE provider = ?1 AND ended_at IS NULL AND cause IS NOT NULL AND kind <> 'admin'", provider);
  const passed = open.filter((pause) => !raised.has(pause.cause));
  for (const pause of passed) {
    deps.db.run("UPDATE provider_pauses SET ended_at = ?1 WHERE id = ?2 AND ended_at IS NULL", deps.clock.now(), pause.id);
    console.warn(`provider ${provider}'s pause (${pause.kind}) ended by itself: its cause (${pause.cause}) has passed`);
  }
  // With the last pause gone, the people waiting may fit again.
  if (passed.length) notifyWaitlist(deps);
}
