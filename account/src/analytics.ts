// The anonymous ingest boundary. No account lookups, disk writes or client headers leave here.
import { createHmac, randomBytes } from "node:crypto";
import { isIP } from "node:net";
import { catalog, isId } from "./analytics-catalog.ts";
import { DAY, HOUR, type Clock } from "./clock.ts";
import { ApiError, secondsUntil } from "./errors.ts";

export interface OpenPanelConfig {
  trackUrl: URL;
  clientId: string;
  clientSecret: string;
}

const MAX_EVENTS = 100;
const MAX_IN_FLIGHT = 4;
const MAX_IPS = 10_000;
const MAX_INSTALLS = 100_000;
const NEW_INSTALLS_PER_IP = 50;
const PLACEHOLDER_IP = "0.0.0.0";

type Body = Record<string, unknown>;
type Value = string | number | boolean;
const object = (value: unknown): value is Body =>
  value !== null && typeof value === "object" && !Array.isArray(value);

interface Track {
  name: string;
  profileId: string;
  properties: Record<string, Value>;
}

function clean(value: unknown, now: number): { event: Track | null; droppedProperties: number } {
  if (!object(value) || typeof value.name !== "string" || !object(value.properties) ||
      typeof value.at !== "number" || !Number.isSafeInteger(value.at)) return { event: null, droppedProperties: 0 };
  const spec = catalog.get(value.name);
  if (!spec) return { event: null, droppedProperties: 0 };
  const props: Record<string, Value> = {};
  let droppedProperties = 0;
  for (const [key, v] of Object.entries(value.properties)) {
    if (spec.fields.get(key)?.(v)) props[key] = v as Value;
    else droppedProperties++;
  }
  // These fields identify the anonymous setup, install and proper version of the event list.
  if (props.surface !== spec.surface || props.schema !== 1 || !isId(props.install_id) ||
      !isId(props.setup_id) || !props.os || !props.cpu || !props.version) return { event: null, droppedProperties };
  if (props.provider === "custom" && props.model !== undefined && props.model !== "other") {
    delete props.model;
    droppedProperties++;
  }
  return { droppedProperties, event: {
    name: value.name,
    profileId: props.setup_id as string,
    properties: {
      ...props,
      platform: props.os,
      event_schema_version: props.schema,
      __timestamp: new Date(Math.max(now - 7 * DAY, Math.min(now, value.at))).toISOString(),
      // OpenPanel uses __ip before the address of the account server, including for geo.
      __ip: PLACEHOLDER_IP,
    },
  } };
}

interface Bucket { hour: number; day: number; at: number }
interface Address extends Bucket { ids: Map<string, number> }

function refill(bucket: Bucket | undefined, now: number, hourly: number, daily: number): Bucket {
  if (!bucket) return { hour: hourly, day: daily, at: now };
  const elapsed = Math.max(0, now - bucket.at);
  return {
    hour: Math.min(hourly, bucket.hour + hourly * elapsed / HOUR),
    day: Math.min(daily, bucket.day + daily * elapsed / DAY),
    at: Math.max(now, bucket.at),
  };
}

function debit(bucket: Bucket, amount: number, hourly: number, daily: number): void {
  const wait = Math.max(0, (amount - bucket.hour) * HOUR / hourly, (amount - bucket.day) * DAY / daily);
  if (wait > 0) refuse(Math.ceil(wait / 1000));
  bucket.hour -= amount;
  bucket.day -= amount;
}

function refuse(retryAfterSeconds: number): never {
  throw new ApiError("rate_limited", { retryAfterSeconds: Math.max(1, retryAfterSeconds) });
}

export class Analytics {
  readonly #config: OpenPanelConfig;
  readonly #clock: Clock;
  readonly #key = randomBytes(32);
  readonly #addresses = new Map<string, Address>();
  readonly #installs = new Map<string, Bucket>();
  #inFlight = 0;

  constructor(config: OpenPanelConfig, clock: Clock) {
    this.#config = config;
    this.#clock = clock;
  }

