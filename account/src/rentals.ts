// The lifecycle broker owns provider state, never conversation contents or account credentials on guests.
import { createPrivateKey, createPublicKey, diffieHellman, randomBytes } from "node:crypto";
import { promisedMode, salesOpen, salesAudience } from "./owner-settings.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import { hmacHex, randomId, secretsEqual, sha256Hex } from "./crypto.ts";
import type { CreemStatus } from "./creem.ts";
import { rentalTerm } from "./rental-term.ts";
import type { Deps } from "./deps.ts";
import { adminAlertMail, mainComputerHeldMail, planEndedMail, rentalExportReminderMail } from "./mail.ts";
import { checkFailureRun, pauseProvider } from "./pauses.ts";
import { ApiError } from "./errors.ts";
import { post } from "./outbox.ts";
import { EXPORT_DAYS, type PlanId } from "./plans.ts";
import { EXPORT_FORMAT, LEGACY_EXPORT_FORMAT, MissingExportKey, checkExportManifest, type ExportManifest } from "./export-manifest.ts";
import { ProviderError, type ProviderRegistry, type ReleaseReason, type SandboxProvider } from "./providers.ts";
import type { Signedin } from "./sessions.ts";

/**
 * How long a create may be tried and its machine may claim the rental. A machine from the saved
 * image claims within a minute or two; the rest is for the provider: while it's down or full, the
 * same create is sent again under the same claim (waits of up to ten minutes), and once a claim runs
 * out with a create unconfirmed, a new one waits GIVE_UP more. A shorter claim would turn a short
 * outage into that hour.
 */
export const CLAIM_LIFE = 30 * MINUTE;
/** How long after a lasting refusal a rental's other provider calls are tried again, in seconds. */
const LASTING_RETRY = 600;
const LEASE = 2 * HOUR;
/**
 * How long a rented computer waits with nothing to do before it drains to sleep, sent in every
 * heartbeat reply. Null: never (its provider can't sleep). A box that doesn't read it keeps its own.
 */
export const IDLE_SLEEP_SECONDS = 3600;
/** How long an ended plan's data is kept for export, from the plan's end. */
export const EXPORT_WINDOW = EXPORT_DAYS * DAY;
const EXPORT = EXPORT_WINDOW;
/**
 * How much longer than the export window a rental is kept while its last heartbeat says it's its
 * owner's main computer, for main to move to another of their computers; then it's erased anyway.
 */
export const MAIN_HOLD = 7 * DAY;
/**
 * How long a kept rental whose plan ended while it was main runs when it's started to hand main to
 * one of its owner's computers, and how long before another such start may be asked for.
 */
export const HANDOVER_WAKE = 10 * MINUTE;
export const HANDOVER_AGAIN = 30 * MINUTE;
/**
 * How many machines in a row may fail before joining (an error, or no claim in time) before no
 * more are made for that rental. Counted per run of the service: a restart, as after its settings
 * are fixed, tries again.
 */
export const FAILED_MAKES = 3;
/**
 * How long a rental may be getting ready, from its sale (or a restart's retry), before its owner is
 * told it's taking longer than expected. From the saved image there's little to wait for: up to a
 * minute for the minute's job to make the machine, its boot, Kuvo's install from the image (nothing
 * is downloaded), then the claim, the invitation and the join, each looked for every five seconds.
 * That's two or three minutes. Past five something is in the way (a machine made again, a provider
 * that's full, a main computer that's away), and it's still being tried.
 */
export const SLOW_AFTER = 5 * MINUTE;
/** How long after its claim expires a create whose answer was lost could still show up. */
const GIVE_UP = HOUR;
const FRESH_CREATE = "create_started=0, create_body=NULL, claim_hash=NULL, claim_until=NULL";
const X25519_PRIVATE = Buffer.from("302e020100300506032b656e04220420", "hex");
const X25519_PUBLIC = Buffer.from("302a300506032b656e032100", "hex");

type Row = {
  provider: string; id: string; account_id: string; hold_id: string; plan: PlanId; state: string; ended_reason: string | null;
  subscription_id: string; period_end: number | null; sub_status: CreemStatus | null; grant_id: string | null; offered_in: string | null;
  machine_id: string | null; create_body: string | null; create_started: number; claim_hash: string | null; claim_until: number | null;
  guest_key: string | null; guest_nonce: number; joined_at: number | null; setup_id: string | null; invitation: string | null; invitation_until: number | null;
  phase: string; stopped_at: number | null; demand: number; demand_revision: number; ready_to_stop: number; heart_at: number | null;
  deadline: number | null; deadline_revision: number; deadline_wake_revision: number; refreshed: number; retry_at: number;
  ended_at: number | null; reminder_day: number; erase_requested: number; deleted_at: number | null;
  is_main: number; erase_held_at: number | null; erase_hold_mailed: number;
  handover_until: number | null; handover_asked_at: number | null;
  failure: string | null; failure_detail: string | null; failed_at: number | null; making_since: number | null;
  refund: string | null;
};
/** Why a rental couldn't be made (the `failure` column). */
type Failure = "refused" | "machine_failed";
type Body = Record<string, unknown>;
const SELECT = `SELECT s.id, s.account_id, s.hold_id, s.plan, s.state, s.ended_reason, s.subscription_id,
  CASE WHEN s.ends_at < sub.period_end THEN s.ends_at ELSE sub.period_end END AS period_end,
  CASE WHEN s.ends_at IS NOT NULL AND sub.status <> 'canceled' THEN 'scheduled_cancel' ELSE sub.status END AS sub_status, sub.grant_id, h.offered_in, r.* FROM rentals r JOIN sandboxes s ON s.id=r.sandbox_id JOIN holds h ON h.id=s.hold_id
  LEFT JOIN subscriptions sub ON sub.id=s.subscription_id`;

function integer(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) throw new ApiError("invalid_request");
  return value;
}
function string(value: unknown, max: number): string {
  if (typeof value !== "string" || !value || value.length > max) throw new ApiError("invalid_request");
  return value;
}
function publicKey(value: unknown): string {
  const key = string(value, 43);
  if (!/^[A-Za-z0-9_-]{43}$/.test(key) || Buffer.from(key, "base64url").toString("base64url") !== key) throw new ApiError("invalid_request");
  return key;
}

/**
 * `Kuvo-Main-Computer: <setupId> <computerKey>`, on any account call from the owner's own
 * computers (they hold the account's sign-in; a rented one never does): the computer holding that
 * setup's main now. A rental of that setup and account whose plan has ended (in its export window
 * or held past it) and that isn't that computer is no longer main: stopped, it can't take main
 * back, so its erase isn't held, or a hold already started ends at the next minute. It never
 * touches a live rental, even asleep or in the gap before its renewal is read back (only its own
 * signed heartbeat says whether it's main, and a resubscribe makes it live again), nor another
 * setup's. A malformed value is ignored.
 */
