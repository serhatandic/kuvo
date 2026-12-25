// boat.dev's lifecycle API, and nothing else: no commands, files, agents or credentials.
// https://docs.boat.dev/api/v1 (read 12-05): base https://boat.dev/api/v1, `Authorization: Bearer
// boat_…`, every answer `{ok, type, …}`, errors `{ok:false, code, error:{code, message, details}}`,
// `Retry-After` on every 429 (and on 409 sandbox_stopping). Recorded shapes: test/boat-samples/.
// The one file that knows boat: its settings, sizes, states and errors become the provider seam's
// (providers.ts) here, and nowhere else.
import type { Db } from "./db.ts";
import type { PlanId } from "./plans.ts";
import { EXPORT_FORMAT, EXPORT_LIMITS, checkExportManifest, type ExportManifest } from "./export-manifest.ts";
import { PLAIN_HTTPS, SETUP_SCRIPT_LIMIT, TARGET, downloadPack, manifestPack, packName, setupScript } from "../boat-template/setup-script.ts";
import {
  ProviderError, type MachineState, type ProviderAdapter, type KeyAlarm, type ProviderAlarm, type ProviderCapabilities,
  type ProviderErrorCode, type ProviderMachine, type ProvisionRequest, type ReleaseReason, type SandboxProvider,
} from "./providers.ts";

/** boat's machine sizes. */
export type BoatSize = "small" | "default" | "large";
/** The size each plan runs on at boat (plans.ts › spec says what that gives). */
export const BOAT_SIZE: Record<PlanId, BoatSize> = { starter: "small", pro: "default", max: "large" };

export interface BoatConfig {
  /** A real provider (BOAT_LIVE=1), not a loopback stand-in. */
  live: boolean;
  base: URL;
  /** BOAT_API_KEY: the sandbox calls (make, find, sleep, wake, delete), and nothing on the account. */
  apiKey: string;
  /**
   * BOAT_ACCOUNT_KEY: the account reads (`/me`, `/limits`: funds and start checks), and never a
   * sandbox call. None: those checks are off and the admin is alerted; sales go on.
   */
  accountKey: string | null;
  /**
   * How a rental's machine starts: from the saved snapshot (scripts: account/boat-template/), the
   * production path, or (INTERIM, test-time only) from boat's default image with a setup script.
   */
  start: { from: string } | { setupScript: string };
  /**
   * Whether creates ask boat to take inbound connections only from boat itself: yes unless
   * BOAT_INBOUND=open says otherwise. Open outbound either way (boat blocks port 25 in every mode).
   */
  inboundBoatOnly: boolean;
  /** Exact hosts and numbered bucket patterns for snapshot links. Empty refuses all exports. */
  exportHosts: string[];
}

/**
 * boat's states: init, provisioning, provisioned, cloning, ready, idle, running (up), archiving
 * (stopping), archived (stopped: disk kept), error, cancelled (gone for good).
 */
export interface Machine {
  id: string; state: string; labels?: Record<string, string>;
  /** A create's setup script: pending, running, done, failed (non-zero exit, or boat lost track of it), or null without one. */
  setupStatus?: string | null;
}

/** Where the guest's service finds its rental, written once by boat at first start (`files`). */
export const RENTAL_ENV_FILE = "/tmp/kuvo-rental.env";

export class BoatError extends Error {
  readonly status: number;
  readonly retrySeconds: number;
  /** boat's error code (`rate_limited`, `limit_reached`, `billing_required`, …), when it gave one. */
  readonly code: string | null;
  /** The action a key lacked (`network.write`), when boat names it in the error's details. */
  readonly action: string | null;
  constructor(status: number, retrySeconds: number, code: string | null = null, action: string | null = null) {
    super(`Boat HTTP ${status}${code ? ` ${code}` : ""}`);
    this.status = status; this.retrySeconds = retrySeconds; this.code = code; this.action = action;
  }
  /** What boat answered, for a log line: `403 api_key_action_forbidden action=network.write`. Never its body. */
  get detail(): string {
    if (this.status === 0) return "unreachable";
    return `${this.status} ${this.code ?? "no code"}${this.action ? ` action=${this.action}` : ""}`;
  }
}

/** A scope or action name as boat writes them, and nothing else (never free text from a body). */
const ACTION = /^[a-z*][a-z0-9_*-]{0,31}(?:\.[a-z0-9_*-]{1,31}){0,3}$/;
function actionIn(body: any): string | null {
  const details = body?.error?.details ?? body?.details;
  if (!details || typeof details !== "object") return null;
  const named = [details.action, details.requiredAction, details.missingAction, details.scope, details.requiredScope].find((value) => typeof value === "string");
  return typeof named === "string" && ACTION.test(named) ? named : null;
}

