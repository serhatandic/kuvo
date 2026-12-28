// Where rented computers come from. Each provider (one file each; adapters.ts lists them) turns
// these calls into its own API. Rentals and billing see only what's here: normalized machine
// states, errors and capabilities, never a provider's names. Buyers and boxes never see providers.

import type { Db } from "./db.ts";
import type { PlanId } from "./plans.ts";
import type { ExportManifest } from "./export-manifest.ts";

export type ProviderId = string;

/** A machine's state, whatever its provider calls it. */
export type MachineState = "provisioning" | "running" | "stopping" | "stopped" | "error" | "gone";

export interface ProviderMachine {
  id: string;
  state: MachineState;
}

/** What a provider can do; rentals skip what it can't. */
export interface ProviderCapabilities {
  /** Stops when idle and starts again on use (it has sleep and wake). */
  sleep: boolean;
  /** Stops by itself unless its lease is renewed (it has renewLease). */
  leaseTtl: boolean;
  /** A stopped disk must be started every this many days to be kept; null: never. */
  stoppedRefreshDays: number | null;
  /** A running rental can change plan size. */
  resize: boolean;
  /** An ended plan's data can be exported (it has exportManifest). */
  export: boolean;
}

export interface ProvisionRequest {
  rentalId: string;
  plan: PlanId;
  ttlSeconds: number;
  /** The rental's one-time claim, delivered to the machine for its first start. */
  claim: string;
  brokerUrl: string;
  /** The same for every retry of one create, new for a fresh claim. */
  idempotencyKey: string;
}

export type ProviderErrorCode =
  | "rate_limited" | "capacity_exhausted" | "billing_required" | "refused"
  | "not_found" | "conflict" | "unavailable" | "unsupported";

export class ProviderError extends Error {
  readonly code: ProviderErrorCode;
  /** When to try again. */
  readonly retrySeconds: number;
  /** A create the provider certainly didn't make: the next try may use a fresh claim. */
  readonly createUncommitted: boolean;
  /** The provider rejected this stop before starting a snapshot. */
  readonly stopRefused: boolean;
  /**
   * A refusal a retry won't change (our key, or what we send, isn't allowed): only a change of
   * settings, and so a restart, can. A passing one (a rate limit, a full provider, an outage) isn't.
   */
  readonly lasting: boolean;
  /** Confirm an authentication failure before abandoning a paid create. */
  readonly authentication: boolean;
  /**
   * What the provider answered, for the log and the admin: its status and error code
   * (`403 api_key_action_forbidden action=network.write`), never its body or a secret.
   */
  readonly detail: string | null;
  /** The call it answered, in plain words (`stop a machine`), when the provider says. */
  readonly call: string | null;
  constructor(code: ProviderErrorCode, retrySeconds = 30, createUncommitted = false, more: { stopRefused?: boolean; authentication?: boolean; lasting?: boolean; detail?: string | null; call?: string } = {}) {
    super(`Provider error: ${code}`);
    this.code = code; this.retrySeconds = retrySeconds; this.createUncommitted = createUncommitted;
    this.stopRefused = more.stopRefused ?? false;
    this.lasting = more.lasting ?? false;
    this.authentication = more.authentication ?? false;
    this.detail = more.detail ?? null;
    this.call = more.call ?? null;
  }
}

/** Why a provider can't take new rentals now: its own pause, apart from the sales pause. */
export type ProviderPauseKind = "admin" | "balance" | "refused" | "rate_limit" | "pool_empty" | "unreachable" | "failures";
/**
 * What a provider's check found. A pause kind pauses the provider; `scope` (its key may not make a
 * call the service uses, as reading its limits) only alerts the admin, since it isn't the provider
 * refusing anything. With a `cause`, the pause it opened ends by itself once a check no longer
 * raises a pause for that cause. A `scope`'s `summary` is the admin alert's one line, and its
 * `reason` says what to do. `checksOnly`: only our checks of the provider (its funds, its start
 * limits) need it, so while nothing is sold or running there, no one is worse off.
 */
export type ProviderAlarm =
  | { kind: Exclude<ProviderPauseKind, "admin">; reason: string; cause?: string }
  | KeyAlarm;
export interface KeyAlarm { kind: "scope"; reason: string; cause: string; summary: string; checksOnly?: boolean }

export type ReleaseReason = "expired" | "chargeback" | "refund" | "failed_init";

