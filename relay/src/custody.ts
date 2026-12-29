// Short-lived durable custody of peer-encrypted sends. The relay has only the setup's public
// signing roster, never the peer's encryption keys. A receipt confirms durable storage, not delivery.
import { createPublicKey, verify } from 'node:crypto';
import { chmodSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { readBody } from './body.ts';
import type { SetupLeases } from './leases.ts';

export type WakeRental = (setup: string, recipient: string, held: boolean) => Promise<boolean>;
export function wakeClient(endpoint: URL, secret: string): WakeRental {
  if (!(endpoint.protocol === 'https:' || (endpoint.protocol === 'http:' && ['127.0.0.1','localhost','kuvoaccount-custody'].includes(endpoint.hostname))) || endpoint.pathname !== "/v1/rentals/wake-from-relay" || endpoint.username || endpoint.password || endpoint.search || endpoint.hash || secret.length < 32)
    throw new Error('Invalid custody wake endpoint or secret');
  return async (setupId, computerKey, held) => {
    const response = await fetch(endpoint, { method: 'POST', headers: { authorization: `Bearer ${secret}`, 'content-type': 'application/json' },
      redirect: 'error', signal: AbortSignal.timeout(5000), body: JSON.stringify({setupId, computerKey, held}) });
    return response.status === 202;
  };
}
// Older relays stored 1 on acceptance and retried only 0. All new rows
// have a nonzero value from insertion, even if the relay stops mid-request.
const wakeCode = { accepted: 1, refused: 2, pending: 3, unavailable: 4 } as const;
type WakeState = keyof typeof wakeCode;
function recorded(code: unknown): WakeState {
  if (code === wakeCode.accepted) return 'accepted';
  if (code === wakeCode.refused) return 'refused';
  if (code === wakeCode.pending) return 'pending';
  return 'unavailable';
}
const SHARE_MS = 10_000;
const RECEIPT_WAIT_MS = 500;
type Attempt = {setup: string; until: number; result: Promise<WakeState>};

const DOMAIN = Buffer.from('kuvo-link custody v1\0');
const ED_SPKI = Buffer.from('302a300506032b6570032100', 'hex');
const ID = /^[A-Za-z0-9_-]{6,80}$/;
const KEY = /^[A-Za-z0-9_-]{43}$/;
const SETUP = /^set_[A-Za-z0-9_-]{22}$/;
const DECISION_BYTES = 4096;
const DECISION_MS = 24 * 60 * 60_000;
const MAX_REQUEST = 48 * 1024;
const MAX_SIGNED = MAX_REQUEST * 3 / 4;
const DEFAULTS = { messageBytes: 24 * 1024, setupCount: 32, setupBytes: 256 * 1024,
  totalCount: 4096, totalBytes: 16 * 1024 * 1024, ttlMs: 5 * 60_000 };
export type CustodyLimits = Partial<typeof DEFAULTS>;
interface Stored { sender: string; id: string; recipient: string; payload: Uint8Array | null; expires: number }
const valid = (value: unknown, pattern: RegExp): value is string => typeof value === 'string' && pattern.test(value);
const object = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value);
function decode(value: unknown, max: number): Buffer | undefined {
  if (typeof value !== 'string' || value.length > Math.ceil(max * 4 / 3) || !/^[A-Za-z0-9_-]+$/.test(value)) return undefined;
  const bytes = Buffer.from(value, 'base64url');
  return bytes.length <= max && bytes.toString('base64url') === value ? bytes : undefined;
}

// The relay checks the outer Mail framing. Only the other computer can
// authenticate the sealed content, including a decision about a draft.
function mail(bytes: Buffer) {
  return bytes.length >= 53 && bytes[0] === 5 && bytes.readUInt32BE(1) === 0;
}

export class Custody {
  private readonly db: DatabaseSync;
  private readonly limits: typeof DEFAULTS;
  private readonly leases: SetupLeases;
  private readonly now: () => number;
  private readonly wake?: WakeRental;
  private readonly starts = new Map<string, Attempt>();
  private readonly pending = new Map<number | bigint, Promise<WakeState>>();
  private starting = 0;
  private readonly unsubscribe: () => void;

