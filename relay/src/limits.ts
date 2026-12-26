import { addressGroup } from './address.ts';

// So many a group may start an hour, refilled evenly, with all of them at once to start with.
export class PerHour {
  private readonly buckets = new Map<string, { tokens: number; at: number }>();
  private readonly perHour: number;
  private readonly now: () => number;
  private readonly groupsAtMost: number;

  constructor(perHour: number, now: () => number = Date.now, groupsAtMost = 100_000) {
    this.perHour = perHour;
    this.now = now;
    this.groupsAtMost = groupsAtMost;
  }

  // Whether `address` may start one more now; if so, it's counted.
  take(address: string): boolean {
    const group = addressGroup(address);
    const now = this.now();
    const bucket = this.buckets.get(group);
    const tokens = bucket ? Math.min(this.perHour, bucket.tokens + ((now - bucket.at) / 3_600_000) * this.perHour) : this.perHour;
    if (tokens < 1) return false;
    // Newest last, so the one that started something longest ago goes first when there are too many.
    this.buckets.delete(group);
    this.buckets.set(group, { tokens: tokens - 1, at: now });
    if (this.buckets.size > this.groupsAtMost) this.buckets.delete(this.buckets.keys().next().value!);
    return true;
  }
}

// Only first claims reach this counter. Reset on the first request of a new UTC day,
// with the same process lifetime as the hourly limits. No sweeps or saved addresses.
export class SetupStarts {
  private readonly hourly: PerHour;
  private readonly daily = new Map<string, number>();
  private day = -1;
  private readonly now: () => number;
  private readonly limits: { network: number; prefix: number };

  constructor(hourly = 20, limits = { network: 40, prefix: 100 }, now: () => number = Date.now) {
    this.hourly = new PerHour(hourly, now);
    this.limits = limits;
    this.now = now;
  }

  take(address: string): boolean {
    const day = Math.floor(this.now() / 86_400_000);
    if (day !== this.day) {
      this.daily.clear();
      this.day = day;
    }
    const network = addressGroup(address);
    const prefix = addressGroup(address, 48);
    const starts = this.daily.get(network) ?? 0;
    const total = this.daily.get(prefix) ?? 0;
    if (starts >= this.limits.network || total >= this.limits.prefix || !this.hourly.take(address)) return false;
    this.daily.set(network, starts + 1);
    if (prefix !== network) this.daily.set(prefix, total + 1);
    // Two keys per possible setup. Bound even the counts of failed disk writes.
    while (this.daily.size > 500_000) this.daily.delete(this.daily.keys().next().value!);
    return true;
  }
}
