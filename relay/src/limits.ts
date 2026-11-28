// Limits per client address: what one address may start (setups, push registrations) in an hour.

// The address limits count by: an IPv4 address as it is, an IPv6 address by its /64, which one
// household or server gets whole (counting each of its addresses would give one sender billions).
export function addressGroup(address: string): string {
  const ip = address.replace(/^::ffff:(?=\d+\.\d+\.\d+\.\d+$)/i, '').replace(/%.*$/, '');
  if (!ip.includes(':')) return ip;
  const [head = '', tail] = ip.split('::');
  const left = head ? head.split(':') : [];
  const right = tail ? tail.split(':') : [];
  const groups = tail === undefined ? left : [...left, ...Array(Math.max(0, 8 - left.length - right.length)).fill('0'), ...right];
  return groups.slice(0, 4).map(group => (parseInt(group, 16) || 0).toString(16)).join(':') + '::/64';
}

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