/** boat's error code (`api_key_action_forbidden`), and nothing else: never free text from a body. */
const CODE = /^[a-z][a-z0-9_]{0,63}$/;
function codeIn(body: any): string | null {
  const code = typeof body?.code === "string" ? body.code : body?.error?.code;
  return typeof code === "string" && CODE.test(code) ? code : null;
}

/** The scope boat's docs name for `GET /me` and `GET /limits`, when its answer doesn't name one. */
const ACCOUNT_READ = "account.read";
/** Why a pause opened when boat's limits couldn't be read: it ends once they can be. */
const LIMITS_UNREADABLE = "limits_unreadable";
/** The alarm while there's no account key to read the limits with. */
const NO_ACCOUNT_KEY: KeyAlarm = {
  kind: "scope", cause: LIMITS_UNREADABLE, checksOnly: true, summary: "Boat's account key isn't set",
  reason: "BOAT_ACCOUNT_KEY isn't set, so Boat's limits, funds and start rates go unchecked. Set it on the server to a Boat key that can read the account (account.read) and restart the service",
};
/** Which key a call goes with: the sandbox key, or the account key for the account's reads. */
type Key = "sandbox" | "account";
const KEY_SETTING: Record<Key, string> = { sandbox: "BOAT_API_KEY", account: "BOAT_ACCOUNT_KEY" };

/**
 * What a refused read says of its key: a 401 that boat doesn't take the key at all, a 403 that the
 * key lacks a permission (`needs`, unless boat names it). Null for anything else, as an outage.
 */
function keyRefused(key: Key, path: string, what: string, needs: string, cause: string, error: unknown): KeyAlarm | null {
  if (!(error instanceof BoatError) || (error.status !== 401 && error.status !== 403)) return null;
  const setting = KEY_SETTING[key];
  const permission = error.action ?? needs;
  const checksOnly = key === "account";
  const meanwhile = checksOnly ? ". Until then Boat's funds and start limits go unchecked" : "";
  if (error.status === 401) return { kind: "scope", cause: `${key}_key_refused`, checksOnly, summary: `Boat doesn't accept the ${key} key`,
    reason: `Boat doesn't accept ${setting} (GET ${path} answers ${error.detail}): the key is wrong, deleted or replaced. Set a working Boat key with ${permission} as ${setting} on the server and restart the service${meanwhile}` };
  return { kind: "scope", cause, checksOnly, summary: `Boat's ${key} key is missing a permission`,
    reason: `${setting} can't read ${what} (GET ${path} answers ${error.detail}): it needs the permission ${permission}. Give the key that permission at Boat, or set one that has it on the server and restart the service${meanwhile}` };
}

/** Answers that mean boat won't make or start a machine now: sales pause until they clear. */
const REFUSALS = new Set(["billing_required", "credit_required", "limit_reached", "rate_limited", "no_ready_machine", "service_unavailable", "trial_machine_class_not_allowed", "machine_class_plan_required"]);

function retryAfter(header: string | null, body: any): number {
  const given = [header, body?.retryAfterSeconds, body?.retryAfter, body?.error?.details?.retryAfterSeconds]
    .map((value) => Number(value)).find((value) => Number.isFinite(value) && value > 0);
  return Math.min(3600, Math.max(1, Math.ceil(given ?? 30)));
}

export class BoatClient {
  private refused = false;
  private readonly config: BoatConfig;
  private readonly weeklySpend: () => number;
  constructor(config: BoatConfig, weeklySpend = () => 0) { this.config = config; this.weeklySpend = weeklySpend; }

  private async request(method: string, path: string, body?: object, headers: Record<string, string> = {}, key: Key = "sandbox"): Promise<any> {
    const bearer = key === "account" ? this.config.accountKey : this.config.apiKey;
    if (bearer === null) throw new Error("No boat key for this call");
    const sent = new Headers({ authorization: `Bearer ${bearer}`, accept: "application/json", ...headers });
    if (body !== undefined) sent.set("content-type", "application/json");
    let response: Response;
    try {
      response = await fetch(`${this.config.base.toString().replace(/\/$/, "")}${path}`, {
        method, headers: sent, body: body === undefined ? undefined : JSON.stringify(body),
        redirect: "error", signal: AbortSignal.timeout(20_000),
      });
    } catch {
      // A transport failure (or timeout) never names the key or the body.
      throw new BoatError(0, 30, "unreachable");
    }
    const value = await response.json().catch(() => null) as any;
    if (!response.ok || value?.ok !== true) {
      throw new BoatError(response.status, retryAfter(response.headers.get("retry-after"), value), codeIn(value), actionIn(value));
    }
    return value;
  }

  private watch<T>(work: Promise<T>): Promise<T> {
    return work.catch((error) => {
      if (error instanceof BoatError && (error.status === 402 || error.status === 429 || error.status === 503 || (error.code !== null && REFUSALS.has(error.code)))) this.refused = true;
      throw error;
    });
  }