  constructor(folder: string, leases: SetupLeases, now: () => number = Date.now, limits: CustodyLimits = {}, wake?: WakeRental) {
    this.leases = leases;
    this.now = now;
    this.wake = wake;
    this.limits = { ...DEFAULTS, ...limits };
    mkdirSync(folder, { recursive: true, mode: 0o700 });
    const path = join(folder, 'custody.sqlite');
    this.db = new DatabaseSync(path);
    chmodSync(path, 0o600);
    this.db.exec(`PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;
      CREATE TABLE IF NOT EXISTS held (
        sequence INTEGER PRIMARY KEY, setup TEXT NOT NULL, sender TEXT NOT NULL, recipient TEXT NOT NULL,
        id TEXT NOT NULL, payload BLOB, expires INTEGER NOT NULL, woken INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
        UNIQUE(setup, sender, id)
      );
      CREATE INDEX IF NOT EXISTS held_expiry ON held(expires);
      CREATE INDEX IF NOT EXISTS held_recipient ON held(setup, recipient, sequence);
      CREATE TABLE IF NOT EXISTS decisions (
        sequence INTEGER PRIMARY KEY, setup TEXT NOT NULL, sender TEXT NOT NULL, recipient TEXT NOT NULL,
        id TEXT NOT NULL, receipt BLOB NOT NULL, expires INTEGER NOT NULL, UNIQUE(setup, sender, id)
      );
      CREATE INDEX IF NOT EXISTS decisions_expiry ON decisions(expires);
      CREATE INDEX IF NOT EXISTS decisions_setup ON decisions(setup,sequence);`);
    this.expire();
    // An interrupted attempt has no known outcome. Never start it again.
    this.db.prepare('UPDATE held SET woken=? WHERE woken IN (0,?)').run(wakeCode.unavailable, wakeCode.pending);
    this.unsubscribe = leases.onMembershipChange((setup, member) => {
      this.starts.delete(`${setup}:${member}`);
      this.db.prepare('DELETE FROM held WHERE setup=? AND (sender=? OR recipient=?)').run(setup, member, member);
      this.db.prepare('DELETE FROM decisions WHERE setup=? AND (sender=? OR recipient=?)').run(setup, member, member);
    });
  }
  expire() {
    const now=this.now();
    this.db.prepare('DELETE FROM held WHERE expires<=?').run(now);
    this.db.prepare('DELETE FROM decisions WHERE expires<=?').run(now);
    for (const [key,value] of this.starts) if (value.until <= now) this.starts.delete(key);
  }

  // A receipt has a separate budget. Keeping it cannot fill the sender's
  // queue. Evict by insertion order even when the wall clock moves back.
  private keepDecision(setup: string, sender: string, recipient: string, id: string, receipt: Buffer) {
    this.db.exec('BEGIN IMMEDIATE');
    try {
      const released = this.db.prepare(`UPDATE held SET payload=NULL
        WHERE setup=? AND sender=? AND recipient=? AND id=? AND payload IS NOT NULL`)
        .run(setup, sender, recipient, id);
      // No matching live row means this is a stray or repeated ack. Never
      // create a decision for it, replace an answer or extend its lifetime.
      if (released.changes) {
        this.db.prepare(`INSERT INTO decisions(setup,sender,recipient,id,receipt,expires)
          VALUES(?,?,?,?,?,?) ON CONFLICT(setup,sender,id) DO NOTHING`)
          .run(setup, sender, recipient, id, receipt, this.now() + DECISION_MS);
        this.db.prepare(`DELETE FROM decisions WHERE sequence IN (
          SELECT sequence FROM decisions WHERE setup=? ORDER BY sequence DESC LIMIT -1 OFFSET ?
        )`).run(setup, this.limits.setupCount);
        const total = this.db.prepare('SELECT count(*) AS n FROM decisions').get()!;
        const excess = Number(total.n) - this.limits.totalCount;
        if (excess > 0) this.db.prepare(`DELETE FROM decisions WHERE sequence IN (
          SELECT sequence FROM decisions ORDER BY sequence LIMIT ?
        )`).run(excess);
      }
      this.db.exec('COMMIT');
    } catch (error) {
      try { this.db.exec('ROLLBACK'); } catch { /* SQLite may have rolled back a failed write already. */ }
      throw error;
    }
  }

