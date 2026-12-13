// boat.dev's lifecycle API, and nothing else: no commands, files, agents or credentials.
// https://docs.boat.dev/api/v1 (read 12-05): base https://boat.dev/api/v1, `Authorization: Bearer
// boat_…`, every answer `{ok, type, …}`, errors `{ok:false, code, error:{code, message, details}}`,
// `Retry-After` on every 429 (and on 409 sandbox_stopping). Recorded shapes: test/boat-samples/.
import type { BoatSize } from "./plans.ts";

export type BoatAlarmKind = "boat_balance" | "boat_refused" | "boat_starts";
export interface BoatAlarm { kind: BoatAlarmKind; reason: string }
export interface BoatWatch { alarms(): Promise<BoatAlarm[]> }
export const noBoatWatch: BoatWatch = { alarms: async () => [] };

export interface BoatConfig {
  /** A real provider (BOAT_LIVE=1), not a loopback stand-in. */
  live: boolean;
  base: URL;
  apiKey: string;
  /** The saved snapshot every rental starts from (scripts: account/boat-template/). */
  template: string;
  brokerUrl: URL;
  brokerSecret: string;
  relayWakeSecret: string;
  /**
   * Whether creates ask boat to take inbound connections only from boat itself. Open outbound
   * either way (boat blocks port 25 in every mode); a host limit needs a boat plan that has them.
   */
  inboundBoatOnly: boolean;
  /** Hosts snapshot download links may point at; none: exports are refused. */
  exportHosts: string[];
}

/**
 * boat's states: init, provisioning, provisioned, cloning, ready, idle, running (up), archiving
 * (stopping), archived (stopped: disk kept), error, cancelled (gone for good).
 */
export interface Machine { id: string; state: string; labels?: Record<string, string> }

/** Where the guest's service finds its rental, written once by boat at first start (`files`). */
export const RENTAL_ENV_FILE = "/tmp/kuvo-rental.env";

export class BoatError extends Error {
  readonly status: number;
  readonly retrySeconds: number;
  /** boat's error code (`rate_limited`, `limit_reached`, `billing_required`, …), when it gave one. */
  readonly code: string | null;
  constructor(status: number, retrySeconds: number, code: string | null = null) {
    super(`Boat HTTP ${status}${code ? ` ${code}` : ""}`);
    this.status = status; this.retrySeconds = retrySeconds; this.code = code;
  }
}

/** Answers that mean boat won't make or start a machine now: sales pause until they clear. */
const REFUSALS = new Set(["billing_required", "credit_required", "limit_reached", "rate_limited", "no_ready_machine", "service_unavailable", "trial_machine_class_not_allowed", "machine_class_plan_required"]);

function retryAfter(header: string | null, body: any): number {
  const given = [header, body?.retryAfterSeconds, body?.retryAfter, body?.error?.details?.retryAfterSeconds]
    .map((value) => Number(value)).find((value) => Number.isFinite(value) && value > 0);
  return Math.min(3600, Math.max(1, Math.ceil(given ?? 30)));
}

export class BoatClient implements BoatWatch {
  private refused = false;
  private readonly config: BoatConfig;
  private readonly weeklySpend: () => number;
  constructor(config: BoatConfig, weeklySpend = () => 0) { this.config = config; this.weeklySpend = weeklySpend; }