  /** The one machine labelled with this rental, if boat has it (a lost create's reply included). */
  async find(rental: string): Promise<Machine | undefined> {
    let cursor: string | null = null;
    const matches: Machine[] = [];
    for (let pages = 0; ; pages++) {
      if (pages >= 50) throw new Error("Boat pagination did not end");
      const query = new URLSearchParams({ label: `kuvo-rental=${rental}`, limit: "200" });
      if (cursor) query.set("cursor", cursor);
      const answer = await this.request("GET", `/sandboxes?${query}`);
      if (!Array.isArray(answer.sandboxes)) throw new Error("Boat list without sandboxes");
      // A cancelled machine is deleted for good: it is no rental's machine any more.
      matches.push(...(answer.sandboxes as Machine[]).filter((m) => m.labels?.["kuvo-rental"] === rental && m.state !== "cancelled"));
      const next = answer.pageInfo?.hasMore === true ? answer.pageInfo.nextCursor : null;
      if (typeof next !== "string" || !next) break;
      if (next === cursor) throw new Error("Boat pagination did not advance");
      cursor = next;
    }
    if (matches.length > 1) throw new Error("Multiple machines for one rental; manual reconciliation needed");
    return matches[0];
  }

  /**
   * Makes the rental's machine from the template (or, INTERIM, from boat's default image with the
   * setup script: BOAT_SETUP_*), under an idempotency key per claim (boat keeps
   * keys 24 hours; a retry sends the same body). No account secrets (`noEnv`), boat keeps no
   * process lists or output (`monitoring: false`). Outbound is open, like a person's own computer:
   * boat blocks port 25, and the template's own rules (boat-template/firewall.nft) keep Kuvo's
   * user off private and metadata addresses. Inbound only from boat, unless BOAT_INBOUND=open.
   * The claim reaches the guest's service through a file boat writes at first start.
   */
  async create(rental: string, size: BoatSize, ttlSeconds: number, claim: string, broker: string, idempotencyKey: string): Promise<Machine> {
    const settings = { KUVO_RENTAL_ID: rental, KUVO_RENTAL_CLAIM: claim, KUVO_RENTAL_BROKER: broker };
    // Only in the file, not in `env` too: one place boat holds the claim, the one the template reads.
    const answer = await this.watch(this.request("POST", "/sandboxes", {
      type: size, ttlSeconds, ...this.config.start, noEnv: true, monitoring: false,
      ...(this.config.inboundBoatOnly ? { network: { mode: "open", inbound: "boat-only" } } : {}),
      labels: { "kuvo-rental": rental }, name: rental,
      files: [{ path: RENTAL_ENV_FILE, content: Object.entries(settings).map(([k, v]) => `${k}=${v}\n`).join(""), encoding: "utf8" }],
    }, { "idempotency-key": idempotencyKey }));
    if (typeof answer.sandbox?.id !== "string") throw new Error("Boat create without a sandbox");
    return answer.sandbox;
  }
  async get(id: string): Promise<Machine> {
    const answer = await this.request("GET", this.path(id));
    if (typeof answer.sandbox?.state !== "string") throw new Error("Boat sandbox without a state");
    return answer.sandbox;
  }
  /** Snapshots the disk and stops. 202 while it saves, 200 when already stopped. */
  async stop(id: string): Promise<void> { await this.request("POST", `${this.path(id)}/stop`, {}); }
  async resume(id: string, size: BoatSize, ttlSeconds: number): Promise<void> {
    await this.watch(this.request("POST", `${this.path(id)}/resume`, { type: size, ttlSeconds }));
  }
  /** The auto-stop lease: boat stops the machine `ttlSeconds` from now unless renewed. */
  async lease(id: string, ttlSeconds: number): Promise<void> { await this.request("PATCH", this.path(id), { ttlSeconds }); }
  /** Deletes the machine and its disk for good (boat answers 202 and finishes on its own). */
  async delete(id: string): Promise<void> {
    try { await this.request("DELETE", this.path(id), undefined, { "x-ascii-confirm-delete": id }); }
    catch (error) { if (!(error instanceof BoatError) || error.status !== 404) throw error; }
  }
  /**
   * The latest completed snapshot as the export's files: one `generation-NNNNNN.tar.zst` per
   * generation, base first, each its chunks in order (boat: "for each snapshot in ascending
   * generation, concat its chunks by chunkIndex and pipe through zstd -d | tar -x"). The whole chain
   * must be there, every chunk with its size and digest, or nothing is exported. boat's inventory
   * (a listing of the final snapshot's files) is left out: it comes with no size or digest to check.
   */
  async exportManifest(id: string): Promise<ExportManifest> {
    const snapshot = (await this.request("GET", `${this.path(id)}/snapshots/latest`)).snapshot;
    if (!snapshot || snapshot.sandboxId !== id || snapshot.status !== "completed" || typeof snapshot.id !== "string") throw new BoatError(409, 30);
    const manifest = await this.request("GET", `/snapshots/${encodeURIComponent(snapshot.id)}/download`);
    if (manifest.sandboxId !== id || manifest.snapshotId !== snapshot.id || manifest.type !== "snapshot.download") throw new Error("Boat snapshot mismatch");
    const url = (given: unknown) => {
      if (typeof given !== "string" || given.length > 4096) throw new Error("Invalid snapshot URL");
      const parsed = new URL(given);
      const standIn = !this.config.live && parsed.protocol === "http:" && parsed.origin === this.config.base.origin && parsed.hostname === "127.0.0.1";
      if (parsed.username || parsed.password || parsed.hash || !(parsed.protocol === "https:" || standIn)) throw new Error("Unexpected snapshot storage origin");
      if (!this.config.exportHosts.some(rule => matchesExportHost(parsed.hostname, rule))) {
        // The host alone (never the signed link), so the owner can add it to BOAT_EXPORT_HOSTS.
        console.error(`Rental export refused: snapshot download host ${parsed.hostname} isn't in BOAT_EXPORT_HOSTS`);
        throw new Error("Unexpected snapshot storage origin");
      }
      return parsed.toString();
    };
    if (!Number.isSafeInteger(manifest.generation) || manifest.generation < 0 || manifest.generation >= EXPORT_LIMITS.entries ||
        !Array.isArray(manifest.chunks) || !manifest.chunks.length || manifest.chunks.length > EXPORT_LIMITS.chunks) throw new Error("Invalid snapshot chain");
    const generations: { snapshotId: string; chunks: { index: number; chunk: ExportManifest["entries"][number]["chunks"][number] }[] }[] = [];
    for (const chunk of manifest.chunks) {
      if (!Number.isSafeInteger(chunk.generation) || chunk.generation < 0 || chunk.generation > manifest.generation ||
          !Number.isSafeInteger(chunk.chunkIndex) || chunk.chunkIndex < 0 || !Number.isSafeInteger(chunk.sizeBytes) || chunk.sizeBytes < 1 ||
          typeof chunk.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(chunk.sha256) || typeof chunk.snapshotId !== "string") throw new Error("Invalid snapshot chunk");
      const generation = generations[chunk.generation] ??= { snapshotId: chunk.snapshotId, chunks: [] };
      if (generation.snapshotId !== chunk.snapshotId) throw new Error("Invalid snapshot chain");
      generation.chunks.push({ index: chunk.chunkIndex, chunk: { size: chunk.sizeBytes, sha256: chunk.sha256, url: url(chunk.signedUrl) } });
    }
    // The newest generation is the snapshot asked for: a chain ending anywhere else isn't this disk.
    if (generations[manifest.generation]?.snapshotId !== snapshot.id) throw new Error("Boat snapshot mismatch");
    const entries = Array.from({ length: manifest.generation + 1 }, (_, number) => {
      // Every generation from the base, each with its chunks 0, 1, 2… once: a gap is a broken chain.
      const chunks = generations[number]?.chunks.sort((a, b) => a.index - b.index);
      if (!chunks || chunks.some(({ index }, at) => index !== at)) throw new Error("Invalid snapshot chain");
      const size = chunks.reduce((sum, { chunk }) => sum + chunk.size, 0);
      return { name: `generation-${String(number).padStart(6, "0")}.tar.zst`, size, chunks: chunks.map(({ chunk }) => chunk) };
    });
    return checkExportManifest({ format: EXPORT_FORMAT, entries });
  }
  /** An account read, with the account key only. */
  private account(path: string): Promise<any> { return this.request("GET", path, undefined, {}, "account"); }