  // Only a fresh hold or a signed wake can get here. A burst for one
  // computer shares the broker request, including a refusal or timeout.
  private start(setup: string, recipient: string, held: boolean): Attempt | undefined {
    const key = `${setup}:${recipient}`;
    const prior = this.starts.get(key);
    if (prior) return prior;
    // The HTTP lane admits up to 64 requests. Keep this bound even when
    // a hold returned before the broker answered.
    if (!this.wake || this.starting >= 64 || this.starts.size >= this.limits.totalCount ||
        [...this.starts.values()].filter(value => value.setup === setup).length >= this.limits.setupCount) return;
    this.starting++;
    const result = Promise.resolve().then(() => this.wake!(setup, recipient, held))
      .then<WakeState, WakeState>(ok => ok ? 'accepted' : 'refused', () => 'unavailable')
      .finally(() => { this.starting--; });
    const attempt = {setup, until: this.now() + SHARE_MS, result};
    this.starts.set(key, attempt);
    return attempt;
  }

  // The signed hold has already committed. Record the answer for a duplicate
  // even if the HTTP sender leaves. A late answer cannot affect a new hold.
  private async heldWake(setup: string, recipient: string, sequence: number | bigint, expires: number, modern: boolean) {
    const start = this.start(setup, recipient, true);
    const saved: Promise<WakeState> = (start?.result ?? Promise.resolve<WakeState>('unavailable')).then(state => {
      // SQLite may reuse a deleted row's sequence, even in the same millisecond.
      if (this.pending.get(sequence) !== saved) return state;
      this.pending.delete(sequence);
      this.db.prepare('UPDATE held SET woken=? WHERE sequence=? AND expires=? AND woken=?')
        .run(wakeCode[state], sequence, expires, wakeCode.pending);
      return state;
    }).catch((): WakeState => 'unavailable');
    this.pending.set(sequence, saved);
    if (!modern) return undefined;
    // Leave time for the receipt itself. Only the first half second of a
    // shared start can delay a hold. A slow broker never blocks the batch.
    if (!start) return saved;
    const remaining = Math.min(RECEIPT_WAIT_MS, Math.max(0, start.until - SHARE_MS + RECEIPT_WAIT_MS - this.now()));
    let timer: NodeJS.Timeout | undefined;
    const pending = new Promise<WakeState>(resolve => { timer = setTimeout(() => resolve('pending'), remaining); });
    try { return await Promise.race([saved, pending]); }
    finally { clearTimeout(timer); }
  }

  // Drain only work already in flight. Never scan the store for more wakes.
  async wakePending() { await Promise.all(this.pending.values()); }
  async close() { this.unsubscribe(); await this.wakePending(); this.db.close(); }

