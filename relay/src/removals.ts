// What a setup's main left for a computer it removed, until that one has heard it: encrypted for that
// computer and signed inside by the main, so the relay can't read, change or make one. One small file
// for each setup that has any, and nothing for one that has none. Leases never wait for anything here
// but a main's list that may bring one of these back (`WITHIN_MS` at most), and where a file can't be
// read or written, it's as if nothing was left.
import { mkdirSync, readdirSync, rmSync, statSync } from 'node:fs';
import { readFile, rm, utimes } from 'node:fs/promises';
import { join } from 'node:path';
import type { Disk } from './leases.ts';

const YEAR_MS = 365 * 24 * 60 * 60_000;
export const NOTE_BYTES = 8 * 1024;
// Of one setup: past either, the ones left first go.
const ROWS = 32;
const FILE_BYTES = 48 * 1024;
// Steps under way or waiting, of all setups, one at a time. Past it, one isn't taken: a main then tells
// that computer itself, as it does with a relay that keeps none.
const MAX_WAITING = 64;
// How long an answer waits for what's here.
const WITHIN_MS = 2000;
const LOOKED_AT_ONCE = 32;

/** A computer's own signed word about its removal, as it's told on to its main. */
export type Proof = { d: string; s: string };
// `at`: when it was left, by the relay's clock. `asked`: when its main said so, by its own. `sign`: what
// the computer it's for signs with. Then what's left for it, until it says that this operation is done
// (`completed`). Its word that it can't yet stays beside it.
type Row = { at: number; asked: number; sign: string; operation: string; note?: string; done?: Proof; completed?: true };
type Rows = Record<string, Row>;
// Of a file, in memory: when its newest row was left (the file's time), and the rest once it was read.
type Known = { newest: number; oldest?: number; done?: boolean };

export interface RemovalsOptions {
  // How many setups it keeps something for; past that, the one that left something longest ago goes.
  max?: number;
  log?: (line: string) => void;
}

function read(text: string): Rows {
  let kept: { v?: unknown; removals?: Rows } | null;
  // (A damaged one says nothing any more.)
  try { kept = JSON.parse(text); } catch { return {}; }
  if (kept?.v !== 1 || typeof kept.removals !== 'object' || kept.removals === null) return {};
  return Object.fromEntries(Object.entries(kept.removals).filter(([, row]) => typeof row?.at === 'number' && typeof row.asked === 'number'
    && typeof row.sign === 'string' && typeof row.operation === 'string'
    && (typeof row.note === 'string' || typeof row.done?.d === 'string' && typeof row.done.s === 'string')));
}

const write = (rows: Rows) => JSON.stringify({ v: 1, removals: rows });

export class Removals {
  private readonly folder: string;
  private readonly now: () => number;
  private readonly disk: Disk;
  private readonly slot: <T>(work: () => Promise<T>) => Promise<T>;
  private readonly max: number;
  private readonly log: (line: string) => void;
  private readonly kept = new Map<string, Known>();
  private tail: Promise<unknown> = Promise.resolve();
  private waiting = 0;
  private settling = false;
  private usable = true;

  /** `slot`: runs work on the disk when it's its turn beside the leases'. */
  constructor(folder: string, now: () => number, disk: Disk, slot: <T>(work: () => Promise<T>) => Promise<T>, options: RemovalsOptions = {}) {
    this.folder = join(folder, 'setup-removals');
    this.now = now;
    this.disk = disk;
    this.slot = slot;
    this.max = options.max ?? 20_000;
    this.log = options.log ?? (() => {});
    try {
      mkdirSync(this.folder, { recursive: true, mode: 0o700 });
      for (const name of readdirSync(this.folder)) {
        if (name.endsWith('.json')) this.kept.set(name.slice(0, -5), { newest: statSync(join(this.folder, name)).mtimeMs });
        else if (name.endsWith('.tmp')) rmSync(join(this.folder, name), { force: true });
      }
    } catch {
      this.usable = false;
      this.log('Could not read what is left for removed computers: nothing is kept for them.');
    }
  }

  private file(setup: string) { return join(this.folder, setup + '.json'); }

  // One step at a time, whatever setup it's of. Undefined: it wasn't made, or it isn't certain that it was.
  private async step<T>(work: () => Promise<T>): Promise<T | undefined> {
    if (!this.usable || this.waiting >= MAX_WAITING) return undefined;
    this.waiting += 1;
    const step = this.tail.then(() => this.slot(work)).catch(() => {
      this.log('Could not read or save what is left for a removed computer.');
      return undefined;
    }).finally(() => { this.waiting -= 1; });
    this.tail = step;
    let late: NodeJS.Timeout | undefined;
    try { return await Promise.race([step, new Promise<undefined>(resolve => { late = setTimeout(resolve, WITHIN_MS, undefined); })]); }
    finally { clearTimeout(late); }
  }