  /**
   * At start, by read-only calls alone: the account key reads the account (`/limits`, `/me`), and
   * the sandbox key lists sandboxes (`sandbox.read`). The sandbox key isn't asked for the account
   * (boat refuses it there, as it should). What a create needs (`sandbox.create`, and
   * `network.write` while inbound is boat-only) boat lets no key read of itself without making a
   * machine: the account key's list of keys is asked whether the sandbox key has `network.write`,
   * and when it can't tell, the log says so. A refused create says the rest (rentals.ts).
   */
  async checkAccess(): Promise<KeyAlarm[]> {
    const found: KeyAlarm[] = [];
    if (this.config.accountKey === null) found.push(NO_ACCOUNT_KEY);
    else for (const [path, what] of [["/limits", "Boat's limits"], ["/me", "Boat's account"]] as const) {
      // Only a refusal says something of the key; an outage is the minute's check's to say.
      try { await this.account(path); }
      catch (error) {
        const alarm = keyRefused("account", path, what, ACCOUNT_READ, path === "/limits" ? LIMITS_UNREADABLE : `read ${path}`, error);
        if (alarm) found.push(alarm);
        // A key boat doesn't take fails every read alike: said once.
        if (error instanceof BoatError && error.status === 401) break;
      }
    }
    try { await this.request("GET", `/sandboxes?${new URLSearchParams({ label: "kuvo-rental=sbx_access_check", limit: "1" })}`); }
    catch (error) {
      const alarm = keyRefused("sandbox", "/sandboxes", "the list of sandboxes", "sandbox.read", "list sandboxes", error);
      if (alarm) found.push(alarm);
    }
    if (this.config.inboundBoatOnly && this.config.accountKey !== null) {
      const network = await this.networkWrite();
      if (network === false) found.push({ kind: "scope", cause: "network.write", summary: "Boat's sandbox key is missing a permission",
        reason: "BOAT_API_KEY needs the permission network.write: without it Boat refuses every create while inbound is boat-only (BOAT_INBOUND). Give the key that permission at Boat, or set one that has it on the server and restart the service" });
      else if (network === null) console.warn("Provider boat: whether BOAT_API_KEY has network.write couldn't be checked (boat lists no key that is plainly it); a refused create will say");
    }
    return found;
  }