export function mainComputerSeen(deps: Deps, accountId: string, header: string | null): void {
  const parts = header?.split(" ");
  if (!parts || parts.length !== 2) return;
  const [setupId, computerKey] = parts as [string, string];
  if (!setupId || setupId.length > 128 || !/^[A-Za-z0-9_-]{43}$/.test(computerKey)) return;
  deps.db.run(
    `UPDATE rentals SET is_main = 0
     WHERE is_main = 1 AND deleted_at IS NULL AND setup_id = ?2 AND (guest_key IS NULL OR guest_key <> ?3)
       AND sandbox_id IN (SELECT id FROM sandboxes s WHERE s.account_id = ?1 AND s.state = 'ended')`,
    accountId, setupId, computerKey,
  );
}

export class Rentals {
  private readonly privateKey;
  readonly brokerKey: string;
  private readonly inFlight = new Map<string, Promise<void>>();
  /** Machines that failed before joining, in a row, per rental, since this service started. */
  private readonly failedMakes = new Map<string, number>();
  private readonly authenticationFailures = new Set<string>();
  private readonly inheritedClaims: Set<string>;
  private readonly drainRefusals = new Map<string, string>();
  private readonly deps: Deps;
  private readonly providers: ProviderRegistry;
  private readonly confirmEnd: (deps: Deps, id: string, subscription: string) => Promise<boolean>;
  constructor(deps: Deps, confirmEnd: Rentals["confirmEnd"]) {
    this.confirmEnd = confirmEnd;
    this.deps = deps; this.providers = deps.providers;
    // Earlier services started an export window even while a renewing subscription
    // was waiting for renewal confirmation. It was never an instruction to erase.
    deps.db.run(`UPDATE rentals SET ended_at=NULL, reminder_day=-1, erase_held_at=NULL, erase_hold_mailed=0,
        erase_requested=0, phase=CASE WHEN phase IN ('export','deleting') THEN 'sleeping' ELSE phase END
      WHERE ended_at IS NOT NULL AND deleted_at IS NULL AND sandbox_id IN
        (SELECT s.id FROM sandboxes s JOIN subscriptions sub ON sub.id=s.subscription_id
         WHERE s.state='live' AND s.ends_at IS NULL AND sub.status IN ('active','past_due','scheduled_cancel'))`);
    // Older builds counted a failed first attempt as paid. A sold hold
    // proves a previous successful checkout even if a later renewal failed.
    deps.db.run(`UPDATE subscriptions SET paid=0 WHERE kind='sandbox' AND paid=1 AND status IN ('past_due','unpaid','trialing')
      AND request_id IN (SELECT id FROM holds WHERE state<>'sold')`);
    // A stop is fenced before the request goes out. On restart its outcome is
    // uncertain. Inspect first, and retry only if the machine still reads running.
    deps.db.run("UPDATE rentals SET retry_at=? WHERE phase='stopping' AND retry_at=0 AND deleted_at IS NULL", deps.clock.now());
    // The broker URL, template or other provider settings may have changed.
    // Only creates started in this process have a reproducible request body.
    this.inheritedClaims = new Set(deps.db.all<{ claim_hash: string }>(
      `SELECT claim_hash FROM rentals WHERE create_started = 1 AND machine_id IS NULL
       AND claim_hash IS NOT NULL AND deleted_at IS NULL`).map(row => row.claim_hash));
    this.privateKey = createPrivateKey({ key: Buffer.concat([X25519_PRIVATE,
      Buffer.from(hmacHex(deps.config.rentals!.brokerSecret, "rental-broker-v1"), "hex")]), format: "der", type: "pkcs8" });
    this.brokerKey = createPublicKey(this.privateKey).export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
    // A restart (as after the provider's key or the settings are fixed) tries every rental that
    // couldn't be made again, from scratch, as it does a rental whose machines kept failing: all but
    // those being refunded or refunded (their plan has ended; fixed, the person buys again).
    const retried = deps.db.run(`UPDATE rentals SET phase='getting_ready', failure=NULL, failure_detail=NULL, failed_at=NULL,
      retry_at=0, making_since=? WHERE phase='failed' AND deleted_at IS NULL AND (refund IS NULL OR refund='manual')`, deps.clock.now());
    if (retried) console.error(`${retried} rental${retried === 1 ? "" : "s"} that couldn't be made will be tried again`);
  }
  /** The provider the rental's machine is at. One no longer set up stops its rentals' lifecycle, never moves them. */
  private provider(row: Row): SandboxProvider {
    const provider = this.providers.get(row.provider);
    if (!provider) throw new Error(`provider ${row.provider} isn't set up`);
    return provider;
  }
  /** How long a stopped disk may sit before it must be started to be kept; Infinity: forever. */
  private refreshAfter(provider: SandboxProvider): number {
    const days = provider.capabilities.stoppedRefreshDays;
    return days === null || !provider.wake ? Infinity : days * DAY;
  }
  private row(id: string): Row {
    const row = this.deps.db.get<Row>(`${SELECT} WHERE s.id=?`, id);
    if (!row) throw new ApiError("not_found");
    return row;
  }
  private own(who: Signedin, id: string): Row {
    const row = this.row(id);
    if (row.account_id !== who.accountId) throw new ApiError("not_found");
    return row;
  }
  private paid(row: Row, now = this.deps.clock.now()): boolean {
    return row.state === "live" && rentalTerm(row.sub_status, row.period_end, now) === "paid" &&
      row.erase_requested === 0 && row.deleted_at === null;
  }
  private ttl(row: Row): number {
    return Math.max(1, Math.floor(Math.min(LEASE, (row.period_end ?? 0) - this.deps.clock.now()) / 1000));
  }
  private update(id: string, sql: string, ...args: (string | number | null)[]) {
    this.deps.db.run(`UPDATE rentals SET ${sql} WHERE sandbox_id=?`, ...args, id);
  }
  private claim(row: Row): string {
    // Each create attempt has its own claim and idempotency key, even within the same moment.
    const attempt = row.create_body ? (JSON.parse(row.create_body) as { attempt?: string }).attempt : undefined;
    return hmacHex(this.deps.config.rentals!.brokerSecret, `rental-claim-v1:${row.id}:${row.claim_until}${attempt ? `:${attempt}` : ""}`);
  }
  private canStart(row: Row): boolean {
    // (With the switch off, only what was already being bought.)
    return row.grant_id !== null || salesOpen(this.deps, "rentals", row.account_id) || (row.offered_in !== null && row.offered_in === promisedMode(this.deps));
  }
  private syncRows() {
    const audience = salesAudience(this.deps, "rentals");
    this.deps.db.run(`INSERT OR IGNORE INTO rentals(sandbox_id,setup_id,provider,making_since) SELECT s.id,h.rental_setup,COALESCE(h.provider,?1),?2
      FROM sandboxes s JOIN holds h ON h.id=s.hold_id WHERE s.subscription_id IS NOT NULL
        AND (h.grant_id IS NOT NULL OR ?3 = 'all' OR s.account_id = ?3 OR h.offered_in = ?4)`,
      this.providers.all()[0]!.id, this.deps.clock.now(), audience, promisedMode(this.deps));
  }
  view(who: Signedin, id: string) {
    this.syncRows();
    const row = this.own(who, id);
    // holdId: the setup's main enrolls only the rentals it took the hold for itself.
    return { phase: row.phase, computerKey: row.guest_key, setupId: row.setup_id, holdId: row.hold_id, brokerKey: this.brokerKey,
      invitationUntil: row.invitation_until, joined: row.joined_at !== null,
      paid: this.paid(row), revoke: row.erase_requested === 1 || row.deleted_at !== null,
      exportUntil: row.ended_at === null ? null : row.ended_at + EXPORT };
  }
  bind(who: Signedin, id: string, body: Body) {
    this.syncRows();
    const row = this.own(who, id);
    if (!this.paid(row)) throw new ApiError("subscription_ended");
    const setup = string(body.setupId, 128);
    if (row.setup_id !== null && row.setup_id !== setup) throw new ApiError("invalid_request");
    if (body.invitation !== undefined) {
      if (row.joined_at !== null || !row.guest_key || body.computerKey !== row.guest_key) throw new ApiError("invalid_request");
      const invitation = string(body.invitation, 64_000);
      const until = body.invitationUntil === undefined ? this.deps.clock.now() + 10 * MINUTE : integer(body.invitationUntil);
      if (until <= this.deps.clock.now() || until > this.deps.clock.now() + 30 * MINUTE) throw new ApiError("invalid_request");
      this.update(id, "setup_id=?, invitation=?, invitation_until=?", setup, invitation, until);
    } else this.update(id, "setup_id=?", setup);
    return this.view(who, id);
  }
  register(id: string, body: Body) {
    const row = this.row(id);
    const now = this.deps.clock.now();
    const key = publicKey(body.computerKey);
    if (row.guest_key === null && !this.canStart(row)) throw new ApiError("sales_paused");
    if (!row.setup_id || !this.paid(row) || row.claim_until === null || row.claim_until <= now || !row.claim_hash ||
        !secretsEqual(sha256Hex(string(body.claim, 128)), row.claim_hash)) throw new ApiError("signed_out");
    // Check the public key is usable before consuming the single-use claim.
    this.shared(key);
    if (row.guest_key !== null && row.guest_key !== key) throw new ApiError("signed_out");
    // A lost reply may be retried by the same key; it cannot bind a second identity.
    if (row.guest_key === null) {
      if (this.deps.db.get("SELECT 1 FROM rentals WHERE guest_key=?", key)) throw new ApiError("signed_out");
      this.update(id, "guest_key=?", key);
    }
    return { brokerKey: this.brokerKey };
  }
  // A main that has observed this key in the accepted roster confirms membership.
  // The guest's own heartbeat cannot claim to be a member on its own.
  confirm(who: Signedin, id: string, body: Body) {
    const row = this.own(who, id);
    if (!this.paid(row) || !row.setup_id || !row.guest_key ||
        body.setupId !== row.setup_id || body.computerKey !== row.guest_key) throw new ApiError("invalid_request");
    if (row.joined_at !== null) return this.view(who, id);
    if (!row.invitation) throw new ApiError("invalid_request");
    this.update(id, "joined_at=?, invitation=NULL, invitation_until=NULL, phase='ready'", this.deps.clock.now());
    this.failedMakes.delete(id);
    return this.view(who, id);
  }
  private shared(key: string): string {
    try {
      const publicKey = createPublicKey({ key: Buffer.concat([X25519_PUBLIC, Buffer.from(key, "base64url")]), format: "der", type: "spki" });
      return diffieHellman({ privateKey: this.privateKey, publicKey }).toString("hex");
    } catch { throw new ApiError("invalid_request"); }
  }
  // A drained guest retries every five seconds. Log only transitions on authenticated
  // heartbeats, using fixed reasons and never the payload or its proof.
  private logDrainRefusal(id: string, reason: string | null) {
    if (reason === null) {
      if (this.drainRefusals.delete(id)) console.error(`Rental ${id} drained heartbeat refusal cleared`);
    } else if (this.drainRefusals.get(id) !== reason) {
      this.drainRefusals.set(id, reason);
      console.error(`Rental ${id} refused drained heartbeat (${reason})`);
    }
  }
  // The guest proves possession of its existing computer identity, not a persistent service token.
  // One monotonically increasing nonce per identity, persisted before accepting an operation.
  heartbeat(id: string, body: Body) {
    const row = this.row(id);
    if (!row.guest_key || row.deleted_at !== null) throw new ApiError("signed_out");
    const nonce = integer(body.nonce);
    const revision = integer(body.revision);
    const deadline = body.deadline === null ? null : integer(body.deadline);
    if (typeof body.drained !== "boolean" || typeof body.joined !== "boolean") throw new ApiError("invalid_request");
    const at = integer(body.at);
    const demandRevision = integer(body.demandRevision);
    // Whether it's its owner's main computer: a newer box says so and signs it last; an older one
    // sends neither, and what was known stays.
    const isMain = body.isMain;
    if (isMain !== undefined && typeof isMain !== "boolean") throw new ApiError("invalid_request");
    const signed: unknown[] = ["rental-heartbeat-v1", id, nonce, at, revision, deadline, body.drained, body.joined, demandRevision];
    if (isMain !== undefined) signed.push(isMain);
    const payload = JSON.stringify(signed);
    if (nonce <= row.guest_nonce || !secretsEqual(hmacHex(this.shared(row.guest_key), payload), string(body.proof, 128))) throw new ApiError("signed_out");
    const now = this.deps.clock.now();
    const paid = this.paid(row, now);
    // Older deadline revisions cannot undo a cancellation or reintroduce stale work.
    if (revision === row.deadline_revision && deadline !== row.deadline) {
      if (body.drained) this.logDrainRefusal(id, "deadline changed without a new revision");
      throw new ApiError("invalid_request");
    }
    const current = revision >= row.deadline_revision;
    const due = current ? deadline : row.deadline;
    // A new demand may arrive while a provider stop is still in progress. Its generation
    // alone does not authorize work; only an observed running provider after resume does.
    // A heartbeat proves it's running, so one woken for work may work while its provider still
    // reads it as resuming (a provider's resume may answer before the machine reads ready).
    const mayWork = paid && (["getting_ready","ready","starting"].includes(row.phase) || row.phase === "resuming" && row.demand === 1);
    const joined = body.joined && row.joined_at !== null && mayWork;
    const ackDemand = demandRevision === row.demand_revision && joined && !body.drained;
    const refusal = !mayWork ? "work not authorized"
      : !joined ? "membership unconfirmed"
      : row.demand ? "demand pending"
      : demandRevision !== row.demand_revision ? "demand revision mismatch"
      : !current ? "stale deadline revision"
      : Math.abs(now - at) > 30_000 ? "clock skew"
      : due !== null && due <= now + 2 * MINUTE ? "deadline due soon"
      : null;
    this.logDrainRefusal(id, body.drained ? refusal : null);
    const drained = body.drained && refusal === null;
    // A guest has already closed its work gate before asking to sleep. If we
    // decline a current drain, reopen it through the ordinary wake fence. Never
    // do this across an outstanding stop or for a retention-only boot.
    const reopen = body.drained && !drained && joined && demandRevision === row.demand_revision;
    const generation = row.demand_revision + Number(reopen);
    this.update(id, `guest_nonce=?, heart_at=?, ready_to_stop=?, deadline=?, deadline_revision=?, demand_revision=?,
      demand=CASE WHEN ? THEN 0 ELSE demand END, refreshed=CASE WHEN ? THEN 0 ELSE refreshed END,
      phase=CASE WHEN ? THEN 'ready' ELSE phase END, is_main=COALESCE(?, is_main),
      handover_until=CASE WHEN ? = 0 THEN NULL ELSE handover_until END`,
    nonce, now, Number(drained), due, Math.max(revision, row.deadline_revision), generation, Number(ackDemand), Number(ackDemand), Number(joined),
    isMain === undefined ? null : Number(isMain), isMain === undefined ? null : Number(isMain));
    const idleSleepSeconds = this.providers.get(row.provider)?.capabilities.sleep === false ? null : IDLE_SLEEP_SECONDS;
    // When a paid plan won't renew (a scheduled cancel), when it ends, so that a sandbox that's
    // its owner's main computer hands main back while it still runs (null otherwise).
    const endsAt = paid && row.sub_status === "scheduled_cancel" ? row.period_end : null;
    return { paid, mayWork, paidUntil: paid ? row.period_end : null, endsAt, serverAt: now, idleSleepSeconds,
      demandRevision: generation, revision: Math.max(revision, row.deadline_revision), invitation: paid && row.setup_id && (row.invitation_until ?? 0) > now ? row.invitation : null, setupId: row.setup_id };
  }
  /** The ended rental's export, checked whole, in the format the buyer understands. */
  async exportManifest(who: Signedin, id: string, format: string | null): Promise<ExportManifest> {
    const eligible = (row: Row) => !this.paid(row) && row.ended_at !== null &&
      this.deps.clock.now() < row.ended_at + EXPORT && row.ended_reason !== "chargeback" && !row.erase_requested && row.deleted_at === null;
    const row = this.own(who, id);
    if (format !== EXPORT_FORMAT && format !== LEGACY_EXPORT_FORMAT) throw new ApiError("invalid_request");
    if (!eligible(row) || row.machine_id === null) throw new ApiError("subscription_ended");
    const provider = this.provider(row);
    if (!provider.capabilities.export || !provider.exportManifest) throw new ApiError("subscription_ended");
    if ((await provider.inspect(row.machine_id)).state !== "stopped") throw new ApiError("rental_not_stopped");
    let manifest: ExportManifest;
    try { manifest = checkExportManifest(await provider.exportManifest(row.machine_id)); }
    catch (error) {
      if (error instanceof MissingExportKey) throw new ApiError("export_key_missing");
      throw error;
    }
    const current = this.own(who, id);
    if (!eligible(current) || current.machine_id !== row.machine_id) throw new ApiError("subscription_ended");
    if (manifest.entries.some(entry => entry.seal)) {
      if (format === LEGACY_EXPORT_FORMAT) throw new ApiError("export_update_required");
      // Only the buying setup's current account holder can receive opening keys.
      // Check after the provider calls, in case the holder changed or signed out.
      if (!this.deps.db.get(`SELECT 1 FROM sessions WHERE id=? AND account_id=? AND setup_id=?
          AND holder IS NOT NULL AND revoked_at IS NULL`, who.sessionId, who.accountId, current.setup_id)) throw new ApiError("export_not_holder");
    }
    if (format === LEGACY_EXPORT_FORMAT) return { format, entries: manifest.entries.map(({name, size, chunks}) => ({name, size, chunks})) };
    return { ...manifest, format };
  }
  /**
   * `handover`: asked by one of the owner's computers that can't take main back from this rental,
   * which took it while that computer was away. Once its plan has ended it's started only for that,
   * while it's still kept and its last heartbeat said it's main: one start at a time, at most one
   * every HANDOVER_AGAIN, each lasting HANDOVER_WAKE (it's stopped as soon as it says it's main no
   * more). Nothing else changes: no work, no resubscribe, and export waits for it to stop again.
   */
  async wake(who: Signedin, id: string, body: Body = {}) {
    const row = this.own(who, id);
    if (this.paid(row)) return this.requestWake(id);
    const now = this.deps.clock.now();
    if (body.handover !== true || !this.mayHandOver(row, now)) throw new ApiError("subscription_ended");
    if (row.handover_until !== null && row.handover_until > now) return { accepted: true };
    if (row.handover_asked_at !== null && now < row.handover_asked_at + HANDOVER_AGAIN) throw new ApiError("rate_limited");
    this.update(id, "handover_until=?, handover_asked_at=?", now + HANDOVER_WAKE, now);
    const previous = this.inFlight.get(id);
    if (previous) void previous.then(() => this.reconcile(id));
    else void this.reconcile(id);
    return { accepted: true };
  }
  /** Ended while it was its owner's main computer, and still kept (its export window, or its erase held). */
  private mayHandOver(row: Row, now: number): boolean {
    return !this.paid(row, now) && row.is_main === 1 && row.joined_at !== null && row.machine_id !== null &&
      row.ended_at !== null && row.ended_reason !== "chargeback" && row.erase_requested === 0 && row.deleted_at === null &&
      now < row.ended_at + EXPORT + MAIN_HOLD;
  }
  wakeFromRelay(authorization: string | null, body: Body) {
    const key = authorization?.match(/^Bearer (\S+)$/)?.[1];
    if (!key || !secretsEqual(key, this.deps.config.rentals!.relayWakeSecret)) throw new ApiError("signed_out");
    const setup = string(body.setupId, 128);
    const computer = publicKey(body.computerKey);
    const row = this.deps.db.get<Row>(`${SELECT} WHERE r.setup_id=? AND r.guest_key=? AND r.joined_at IS NOT NULL`, setup, computer);
    if (!row) throw new ApiError("not_found");
    if (!this.paid(row)) throw new ApiError("subscription_ended");
    return this.requestWake(row.id);
  }
  private requestWake(id: string) {
    this.update(id, "demand=1, demand_revision=demand_revision+CASE WHEN demand=0 THEN 1 ELSE 0 END, ready_to_stop=0, refreshed=0");
    // Do not wait for the provider or a machine to come online before acknowledging demand.
    const previous = this.inFlight.get(id);
    if (previous) void previous.then(() => this.reconcile(id));
    else void this.reconcile(id);
    return { accepted: true };
  }
  /** A completed grant needs no webhook. Start just those machines after the
   * sale commits, sharing in-flight work with the minute job. */
  startGranted(hold: string) {
    this.syncRows();
    for (const row of this.deps.db.all<{ id: string }>("SELECT id FROM sandboxes WHERE hold_id=?", hold)) {
      void this.reconcile(row.id);
    }
  }
  async tick() {
    this.syncRows();
    const rows = this.deps.db.all<{ sandbox_id: string }>("SELECT sandbox_id FROM rentals WHERE deleted_at IS NULL ORDER BY heart_at DESC");
    // Bound parallel provider work; independent rentals must not hold one another's locks.
    let next = 0;
    await Promise.all(Array.from({ length: Math.min(8, rows.length) }, async () => {
      while (next < rows.length) await this.reconcile(rows[next++]!.sandbox_id);
    }));
  }
  async tickDemand() {
    const due = this.deps.db.all<{ sandbox_id: string }>(`SELECT sandbox_id FROM rentals
      WHERE deleted_at IS NULL AND demand=1 AND retry_at<=? ORDER BY last_wake_poll, sandbox_id LIMIT 32`, this.deps.clock.now());
    for (const row of due) this.update(row.sandbox_id,"last_wake_poll=?",this.deps.clock.now());
    await Promise.all(due.map(row => this.reconcile(row.sandbox_id)));
  }
  private reconcile(id: string): Promise<void> {
    const existing = this.inFlight.get(id);
    if (existing) return existing;
    const job = this.step(id).catch(async error => {
      const provided = error instanceof ProviderError ? error : null;
      const retry = provided?.lasting ? LASTING_RETRY : provided ? provided.retrySeconds : 30;
      this.update(id, "retry_at=?", this.deps.clock.now() + Math.min(600, Math.max(5, retry)) * 1000);
      // Never log provider response bodies, which may contain credentials or bootstrap material:
      // only the provider's status and error code.
      console.error(`Rental ${id} lifecycle reconciliation failed (${provided ? `${provided.call ? `${provided.call}: ` : ""}${provided.code}${provided.detail ? `: ${provided.detail}` : ""}` : "transport or state"})`);
      if (provided?.lasting) {
        const provider = this.deps.db.get<{ provider: string }>("SELECT provider FROM rentals WHERE sandbox_id=?", id)?.provider;
        if (provider) await this.pauseFor(provider, provided);
      }
    }).catch(() => {
      // Even that couldn't be written down (a full disk). Most rounds have nobody waiting for them,
      // so it's said here; the next minute tries again.
      console.error(`Rental ${id}: its last round couldn't be saved`);
    }).finally(() => this.inFlight.delete(id));
    this.inFlight.set(id, job);
    return job;
  }
  /**
   * It can't be made: it stops trying, its owner sees that it couldn't be made, its provider is
   * paused for a refusal (no more are sold there until the admin ends the pause), and the admin is
   * mailed. A paid one is refunded (refunds.ts: its subscription ends first, so it never renews);
   * a restart tries the rest again.
   */
  private async fail(row: Row, provider: SandboxProvider, failure: Failure, detail: string, refusal: ProviderError | null = null) {
    // The buyer's plan may have ended during provisioning or failed-machine cleanup.
    if (!this.paid(row)) {
      this.failedMakes.delete(row.id);
      if (refusal) await this.pauseFor(provider.id, refusal);
      return;
    }
    const refund = this.refundOwed(row.id);
    this.update(row.id, "phase='failed', failure=?, failure_detail=?, failed_at=?, retry_at=0, refund=?", failure, detail, this.deps.clock.now(), refund);
    const why = failure === "refused"
      ? `${provider.id} refused to make its machine (${detail}), and trying again won't change that`
      : `${detail}`;
    console.error(`Rental ${row.id} couldn't be made: ${why}; ${refund === "due" ? "its plan ends and it's refunded" : "no more tries until the service restarts"}`);
    if (refusal) await this.pauseFor(provider.id, refusal);
    // (A paid one counts toward a run of failures, which pauses every provider.)
    if (refund !== null) await checkFailureRun(this.deps);
    const to = this.deps.config.adminEmail;
    if (!to) return;
    const text = [
      `Sandbox ${row.id} (account ${row.account_id}, ${row.plan}, at ${provider.id}) couldn't be made: ${why}.`,
      "Its owner sees that it couldn't be made and that Kuvo has been told.",
      refund === "due"
        ? "Its plan ends now and its payment is refunded through Creem, by itself; its owner is told once Creem confirms it, and you're alerted if it fails. It isn't made again: once it's fixed, they can buy again."
        : refund === "manual"
          ? "Its subscription bills other sandboxes too, and Creem's API refunds only whole payments, so it isn't refunded by itself: refund its share in Creem's dashboard if it can't be made soon (it's still billed meanwhile)."
          : "It's a grant: nothing to refund. Nothing more is tried for it until the service restarts.",
      failure === "refused"
        ? `Fix the cause (usually the ${provider.id} key's scopes or a ${provider.id} setting), restart the service${refund === "due" ? "" : " (it's made then)"}, then end ${provider.id}'s pause on the overview so it sells again.`
        : `Find out why its machines fail before they join and fix it${refund === "due" ? "" : ", then restart the service: it's made again then"}.`,
    ].join("\n\n");
    post(this.deps, randomId("alert"), adminAlertMail(to, "A sandbox couldn't be made", text));
  }
  /**
   * A refusal a retry won't change, whatever the call, pauses its provider, so that nothing more is
   * sold there meanwhile; the admin is mailed what was refused (pauseProvider).
   */
  private async pauseFor(provider: string, refusal: ProviderError) {
    const what = `${refusal.call ? `to ${refusal.call}` : "a call"}: ${refusal.detail ?? refusal.code}`;
    await pauseProvider(this.deps, provider, "refused", `It refused ${what}, in a way trying again won't change. Fix it, restart the service, then end this pause`);
  }
  /** What a failed rental owes: a refund, one the admin makes by hand (its subscription bills others too), or none (a grant). */
  private refundOwed(id: string): "due" | "manual" | null {
    const sub = this.deps.db.get<{ subscription_id: string | null; grant_id: string | null }>(
      "SELECT s.subscription_id, sub.grant_id FROM sandboxes s LEFT JOIN subscriptions sub ON sub.id = s.subscription_id WHERE s.id = ?", id);
    if (!sub?.subscription_id || sub.grant_id !== null) return null;
    // By what its checkout bought: others may have left the subscription since, and its payments were theirs too.
    const bought = this.deps.db.get<{ n: number }>(
      `SELECT MAX((SELECT COUNT(*) FROM sandboxes WHERE subscription_id = sub.id), COALESCE((SELECT quantity FROM holds WHERE id = sub.request_id), 1)) AS n
       FROM subscriptions sub WHERE sub.id = ?`, sub.subscription_id)!.n;
    return bought > 1 ? "manual" : "due";
  }
  /** Makes the rental's machine: a claim, then a create (or finds the one a lost reply made). */
  private async make(id: string, row: Row, provider: SandboxProvider, now: number) {
    if (!row.create_body) {
      const until = now + CLAIM_LIFE;
      // The provider requires an identical TTL on replay. Allow retries
      // within this claim without pushing auto-stop past the paid period.
      const remaining = (row.period_end ?? now) - now;
      const reserve = Math.min(CLAIM_LIFE, remaining / 2);
      const ttl = Math.max(1, Math.floor(Math.min(LEASE, remaining - reserve) / 1000));
      const createBody = JSON.stringify({ plan: row.plan, ttl, attempt: randomBytes(8).toString("hex") });
      const hash = sha256Hex(this.claim({ ...row, claim_until: until, create_body: createBody }));
      this.update(id, "claim_until=?, create_body=?, claim_hash=?", until, createBody, hash);
      row = this.row(id);
    }
    // Bodies written before providers named a machine size instead of the plan: those use the rental's plan.
    const body = JSON.parse(row.create_body!) as { plan?: PlanId; ttl: number; attempt?: string };
    let machine = await provider.findByRental(id);
    row = this.row(id);
    if (!machine) {
      if (!this.paid(row) || !this.canStart(row)) return;
      // Its machines keep failing before they join: no more until the service restarts.
      if ((this.failedMakes.get(id) ?? 0) >= FAILED_MAKES) return;
      if (row.claim_until! <= now || this.ttl(row) < body.ttl) {
        // Do not replay a stale create with changed parameters or an expired claim.
        // The label lookup above recovers any earlier committed create. Once nothing it
        // could have made can still appear, start over with a fresh claim.
        if (!row.create_started || now >= row.claim_until! + GIVE_UP) this.update(id, FRESH_CREATE);
        throw new Error("Create claim or entitlement expired before provider confirmation");
      }
      // Keep searching by label until the old create appears or the claim
      // and its uncertainty window expire. Never reuse its key with new settings.
      if (row.create_started && (!row.claim_hash || this.inheritedClaims.has(row.claim_hash))) return;
      this.update(id, "create_started=1");
      try {
        // One idempotency key per claim: a retry of this create is the same create, and a fresh
        // claim's create is a new one (a provider may refuse a changed body under one key).
        machine = await provider.provision({ rentalId: id, plan: body.plan ?? row.plan, ttlSeconds: body.ttl, claim: this.claim(row),
          brokerUrl: this.deps.config.rentals!.brokerUrl.toString(), idempotencyKey: `${id}.${body.attempt ?? row.claim_until}` });
      } catch (error) {
        // The provider refused it outright (a bad template, no funds): nothing was made, so
        // the next try makes a new body with the settings as they are then.
        if (error instanceof ProviderError && error.createUncommitted) this.update(id, FRESH_CREATE);
        throw error;
      }
    }
    this.update(id, "machine_id=?, phase='getting_ready'", machine.id);
  }
  /** With no current lease, keep the disk stopped both during an export and while billing catches up. */
  private async keepStopped(row: Row, provider: SandboxProvider, now: number, phase: "export" | "sleeping") {
    const id = row.id;
    if (!row.machine_id) return;
    const info = await provider.inspect(row.machine_id);
    // An answer about an old period may arrive after payment.
    if (this.paid(this.row(id))) return;
    if (info.state === "gone") {
      if (phase !== "export") throw new Error("Missing machine during renewal");
      // The provider deleted it already: nothing is left to keep or export.
      this.update(id, "deleted_at=?, phase='deleted', invitation=NULL, claim_hash=NULL", now);
      this.drainRefusals.delete(id);
      return;
    }
    // (Started to hand main over: it runs until it says it's main no more, or its time is up,
    // even once the computer it hands over to says it holds main, so that it hears that one took
    // over and what it wrote reaches it. It's started only while it's still kept for main.)
    const handingOver = phase === "export" && row.handover_until !== null && row.handover_until > now && provider.wake !== undefined;
    if (row.phase === "stopping" && info.state !== "stopped" &&
        (info.state !== "running" || !row.retry_at || row.retry_at > now || handingOver)) return;
    if (info.state === "running" && provider.capabilities.sleep && !handingOver) {
      // Payment can arrive during the snapshot. Fence the old guest even if
      // renewal, resubscription or a restart intervenes before the next read.
      this.update(id, "phase='stopping', ready_to_stop=0");
      await provider.sleep!(row.machine_id);
      this.update(id, "stopped_at=NULL, refreshed=0, handover_until=NULL, retry_at=0");
      if ((await provider.inspect(row.machine_id)).state !== "stopped") return;
      this.update(id, "stopped_at=?, phase=?", now, phase);
      return;
    } else if (info.state === "stopped" && handingOver && this.mayHandOver(row, now)) {
      await provider.wake!(row.machine_id, row.plan, Math.max(60, Math.ceil((row.handover_until! - now) / 1000)));
      this.update(id, "stopped_at=NULL");
    } else if (info.state === "stopped") {
      if (row.stopped_at === null) this.update(id, "stopped_at=?, refreshed=0", now);
      // Refresh stopped disk mid-export window too, so a full window is actually retained.
      else if (now - row.stopped_at >= this.refreshAfter(provider)) {
        await provider.wake!(row.machine_id, row.plan, 60);
        this.update(id, "stopped_at=NULL, refreshed=1");
      }
    }
    if ((!provider.capabilities.sleep || info.state === "stopped") && !this.paid(this.row(id))) this.update(id, "phase=?", phase);
  }
  private async step(id: string) {
    let row = this.row(id);
    const now = this.deps.clock.now();
    const paid = this.paid(row, now);
    if (row.deleted_at !== null || (row.retry_at > now && (paid || (row.phase === "deleting" && row.machine_id !== null)))) return;
    const provider = this.provider(row);
    const can = provider.capabilities;
    const refresh = this.refreshAfter(provider);
    if (paid && row.ended_at !== null) {
      this.update(id, "ended_at=NULL, reminder_day=-1, erase_held_at=NULL, erase_hold_mailed=0, phase=CASE WHEN phase IN ('failed','stopping') THEN phase ELSE 'sleeping' END");
      row = this.row(id);
    }
    // A renewing plan past its last known period may already have renewed.
    // Fence work, but only an actual end can start the export and erase clock.
    if (!paid && row.state === "live" && !row.erase_requested) {
      await this.keepStopped(row, provider, now, "sleeping");
      return;
    }
    if (!paid) {
      // Never backdate to an invoice boundary. Until a stop is confirmed
      // the owner cannot export, so no export time can have elapsed.
      const firstStop = row.ended_at === null && row.machine_id !== null && !row.erase_requested && row.ended_reason !== "chargeback" && can.sleep;
      if (firstStop) {
        await this.keepStopped(row, provider, now, "export");
        row = this.row(id);
        if (row.state === "live" || row.deleted_at !== null || row.phase !== "export" || row.stopped_at === null) return;
      }
      const ended = row.ended_at ?? this.deps.clock.now();
      if (row.ended_at === null) this.update(id, "ended_at=?", ended);
      // At the window's end it's erased, unless its last heartbeat says it's still its owner's main
      // computer: then it waits, at most MAIN_HOLD more, for main to move. A chargeback or an asked-for
      // erase never waits.
      const held = row.ended_reason !== "chargeback" && row.erase_requested === 0 && row.is_main === 1 &&
        now >= ended + EXPORT && now < ended + EXPORT + MAIN_HOLD;
      // One that couldn't be made has nothing to export: it ends at once, without the export mails.
      const neverMade = row.failure !== null && row.machine_id === null && row.create_body === null;
      // Grants and shared plans may renew after a short gap and still need their restart retry.
      const finalFailure = neverMade && row.refund !== null && row.refund !== "manual";
      const erase = finalFailure || row.ended_reason === "chargeback" || row.erase_requested === 1 || (now >= ended + EXPORT && !held);
      if (held) {
        if (row.erase_held_at === null) this.update(id, "erase_held_at=?", now);
        if (row.erase_hold_mailed === 0) {
          const account = this.deps.db.get<{ email: string }>("SELECT email FROM accounts WHERE id=?", row.account_id);
          if (account) this.deps.db.transaction(() => {
            post(this.deps, `kuvo-main-held-${id}-${ended}`, mainComputerHeldMail(account.email, row.plan, ended + EXPORT + MAIN_HOLD), { tells: { of: "rental_ended", sandbox: id, ended, held: true } });
            this.update(id, "erase_hold_mailed=1");
          });
        }
        row = this.row(id);
      }
      // Two mails: when it ends, and on its last day.
      const lastDay = EXPORT_DAYS - 1;
      const day = now >= ended + lastDay * DAY ? lastDay : 0;
      if (!erase && !neverMade && day > row.reminder_day) {
        const account = this.deps.db.get<{email:string}>("SELECT email FROM accounts WHERE id=?", row.account_id);
        // (Worth having only while there's something left to export.)
        if (account) this.deps.db.transaction(() => {
          post(this.deps, `kuvo-export-${id}-${ended}-${day}`, day === 0 ? planEndedMail(account.email, row.plan) : rentalExportReminderMail(account.email, row.plan, EXPORT_DAYS - day),
            { tells: { of: "rental_ended", sandbox: id, ended }, within: (day === 0 ? lastDay : EXPORT_DAYS) * DAY - Math.max(0, now - ended) });
          this.update(id, "reminder_day=?", day);
        });
        row = this.row(id);
      }
      // A create request can have committed remotely even if its response was lost.
      if (!row.machine_id && row.create_body) {
        const machine = await provider.findByRental(id);
        if (machine) this.update(id, "machine_id=?", machine.id);
        row = this.row(id);
        if (!machine && row.create_started && now < (row.claim_until ?? 0) + GIVE_UP) {
          // The provider may still be finishing the create whose reply was lost. Keep this
          // tombstone reconciling; absence from one list is not proof of no remote machine.
          // An hour past its claim, nothing that create could have made is coming.
          this.update(id, "phase='deleting'");
          return;
        }
      }
      if (erase) {
        row = this.row(id);
        if (row.state === "live" || row.deleted_at !== null || row.ended_at !== ended) return;
        if (!finalFailure && !row.erase_requested && row.ended_reason !== "chargeback") {
          const subscription = row.subscription_id;
          const confirmed = await this.confirmEnd(this.deps, id, subscription).catch(() => {
            console.error(`Rental ${id}: could not confirm the plan ended. Keeping the disk.`);
            return false;
          });
          row = this.row(id);
          if (!confirmed) {
            // Even an extended payment outage must not lose the stopped
            // disk to the provider's retention limit.
            if (row.state === "ended" && row.machine_id && row.deleted_at === null) {
              await this.keepStopped(row, provider, now, "export");
            }
            return;
          }
          if (row.subscription_id !== subscription || row.state !== "ended" || row.ended_at !== ended ||
              row.deleted_at !== null || (row.is_main && now < ended + EXPORT + MAIN_HOLD)) return;
        }
        this.update(id, "erase_requested=1, phase='deleting'");
        const reason: ReleaseReason = row.ended_reason === "chargeback" ? "chargeback" : "expired";
        if (row.machine_id) await provider.release(row.machine_id, reason);
        this.update(id, "deleted_at=?, phase='deleted', invitation=NULL, claim_hash=NULL", now);
        this.drainRefusals.delete(id);
      } else if (row.machine_id) {
        if (!firstStop) await this.keepStopped(row, provider, now, "export");
      } else if (!neverMade) this.update(id, "phase='export'");
      return;
    }
    if (!row.machine_id) {
      // It couldn't be made: nothing more is tried until the service restarts.
      if (!row.setup_id || row.phase === "failed" || !this.canStart(row)) return;
      const confirming = this.authenticationFailures.delete(id);
      try { await this.make(id, row, provider, now); }
      catch (error) {
        // Refused in a way a retry won't change (a key without a scope, a setting the provider
        // won't take): no create every minute forever. Its owner and the admin are told.
        if (!(error instanceof ProviderError && error.lasting)) throw error;
        if (error.authentication && !confirming) {
          this.authenticationFailures.add(id);
          throw new ProviderError(error.code, error.retrySeconds, error.createUncommitted, { detail: error.detail, call: error.call ?? undefined });
        }
        await this.fail(this.row(id), provider, "refused", error.detail ?? error.code, error);
      }
      return;
    }
    const info = await provider.inspect(row.machine_id);
    row = this.row(id); // demand and payment may have changed while polling the provider
    if (!this.paid(row)) return;
    // Found by label before this claim was ever sent: the provider made it
    // despite refusing an older create. It cannot register with this claim.
    // An expired claim likewise cannot register. A registered guest can still
    // be waiting for its owner to join it and must keep its disk.
    const staleClaim = row.guest_key === null && row.joined_at === null && row.create_body !== null &&
      (!row.create_started || (row.claim_until !== null && row.claim_until <= now));
    const failed = info.state === "error" || staleClaim || row.phase === "deleting";
    if (failed || info.state === "gone") {
      if (row.joined_at === null) {
        // It never joined, so nothing of anyone's is on it: make it again with a fresh claim, a
        // few times in a row at most.
        if (failed && info.state !== "gone") {
          // Revoke the invitation, guest and claim together BEFORE deletion.
          // Even a restart or a late ready response cannot let this machine join.
          this.update(id, "phase='deleting', guest_key=NULL, invitation=NULL, invitation_until=NULL, claim_hash=NULL, claim_until=0");
          await provider.release(row.machine_id!, "failed_init");
        }
        const inRow = (this.failedMakes.get(id) ?? 0) + 1;
        this.failedMakes.set(id, inRow);
        this.update(id, `machine_id=NULL, guest_key=NULL, guest_nonce=0, invitation=NULL, invitation_until=NULL, phase='getting_ready', ${FRESH_CREATE}`);
        const what = staleClaim ? "has an obsolete claim" : info.state === "error" ? "is error" : "is gone";
        if (inRow >= FAILED_MAKES) await this.fail(this.row(id), provider, "machine_failed", `its machine ${what} before joining, ${inRow} in a row`);
        else console.error(`Rental ${id}: its machine ${what} before joining; making it again`);
      } else {
        // A joined computer's disk is never silently replaced by a blank one.
        console.error(`Rental ${id}: its machine is ${info.state}; it needs a look`);
      }
      return;
    }
    const deadlineDue = row.deadline !== null && row.deadline <= now + 2 * MINUTE;
    if (deadlineDue && row.deadline_wake_revision !== row.deadline_revision) {
      // The still-running guest may already have fenced its work before the deadline came due.
      // Reopen it only through the same generation fence used by an external wake.
      this.update(id, "demand=1, demand_revision=demand_revision+CASE WHEN demand=0 THEN 1 ELSE 0 END, ready_to_stop=0, refreshed=0, deadline_wake_revision=?", row.deadline_revision);
      row = this.row(id);
    }
    if (info.state === "stopped") {
      if (row.stopped_at === null) {
        this.update(id, "stopped_at=?, refreshed=0", now);
        row = this.row(id);
      }
      // The installer collects its invitation by heartbeat. The first lease can
      // have run out while the owner's main computer was away.
      const joining = row.joined_at === null && row.invitation !== null && (row.invitation_until ?? 0) > now;
      if (row.demand || deadlineDue || joining) {
        this.update(id, "phase='resuming', ready_to_stop=0, heart_at=NULL, refreshed=0");
        await provider.wake!(row.machine_id!, row.plan, this.ttl(row));
        this.update(id, "stopped_at=NULL,retry_at=0");
        if ((await provider.inspect(row.machine_id!)).state === "running") this.update(id,"phase='starting'");
      } else if (now - row.stopped_at! >= refresh) {
        this.update(id, "phase='sleeping'");
        await provider.wake!(row.machine_id!, row.plan, Math.min(60, this.ttl(row)));
        this.update(id, "refreshed=CASE WHEN demand_revision=? AND demand=0 THEN 1 ELSE 0 END, stopped_at=NULL, ready_to_stop=0, heart_at=NULL", row.demand_revision);
      } else this.update(id, "phase='sleeping'");
    } else if (info.state === "running") {
      // A stop acceptance is not proof that its snapshot has finished. Wait for it to read stopped
      // before authorizing a wake, even when demand arrived during the stop.
      if (row.phase === "stopping") {
        if (row.retry_at > 0 && row.retry_at <= now) {
          await provider.sleep!(row.machine_id!);
          this.update(id,"retry_at=0,ready_to_stop=0,stopped_at=NULL,refreshed=0");
        }
        return;
      }
      if (row.phase === "resuming" || row.phase === "sleeping" && row.demand) {
        this.update(id,"phase='starting',stopped_at=NULL,refreshed=0");
        row=this.row(id);
      }
      // A provider without sleep keeps its machine running for the whole plan.
      if (can.sleep && ((!row.demand && !deadlineDue && row.refreshed) ||
          (!row.demand && !deadlineDue && row.ready_to_stop && row.heart_at !== null && now - row.heart_at <= 2 * MINUTE))) {
        this.update(id, "phase='stopping'");
        try { await provider.sleep!(row.machine_id!); }
        catch (error) {
          // Only the first, definitively rejected stop can be withdrawn. A
          // timeout or a retry may hide a snapshot already in progress.
          if (!row.refreshed && error instanceof ProviderError && error.stopRefused) {
            this.update(id, "phase='ready', ready_to_stop=0, demand_revision=demand_revision+1");
          }
          throw error;
        }
        this.update(id, "ready_to_stop=0, stopped_at=NULL, refreshed=0,retry_at=0");
      } else if (can.leaseTtl && row.heart_at !== null && now - row.heart_at <= 2 * MINUTE) {
        await provider.renewLease!(row.machine_id!, this.ttl(row));
      }
    }
  }
}
