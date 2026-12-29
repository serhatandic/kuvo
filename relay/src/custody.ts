// Short-lived durable custody of peer-encrypted sends. The relay has only the setup's public
// signing roster, never the peer's encryption keys. A receipt confirms durable storage, not delivery.
import { createPublicKey, verify } from 'node:crypto';
import { chmodSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { readBody } from './body.ts';
import type { SetupLeases } from './leases.ts';

export type WakeRental = (setup: string, recipient: string) => Promise<boolean>;
export function wakeClient(endpoint: URL, secret: string): WakeRental {
  if (!(endpoint.protocol === 'https:' || (endpoint.protocol === 'http:' && ['127.0.0.1','localhost','kuvoaccount-custody'].includes(endpoint.hostname))) || endpoint.pathname !== "/v1/rentals/wake-from-relay" || endpoint.username || endpoint.password || endpoint.search || endpoint.hash || secret.length < 32)
    throw new Error('Invalid custody wake endpoint or secret');
  return async (setupId, computerKey) => {
    try {
      const response = await fetch(endpoint, { method: 'POST', headers: { authorization: `Bearer ${secret}`, 'content-type': 'application/json' },
        redirect: 'error', signal: AbortSignal.timeout(5000), body: JSON.stringify({setupId, computerKey}) });
      return response.status === 202;
    } catch { return false; }
  };
}
const DOMAIN = Buffer.from('kuvo-link custody v1\0');
const ED_SPKI = Buffer.from('302a300506032b6570032100', 'hex');
const ID = /^[A-Za-z0-9_-]{6,80}$/;
const KEY = /^[A-Za-z0-9_-]{43}$/;
const SETUP = /^set_[A-Za-z0-9_-]{22}$/;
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

export class Custody {
  private readonly db: DatabaseSync;
  private readonly limits: typeof DEFAULTS;
  private readonly leases: SetupLeases;
  private readonly now: () => number;
  private readonly wake?: WakeRental;
  private waking: Promise<void> | null = null;
  private readonly wakeOnly = new Map<string,{ setup:string; until:number; result:Promise<boolean> }>();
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
      CREATE INDEX IF NOT EXISTS held_recipient ON held(setup, recipient, sequence);`);
    this.expire();
  }
  expire() {
    const now=this.now();
    this.db.prepare('DELETE FROM held WHERE expires<=?').run(now);
    for(const [key,value] of this.wakeOnly) if(value.until<=now) this.wakeOnly.delete(key);
  }
  wakePending(): Promise<void> {
    if (!this.wake) return Promise.resolve();
    if (this.waking) return this.waking;
    this.waking = this.wakeRound().finally(() => { this.waking = null; });
    return this.waking;
  }
  private async wakeRound() {
    const wake = this.wake!;
    const rows = this.db.prepare('SELECT sequence,expires,setup,sender,recipient,id FROM held WHERE payload IS NOT NULL AND woken=0 AND expires>? ORDER BY attempts,sequence LIMIT 32').all(this.now());
    const targets = new Map<string, {setup:string; recipient:string; rows:{sequence:number;expires:number}[]}>();
    for (const row of rows) {
      const setup = String(row.setup), recipient = String(row.recipient), sender = String(row.sender);
      const roster = this.leases.signingRoster(setup);
      if (typeof roster !== 'string' && (!roster[sender] || !roster[recipient])) {
        this.db.prepare('DELETE FROM held WHERE setup=? AND sender=? AND id=?').run(setup, sender, row.id!);
        continue;
      }
      // Rotate unavailable setups past the batch limit so others can still wake.
      this.db.prepare('UPDATE held SET attempts=attempts+1 WHERE sequence=?').run(row.sequence!);
      if (typeof roster === 'string') continue;
      const key = `${setup}:${recipient}`;
      const target = targets.get(key) ?? {setup, recipient, rows: []};
      target.rows.push({sequence:Number(row.sequence),expires:Number(row.expires)});
      targets.set(key,target);
    }
    let next = 0;
    const pending = [...targets.values()];
    await Promise.all(Array.from({length:Math.min(8,pending.length)}, async () => {
      while (next < pending.length) {
        const {setup,recipient,rows} = pending[next++]!;
        if (await wake(setup,recipient)) for (const row of rows) {
          this.db.prepare('UPDATE held SET woken=1 WHERE sequence=? AND expires=?').run(row.sequence,row.expires);
        }
      }
    }));
  }
  async close() { await this.waking?.catch(() => {}); this.db.close(); }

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
      const now = this.now();
      const key = `${setup}:${recipient}`;
      let existing = this.wakeOnly.get(key);
      if (!existing) {
        if (this.wakeOnly.size >= this.limits.totalCount || [...this.wakeOnly.values()].filter(value => value.setup === setup).length >= this.limits.setupCount) return reply(429);
        existing = {setup, until: now + 10_000, result: this.wake(setup, recipient)};
        this.wakeOnly.set(key, existing);
      }
      return (await existing.result.catch(() => false)) ? reply(202, {accepted:true}) : reply(503);
    }
    if (action === 'hold') {
      const { id, recipient } = body;
      if (!valid(id, ID) || !valid(recipient, KEY) || recipient === computer) return reply(400);
      if (!roster[recipient]) return reply(403);
      const bytes = decode(body.payload, this.limits.messageBytes);
      if (!bytes) return reply(413);
      // Require enough bytes for a peer-encrypted Noise envelope and reject an empty buffer.
      // The authenticated sender is responsible for sealing it; the relay cannot decrypt it.
      if (bytes.length < 53 || bytes[0] !== 5 || bytes.readUInt32BE(1) !== 0) return reply(400);
      const prior = this.db.prepare('SELECT recipient,expires FROM held WHERE setup=? AND sender=? AND id=?').get(setup, computer, id);
      // Each authenticated sender has its own stable operation IDs. First ciphertext wins;
      // re-encryption on retry must not replace it or extend the TTL.
      if (prior) return prior.recipient === recipient ? reply(200, { held: true, expires: prior.expires }) : reply(409);
      const setupUse = this.db.prepare('SELECT count(*) AS count,coalesce(sum(length(payload)),0) AS bytes FROM held WHERE setup=?').get(setup)!;
      const total = this.db.prepare('SELECT count(*) AS count,coalesce(sum(length(payload)),0) AS bytes FROM held').get()!;
      if (Number(setupUse.count) >= this.limits.setupCount || Number(setupUse.bytes) + bytes.length > this.limits.setupBytes ||
          Number(total.count) >= this.limits.totalCount || Number(total.bytes) + bytes.length > this.limits.totalBytes) return reply(429);
      // A batch from the same sender to a waking peer shares the first pending cutoff. If
      // the wake fails, a later send cannot survive the earlier one merely by a few seconds.
      const older = this.db.prepare('SELECT min(expires) AS expires FROM held WHERE setup=? AND sender=? AND recipient=? AND payload IS NOT NULL').get(setup,computer,recipient);
      const expires = Math.min(this.now() + this.limits.ttlMs, Number(older?.expires ?? Infinity));
      this.db.prepare('INSERT INTO held(setup,sender,recipient,id,payload,expires) VALUES(?,?,?,?,?,?)').run(setup, computer, recipient, id, bytes, expires);
      void this.wakePending().catch(() => {});
      return reply(201, { held: true, expires });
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
      // Leave only a short-lived receipt so a retry of the same hold cannot restore ciphertext.
      this.db.prepare('UPDATE held SET payload=NULL WHERE setup=? AND recipient=? AND sender=? AND id=?').run(setup, computer, sender, id);
      return reply(200, { acknowledged: true });
    }
    return reply(400);
  }
}