  /**
   * Whether the sandbox key may write a create's network, from the account's list of keys: only
   * when exactly one listed key is plainly it (its shown prefix and last four), else null. boat
   * documents neither the match nor the actions' wildcards, so only a plain list is read.
   */
  private async networkWrite(): Promise<boolean | null> {
    let keys: unknown;
    try { keys = (await this.account("/api-keys")).apiKeys; } catch { return null; }
    if (!Array.isArray(keys)) return null;
    const key = this.config.apiKey;
    const mine = keys.filter((listed) => typeof listed?.keyPrefix === "string" && listed.keyPrefix.length >= 4 &&
      typeof listed.keyLastFour === "string" && listed.keyLastFour.length === 4 &&
      key.startsWith(listed.keyPrefix) && key.endsWith(listed.keyLastFour));
    const actions = mine.length === 1 ? mine[0].scope?.actions : undefined;
    if (!Array.isArray(actions) || !actions.every((action) => typeof action === "string")) return null;
    if (actions.includes("network.write")) return true;
    return actions.some((action: string) => action.includes("*")) ? null : false;
  }

  /** `GET /limits`: whether boat can start more, the wallet, and the start windows. */
  async alarms(): Promise<ProviderAlarm[]> {
    const alarms: ProviderAlarm[] = this.refused ? [{ kind: "refused", reason: "Boat refused provisioning" }] : [];
    this.refused = false;
    if (this.config.accountKey === null) return [...alarms, NO_ACCOUNT_KEY];
    try {
      const limits = await this.account("/limits");
      if (limits.canStart !== true || limits.startWindowFull === true ||
          (Number.isFinite(limits.maxActiveSandboxes) && limits.activeSandboxes >= limits.maxActiveSandboxes)) {
        alarms.push({ kind: "refused", reason: "Boat cannot start more machines" });
      }
      // Included hours are counted in the default size ($0.036 an hour); they end with boat's billing period.
      const forecast = this.weeklySpend();
      const credit = (Number(limits.planIncluded?.vmHoursRemaining) || 0) * 0.036;
      if (typeof limits.wallet?.balanceDollars === "number" && limits.wallet.balanceDollars + credit < forecast) {
        alarms.push({ kind: "balance", reason: "Boat funds below seven days of reserved compute" });
      }
      if (limits.starts?.unlimited !== true && ["minute", "hour", "day"].some(window => {
        const start = limits.starts?.[window];
        return start && start.limit > 0 && start.used >= 0.8 * start.limit;
      })) alarms.push({ kind: "rate_limit", reason: "Boat starts near included limits" });
    } catch (error) {
      // The account key's own trouble, not boat refusing to make machines. The admin is alerted,
      // nothing is paused (and a pause opened while they couldn't be read ends).
      const alarm = keyRefused("account", "/limits", "Boat's limits", ACCOUNT_READ, LIMITS_UNREADABLE, error);
      if (alarm) alarms.push(alarm);
      else {
        // boat can't be asked (an outage): paused until it can, and then not.
        alarms.push({ kind: "unreachable", cause: LIMITS_UNREADABLE, reason: `Boat limits could not be checked${error instanceof BoatError ? ` (${error.detail})` : ""}` });
      }
    }
    return alarms;
  }
  private path(id: string): string { return `/sandboxes/${encodeURIComponent(id)}`; }
}

/** boat's states as the seam names them. Anything unknown waits, like a machine still being made. */
function machineState(state: string): MachineState {
  if (state === "ready" || state === "idle" || state === "running") return "running";
  if (state === "archived" || state === "stopped") return "stopped";
  if (state === "archiving") return "stopping";
  if (state === "error") return "error";
  if (state === "cancelled") return "gone";
  return "provisioning";
}

/** boat's answers to a create that mean it made nothing (not a timeout, a conflict or a rate limit). */
const REFUSED_CREATE = new Set([400, 401, 402, 403, 404, 422]);
/** Codes that clear by themselves (time, funds, capacity), whatever status boat sends them with. */
const PASSING = new Set(["rate_limited", "limit_reached", "no_ready_machine", "service_unavailable", "billing_required", "credit_required"]);

