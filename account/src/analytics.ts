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

function parseIpv4(raw: string): [number, number, number, number] | null {
  const parts = raw.split(".");
  if (parts.length !== 4) return null;
  const out: number[] = [];
  for (const part of parts) {
    if (!/^(?:0|[1-9]\d{0,2})$/.test(part)) return null;
    const n = Number(part);
    if (n > 255) return null;
    out.push(n);
  }
  return out as [number, number, number, number];
}

function parseIpv6(raw: string): number[] | null {
  const lower = raw.toLowerCase();
  const halves = lower.split("::");
  if (halves.length > 2) return null;
  const parseSide = (side: string, allowIpv4Tail: boolean): number[] | null => {
    if (side === "") return [];
    const tokens = side.split(":");
    const groups: number[] = [];
    for (let i = 0; i < tokens.length; i++) {
      const token = tokens[i]!;
      if (allowIpv4Tail && i === tokens.length - 1 && token.includes(".")) {
        const v4 = parseIpv4(token);
        if (!v4) return null;
        groups.push((v4[0] << 8) | v4[1], (v4[2] << 8) | v4[3]);
      } else {
        if (!/^[0-9a-f]{1,4}$/.test(token)) return null;
        groups.push(Number.parseInt(token, 16));
      }
    }
    return groups;
  };
  if (halves.length === 1) {
    const groups = parseSide(halves[0]!, true);
    return groups && groups.length === 8 ? groups : null;
  }
  const left = parseSide(halves[0]!, false);
  const right = parseSide(halves[1]!, true);
  if (!left || !right) return null;
  const missing = 8 - left.length - right.length;
  if (missing < 1) return null;
  return [...left, ...Array<number>(missing).fill(0), ...right];
}

function shortenIpv4([a, b, c]: [number, number, number, number]): string {
  if (
    a === 0 ||
    a === 10 ||
    (a === 100 && b >= 64 && b <= 127) || // Tailscale / CGNAT (100.64.0.0/10)
    a === 127 ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 0 && c === 0) ||
    (a === 192 && b === 168) ||
    (a === 198 && (b === 18 || b === 19)) ||
    a >= 224
  ) {
    return PLACEHOLDER_IP;
  }
  return `${a}.${b}.${c}.0`;
}

/** Shorten a client address to /24 (IPv4) or /48 (IPv6), or use the placeholder. */
export function shortenIp(raw: string): string {
  const trimmed = raw.trim();
  const kind = isIP(trimmed);
  if (kind === 4) {
    const v4 = parseIpv4(trimmed);
    return v4 ? shortenIpv4(v4) : PLACEHOLDER_IP;
  }
  if (kind === 6) {
    const g = parseIpv6(trimmed);
    if (!g) return PLACEHOLDER_IP;
    // IPv4-mapped IPv6 (::ffff:a.b.c.d) counts as IPv4.
    if (g[0] === 0 && g[1] === 0 && g[2] === 0 && g[3] === 0 && g[4] === 0 && g[5] === 0xffff) {
      return shortenIpv4([g[6]! >> 8, g[6]! & 0xff, g[7]! >> 8, g[7]! & 0xff]);
    }
    const g0 = g[0]!;
    const g1 = g[1]!;
    const g2 = g[2]!;
    if (
      g0 === 0x2002 || // A 6to4 /48 contains the entire IPv4 address in the next two groups.
      (g0 === 0 && g1 === 0 && g2 === 0) ||
      (g0 & 0xfe00) === 0xfc00 ||
      (g0 & 0xffc0) === 0xfe80 ||
      (g0 & 0xff00) === 0xff00 ||
      (g0 === 0x0100 && g1 === 0 && g2 === 0 && g[3] === 0)
    ) {
      return PLACEHOLDER_IP;
    }
    const prefix = [g0, g1, g2];
    while (prefix.length > 1 && prefix[prefix.length - 1] === 0) prefix.pop();
    return `${prefix.map((n) => n.toString(16)).join(":")}::`;
  }
  return PLACEHOLDER_IP;
}

type Body = Record<string, unknown>;
type Value = string | number | boolean;
const object = (value: unknown): value is Body =>
  value !== null && typeof value === "object" && !Array.isArray(value);

interface OpenPanelEvent {
  name: string;
  profileId?: string;
  properties: Record<string, Value>;
}

interface Track extends OpenPanelEvent {
  profileId: string;
}

async function postOpenPanel(
  config: OpenPanelConfig,
  event: OpenPanelEvent,
  signal: AbortSignal,
  clientIp: string | null,
): Promise<void> {
  const headers: Record<string, string> = {
    "content-type": "application/json",
    "openpanel-client-id": config.clientId,
    "openpanel-client-secret": config.clientSecret,
  };
  if (clientIp !== null) {
    headers["x-client-ip"] = clientIp;
    headers["user-agent"] = "Kuvo server/1.0";
  }
  const response = await fetch(config.trackUrl, {
    method: "POST",
    headers,
    body: JSON.stringify({ type: "track", payload: event }),
    redirect: "error",
    signal,
  });
  await response.body?.cancel();
  if (!response.ok) throw new Error("OpenPanel refused event");
}

function clean(value: unknown, now: number, clientIp: string): { event: Track | null; droppedProperties: number } {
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
      // OpenPanel uses __ip for country/region; only the shortened address (/24 or /48) leaves here.
      __ip: clientIp,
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
    const clientIp = shortenIp(ip);
    const tracks: Track[] = [];
    let droppedProperties = 0;
    const counts = new Map<string, number>();
    for (const item of body.events) {
      const { event, droppedProperties: dropped } = clean(item, now, clientIp);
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
        const results = await Promise.allSettled(tracks.slice(i, i + 8).map((event) => this.forward(event, clientIp, signal)));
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

  private forward(event: Track, clientIp: string, signal: AbortSignal): Promise<void> {
    return postOpenPanel(this.#config, event, signal, clientIp);
  }
}

/** A waitlist sign-up's source: letters, digits and -_., at most 40, or null. */
export function parseWaitlistSource(value: unknown): string | null {
  return typeof value === "string" && /^[A-Za-z0-9._,-]{1,40}$/.test(value) ? value : null;
}

/**
 * Counts one new release-list sign-up in OpenPanel: only the list and, when it's a short safe
 * value, the source it came from. Fire and forget: a slow or failing OpenPanel never touches the
 * sign-up, and nothing about the person or their request is sent.
 */
export function trackWaitlistJoin(config: OpenPanelConfig | null, list: string, source?: unknown): void {
  if (!config) return;
  const properties: Record<string, Value> = { list };
  const cleanSource = parseWaitlistSource(source);
  if (cleanSource) properties.source = cleanSource;
  void postOpenPanel(config, { name: "waitlist_join", properties }, AbortSignal.timeout(5_000), null).catch(() => {
    console.error("analytics: OpenPanel delivery failed");
  });
}
