// The lifecycle broker owns provider state, never conversation contents or account credentials on guests.
import { createPrivateKey, createPublicKey, diffieHellman, randomBytes } from "node:crypto";
import { promisedMode, salesOpen, salesAudience } from "./owner-settings.ts";
import { DAY, HOUR, MINUTE } from "./clock.ts";
import { hmacHex, randomId, secretsEqual, sha256Hex } from "./crypto.ts";
import type { CreemStatus } from "./creem.ts";
import { resolved, uncertain } from "./rental-checks.ts";
import { endSandbox } from "./sales.ts";
import { raiseAlert } from "./spikes.ts";
import { diskDecision, ERASE, EXPORT_WINDOW, MAIN_HOLD, rentalTerm } from "./rental-term.ts";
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
export { EXPORT_WINDOW, MAIN_HOLD };
const EXPORT = EXPORT_WINDOW;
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
const FRESH_CREATE = "can_cancel=0, create_started=0, create_body=NULL, claim_hash=NULL, claim_until=NULL";
const X25519_PRIVATE = Buffer.from("302e020100300506032b656e04220420", "hex");
const X25519_PUBLIC = Buffer.from("302a300506032b656e032100", "hex");

type Row = {
  provider: string; id: string; account_id: string; hold_id: string; plan: PlanId; state: string; ended_reason: string | null;
  subscription_id: string; period_end: number | null; sub_status: CreemStatus | null; current_store: number; grant_id: string | null; offered_in: string | null;
  machine_id: string | null; create_body: string | null; create_started: number; claim_hash: string | null; claim_until: number | null;
  paid_at: number; join_alerted: number;
  guest_key: string | null; can_cancel: number; guest_nonce: number; joined_at: number | null; setup_id: string | null; invitation: string | null; invitation_until: number | null;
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
const SELECT = `SELECT s.id, s.account_id, s.hold_id, s.created_at AS paid_at,
  EXISTS(SELECT 1 FROM current_subscriptions b WHERE b.id=s.subscription_id) AS current_store, s.plan, s.state, s.ended_reason, s.subscription_id,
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
  private readonly confirmEnd: (deps: Deps, id: string, subscription: string, decide: (started: number) => boolean) => Promise<boolean>;
  constructor(deps: Deps, confirmEnd: Rentals["confirmEnd"]) {
    this.confirmEnd = confirmEnd;
    this.deps = deps; this.providers = deps.providers;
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
      retry_at=0, making_since=? WHERE phase='failed' AND deleted_at IS NULL AND (refund IS NULL OR refund='manual')
      AND EXISTS (SELECT 1 FROM sandboxes s JOIN current_subscriptions b ON b.id=s.subscription_id WHERE s.id=rentals.sandbox_id)`, deps.clock.now());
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
      FROM sandboxes s JOIN holds h ON h.id=s.hold_id JOIN current_subscriptions b ON b.id=s.subscription_id
      WHERE (h.grant_id IS NOT NULL OR ?3 = 'all' OR s.account_id = ?3 OR h.offered_in = ?4)`,
      this.providers.all()[0]!.id, this.deps.clock.now(), audience, promisedMode(this.deps));
  }
  view(who: Signedin, id: string, canCancel: string | null = null) {
    this.syncRows();
    const row = this.own(who, id);
    // Remember support before giving out the key. Its invitation may be
    // in flight when the provider fails. An earlier holder has no way
    // to close it and must keep the earlier expiry-based replacement.
    const capable = canCancel !== null && canCancel === row.setup_id;
    if (capable && row.guest_key && row.joined_at === null && !row.can_cancel) {
      this.update(id, "can_cancel=1");
    }
    // If a cancellation was already pending at rollback, an earlier
    // holder would otherwise keep issuing unusable invitations.
    const computerKey = row.phase === "checking_join" && !capable ? null : row.guest_key;
    return { phase: row.phase, computerKey, setupId: row.setup_id, holdId: row.hold_id, brokerKey: this.brokerKey,
      invitationUntil: row.invitation_until, joined: row.joined_at !== null,
      paid: this.paid(row), revoke: row.erase_requested === ERASE.accepted || row.deleted_at !== null,
      exportUntil: row.ended_at === null ? null : row.ended_at + EXPORT };
  }
  bind(who: Signedin, id: string, body: Body) {
    this.syncRows();
    const row = this.own(who, id);
    if (!this.paid(row)) throw new ApiError("subscription_ended");
    const setup = string(body.setupId, 128);
    if (row.setup_id !== null && row.setup_id !== setup) throw new ApiError("invalid_request");
    if (body.cancelled === true) {
      // Only the setup can say the previous invitation is unusable. A late
      // answer must never affect a new attempt or a confirmed member.
      if (row.phase !== "checking_join" || row.joined_at !== null || !row.guest_key ||
          body.computerKey !== row.guest_key || body.invitation !== undefined) throw new ApiError("invalid_request");
      this.update(id, "phase='deleting', guest_key=NULL, invitation=NULL, invitation_until=NULL, claim_hash=NULL, claim_until=0");
    } else if (body.invitation !== undefined) {
      // A provisional member can still need its reply from a new main.
      // A delayed ordinary bind cannot restart delivery after a failure.
      // Refreshing this exact key leaves both the phase and its disk alone.
      if ((row.phase === "checking_join" && (body.resume !== true || !row.invitation)) ||
          row.joined_at !== null || !row.guest_key || body.computerKey !== row.guest_key) throw new ApiError("invalid_request");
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
    // Reuse the expired offer's slot for the holder's sealed activation
    // receipt until the guest says it finished. Older holders send none.
    const activation = body.activation === undefined ? null : string(body.activation, 1024);
    this.update(id, "joined_at=?, invitation=?, invitation_until=NULL, phase='ready'", this.deps.clock.now(), activation);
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
      invitation=CASE WHEN ? AND joined_at IS NOT NULL THEN NULL ELSE invitation END,
      phase=CASE WHEN ? THEN 'ready' ELSE phase END, is_main=COALESCE(?, is_main),
      handover_until=CASE WHEN ? = 0 THEN NULL ELSE handover_until END`,
    nonce, now, Number(drained), due, Math.max(revision, row.deadline_revision), generation, Number(ackDemand), Number(ackDemand), Number(body.joined), Number(joined),
    isMain === undefined ? null : Number(isMain), isMain === undefined ? null : Number(isMain));
    const idleSleepSeconds = this.providers.get(row.provider)?.capabilities.sleep === false ? null : IDLE_SLEEP_SECONDS;
    // When a paid plan won't renew (a scheduled cancel), when it ends, so that a sandbox that's
    // its owner's main computer hands main back while it still runs (null otherwise).
    const endsAt = paid && row.sub_status === "scheduled_cancel" ? row.period_end : null;
    // A bootstrap retry needs the holder's proof if the main's reply was lost.
    return { paid, mayWork, paidUntil: paid ? row.period_end : null, endsAt, serverAt: now, idleSleepSeconds,
      ...(!body.joined && row.joined_at !== null && row.invitation ? { activation: row.invitation } : {}),
      demandRevision: generation, revision: Math.max(revision, row.deadline_revision), invitation: paid && row.setup_id && (row.invitation_until ?? 0) > now ? row.invitation : null, setupId: row.setup_id };
  }
  /** The ended rental's export, checked whole, in the format the buyer understands. */
  async exportManifest(who: Signedin, id: string, format: string | null): Promise<ExportManifest> {
    const eligible = (row: Row) => !this.paid(row) && row.ended_at !== null &&
      this.deps.clock.now() < row.ended_at + EXPORT && !row.erase_requested && row.deleted_at === null;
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
    if (typeof body.held === "boolean") {
      console.log(`${new Date(this.deps.clock.now()).toISOString()} ${row.id} ${body.held ? "held message" : "plain wake"}`);
    }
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
      const row = this.row(id);
      if (!this.paid(row)) uncertain(this.deps, id, "disk", row.erase_requested ? "confirmation of removal" : "a stopped, exportable disk");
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
  private async keepStopped(row: Row, provider: SandboxProvider, now: number) {
    const id = row.id;
    const phase = row.ended_at !== null ? "export" : row.state === "ended" ? "stopping" : "sleeping";
    if (!row.machine_id) return;
    const info = await provider.inspect(row.machine_id);
    // An answer about an old period may arrive after payment.
    if (this.paid(this.row(id))) return;
    if (info.state === "gone") {
      if (row.state !== "ended") throw new Error("Missing machine during renewal");
      // The provider deleted it already: nothing is left to keep or export.
      this.removal(id, "gone");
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
      return true;
    } else if (info.state === "stopped" && handingOver && this.mayHandOver(row, now)) {
      await provider.wake!(row.machine_id, row.plan, Math.max(60, Math.ceil((row.handover_until! - now) / 1000)));
      this.update(id, "stopped_at=NULL");
    } else if (info.state === "stopped") {
      if (row.stopped_at === null) this.update(id, "stopped_at=?, refreshed=0", now);
      // Maintenance uses only the provider minimum and never authorizes guest work.
      else if (now - row.stopped_at >= this.refreshAfter(provider)) {
        await provider.wake!(row.machine_id, row.plan, 60);
        this.update(id, "stopped_at=NULL, refreshed=1");
        return;
      }
    }
    if ((!provider.capabilities.sleep || info.state === "stopped") && !this.paid(this.row(id))) this.update(id, "phase=?", phase);
    return info.state === "stopped";
  }
  private tellOwner(row: Row, ended: number, now: number, held: boolean) {
    const id = row.id;
    if (held) {
      if (row.erase_held_at === null) this.update(id, "erase_held_at=?", now);
      if (row.erase_hold_mailed === 0) {
        const account = this.deps.db.get<{ email: string }>("SELECT email FROM accounts WHERE id=?", row.account_id);
        if (account) this.deps.db.transaction(() => {
          post(this.deps, `kuvo-main-held-${id}-${ended}`, mainComputerHeldMail(account.email, row.plan, ended + EXPORT + MAIN_HOLD), { tells: { of: "rental_ended", sandbox: id, ended, held: true } });
          this.update(id, "erase_hold_mailed=1");
        });
      }
    }
    // Two mails: when it ends, and on its last day.
    const lastDay = EXPORT_DAYS - 1;
    const day = now >= ended + lastDay * DAY ? lastDay : 0;
    if (now < ended + EXPORT && day > row.reminder_day) {
      const account = this.deps.db.get<{email:string}>("SELECT email FROM accounts WHERE id=?", row.account_id);
      // (As the date is when it's sent: a day late, it says a day less.)
      const remaining = Math.ceil((ended + EXPORT - now) / DAY);
      // (Worth having only while there's something left to export.)
      if (account) this.deps.db.transaction(() => {
        post(this.deps, `kuvo-export-${id}-${ended}-${day}`, day === 0 ? planEndedMail(account.email, { plan: row.plan, remaining }) : rentalExportReminderMail(account.email, row.plan, remaining),
          { tells: { of: "rental_ended", sandbox: id, ended }, within: (day === 0 ? lastDay : EXPORT_DAYS) * DAY - Math.max(0, now - ended) });
        this.update(id, "reminder_day=?", day);
      });
    }
  }

  private decision(row: Row, ready = false, started: number | null = null) {
    return diskDecision({
      paid: this.paid(row), ended: row.state === "ended" && row.period_end !== null, machine: !!row.machine_id,
      stopped: row.stopped_at !== null, ready, offered: row.ended_at, main: !!row.is_main,
    }, this.deps.clock.now(), started);
  }

  private removal(id: string, outcome: "accepted" | "gone") {
    this.deps.db.transaction(() => {
      if (outcome === "gone") {
        this.update(id, "deleted_at=?, phase='deleted', invitation=NULL, claim_hash=NULL", this.deps.clock.now());
        resolved(this.deps, id, "disk");
        this.drainRefusals.delete(id);
      } else this.update(id, "erase_requested=?", ERASE.accepted);
      // Payment may have arrived while the provider was answering. It
      // bought no work. Reconcile coverage again, including shared bills.
      if (endSandbox(this.deps, id)) {
        const { subscription_id } = this.row(id);
        this.deps.db.run("UPDATE subscriptions SET checked_at=0 WHERE id=?", subscription_id);
        raiseAlert(this.deps, "refund_failed", "A payment arrived during sandbox removal",
          `Check subscription ${subscription_id} and refund any payment for sandbox ${id} that could not be served.`, 0);
      }
    });
  }

  private async retain(row: Row, provider: SandboxProvider, now: number) {
    const { id } = row;
    const wait = (reason: string) => {
      const current = this.row(id);
      if (!this.paid(current) && current.deleted_at === null) uncertain(this.deps, id, "disk", reason);
    };
    if (!row.machine_id) {
      // A refused create is different from a lost creation reply. No
      // provider delete is needed for a machine known never to have existed.
      if (row.failure && !row.create_body && row.refund && row.refund !== "manual") {
        this.update(id, "deleted_at=?, phase='deleted'", now);
        resolved(this.deps, id, "disk");
        return;
      }
      const found = await provider.findByRental(id);
      if (!found) return wait("the machine ID");
      this.update(id, "machine_id=?", found.id);
      row = this.row(id);
      if (this.paid(row)) return;
    }

    // A restart or failed request can leave a local intent without an
    // accepted operation. Inspect the exact machine before releasing the
    // fence. A fresh billing read below can then recover even a lost renewal.
    if (row.erase_requested) {
      const info = await provider.inspect(row.machine_id!);
      if (info.id !== row.machine_id) return wait("the original machine");
      if (info.state === "gone") return this.removal(id, "gone");
      if (row.erase_requested === ERASE.accepted) return wait("confirmation of removal");
      if (info.state !== "stopped" && info.state !== "running") return wait("a stable machine state");
      this.update(id, "erase_requested=0, phase=?, retry_at=0", info.state === "stopped" ? "sleeping" : "ready");
      row = this.row(id);
      if (this.paid(row)) return resolved(this.deps, id, "disk");
    }
    let action = this.decision(row);
    if (action === "check") {
      const confirmed = await this.confirmEnd(this.deps, id, row.subscription_id, started => {
        const current = this.row(id);
        if (current.subscription_id !== row.subscription_id || current.machine_id !== row.machine_id ||
            current.deleted_at !== null || current.ended_at !== row.ended_at ||
            this.decision(current, false, started) !== "delete") return false;
        this.update(id, "erase_requested=?, phase='deleting'", ERASE.requested);
        return true;
      }).catch(() => false);
      if (confirmed) {
        const current = this.row(id);
        if (current.state !== "ended" || current.ended_at !== row.ended_at || current.subscription_id !== row.subscription_id) return;
        const reason: ReleaseReason = row.ended_reason === "chargeback" ? "chargeback" : "expired";
        await provider.release(row.machine_id!, reason, () => this.removal(id, "accepted"));
        return this.removal(id, "gone");
      }
      row = this.row(id);
      if (this.paid(row)) return;
    }

    const stopped = await this.keepStopped(row, provider, now);
    row = this.row(id);
    if (row.deleted_at !== null) return resolved(this.deps, id, "disk");
    if (this.paid(row)) return;
    if (action === "check" || action === "billing") return wait("billing or checkout confirmation");
    if (row.ended_at === null) {
      if (!stopped || !row.machine_id || !provider.capabilities.export || !provider.exportManifest) return wait("a stopped, exportable disk");
      // Validate the same manifest a buyer would receive. Keep no URLs or keys.
      checkExportManifest(await provider.exportManifest(row.machine_id));
      row = this.row(id);
      if (this.decision(row, true) !== "offer") return;
      this.update(id, "ended_at=?, phase='export'", this.deps.clock.now());
      row = this.row(id);
      action = this.decision(row);
    }
    resolved(this.deps, id, "disk");
    this.tellOwner(row, row.ended_at!, this.deps.clock.now(), action === "main");
  }

  private async step(id: string) {
    let row = this.row(id);
    const now = this.deps.clock.now();
    if (row.deleted_at !== null || (row.erase_requested && row.retry_at > now)) return;
    // The other store cannot confirm an end. Maintain an existing machine
    // through its last known term, then keep its disk stopped and refreshed.
    // No new machine, replacement, export countdown or deletion in this mode.
    if (!row.current_store) {
      if (!row.machine_id) return;
      if (!this.paid(row)) {
        await this.keepStopped(row, this.provider(row), now);
        return;
      }
    }
    if (this.decision(row) !== "work") {
      if (this.deps.db.get("SELECT 1 FROM rental_checks WHERE sandbox_id=? AND task='disk' AND next_at>?", id, now)) return;
      return this.retain(row, this.provider(row), now);
    }
    // The sandbox is created on payment. Provider attempts and sign-in
    // recovery can start much later, or never reach a machine at all.
    const admin = this.deps.config.adminEmail;
    if (row.current_store && admin && !row.join_alerted && row.joined_at === null && row.grant_id === null && now - row.paid_at >= DAY) {
      const text = `${id} paid at ${new Date(row.paid_at).toISOString()}`;
      this.deps.db.transaction(() => {
        post(this.deps, `kuvo-join-${id}`, adminAlertMail(admin, "A paid sandbox is still waiting to join", text));
        this.update(id, "join_alerted=1");
      });
    }
    if (row.retry_at > now) return;
    const provider = this.provider(row);
    const can = provider.capabilities;
    const refresh = this.refreshAfter(provider);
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
    if (row.phase === "checking_join") return;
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
      if (!row.current_store) return;
      if (row.joined_at === null) {
        // A capable holder might still confirm membership. Keep the disk
        // until it confirms or the setup main closes the offer.
        if (row.guest_key !== null && row.can_cancel) {
          this.update(id, "phase='checking_join', invitation_until=CASE WHEN invitation IS NULL THEN NULL ELSE 0 END");
          return;
        }
        // Legacy holders keep the original key reserved through expiry.
        // Never leave one waiting for a cancellation it cannot send.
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