/**
 * Whether a retry can't change boat's answer: the key (401), what it may do (403, any code), or
 * what we send (400, 422), unless the code says it passes. Rate limits, outages, timeouts, funds
 * and capacity pass, and keep their backoff.
 */
function lasting(status: number, code: string | null): boolean {
  if (code !== null && PASSING.has(code)) return false;
  return status === 400 || status === 401 || status === 403 || status === 422;
}

function providerError(error: unknown, call: string, operation?: "create" | "stop"): unknown {
  if (!(error instanceof BoatError)) return error;
  const { status, code } = error;
  const kind: ProviderErrorCode =
    status === 0 || status >= 500 ? "unavailable"
    : status === 429 || code === "rate_limited" ? "rate_limited"
    : status === 402 || code === "billing_required" || code === "credit_required" ? "billing_required"
    : code === "limit_reached" || code === "no_ready_machine" ? "capacity_exhausted"
    : status === 404 ? "not_found"
    : status === 409 ? "conflict"
    : "refused";
  return new ProviderError(kind, error.retrySeconds, operation === "create" && REFUSED_CREATE.has(status), {
    stopRefused: operation === "stop" && [400, 401, 402, 403, 422, 429].includes(status),
    authentication: status === 401, lasting: lasting(status, code), detail: error.detail, call });
}

/** `call`: what was asked, in plain words, for the log and the admin. */
async function mapped<T>(call: string, work: Promise<T>, operation?: "create" | "stop"): Promise<T> {
  try { return await work; } catch (error) { throw providerError(error, call, operation); }
}

/** boat behind the seam: machines that sleep and wake, a lease, and a disk to refresh weekly. */
export class BoatProvider implements SandboxProvider {
  readonly id = "boat";
  readonly capabilities: ProviderCapabilities = { sleep: true, leaseTtl: true, stoppedRefreshDays: 7, resize: true, export: true };
  readonly client: BoatClient;
  constructor(client: BoatClient) { this.client = client; }
  available(): boolean { return true; }
  async findByRental(rentalId: string): Promise<ProviderMachine | null> {
    const machine = await mapped("find a rental's machine", this.client.find(rentalId));
    return machine ? { id: machine.id, state: machineState(machine.state) } : null;
  }
  async provision(request: ProvisionRequest): Promise<ProviderMachine> {
    const machine = await mapped("make a machine", this.client.create(request.rentalId, BOAT_SIZE[request.plan], request.ttlSeconds,
      request.claim, request.brokerUrl, request.idempotencyKey), "create");
    return { id: machine.id, state: machineState(machine.state) };
  }
  async inspect(machineId: string): Promise<ProviderMachine> {
    try {
      const machine = await this.client.get(machineId);
      // boat keeps a machine whose setup script failed, and calls it ready (INTERIM, BOAT_SETUP_*).
      return { id: machineId, state: machineState(machine.state), ...(machine.setupStatus === "failed" ? { setupFailed: true } : {}) };
    }
    catch (error) {
      if (error instanceof BoatError && error.status === 404) return { id: machineId, state: "gone" };
      throw providerError(error, "read a machine's state");
    }
  }
  sleep(machineId: string): Promise<void> { return mapped("stop a machine", this.client.stop(machineId), "stop"); }
  wake(machineId: string, plan: PlanId, ttlSeconds: number): Promise<void> { return mapped("start a machine", this.client.resume(machineId, BOAT_SIZE[plan], ttlSeconds)); }
  renewLease(machineId: string, ttlSeconds: number): Promise<void> { return mapped("renew a machine's lease", this.client.lease(machineId, ttlSeconds)); }
  exportManifest(machineId: string): Promise<ExportManifest> { return mapped("read a machine's snapshot", this.client.exportManifest(machineId)); }
  release(machineId: string, _reason: ReleaseReason): Promise<void> { return mapped("delete a machine", this.client.delete(machineId)); }
  alarms(): Promise<ProviderAlarm[]> { return this.client.alarms(); }
  checkAccess(): Promise<KeyAlarm[]> { return this.client.checkAccess(); }
}

/** What a week of every live boat rental costs, in dollars, at the default size's rate. */
function weeklySpend(db: Db): number {
  const units = db.get<{ units: number }>(`SELECT COALESCE(SUM(s.units),0) AS units FROM sandboxes s
    JOIN holds h ON h.id = s.hold_id WHERE s.state = 'live' AND h.provider = 'boat'`)?.units ?? 0;
  return 7 * 24 * 0.018 * units;
}

const LOOPBACK = new Set(["127.0.0.1", "localhost"]);
const DOMAIN = /^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$/;
const SHARD_PATTERN = /^([a-z0-9-]+)\*(\..+)$/;