  private async request(method: string, path: string, body?: object, headers: Record<string, string> = {}): Promise<any> {
    const sent = new Headers({ authorization: `Bearer ${this.config.apiKey}`, accept: "application/json", ...headers });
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
      const code = typeof value?.code === "string" ? value.code : typeof value?.error?.code === "string" ? value.error.code : null;
      throw new BoatError(response.status, retryAfter(response.headers.get("retry-after"), value), code);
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
   * Makes the rental's machine from the template, under an idempotency key per claim (boat keeps
   * keys 24 hours; a retry sends the same body). No account secrets (`noEnv`), boat keeps no
   * process lists or output (`monitoring: false`). Outbound is open, like a person's own computer:
   * boat blocks port 25, and the template's own rules (boat-template/firewall.nft) keep Kuvo's
   * user off private and metadata addresses. Inbound only from boat when BOAT_INBOUND says so.
   * The claim reaches the guest's service through a file boat writes at first start.
   */
  async create(rental: string, size: BoatSize, ttlSeconds: number, claim: string, broker: string, idempotencyKey: string): Promise<Machine> {
    const settings = { KUVO_RENTAL_ID: rental, KUVO_RENTAL_CLAIM: claim, KUVO_RENTAL_BROKER: broker };
    // Only in the file, not in `env` too: one place boat holds the claim, the one the template reads.
    const answer = await this.watch(this.request("POST", "/sandboxes", {
      type: size, ttlSeconds, from: this.config.template, noEnv: true, monitoring: false,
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
  async exportManifest(id: string): Promise<unknown> {
    const snapshot = (await this.request("GET", `${this.path(id)}/snapshots/latest`)).snapshot;
    if (!snapshot || snapshot.sandboxId !== id || snapshot.status !== "completed" || typeof snapshot.id !== "string") throw new BoatError(409, 30);
    const manifest = await this.request("GET", `/snapshots/${encodeURIComponent(snapshot.id)}/download`);
    if (manifest.sandboxId !== id || manifest.snapshotId !== snapshot.id || manifest.type !== "snapshot.download") throw new Error("Boat snapshot mismatch");
    const url = (given: unknown) => {
      if (typeof given !== "string" || given.length > 4096) throw new Error("Invalid snapshot URL");
      const parsed = new URL(given);
      const standIn = !this.config.live && parsed.protocol === "http:" && parsed.origin === this.config.base.origin && parsed.hostname === "127.0.0.1";
      if (parsed.username || parsed.password || parsed.hash || !(parsed.protocol === "https:" || standIn)) throw new Error("Unexpected snapshot storage origin");
      if (!this.config.exportHosts.includes(parsed.hostname.toLowerCase())) {
        // The host alone (never the signed link), so the owner can add it to BOAT_EXPORT_HOSTS.
        console.error(`Rental export refused: snapshot download host ${parsed.hostname} isn't in BOAT_EXPORT_HOSTS`);
        throw new Error("Unexpected snapshot storage origin");
      }
      return parsed.toString();
    };
    if (!Number.isSafeInteger(manifest.generation) || manifest.generation < 0 || !Array.isArray(manifest.chunks) || !manifest.chunks.length || manifest.chunks.length > 8192) throw new Error("Invalid snapshot chain");
    let total = 0;
    const chunks = manifest.chunks.map((chunk: any) => {
      if (!Number.isSafeInteger(chunk.generation) || chunk.generation < 0 || chunk.generation > manifest.generation ||
          !Number.isSafeInteger(chunk.chunkIndex) || chunk.chunkIndex < 0 || !Number.isSafeInteger(chunk.sizeBytes) || chunk.sizeBytes < 1 ||
          typeof chunk.sha256 !== "string" || !/^[a-f0-9]{64}$/.test(chunk.sha256) || typeof chunk.snapshotId !== "string") throw new Error("Invalid snapshot chunk");
      total += chunk.sizeBytes;
      if (total > 1024 ** 4) throw new Error("Snapshot export too large");
      return {snapshotId:chunk.snapshotId,generation:chunk.generation,chunkIndex:chunk.chunkIndex,sizeBytes:chunk.sizeBytes,sha256:chunk.sha256,signedUrl:url(chunk.signedUrl)};
    });
    return {type:manifest.type,sandboxId:id,snapshotId:snapshot.id,generation:manifest.generation,
      chunks,inventory:manifest.inventory ? {signedUrl:url(manifest.inventory.signedUrl)} : null};
  }
  /** `GET /limits`: whether boat can start more, the wallet, and the start windows. */
  async alarms(): Promise<BoatAlarm[]> {
    const alarms: BoatAlarm[] = this.refused ? [{ kind: "boat_refused", reason: "Boat refused provisioning" }] : [];
    this.refused = false;
    try {
      const limits = await this.request("GET", "/limits");
      if (limits.canStart !== true || limits.startWindowFull === true ||
          (Number.isFinite(limits.maxActiveSandboxes) && limits.activeSandboxes >= limits.maxActiveSandboxes)) {
        alarms.push({ kind: "boat_refused", reason: "Boat cannot start more machines" });
      }
      // Included hours are counted in the default size ($0.036 an hour); they end with boat's billing period.
      const forecast = this.weeklySpend();
      const credit = (Number(limits.planIncluded?.vmHoursRemaining) || 0) * 0.036;
      if (typeof limits.wallet?.balanceDollars === "number" && limits.wallet.balanceDollars + credit < forecast) {
        alarms.push({ kind: "boat_balance", reason: "Boat funds below seven days of reserved compute" });
      }
      if (limits.starts?.unlimited !== true && ["minute", "hour", "day"].some(window => {
        const start = limits.starts?.[window];
        return start && start.limit > 0 && start.used >= 0.8 * start.limit;
      })) alarms.push({ kind: "boat_starts", reason: "Boat starts near included limits" });
    } catch {
      alarms.push({ kind: "boat_refused", reason: "Boat limits could not be checked" });
    }
    return alarms;
  }
  private path(id: string): string { return `/sandboxes/${encodeURIComponent(id)}`; }
}