  async handle(request: IncomingMessage, response: ServerResponse) {
    const reply = (status: number, body: object = {}) => response.writeHead(status, {
      'content-type': 'application/json', 'cache-control': 'no-store',
    }).end(JSON.stringify(body));
    if (request.method !== 'POST') return reply(405);
    let envelope: unknown;
    try {
      const sent = await readBody(request, MAX_REQUEST);
      if (!sent) return reply(413);
      envelope = JSON.parse(sent.toString());
    } catch { return reply(400); }
    if (!object(envelope)) return reply(400);
    // The exact signed JSON can travel as text. The sealed payload inside is already
    // base64url. Older boxes wrap the same signed bytes in another layer of base64url.
    if ('json' in envelope && ('data' in envelope || typeof envelope.json !== 'string')) return reply(400);
    const data = typeof envelope.json === 'string' ? Buffer.from(envelope.json) : decode(envelope.data, MAX_SIGNED);
    if (data && data.length > MAX_SIGNED) return reply(413);
    const signature = decode(envelope.signature, 64);
    if (!data || !signature || signature.length !== 64) return reply(400);
    let body: unknown;
    try { body = JSON.parse(data.toString()); } catch { return reply(400); }
    if (!object(body)) return reply(400);
    const { action, setup, computer, at } = body;
    if (!valid(setup, SETUP) || !valid(computer, KEY) || typeof at !== 'number' || !Number.isSafeInteger(at) ||
        Math.abs(at - this.now()) > 30_000) return reply(400);
    const roster = this.leases.signingRoster(setup);
    if (roster === 'unavailable') return reply(503);
    if (roster === 'missing') return reply(403);
    const sign = roster[computer];
    if (!sign) return reply(403);
    try {
      const publicKey = createPublicKey({ key: Buffer.concat([ED_SPKI, Buffer.from(sign, 'base64url')]), format: 'der', type: 'spki' });
      if (!verify(null, Buffer.concat([DOMAIN, data]), publicKey, signature)) return reply(403);
    } catch { return reply(403); }
    this.expire();
    if (action === 'wake') {
      const {recipient} = body;
      if (!valid(recipient, KEY) || recipient === computer) return reply(400);
      if (!roster[recipient]) return reply(403);
      if (!this.wake) return reply(503);
      const start = this.start(setup, recipient, false);
      if (!start) return reply(429);
      return (await start.result) === 'accepted' ? reply(202, {accepted:true}) : reply(503);
    }
    if (action === 'receipt') {
      const {recipient, id} = body;
      if (!valid(id, ID) || !valid(recipient, KEY) || recipient === computer) return reply(400);
      if (!roster[recipient]) return reply(403);
      const decision = this.db.prepare(`SELECT receipt FROM decisions
        WHERE setup=? AND sender=? AND recipient=? AND id=?`).get(setup, computer, recipient, id);
      if (decision) return reply(200, {state:'taken', receipt:Buffer.from(decision.receipt as Uint8Array).toString('base64url')});
      const row = this.db.prepare(`SELECT expires,payload IS NULL AS taken FROM held
        WHERE setup=? AND sender=? AND recipient=? AND id=?`).get(setup, computer, recipient, id);
      if (!row) return reply(200, {state:'missing'});
      return reply(200, row.taken ? {state:'taken'} : {state:'held', expires:row.expires});
    }
    if (action === 'hold') {
      const { id, recipient } = body;
      if (body.wake !== undefined && typeof body.wake !== 'boolean') return reply(400);
      if (!valid(id, ID) || !valid(recipient, KEY) || recipient === computer) return reply(400);
      if (!roster[recipient]) return reply(403);
      const bytes = decode(body.payload, this.limits.messageBytes);
      if (!bytes) return reply(413);
      if (!mail(bytes)) return reply(400);
      const modern = 'json' in envelope;
      const prior = this.db.prepare('SELECT recipient,expires,woken FROM held WHERE setup=? AND sender=? AND id=?').get(setup, computer, id)
        ?? this.db.prepare('SELECT recipient,expires FROM decisions WHERE setup=? AND sender=? AND id=?').get(setup, computer, id);
      // Each authenticated sender has its own stable operation IDs. First ciphertext wins;
      // re-encryption on retry must not replace it or extend the TTL.
      if (prior) return prior.recipient === recipient ? reply(200, {
        held: true, expires: prior.expires, wake: modern ? recorded(prior.woken) : undefined,
      }) : reply(409);
      const setupUse = this.db.prepare('SELECT count(*) AS count,coalesce(sum(length(payload)),0) AS bytes FROM held WHERE setup=?').get(setup)!;
      const total = this.db.prepare('SELECT count(*) AS count,coalesce(sum(length(payload)),0) AS bytes FROM held').get()!;
      if (Number(setupUse.count) >= this.limits.setupCount || Number(setupUse.bytes) + bytes.length > this.limits.setupBytes ||
          Number(total.count) >= this.limits.totalCount || Number(total.bytes) + bytes.length > this.limits.totalBytes) return reply(429);
      // A batch from the same sender to a waking peer shares the first pending cutoff. If
      // the wake fails, a later send cannot survive the earlier one merely by a few seconds.
      const older = this.db.prepare('SELECT min(expires) AS expires FROM held WHERE setup=? AND sender=? AND recipient=? AND payload IS NOT NULL').get(setup,computer,recipient);
      const expires = Math.min(this.now() + this.limits.ttlMs, Number(older?.expires ?? Infinity));
      // A sender already starting this computer can add a draft without
      // spending another wake, even after the shared ten-second interval.
      const ask = body.wake !== false && this.wake !== undefined;
      const row = this.db.prepare('INSERT INTO held(setup,sender,recipient,id,payload,expires,woken) VALUES(?,?,?,?,?,?,?)')
        .run(setup, computer, recipient, id, bytes, expires, ask ? wakeCode.pending : wakeCode.unavailable);
      const wake = ask ? await this.heldWake(setup, recipient, row.lastInsertRowid, expires, modern)
        : modern ? 'unavailable' : undefined;
      return reply(201, { held: true, expires, wake });
    }
    if (action === 'take') {
      // A marked take reads only the oldest live row. Suppress its payload if this
      // recipient still has it (e.g. a lost ack response). No cursor is saved or
      // advanced by a read. A restart or failed commit can always ask with null.
      const {head} = body;
      if (head !== undefined && head !== null && (!object(head) || !valid(head.sender, KEY)
          || !valid(head.id, ID) || !Number.isSafeInteger(head.expires))) return reply(400);
      const pending = this.db.prepare('SELECT sender,id,payload,expires FROM held WHERE setup=? AND recipient=? AND payload IS NOT NULL ORDER BY sequence');
      // Node 22 before 22.13 only offers all(). The setup byte limit bounds that read.
      const rows = pending.iterate?.(setup, computer) ?? pending.all(setup, computer);
      const messages = [];
      const removed = [];
      for (const row of rows as unknown as Iterable<Stored>) {
        if (!roster[row.sender]) {
          removed.push(row);
          continue;
        }
        const {sender,id,expires} = row;
        const have = head && head.sender === sender && head.id === id && head.expires === expires;
        messages.push({sender, id, expires, payload:have ? undefined : Buffer.from(row.payload!).toString('base64url')});
        if (head !== undefined) break;
      }
      for (const row of removed) {
        this.db.prepare('DELETE FROM held WHERE setup=? AND sender=? AND id=?').run(setup, row.sender, row.id);
      }
      return reply(200, { messages });
    }
    if (action === 'ack') {
      const { sender, id } = body;
      if (!valid(sender, KEY) || !valid(id, ID)) return reply(400);
      // Removal already released the row. Let the authenticated recipient
      // finish a delayed ack and take other senders' messages.
      if (!roster[sender]) return reply(200, { acknowledged: true });
      if (body.receipt !== undefined) {
        if (typeof body.receipt === 'string' && body.receipt.length > Math.ceil(DECISION_BYTES * 4 / 3)) return reply(413);
        const decision = decode(body.receipt, DECISION_BYTES);
        if (!decision || !mail(decision)) return reply(400);
        this.keepDecision(setup, sender, computer, id, decision);
      } else {
        // A bare release can suppress a duplicate, never confirm delivery.
        this.db.prepare('UPDATE held SET payload=NULL WHERE setup=? AND recipient=? AND sender=? AND id=? AND payload IS NOT NULL')
          .run(setup, computer, sender, id);
      }
      return reply(200, { acknowledged: true });
    }
    return reply(400);
  }
}
