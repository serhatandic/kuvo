// One small record per setup. Only its holder can replace the authorized roster.
//
// What a computer may rely on later (who holds the lease, its term, the roster, the number floor)
// is on disk before it's answered, written off the event loop. A renewal that changes none of
// those only moves the time, and stays in memory: losing it in a crash grants nobody else the
// lease, because after a start nobody may take over until every lease the last run could have
// granted has ended (`RESTART_GRACE_MS`), and each is taken to last as long as it could (`floor`).
//
// A holder that's connected here renews with a few bytes on that connection instead of a signed
// request (`renewOnConnection`): each signed one gives it a pass for that, which says "as I last
// signed", so it can move the time and nothing else. The connection itself keeps the pass, and it
// goes with it: after a restart, a new connection or another holder's claim, the next renewal is a
// signed request again. A pass is never logged or saved.
import { createPublicKey, randomBytes, timingSafeEqual, verify } from 'node:crypto';
import { closeSync, fsyncSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { open, rename, writeFile } from 'node:fs/promises';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { dirname, join } from 'node:path';
import { readBody } from './body.ts';
import { NOTE_BYTES, Removals } from './removals.ts';

const KEY = /^[\w-]{43}$/;
const SETUP = /^set_[\w-]{22}$/;
const DOMAIN = 'kuvo-link setup lease v1\0';
// What a computer's signed documents begin with (`kuvo_wire::documents`).
const DOCUMENT = 'kuvo-link doc v1\0';
const OPERATION = /^[\w-]{22,43}$/;
const LEASE_MS = 60_000;
const RESTART_GRACE_MS = 120_000;
const MAX_REQUEST = 24_000;
// How far a computer's clock may be from this one's: also what keeps a change that was held up on
// its way from counting as said now.
const MAX_SKEW_MS = 30_000;
export const PASS_LENGTH = 16;
// Saves under way or waiting, of all setups; changes waiting behind one setup's save; and setups
// whose last save may or may not have reached the disk. Past any, a change is refused (503) and
// its computer asks again; routine renewals of other setups go on.
const MAX_SAVES = 128;
const MAX_WAITING = 8;
const MAX_IN_DOUBT = 1024;
// Fewer than Node's four file threads, so a slow disk leaves one for everything else.
const WRITERS = 3;
const SETTLE_AT_ONCE = 32;
const ED_SPKI = Buffer.from('302a300506032b6570032100', 'hex');

type Roster = Record<string, string>;
type Change = { action: string; setup: string; computer: string; sign: string; at: number };
type Signed = { relayHost: boolean; mayStart: () => boolean };
type Lease = { holder: string; term: number; starts: number; expires: number; high: number; roster: Roster; lastWrite: number; relayHost: boolean; removed?: string[] };
// What a routine renewal moved, over the setup's record on disk.
type Renewal = Pick<Lease, 'term' | 'expires' | 'lastWrite' | 'relayHost'>;
// What a pass renews: one computer's lease of one setup, in one term.
type Pass = { secret: Buffer; setup: string; computer: string; sign: string; term: number };
// A connection's passes, the newest last: one a setup. A computer has one setup; more are only from
// others who signed with its address, and they can push out its pass at worst.
export type Passes = Pass[];
const PASSES_AT_MOST = 4;
// The computers a setup's mains removed, the latest last: past it, the first ones go.
const REMOVED = 128;
// `made`: the change asked for was made (not the lease as it was).
type Outcome = { status: number; lease?: Lease; now?: number; made?: boolean };
type ObjectValue = Record<string, unknown>;
const object = (value: unknown): value is ObjectValue => typeof value === 'object' && value !== null && !Array.isArray(value);
const key = (value: unknown): value is string => typeof value === 'string' && KEY.test(value);
const counter = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;

function authorizedRoster(value: unknown, computer: string, sign: string): Roster | undefined {
  if (!object(value) || value[computer] !== sign) return undefined;
  const entries = Object.entries(value);
  if (entries.length <= 128 && entries.every(([computer, sign]) => key(computer) && key(sign))) return value as Roster;
  return undefined;
}

function sameRoster(a: Roster, b: Roster): boolean {
  const computers = Object.keys(a);
  return computers.length === Object.keys(b).length && computers.every(computer => a[computer] === b[computer]);
}

// The removed computers' keys with what a main says now. They never come back with the key they had, so
// whoever leads, and whatever list it took over with, none of them is in the lease's list again.
function removedWith(before: string[] = [], said: unknown, computer: string): string[] {
  if (!Array.isArray(said)) return before;
  const added = said.slice(-REMOVED).filter(each => key(each) && each !== computer && !before.includes(each));
  return added.length > 0 ? [...before, ...new Set(added)].slice(-REMOVED) : before;
}

function without(roster: Roster, removed: string[]): Roster {
  return Object.keys(roster).some(each => removed.includes(each))
    ? Object.fromEntries(Object.entries(roster).filter(([each]) => !removed.includes(each))) : roster;
}

function syncFolder(folder: string) {
  const handle = openSync(folder, 'r');
  try { fsyncSync(handle); } finally { closeSync(handle); }
}

// A save in its two steps: until `publish` begins, the record on disk is the old one for certain.
export interface Disk {
  stage(file: string, text: string): Promise<void>;
  publish(staged: string, file: string): Promise<void>;
}

export const durable: Disk = {
  stage: (file, text) => writeFile(file, text, { mode: 0o600, flush: true }),
  async publish(staged, file) {
    await rename(staged, file);
    const folder = await open(dirname(file), 'r');
    try { await folder.sync(); } finally { await folder.close(); }
  },
};

export interface SetupLeaseOptions {
  // How many setups it keeps; past that, new ones are refused (each is a small file, kept for
  // good: its roster and number floor matter whenever its computers come back).
  max?: number;
  // How many setups it keeps something for a removed computer for.
  maxRemovals?: number;
  // Where it says it's full (once, until it has room again).
  log?: (line: string) => void;
  // How records are saved (the tests make it slow or failing).
  disk?: Disk;
}

function givePass(passes: Passes, holder: Omit<Pass, 'secret'>): string {
  const secret = randomBytes(PASS_LENGTH), before = passes.findIndex(pass => pass.setup === holder.setup);
  if (before >= 0) passes.splice(before, 1);
  else if (passes.length >= PASSES_AT_MOST) passes.shift();
  passes.push({ secret, ...holder });
  return secret.toString('base64url');
}

function signedBy(sign: string, domain: string, bytes: Buffer, signature: string): boolean {
  const publicKey = createPublicKey({ key: Buffer.concat([ED_SPKI, Buffer.from(sign, 'base64url')]), format: 'der', type: 'spki' });
  return verify(null, Buffer.concat([Buffer.from(domain), bytes]), publicKey, Buffer.from(signature, 'base64url'));
}

export class SetupLeases {
  private readonly removals: Removals;
  private readonly membership = new Set<(setup: string, member: string) => void>();

  /** Retire the old membership after removal and before admitting its key again. */
  onMembershipChange(listener: (setup: string, member: string) => void) {
    this.membership.add(listener);
    return () => this.membership.delete(listener);
  }

  private readonly graceUntil: number;
  private readonly disk: Disk;
  // Routine renewals not on disk, the one renewed longest ago first.
  private readonly renewals = new Map<string, Renewal>();
  // An earlier main signs a renewal with the last term it saved. It may
  // have claimed several times since its last signed setup checkpoint.
  // One hint per setup, with no authority to change the lease on its own.
  private readonly remembered = new Map<string, { computer: string; sign: string; term: number }>();
  // While a setup's record is being saved, and after a save that may or may not have reached the
  // disk: what's certain (undefined: no lease). Reads answer from it, and nothing more is granted
  // until a save succeeds.
  private readonly inDoubt = new Map<string, Lease | undefined>();
  // Setups with a save under way: their other changes wait, in order.
  private readonly turns = new Map<string, { tail: Promise<unknown>; waiting: number }>();
  private saving = 0;
  private writers = WRITERS;
  private readonly waitingToWrite: (() => void)[] = [];
  // No lease ends before this: what a run that ended without `close` may have granted. Never
  // reported earlier again, as computers refuse a lease that goes back in time.
  private floor: number;
  // Whether a routine renewal may stay in memory.
  private defer = true;
  private closing: Promise<void> | undefined;
  private readonly max: number;
  private readonly log: (line: string) => void;
  private kept: number;
  private saidHalf = false;
  private saidFull = false;

  constructor(privateFolder: string, now: () => number = Date.now, options: SetupLeaseOptions = {}) {
    this.folder = join(privateFolder, 'setup-leases');
    this.now = now;
    this.graceUntil = now() + RESTART_GRACE_MS;
    this.max = options.max ?? 250_000;
    this.log = options.log ?? (() => {});
    this.disk = options.disk ?? durable;
    this.removals = new Removals(privateFolder, now, this.disk, work => this.write(work), { max: options.maxRemovals, log: this.log });
    mkdirSync(this.folder, { recursive: true, mode: 0o700 });
    this.kept = readdirSync(this.folder).filter(name => name.endsWith('.json')).length;
    this.warnIfHalfFull();
    this.left = join(privateFolder, 'setup-lease-renewals.json');
    this.floor = now() + LEASE_MS;
    try {
      this.takeUp();
      // Gone for certain before anything is renewed: found again after a crash, it would pass for
      // the renewals of the run that crashed. What the last run renamed is for certain, too.
      rmSync(this.left, { force: true });
      syncFolder(privateFolder);
      syncFolder(this.folder);
    } catch {
      this.defer = false;
      this.log('Could not prepare the setup leases folder: every renewal is saved as it comes.');
    }
  }

  private readonly folder: string;
  private readonly left: string;
  private readonly now: () => number;

  // What the last run left as it closed: its renewals, and its floor. Without it (a crash, or an
  // earlier relay), the floor is what that run could have granted at most.
  private takeUp() {
    let left: unknown;
    try { left = JSON.parse(readFileSync(this.left, 'utf8')); } catch { return; }
    if (!object(left) || left.v !== 1 || !counter(left.floor) || !Array.isArray(left.renewals)) return;
    for (const row of left.renewals) {
      if (!Array.isArray(row)) continue;
      const [setup, term, expires, lastWrite, relayHost] = row;
      if (typeof setup === 'string' && SETUP.test(setup) && counter(term) && counter(expires) && counter(lastWrite))
        this.renewals.set(setup, { term, expires, lastWrite, relayHost: relayHost === true });
    }
    this.floor = Math.min(this.floor, left.floor);
  }

  // The lease as it's known for certain. One small file read; undefined when there's none.
  private load(setup: string): Lease | undefined {
    if (this.inDoubt.has(setup)) return this.inDoubt.get(setup);
    let lease: Lease;
    try { lease = JSON.parse(readFileSync(join(this.folder, setup + '.json'), 'utf8')); }
    catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
      this.renewals.delete(setup);
      return undefined;
    }
    const renewal = this.renewals.get(setup);
    // Renewals left by an earlier run may be older than the record (another relay ran between).
    if (renewal && renewal.term === lease.term && renewal.expires >= lease.expires)
      lease = { ...lease, ...renewal, lastWrite: Math.max(lease.lastWrite, renewal.lastWrite) };
    else if (renewal) this.renewals.delete(setup);
    return { ...lease, expires: Math.max(lease.expires, this.floor) };
  }

  private warnIfHalfFull() {
    if (this.saidHalf || this.kept < this.max / 2) return;
    this.saidHalf = true;
    this.log(`Setup leases at least half full (${this.kept} of ${this.max}). Check disk space and capacity.`);
  }

  private roomToSave(setup: string): boolean {
    return this.saving < MAX_SAVES && (this.inDoubt.has(setup) || this.inDoubt.size < MAX_SAVES + MAX_IN_DOUBT);
  }

  // Work on the disk once a writer is free.
  private async write<T>(work: () => Promise<T>): Promise<T> {
    if (this.writers > 0) this.writers -= 1;
    else await new Promise<void>(resolve => this.waitingToWrite.push(resolve));
    try { return await work(); }
    finally {
      const next = this.waitingToWrite.shift();
      if (next) next(); else this.writers += 1;
    }
  }

  // Puts a record on disk for certain, or throws. Only within the setup's turn.
  private async save(setup: string, certain: Lease | undefined, updated: Lease) {
    const doubted = this.inDoubt.has(setup);
    const first = !certain && !doubted;
    this.inDoubt.set(setup, certain);
    if (first) this.kept += 1;
    this.saving += 1;
    let published = false;
    const changing = certain !== undefined && certain.roster !== updated.roster && this.membership.size > 0;
    try {
      if (changing) {
        // A prior process may have stopped after saving a removal but
        // before clearing custody. Fail the grant if cleanup cannot finish.
        for (const member of Object.keys(updated.roster)) {
          if (certain.roster[member]) continue;
          for (const notify of this.membership) notify(setup, member);
        }
      }
      await this.write(async () => {
        const file = join(this.folder, setup + '.json');
        await this.disk.stage(file + '.tmp', JSON.stringify(updated));
        published = true;
        await this.disk.publish(file + '.tmp', file);
      });
      this.inDoubt.delete(setup);
      this.renewals.delete(setup);
      if (first) this.warnIfHalfFull();
      if (changing) {
        for (const [member, sign] of Object.entries(certain.roster)) {
          if (updated.roster[member] === sign) continue;
          for (const notify of this.membership) {
            try { notify(setup, member); }
            catch { this.log('Could not clear custody for a removed member.'); }
          }
        }
      }
    } catch (error) {
      if (!published && !doubted) {
        this.inDoubt.delete(setup);
        if (first) this.kept -= 1;
      }
      throw error;
    } finally {
      this.saving -= 1;
    }
  }

  // Runs a change now, or after the setup's save under way and those waiting for it.
  private async inTurn(setup: string, change: () => Outcome | Promise<Outcome>): Promise<Outcome> {
    const turn = this.turns.get(setup);
    if (turn && turn.waiting >= MAX_WAITING) return { status: 503 };
    const outcome = turn ? turn.tail.then(change, change) : change();
    if (!(outcome instanceof Promise)) return outcome;
    const mine = turn ?? { tail: outcome, waiting: 0 };
    mine.tail = outcome;
    mine.waiting += 1;
    this.turns.set(setup, mine);
    try { return await outcome; }
    finally {
      mine.waiting -= 1;
      if (mine.waiting === 0) this.turns.delete(setup);
    }
  }

  /** Saves the renewals of leases that ended a while ago, a few at a time: only leases in use
      stay in memory, and an earlier relay finds the others as they were. */
  async settle() {
    try { await this.settleRenewals(); } finally { await this.removals.settle(); }
  }

  private async settleRenewals() {
    const before = this.now() - 2 * LEASE_MS;
    const ended: string[] = [];
    for (const [setup, renewal] of this.renewals) {
      if (renewal.expires > before || ended.length === SETTLE_AT_ONCE) break;
      ended.push(setup);
    }
    await Promise.all(ended.map(setup => this.inTurn(setup, () => {
      const lease = this.load(setup);
      if (this.closing || !lease || lease.expires > before || !this.roomToSave(setup)) return { status: 503 };
      return this.save(setup, lease, lease).then(() => ({ status: 200 }));
    })));
  }

  /** Takes no more changes, and leaves the renewals only memory has for the next run. */
  close(): Promise<void> {
    return this.closing ??= (async () => {
      while (this.turns.size > 0) await Promise.allSettled([...this.turns.values()].map(turn => turn.tail));
      const renewals = [...this.renewals].map(([setup, { term, expires, lastWrite, relayHost }]) => [setup, term, expires, lastWrite, relayHost]);
      try {
        await this.disk.stage(this.left + '.tmp', JSON.stringify({ v: 1, floor: this.floor, renewals }));
        await this.disk.publish(this.left + '.tmp', this.left);
      } catch { this.log('Could not save the setup leases\' renewals: the next start waits for them to end.'); }
      await this.removals.close();
    })();
  }

  /** One snapshot for both ends of a custody message. Only a valid roster can prove removal. */
  signingRoster(setup: string): Readonly<Roster> | 'missing' | 'unavailable' {
    if (!SETUP.test(setup)) return 'missing';
    try {
      const lease = this.load(setup);
      if (!lease) return 'missing';
      const { holder, roster } = lease;
      if (key(holder) && object(roster) && key(roster[holder]) && authorizedRoster(roster, holder, roster[holder]))
        return roster;
    } catch { /* No authoritative answer until the record is readable again. */ }
    return 'unavailable';
  }

  /** The holder's renewal on its connection, with one of that connection's `passes`, by the rules of a
      signed one that changes nothing but the time. Undefined when it isn't one: the computer then
      asks with a request. */
  async renewOnConnection(passes: Passes, secret: Buffer, at: number): Promise<{ expires: number; remaining: number } | undefined> {
    const pass = passes.find(pass => secret.length === PASS_LENGTH && timingSafeEqual(pass.secret, secret));
    if (!pass || !counter(at) || Math.abs(at - this.now()) > MAX_SKEW_MS) return undefined;
    const { setup, computer, sign, term } = pass;
    const { made, lease, now } = await this.inTurn(setup, () => this.change({ term, high: 0 }, { action: 'renew', setup, computer, sign, at }));
    if (!made || !lease || now === undefined) return undefined;
    return { expires: lease.expires, remaining: Math.max(0, lease.expires - now) };
  }

  // `mayStart`: whether the sender may start a new setup now (it's counted if so); asked only
  // for a valid first claim. `connection`: the passes of the device connected here at that address.
  async handle(request: IncomingMessage, response: ServerResponse, relayHost: boolean, mayStart: () => boolean = () => true,
    connection: (address: Buffer) => Passes | undefined = () => undefined) {
    function reply(status: number, value: unknown) {
      response.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' }).end(JSON.stringify(value));
    }
    if (request.method !== 'POST') return reply(405, {});
    let envelope: unknown;
    try {
      const sent = await readBody(request, MAX_REQUEST);
      if (!sent) return reply(413, {});
      envelope = JSON.parse(sent.toString());
    } catch { return reply(400, {}); }

    if (object(envelope) && object(envelope.done)) return reply(...await this.finishRemoval(envelope.done));
    if (!object(envelope) || typeof envelope.data !== 'string' || typeof envelope.signature !== 'string') return reply(400, {});
    const bytes = Buffer.from(envelope.data, 'base64url');
    let body: unknown;
    try { body = JSON.parse(bytes.toString()); } catch { return reply(400, {}); }
    if (!object(body)) return reply(400, {});
    const { action, setup, computer, sign, at, term, high } = body;
    const now = this.now();
    if (typeof setup !== 'string' || !SETUP.test(setup) || !key(computer) || !key(sign) ||
        !counter(at) || Math.abs(at - now) > MAX_SKEW_MS ||
        (action !== 'read' && action !== 'claim' && action !== 'renew' && action !== 'transfer' && action !== 'remove' && action !== 'removal')) return reply(400, {});
    const lead = action === 'claim' || action === 'renew' || action === 'transfer';
    if (lead && (!counter(term) || !counter(high))) return reply(400, {});
    if (!signedBy(sign, DOMAIN, bytes, envelope.signature)) return reply(403, {});
    if (action === 'remove') return reply(...await this.leaveRemoval(body, setup, computer, sign, at));
    if (action === 'removal') return reply(...await this.aboutRemovals(setup, computer, sign));

    const { status, lease, made, now: decided = now } = await (action === 'read' ? this.read(setup, computer, sign)
      : this.inTurn(setup, () => this.change(body, { action, setup, computer, sign, at }, { relayHost, mayStart })));
    if (status !== 200) return reply(status, {});
    if (!lease) return reply(200, { lease: null });
    const passes = made && lease.holder === computer && lease.starts <= decided && typeof body.connection === 'string'
      ? connection(Buffer.from(body.connection, 'base64url')) : undefined;
    return reply(200, {
      ...(passes ? { pass: givePass(passes, { setup, computer, sign, term: lease.term }) } : {}),
      ...(made && action === 'renew' && counter(term) && lease.term > term ? { raised: true } : {}),
      lease: { holder: lease.holder, sign: lease.roster[lease.holder], term: lease.term, expires: lease.expires, high: lease.high },
      remaining: Math.max(0, lease.expires - decided),
      startsIn: Math.max(0, lease.starts - decided),
      takeoverIn: Math.max(0, this.takeoverAt(lease, body.alwaysOn === true) - decided),
      relayHost: lease.relayHost,
      // (A computer it removed said something: it may ask what.)
      ...(lease.holder === computer && this.removals.anySaid(setup) ? { done: true } : {}),
    });
  }

  // The holder leaves something for a computer it took out, which signs with `targetSign`, or takes it
  // back (`note`: null).
  private async leaveRemoval({ target, targetSign, operation, note }: ObjectValue, setup: string, computer: string, sign: string, at: number): Promise<[number, object]> {
    const lease = this.load(setup);
    if (!lease || lease.roster[computer] !== sign || lease.holder !== computer) return [403, {}];
    if (!key(target)) return [400, {}];
    if (note === null) return [200, { gone: await this.removals.leave(setup, target, at) === 'saved' }];
    if (!key(targetSign) || typeof operation !== 'string' || !OPERATION.test(operation) || typeof note !== 'string' || !/^[\w-]+$/.test(note)) return [400, {}];
    if (note.length > Math.ceil(NOTE_BYTES * 4 / 3)) return [413, {}];
    if (lease.roster[target]) return [404, {}];
    const left = await this.removals.leave(setup, target, at, { sign: targetSign, operation, note, by: { holder: computer, sign, term: lease.term } });
    return [200, { kept: left !== undefined, ...(left === 'done' ? { done: true } : {}) }];
  }

  // What was left for this computer, and who led the setup as it left that, as it has to come from that
  // one: another that took over since may never have heard of it. Only for a computer that something was
  // left for. For the holder: what those said.
  private async aboutRemovals(setup: string, computer: string, sign: string): Promise<[number, object]> {
    const lease = this.load(setup);
    if (!lease) return [403, {}];
    if (lease.roster[computer] === sign) {
      if (lease.holder !== computer) return [403, {}];
      const rows = await this.removals.of(setup);
      if (!rows) return [503, {}];
      const done = Object.entries(rows).flatMap(([computer, row]) => row.done ? [[computer, row.done] as const] : []);
      return [200, { done: Object.fromEntries(done) }];
    }
    const rows = await this.removals.of(setup), row = rows?.[computer];
    if (!rows) return [503, {}];
    if (row?.sign !== sign || !row.note) return [403, {}];
    return [200, { ...row.by ?? { holder: lease.holder, sign: lease.roster[lease.holder], term: lease.term }, removal: row.note }];
  }

  // One that was removed has done what was left for it, or says why it can't. It may have no keys any
  // more, so it isn't a signed request: only the document it signed for its main before.
  private async finishRemoval({ d, s }: ObjectValue): Promise<[number, object]> {
    if (typeof d !== 'string' || typeof s !== 'string' || d.length > 2048 || s.length > 128) return [400, {}];
    const bytes = Buffer.from(d, 'base64url');
    let body: unknown;
    try { body = JSON.parse(bytes.toString()).body; } catch { return [400, {}]; }
    if (!object(body)) return [400, {}];
    const { removal, setup, operation, source } = body;
    if (removal !== 'completed' && removal !== 'review' || typeof setup !== 'string' || !SETUP.test(setup) || !key(source) || typeof operation !== 'string') return [400, {}];
    const said = await this.removals.finish(setup, source, operation, { d, s }, removal === 'completed', sign => signedBy(sign, DOCUMENT, bytes, s));
    return said === 'kept' ? [200, { kept: true }] : [said === 'none' ? 404 : said === 'refused' ? 403 : 503, {}];
  }

  private takeoverAt(lease: Lease, alwaysOn: boolean): number {
    return Math.max(this.graceUntil, lease.expires + (alwaysOn ? 0 : LEASE_MS));
  }

  private read(setup: string, computer: string, sign: string): Outcome {
    const lease = this.load(setup);
    return lease && lease.roster[computer] !== sign ? { status: 403 } : { status: 200, lease };
  }

  // One change, in its setup's turn: the lease as it is after it (or as it was, when the change isn't
  // this computer's to make). Without `signed`, a renewal with a pass: the roster stays as it is.
  private change(body: ObjectValue, { action, setup, computer, sign, at }: Change, signed?: Signed): Outcome | Promise<Outcome> {
    const { term, high, target } = body;
    const now = this.now();
    const lease = this.load(setup);
    if (lease && lease.roster[computer] !== sign) return { status: 403 };
    if (this.closing) return { status: 503 };
    const listed = signed ? authorizedRoster(body.roster, computer, sign) : lease?.roster;
    const removed = removedWith(lease?.removed, signed && body.removed, computer);
    const roster = listed && without(listed, removed);
    const out = removed.length > 0 ? { removed } : {};
    const relayHost = signed?.relayHost ?? lease?.relayHost === true;
    let past = this.remembered.get(setup);
    if (past && (!lease || past.term < lease.term || lease.roster[past.computer] !== past.sign)) {
      this.remembered.delete(setup);
      past = undefined;
    }
    // The signature proves who reported a count, not that the relay ever
    // granted it. Allow even one turn per second since 1970 (grants last
    // a minute). The ceiling grows independently of anything a peer says.
    const ceiling = Math.floor(now / 1000);
    const later = lease && signed && action === 'renew' && roster &&
      counter(term) && term > lease.term && term < ceiling;
    if (lease && later && computer !== lease.holder && (!past || term > past.term)) {
      this.remembered.set(setup, { computer, sign, term });
    }
    let updated: Lease | undefined;
    if (signed && !lease && action === 'claim' && term === 0 && body.bootstrap === true && roster && counter(high)) {
      if (this.kept >= this.max && !this.inDoubt.has(setup)) {
        if (!this.saidFull) this.log(`Setup leases are full (${this.max}): new setups are refused.`);
        this.saidFull = true;
        return { status: 503 };
      }
      if (!this.roomToSave(setup)) return { status: 503 };
      if (!signed.mayStart()) return { status: 429 };
      updated = { holder: computer, term: 1, starts: now, expires: now + LEASE_MS, high, roster, lastWrite: at, relayHost, ...out };
    } else if (lease && (lease.term === term || later) && counter(high)) {
      // After restoring a backup every member may remember a newer grant.
      // The later main (including 0.8.0) signs renewals for it. Treat that
      // request as a claim, with the same wait and inherited membership.
      // It did not renew the old grant or install the submitted roster.
      if ((action === 'claim' || later) && now >= this.takeoverAt(lease, body.alwaysOn === true)) {
        updated = { ...lease, holder: computer, term: term + 1, starts: now, expires: now + LEASE_MS,
          high: Math.max(lease.high, high), lastWrite: 0, relayHost };
      } else if (later) {
        return { status: 200, lease, now };
      } else if (lease.holder === computer && action === 'renew' && counter(body.termFloor)
          && body.termFloor > term && at <= lease.lastWrite) {
        // Distinguish a concurrent renewal from an earlier relay that
        // renewed the lease but didn't understand the floor.
        return { status: 409 };
      } else if (lease.holder === computer && at > lease.lastWrite && roster) {
        if (action === 'renew' && (now < lease.expires || now < this.graceUntil)) {
          // Check the key against both rosters. A pass only moves the
          // expiry, so ask the holder to sign this renewal if needed.
          const remembered = past && roster[past.computer] === past.sign ? past.term + 1 : 0;
          if (remembered && !signed) return { status: 409 };
          const floor = signed && counter(body.termFloor) && body.termFloor <= ceiling ? body.termFloor : 0;
          updated = { ...lease, term: Math.max(lease.term, floor, remembered), expires: Math.max(now, lease.starts) + LEASE_MS,
            high: Math.max(lease.high, high), roster, lastWrite: at, relayHost, ...out };
        }
        if (action === 'transfer' && key(target) && target !== computer && lease.roster[target] && roster[target] && now >= lease.starts && now < lease.expires) {
          // The departing holder may still have a cached grant in another process.
          updated = { holder: target, term: lease.term + 1, starts: lease.expires, expires: lease.expires + LEASE_MS,
            high: Math.max(lease.high, high), roster, lastWrite: 0, relayHost: false, ...out };
        }
      }
    }
    if (!updated) return { status: 200, lease, now };
    if (!counter(updated.term)) return { status: 503 };
    if (lease && this.defer && !this.inDoubt.has(setup) && updated.term === lease.term && updated.high === lease.high
      && updated.removed?.at(-1) === lease.removed?.at(-1) && sameRoster(updated.roster, lease.roster)) {
      const { term, expires, lastWrite, relayHost } = updated;
      this.renewals.delete(setup);
      this.renewals.set(setup, { term, expires, lastWrite, relayHost });
      return { status: 200, lease: updated, now, made: true };
    }
    if (!this.roomToSave(setup)) return { status: 503 };
    const saved = updated;
    return this.save(setup, lease, saved).then(() => ({ status: 200, lease: saved, now, made: !later }));
  }
}