  // (Only within a step, as everything below.)
  private async load(setup: string): Promise<{ rows: Rows; old: boolean }> {
    if (!this.kept.has(setup)) return { rows: {}, old: false };
    let text = '';
    try { text = await readFile(this.file(setup), 'utf8'); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    const all = read(text), from = this.now() - YEAR_MS;
    const rows = Object.fromEntries(Object.entries(all).filter(([, row]) => row.at > from));
    this.know(setup, all);
    return { rows, old: Object.keys(rows).length === 0 || Object.keys(rows).length < Object.keys(all).length };
  }

  private know(setup: string, rows: Rows) {
    const all = Object.values(rows), at = all.map(row => row.at);
    this.kept.set(setup, { newest: Math.max(0, ...at), oldest: at.length > 0 ? Math.min(...at) : undefined, done: all.some(row => row.done) });
  }

  private async drop(setup: string) {
    await rm(this.file(setup), { force: true });
    this.kept.delete(setup);
  }

  // `latest` stays, whatever goes for want of room.
  private async save(setup: string, rows: Rows, latest?: string) {
    for (const [oldest] of Object.entries(rows).sort((a, b) => a[1].at - b[1].at)) {
      if (Object.keys(rows).length <= ROWS && write(rows).length <= FILE_BYTES) break;
      if (oldest !== latest) delete rows[oldest];
    }
    if (Object.keys(rows).length === 0) return this.drop(setup);
    const file = this.file(setup), staged = file + '.tmp', newest = Math.max(...Object.values(rows).map(row => row.at)) / 1000;
    try {
      await this.disk.stage(staged, write(rows));
      await utimes(staged, newest, newest);
      await this.disk.publish(staged, file);
    } catch (error) {
      await rm(staged, { force: true }).catch(() => {});
      throw error;
    }
    this.know(setup, rows);
    if (this.kept.size <= this.max) return;
    const others = [...this.kept].filter(([other]) => other !== setup);
    await this.drop(others.reduce((oldest, each) => each[1].newest < oldest[1].newest ? each : oldest)[0]);
  }

  /** Leaves `note` for `computer`, in place of what was left before; without one, takes that back. Answers
      whether it's so. Never one its main asked for earlier than what's there (`asked`): a request sent twice. */
  async leave(setup: string, computer: string, asked: number, left?: { sign: string; operation: string; note: string }): Promise<'saved' | 'done' | undefined> {
    return await this.step(async () => {
      const { rows } = await this.load(setup);
      const before = rows[computer];
      // (It's done with this one: another main says it anew, that hasn't heard.)
      if (before?.completed && before.operation === left?.operation) return 'done';
      if (before ? before.asked >= asked : !left) return before ? undefined : 'saved';
      if (left) rows[computer] = { at: this.now(), asked, ...left };
      else delete rows[computer];
      await this.save(setup, rows, computer);
      return 'saved';
    });
  }

  /** Keeps `computer`'s word for its main. `completed`: it's done, and what was left for it goes; else it
      can't yet. `theirs`: whether one that signs with this key said it. Undefined: not known or not saved now. */
  finish(setup: string, computer: string, operation: string, done: Proof, completed: boolean, theirs: (sign: string) => boolean): Promise<'kept' | 'none' | 'refused' | undefined> {
    return this.step(async () => {
      const { rows } = await this.load(setup);
      const row = rows[computer];
      if (!row) return 'none';
      if (!theirs(row.sign)) return 'refused';
      if (row.operation !== operation) return 'none';
      if (row.completed || row.done?.d === done.d) return 'kept';
      const { note, ...rest } = row;
      rows[computer] = completed ? { ...rest, done, completed } : { ...rest, note, done };
      await this.save(setup, rows, computer);
      return 'kept';
    });
  }

  /** Undefined: not known now. */
  async of(setup: string): Promise<Rows | undefined> {
    return this.usable && !this.kept.has(setup) ? {} : this.step(async () => (await this.load(setup)).rows);
  }

  /** Whether a removed computer of this setup said something, as far as it's known without a look. */
  anySaid(setup: string): boolean { return this.kept.get(setup)?.done === true; }

  /** Whether anything was left for a computer of this setup's, as far as it's known without a look. */
  hasAny(setup: string): boolean { return this.kept.has(setup); }

  /** Deletes what's a year old, and reads what this run hasn't yet: a few setups at a time. */
  async settle() {
    if (this.settling) return;
    this.settling = true;
    const from = this.now() - YEAR_MS;
    let looked = 0;
    for (const [setup, { oldest }] of [...this.kept]) {
      if (oldest !== undefined && oldest > from) continue;
      if (++looked > LOOKED_AT_ONCE) break;
      const settled = await this.step(async () => {
        const { rows, old } = await this.load(setup);
        if (old) await this.save(setup, rows);
        return true;
      });
      // (The others first, the next time.)
      const known = settled ? undefined : this.kept.get(setup);
      if (known) {
        this.kept.delete(setup);
        this.kept.set(setup, known);
      }
    }
    this.settling = false;
  }

  async close() { await this.tail; }
}