/** bucket*.domain permits only bucket.domain and bucket-<digits>.domain. */
function matchesExportHost(hostname: string, rule: string): boolean {
  const pattern = SHARD_PATTERN.exec(rule);
  if (!pattern) return hostname === rule;
  const prefix = pattern[1]!;
  const dot = hostname.indexOf(".");
  if (dot < prefix.length || dot > 63 || hostname.slice(dot) !== pattern[2]) return false;
  return hostname.startsWith(prefix) && /^(?:-\d+)?$/.test(hostname.slice(prefix.length, dot));
}

const TEMPLATE = /^(?:[a-z0-9][a-z0-9-]{0,62}|bsh_[A-Za-z0-9_-]{4,120})$/;
const RESERVED_TEMPLATES = new Set(["latest", "tree", "pull", "rm", "save", "current", "self", "new"]);

// ── INTERIM, test-time only: rentals without a saved template. ─────────────────────────────
// boat won't save a template during its plan's trial, so for testing a rental can start from boat's
// default image and run the template's own setup script (boat-template/setup-script.ts) itself,
// downloading the Linux pack from where it's published (sandbox-broker.kuvo.run/v1/rental-pack/, nginx's). Only
// while BOAT_TEMPLATE is unset; production sets it and these go. What it costs: every rental
// spends minutes on apt and the download before it claims, depends on the pack's host, and starts
// on whichever release these name, not on one checked on a builder first.
export const SETUP_SETTINGS = ["BOAT_SETUP_PACK_URL", "BOAT_SETUP_PACK_SHA256", "BOAT_SETUP_PACK_SIZE", "BOAT_SETUP_RELEASE"] as const;
/** What a rental's pack download says it is (some hosts refuse curl's own). */
export const SETUP_USER_AGENT = "Kuvo";
const SETUP_ARCH = "x86_64";

/**
 * The setup script from BOAT_SETUP_*, or what's wrong. BOAT_SETUP_RELEASE is the signed release
 * (boxes.json) the pack comes from, base64: the box's installer needs it beside the pack and checks
 * its signature itself. Its pack for this target must be the one the other three name.
 */
function parseSetup(env: Record<string, string | undefined>): { script: string } | { problem: string } {
  const missing = SETUP_SETTINGS.filter((name) => !env[name]);
  if (missing.length) return { problem: `without BOAT_TEMPLATE, ${missing.join(", ")} must be set too` };
  const url = env.BOAT_SETUP_PACK_URL!;
  if (!PLAIN_HTTPS.test(url) || packName(url) === null) return { problem: "BOAT_SETUP_PACK_URL must be a plain https address of a .tar.gz" };
  const sha256 = env.BOAT_SETUP_PACK_SHA256!.toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(sha256)) return { problem: "BOAT_SETUP_PACK_SHA256 must be the pack's SHA-256 in hex" };
  const size = Number(env.BOAT_SETUP_PACK_SIZE);
  if (!/^[1-9][0-9]{0,9}$/.test(env.BOAT_SETUP_PACK_SIZE!) || !Number.isSafeInteger(size) || size > 1_000_000_000) return { problem: "BOAT_SETUP_PACK_SIZE must be the pack's size in bytes" };
  let envelope: Buffer;
  let found: ReturnType<typeof manifestPack>;
  try {
    envelope = Buffer.from(env.BOAT_SETUP_RELEASE!, "base64");
    const parsed = JSON.parse(envelope.toString("utf8"));
    if (typeof parsed?.manifest !== "string" || typeof parsed?.signature !== "string" || typeof parsed?.key !== "string") throw new Error();
    found = manifestPack(Buffer.from(parsed.manifest, "base64"), TARGET[SETUP_ARCH]!, false);
  } catch { return { problem: "BOAT_SETUP_RELEASE must be a signed release (boxes.json) in base64" }; }
  if (envelope.length > 64 * 1024) return { problem: "BOAT_SETUP_RELEASE is too large" };
  if (found.pack.sha256 !== sha256 || found.pack.size !== size || found.pack.name !== packName(url)) {
    return { problem: `BOAT_SETUP_RELEASE's ${TARGET[SETUP_ARCH]} pack (${found.pack.name}) isn't the one BOAT_SETUP_PACK_URL, _SHA256 and _SIZE name` };
  }
  const pack = { url, sha256, size, name: found.pack.name };
  try {
    const script = setupScript({ version: found.version, pack, envelope }, {
      arch: SETUP_ARCH, unconfined: false, fetchPack: downloadPack(pack, SETUP_USER_AGENT), purpose: "rental",
    });
    if (Buffer.byteLength(script) > SETUP_SCRIPT_LIMIT) return { problem: "the setup script is over boat's 64 KB" };
    return { script };
  } catch (error) { return { problem: `the setup script couldn't be made (${(error as Error).message})` }; }
}
// ─────────────────────────────────────────────────────────────────────────────────────────