export interface SandboxProvider {
  readonly id: ProviderId;
  readonly capabilities: ProviderCapabilities;
  /** Whether it can take a new rental of this plan now (its pause aside). */
  available(plan: PlanId): boolean;
  /** The one machine made for this rental, if any (a create whose answer was lost included). */
  findByRental(rentalId: string): Promise<ProviderMachine | null>;
  provision(request: ProvisionRequest): Promise<ProviderMachine>;
  /** A machine the provider no longer has reads as `gone`. */
  inspect(machineId: string): Promise<ProviderMachine>;
  /** With capabilities.sleep. */
  sleep?(machineId: string): Promise<void>;
  wake?(machineId: string, plan: PlanId, ttlSeconds: number): Promise<void>;
  /** With capabilities.leaseTtl. */
  renewLease?(machineId: string, ttlSeconds: number): Promise<void>;
  /**
   * With capabilities.export: the files of a stopped machine's disk the owner's box downloads, in
   * the provider-neutral shape (export-manifest.ts), naming no provider. Checked before it's passed on.
   */
  exportManifest?(machineId: string): Promise<ExportManifest>;
  /** Resolve when gone. Report acceptance separately if removal continues asynchronously. */
  release(machineId: string, reason: ReleaseReason, accepted?: () => void): Promise<void>;
  /** What should pause new rentals on it, checked every minute. */
  alarms(): Promise<ProviderAlarm[]>;
  /** A suspended reserve leaves an existing balance pause open for when it applies again. */
  ignoresBalancePause?(db: Db): boolean;
  /**
   * At start: the reads the service makes that its key may not (`scope` alarms naming what it
   * lacks), found by read-only calls alone. What only a create or a change could show isn't checked.
   */
  checkAccess?(): Promise<KeyAlarm[]>;
}

/** What a provider's adapter needs from the service. */
export interface ProviderDeps { db: Db }

/** Rentals' settings: the broker every provider's machines claim and heartbeat through, and the providers. */
export interface RentalsConfig {
  /** The one name of this service a rented computer uses (claim and heartbeat). */
  brokerUrl: URL;
  /** Keys every rental's claim and the broker's key. */
  brokerSecret: string;
  /** The relay's key for waking a rental. */
  relayWakeSecret: string;
  /** With a real provider, the guest routes answer only on the broker's name. */
  hostOnly: boolean;
  /** The providers that are on, in the order a new rental tries them. */
  providers: ProviderSetup[];
}

/** One provider's settings and how to make it: adapters.ts lists one per provider. */
export interface ProviderAdapter<C = any> {
  id: ProviderId;
  /** The settings it reads: any of them set turns it on, if they all check out. */
  settings: readonly string[];
  /** Older names for the broker's three settings, still read when the new ones aren't set. */
  brokerAliases?: { url: string; secret: string; relayWakeSecret: string };
  /** Never fatal: a problem turns this provider off, never the service. */
  parse(env: Record<string, string | undefined>): { config: C | null; problem: string | null };
  /** A real provider, not a stand-in on this machine. */
  live(config: C): boolean;
  create(config: C, deps: ProviderDeps): SandboxProvider;
}

/** A provider whose settings checked out, ready to make. */
export interface ProviderSetup<C = any> { adapter: ProviderAdapter<C>; config: C }

/** The providers on, in the order a new rental tries them. */
export class ProviderRegistry {
  private readonly list: SandboxProvider[];
  constructor(providers: SandboxProvider[]) {
    if (new Set(providers.map((p) => p.id)).size !== providers.length) throw new Error("two providers share an id");
    this.list = providers;
  }
  /** Whether rentals can be made at all. */
  enabled(): boolean { return this.list.length > 0; }
  all(): readonly SandboxProvider[] { return this.list; }
  get(id: ProviderId): SandboxProvider | undefined { return this.list.find((p) => p.id === id); }

  pauseApplies(db: Db, pause: { provider: ProviderId; kind: ProviderPauseKind }): boolean {
    return pause.kind !== "balance" || !this.get(pause.provider)?.ignoresBalancePause?.(db);
  }

  /**
   * Where a new rental of `plan` goes: the first provider without an open pause that can take
   * it. `skipPauses` (an admin's grant) ignores provider pauses, as it does the sales pause.
   * Null when none can; undefined when no provider is on (rentals off: the hold keeps the default).
   */
  place(db: Db, plan: PlanId, skipPauses = false): ProviderId | null | undefined {
    if (!this.enabled()) return undefined;
    const paused = new Set<ProviderId>();
    if (!skipPauses) {
      const open = db.all<{ provider: ProviderId; kind: ProviderPauseKind }>("SELECT DISTINCT provider, kind FROM provider_pauses WHERE ended_at IS NULL");
      for (const pause of open) if (this.pauseApplies(db, pause)) paused.add(pause.provider);
    }
    return this.list.find((p) => !paused.has(p.id) && p.available(plan))?.id ?? null;
  }
}

/** Makes the providers that are on, plus any `extra` (tests' stand-ins). */
export function buildProviders(rentals: RentalsConfig | null, deps: ProviderDeps, extra: SandboxProvider[] = []): ProviderRegistry {
  return new ProviderRegistry([...(rentals?.providers ?? []).map((p) => p.adapter.create(p.config, deps)), ...extra]);
}
