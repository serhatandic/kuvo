// Boat's lifecycle-only API. No command, file-write, agent or credential endpoints.
// https://docs.boat.dev/api/v1 and the sandbox lifecycle reference.
import type { BoatSize } from "./plans.ts";

export type BoatAlarmKind = "boat_balance" | "boat_refused" | "boat_starts";
export interface BoatAlarm { kind: BoatAlarmKind; reason: string }
export interface BoatWatch { alarms(): Promise<BoatAlarm[]> }
export const noBoatWatch: BoatWatch = { alarms: async () => [] };

export interface BoatConfig {
  base: URL;
  apiKey: string;
  template: string;
  brokerUrl: URL;
  brokerSecret: string;
  relayWakeSecret: string;
  /** Host-enforced allowlist, not an in-guest firewall. */
  allow: string[];
  exportHosts: string[];
}
export interface Machine { id: string; state: string; labels?: Record<string, string> }
export class BoatError extends Error {
  readonly status: number;
  readonly retrySeconds: number;
  constructor(status: number, retrySeconds: number) {
    super(`Boat HTTP ${status}`);
    this.status = status; this.retrySeconds = retrySeconds;
  }
}
export class BoatClient implements BoatWatch {
  private refused = false;
  private readonly config: BoatConfig;
  private readonly weeklySpend: () => number;
  constructor(config: BoatConfig, weeklySpend = () => 0) { this.config = config; this.weeklySpend = weeklySpend; }

  private async request(method: string, path: string, body?: object, key?: string): Promise<any> {
    const headers = new Headers({ authorization: `Bearer ${this.config.apiKey}`, "content-type": "application/json" });
    if (key) headers.set("idempotency-key", key);
    const response = await fetch(`${this.config.base.toString().replace(/\/$/, "")}${path}`, {
      method, headers, body: body === undefined ? undefined : JSON.stringify(body),
      redirect: "error", signal: AbortSignal.timeout(20_000),
    });
    const value = await response.json().catch(() => null) as {ok?: boolean; retryAfterSeconds?: number} | null;
    if (!response.ok || value?.ok !== true) {
      const retry = Number(response.headers.get("retry-after") ?? value?.retryAfterSeconds ?? 30);
      throw new BoatError(response.status, Number.isFinite(retry) ? Math.max(1, retry) : 30);
    }
    return value;
  }
  async find(rental: string): Promise<Machine | undefined> {
    let cursor: string | null = null;
    const matches: Machine[] = [];
    do {
      const answer = await this.request("GET", `/sandboxes?label=${encodeURIComponent(`kuvo-rental=${rental}`)}${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`);
      matches.push(...(answer.sandboxes as Machine[]).filter(m => m.labels?.["kuvo-rental"] === rental));
      if (answer.pageInfo?.nextCursor === cursor && cursor !== null) throw new Error("Boat pagination did not advance");
      cursor = answer.pageInfo?.nextCursor ?? null;
    } while (cursor);
    if (matches.length > 1) throw new Error("Multiple machines for one rental; manual reconciliation needed");
    return matches[0];
  }
  async create(rental: string, size: BoatSize, ttlSeconds: number, claim: string, broker: string): Promise<Machine> {
    try {
      return (await this.request("POST", "/sandboxes", {
        type: size, ttlSeconds, from: this.config.template, noEnv: true, visibility: "private",
        network: { mode: "allow", allow: this.config.allow, inbound: "boat-only" },
        labels: { "kuvo-rental": rental }, name: rental,
        env: { KUVO_RENTAL_ID: rental, KUVO_RENTAL_CLAIM: claim, KUVO_RENTAL_BROKER: broker },
      }, rental)).sandbox;
    } catch (error) {
      if (error instanceof BoatError && [402, 403, 429, 503].includes(error.status)) this.refused = true;
      throw error;
    }
  }
  async get(id: string): Promise<Machine> { return (await this.request("GET", this.path(id))).sandbox; }
  async stop(id: string): Promise<void> { await this.request("POST", `${this.path(id)}/stop`); }
  async resume(id: string, size: BoatSize, ttlSeconds: number): Promise<void> {
    await this.request("POST", `${this.path(id)}/resume`, { type: size, ttlSeconds });
  }
  async lease(id: string, ttlSeconds: number): Promise<void> { await this.request("PATCH", this.path(id), { ttlSeconds }); }
  async delete(id: string): Promise<void> {
    try { await this.request("DELETE", this.path(id)); }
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
      if (parsed.username || parsed.password || parsed.hash || !this.config.exportHosts.includes(parsed.hostname) ||
          !(parsed.protocol === "https:" || parsed.protocol === "http:" && parsed.origin === this.config.base.origin && parsed.hostname === "127.0.0.1")) throw new Error("Unexpected snapshot storage origin");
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
  async alarms(): Promise<BoatAlarm[]> {
    const alarms: BoatAlarm[] = this.refused ? [{ kind: "boat_refused", reason: "Boat refused provisioning" }] : [];
    this.refused = false;
    try {
      const limits = await this.request("GET", "/limits");
      if (limits.canStart !== true || limits.activeSandboxes >= limits.maxActiveSandboxes) {
        alarms.push({ kind: "boat_refused", reason: "Boat cannot start more machines" });
      }
      const forecast = this.weeklySpend();
      const credit = limits.planIncluded?.vmHoursRemaining * 0.036 || 0;
      if (typeof limits.wallet?.balanceDollars === "number" && limits.wallet.balanceDollars + credit < forecast) {
        alarms.push({ kind: "boat_balance", reason: "Boat funds below seven days of reserved compute" });
      }
      if (["minute", "hour", "day"].some(window => {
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