/**
 * boat's settings. Never fatal: with any set but not all valid, boat is off and `problem` says
 * why. A real boat (anything but a loopback stand-in) also needs BOAT_LIVE=1.
 */
export function parseBoat(env: Record<string, string | undefined>): { config: BoatConfig | null; problem: string | null } {
  const problems: string[] = [];
  const live = env.BOAT_LIVE === "1";
  if (env.BOAT_LIVE && env.BOAT_LIVE !== "1" && env.BOAT_LIVE !== "0") problems.push('BOAT_LIVE must be "1" or "0"');
  let base: URL | null = null;
  try {
    base = new URL(env.BOAT_API_BASE ?? "");
    const loopback = base.protocol === "http:" && LOOPBACK.has(base.hostname);
    if ((base.protocol !== "https:" && !loopback) || base.username || base.password || base.search || base.hash) {
      problems.push("BOAT_API_BASE must be an https URL without credentials, query or fragment");
      base = null;
    }
  } catch { problems.push("BOAT_API_BASE must be a URL"); }
  const standIn = base !== null && LOOPBACK.has(base.hostname);
  if (base && !standIn && !live) problems.push("a real boat API needs BOAT_LIVE=1 (only a loopback stand-in runs without it)");
  const apiKey = env.BOAT_API_KEY ?? "";
  if (!/^\S{16,512}$/.test(apiKey)) problems.push("BOAT_API_KEY is missing");
  else if (!standIn && !/^(boat|box)_/.test(apiKey)) problems.push("BOAT_API_KEY isn't a boat key (boat_…)");
  // Optional: without it the account's reads are off and the admin is alerted (alarms, checkAccess).
  const accountKey = env.BOAT_ACCOUNT_KEY || null;
  if (accountKey !== null && !/^\S{16,512}$/.test(accountKey)) problems.push("BOAT_ACCOUNT_KEY must be a boat key or unset");
  else if (accountKey !== null && !standIn && !/^(boat|box)_/.test(accountKey)) problems.push("BOAT_ACCOUNT_KEY isn't a boat key (boat_…)");
  // The saved template is the production path, and wins whenever it's set. Without it, the
  // INTERIM test-time path (BOAT_SETUP_*) sets each rental up from boat's default image.
  const template = env.BOAT_TEMPLATE ?? "";
  let start: BoatConfig["start"] | null = null;
  if (template === "" && SETUP_SETTINGS.some((name) => env[name])) {
    const setup = parseSetup(env);
    if ("problem" in setup) problems.push(setup.problem); else start = { setupScript: setup.script };
  } else if (!TEMPLATE.test(template) || RESERVED_TEMPLATES.has(template)) problems.push("BOAT_TEMPLATE must be a saved snapshot's name (a-z, 0-9, -)");
  else start = { from: template };

  // Outbound is open (boat blocks port 25 in every mode). BOAT_NETWORK_ALLOW, the old allowlist,
  // is no longer read. Inbound stays limited to boat, as it always was, unless BOAT_INBOUND=open.
  const inbound = env.BOAT_INBOUND ?? "";
  if (inbound !== "" && inbound !== "boat-only" && inbound !== "open") problems.push('BOAT_INBOUND must be "boat-only", "open" or unset');

  // Where snapshot downloads may point. Unset: exports are refused until it's set (the stand-in's own host locally).
  const exportHosts = (env.BOAT_EXPORT_HOSTS ?? (standIn ? base!.hostname : "")).split(",").map((host) => host.trim().toLowerCase()).filter(Boolean);
  for (const host of exportHosts) {
    const baseHost = host.replace(SHARD_PATTERN, "$1$2");
    if (!DOMAIN.test(baseHost) && !(standIn && LOOPBACK.has(host))) {
      problems.push(`BOAT_EXPORT_HOSTS: ${host} must be a host name or a bucket*.domain pattern`);
    }
  }

  if (problems.length || !base || !start) return { config: null, problem: problems.join("; ") };
  return { config: { live: !standIn, base, apiKey, accountKey, start, inboundBoatOnly: inbound !== "open", exportHosts }, problem: null };
}

export const boatAdapter: ProviderAdapter<BoatConfig> = {
  id: "boat",
  settings: ["BOAT_LIVE", "BOAT_API_BASE", "BOAT_API_KEY", "BOAT_ACCOUNT_KEY", "BOAT_TEMPLATE", "BOAT_INBOUND", "BOAT_EXPORT_HOSTS", ...SETUP_SETTINGS],
  // The broker's settings had boat's names before there was more than one provider.
  brokerAliases: { url: "BOAT_BROKER_URL", secret: "BOAT_BROKER_SECRET", relayWakeSecret: "BOAT_RELAY_WAKE_SECRET" },
  parse: parseBoat,
  live: (config) => config.live,
  create: (config, deps) => new BoatProvider(new BoatClient(config, () => weeklySpend(deps.db))),
};