  prune(): void {
    const now = this.#clock.now();
    for (const [key, bucket] of this.#installs) if (now - bucket.at >= DAY) this.#installs.delete(key);
    for (const [key, address] of this.#addresses) {
      if (now - address.at >= DAY) this.#addresses.delete(key);
    }
  }

  async batch(body: Body, ip: string): Promise<Response> {
    if (!isIP(ip) || !Array.isArray(body.events)) throw new ApiError("invalid_request");
    if (body.events.length > MAX_EVENTS) throw new ApiError("too_large");
    if (this.#inFlight >= MAX_IN_FLIGHT) refuse(1);
    const now = this.#clock.now();
    // No raw addresses even in the maps (the key is random and lives only in this process).
    const address = createHmac("sha256", this.#key).update(ip).digest("hex");
    const before = this.#addresses.get(address);
    if (!before && this.#addresses.size >= MAX_IPS) refuse(60);
    const source = { ...refill(before, now, 6000, 50000), ids: before?.ids ?? new Map<string, number>() };
    // Charge for all submitted events, even when none pass validation.
    debit(source, Math.max(1, body.events.length), 6000, 50000);
    this.#addresses.set(address, source);
    const tracks: Track[] = [];
    let droppedProperties = 0;
    const counts = new Map<string, number>();
    for (const item of body.events) {
      const { event, droppedProperties: dropped } = clean(item, now);
      droppedProperties += dropped;
      if (!event) continue;
      tracks.push(event);
      const id = event.properties.install_id as string;
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    for (const [id, at] of source.ids) if (now - at >= DAY) source.ids.delete(id);
    const newIds = [...counts.keys()].filter((id) => !this.#installs.has(id) && !source.ids.has(id));
    if (source.ids.size + newIds.length > NEW_INSTALLS_PER_IP) {
      const oldest = Math.min(...source.ids.values());
      refuse(Number.isFinite(oldest) ? secondsUntil(oldest + DAY, now) : DAY / 1000);
    }

    // All install quotas must fit before any are committed or forwarded.
    const pending = new Map<string, Bucket>();
    let newInstalls = 0;
    for (const [id, count] of counts) {
      const previous = this.#installs.get(id);
      if (!previous) newInstalls++;
      const bucket = refill(previous, now, 600, 5000);
      debit(bucket, count, 600, 5000);
      pending.set(id, bucket);
    }
    if (this.#installs.size + newInstalls > MAX_INSTALLS) refuse(60);
    for (const id of newIds) source.ids.set(id, now);
    for (const [id, bucket] of pending) this.#installs.set(id, bucket);

    this.#inFlight++;
    try {
      // Bound both concurrent upstream calls and the time of the entire batch.
      const signal = AbortSignal.timeout(10_000);
      for (let i = 0; i < tracks.length; i += 8) {
        const results = await Promise.allSettled(tracks.slice(i, i + 8).map((event) => this.forward(event, signal)));
        if (results.some((result) => result.status === "rejected")) {
          // Never print upstream errors/bodies, credentials or submitted data.
          console.error("analytics: OpenPanel delivery failed");
          return Response.json({ error: "analytics_unavailable" }, { status: 503 });
        }
      }
      return Response.json({ accepted: tracks.length, dropped: body.events.length - tracks.length, dropped_properties: droppedProperties }, { status: 202 });
    } finally {
      this.#inFlight--;
    }
  }

  private async forward(event: Track, signal: AbortSignal): Promise<void> {
    const response = await fetch(this.#config.trackUrl, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "openpanel-client-id": this.#config.clientId,
        "openpanel-client-secret": this.#config.clientSecret,
        "x-client-ip": PLACEHOLDER_IP,
        "user-agent": "Kuvo server/1.0",
      },
      body: JSON.stringify({ type: "track", payload: event }),
      redirect: "error",
      signal,
    });
    await response.body?.cancel();
    if (!response.ok) throw new Error("OpenPanel refused event");
  }
}
