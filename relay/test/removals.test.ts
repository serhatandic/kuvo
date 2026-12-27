import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign, type KeyObject } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { durable, SetupLeases, type Disk, type SetupLeaseOptions } from '../src/leases.ts';
import { createRelay } from '../src/relay.ts';

const DAY = 24 * 60 * 60_000;
const NOTE = randomBytes(900).toString('base64url');
const OP = 'o'.repeat(22);

function identity() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { computer: randomBytes(32).toString('base64url'), sign: publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url'), privateKey };
}
type Who = ReturnType<typeof identity>;
const signed = (domain: string, value: object, key: KeyObject) => {
  const bytes = Buffer.from(JSON.stringify(value));
  return [bytes.toString('base64url'), sign(null, Buffer.concat([Buffer.from(domain), bytes]), key).toString('base64url')] as const;
};

/** A relay, and setups whose main took a computer out. */
async function fixture(t: TestContext, options: Partial<SetupLeaseOptions> = {}) {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-removals-test-'));
  const notes = join(folder, 'setup-removals');
  let now = Date.now(), broken: Partial<Disk> = {}, relay: ReturnType<typeof createRelay> | undefined, url = '';
  const disk: Disk = { stage: (file, text) => (broken.stage ?? durable.stage)(file, text), publish: (from, to) => (broken.publish ?? durable.publish)(from, to) };
  let leases!: SetupLeases;
  async function start() {
    await relay?.close();
    leases = new SetupLeases(folder, () => now, { ...options, disk });
    relay = createRelay({ leases });
    await new Promise<void>(resolve => relay!.server.listen(0, '127.0.0.1', resolve));
    url = `http://127.0.0.1:${(relay.server.address() as { port: number }).port}/setup-lease`;
  }
  t.after(async () => { await relay?.close(); rmSync(folder, { recursive: true, force: true }); });
  await start();
  const post = async (body: object): Promise<Record<string, any>> => {
    const response = await fetch(url, { method: 'POST', body: JSON.stringify(body) });
    return { status: response.status, ...await response.json() as object };
  };
  return {
    folder, notes, start, now: () => now, advance: (ms: number) => { now += ms; }, disk: (next: Partial<Disk>) => { broken = next; }, settle: () => leases.settle(),
    file: (setup: string) => join(notes, setup + '.json'),
    /** What's on disk of a setup's. */
    kept: (setup: string) => existsSync(join(notes, setup + '.json')) ? JSON.parse(readFileSync(join(notes, setup + '.json'), 'utf8')).removals : undefined,
    async setup() {
      const main = identity(), lost = identity(), id = 'set_' + randomBytes(16).toString('base64url');
      const both = { [main.computer]: main.sign, [lost.computer]: lost.sign }, alone = { [main.computer]: main.sign };
      const ask = (who: Who, action: string, more: object = {}) => {
        const [data, signature] = signed('kuvo-link setup lease v1\0', { action, setup: id, at: now, computer: who.computer, sign: who.sign, term: 1, high: 0, ...more }, who.privateKey);
        return post({ data, signature });
      };
      assert.equal((await ask(main, 'claim', { term: 0, bootstrap: true, roster: both })).lease.term, 1);
      return {
        id, main, lost, ask, both, alone,
        async removes() { now += 1; assert.equal((await ask(main, 'renew', { roster: alone, removed: [lost.computer] })).status, 200); },
        leaves(note: string | null = NOTE, more: object = {}) {
          now += 1;
          return ask(main, 'remove', { target: lost.computer, targetSign: lost.sign, operation: OP, note, ...more });
        },
        hears: async () => (await ask(lost, 'removal')).removal,
        done(by: Who = lost, more: object = {}) {
          const [d, s] = signed('kuvo-link doc v1\0', { v: 1, kind: 'setup-shared', origin: by.sign, n: 1, body: { removal: 'completed', setup: id, operation: OP, source: lost.computer, ...more } }, by.privateKey);
          return post({ done: { d, s } });
        },
      };
    },
    async removed() {
      const setup = await this.setup();
      await setup.removes();
      return setup;
    },
  };
}

test('what a main leaves for a computer it took out is there however late that asks, until it is done', async t => {
  const f = await fixture(t);
  const setup = await f.setup();
  assert.equal((await setup.leaves()).status, 404, 'only for one that was taken out');
  await setup.removes();
  assert.deepEqual(readdirSync(f.notes), [], 'and nothing is written for a setup without one');
  assert.equal((await setup.ask(setup.lost, 'removal')).status, 403);
  assert.deepEqual(await setup.leaves(), { status: 200, kept: true });
  assert.equal(statSync(f.file(setup.id)).mode & 0o777, 0o600);

  // Its main has said nothing since: its lease ended long ago, and the relay started again.
  f.advance(200 * DAY);
  await f.start();
  f.advance(120_000);
  assert.deepEqual(await setup.ask(setup.lost, 'removal'),
    { status: 200, removal: NOTE, holder: setup.main.computer, sign: setup.main.sign, term: 1 });
  assert.equal((await setup.ask({ ...setup.lost, sign: setup.main.sign, privateKey: setup.main.privateKey }, 'removal')).status, 403, 'only with the key it had');
  assert.equal((await setup.ask(identity(), 'removal')).status, 403);
  assert.deepEqual(await setup.ask(setup.main, 'removal'), { status: 200, done: {} });

  // Done: only by its own signature, and its main hears it the next time it asks anything.
  assert.equal((await setup.done(setup.main)).status, 403);
  assert.equal((await setup.done(setup.lost, { removal: 'offer' })).status, 400);
  assert.equal((await setup.done(setup.lost, { source: setup.main.computer })).status, 404);
  assert.equal((await setup.ask(setup.main, 'read')).done, undefined);
  assert.deepEqual(await setup.done(), { status: 200, kept: true });
  assert.deepEqual(await setup.done(), { status: 200, kept: true }, 'said again');
  assert.equal((await setup.ask(setup.lost, 'removal')).status, 403);
  assert.equal((await setup.ask(setup.main, 'read')).done, true);
  await f.start();
  assert.equal((await setup.ask(setup.main, 'read')).done, undefined, 'a lease never waits for a look');
  await f.settle();
  assert.equal((await setup.ask(setup.main, 'read')).done, true);
  const { done } = await setup.ask(setup.main, 'removal');
  assert.equal(JSON.parse(Buffer.from(done[setup.lost.computer].d, 'base64url').toString()).body.operation, OP);
  assert.deepEqual(await setup.leaves(null), { status: 200, gone: true });
  assert.deepEqual(readdirSync(f.notes), []);
  assert.equal((await setup.done()).status, 404, 'nothing is kept that nobody waits for');
  assert.equal((await setup.ask(setup.main, 'read')).done, undefined);
});

test('only the main leaves any, the latest counts, and what is said late changes nothing newer', async t => {
  const f = await fixture(t);
  const setup = await f.removed();
  await setup.leaves('first');
  const early = { at: f.now() };
  assert.deepEqual(await setup.leaves('second', { operation: 'p'.repeat(22) }), { status: 200, kept: true });
  assert.deepEqual(await setup.leaves('first', early), { status: 200, kept: false }, 'a request sent twice');
  assert.deepEqual(await setup.leaves(null, early), { status: 200, gone: false });
  assert.equal((await setup.done()).status, 404, 'that was the first one');
  assert.equal(await setup.hears(), 'second');
  for (const who of [setup.lost, identity()])
    assert.equal((await setup.ask(who, 'remove', { target: setup.lost.computer, targetSign: setup.lost.sign, operation: OP, note: 'x' })).status, 403);
  for (const wrong of [{ note: 'not base64!' }, { operation: 'x' }, { targetSign: 'x' }, { target: 'x' }, { note: undefined }])
    assert.equal((await setup.leaves('x', wrong)).status, 400);
  assert.equal((await setup.leaves('a'.repeat(10_924))).status, 413);
  assert.equal((await setup.leaves('a'.repeat(10_923))).kept, true);

  // The one that leads since says it anew, and a member hears nothing here.
  const other = identity(), roster = { ...setup.alone, [other.computer]: other.sign };
  f.advance(1);
  await setup.ask(setup.main, 'renew', { roster });
  f.advance(1);
  assert.equal((await setup.ask(setup.main, 'transfer', { target: other.computer, roster })).lease.holder, other.computer);
  assert.equal((await setup.leaves()).status, 403);
  assert.equal((await setup.ask(setup.main, 'removal')).status, 403);
  assert.equal((await setup.ask(other, 'remove', { target: setup.lost.computer, targetSign: setup.lost.sign, operation: OP, note: 'third' })).kept, true);
  const { holder, removal } = await setup.ask(setup.lost, 'removal');
  assert.deepEqual([holder, removal], [other.computer, 'third']);

  // Its main can take back what's there.
  f.advance(1);
  assert.deepEqual(await setup.ask(other, 'remove', { target: setup.lost.computer, note: null }), { status: 200, gone: true });
  assert.equal(f.kept(setup.id), undefined);
});

test('it is deleted after a year, whatever else the setup left since', async t => {
  const f = await fixture(t);
  const setup = await f.removed(), other = identity();
  await setup.leaves();
  f.advance(300 * DAY);
  assert.equal((await setup.ask(setup.main, 'remove', { target: other.computer, targetSign: other.sign, operation: OP, note: NOTE })).kept, true);
  // (Also one that this run hasn't read, whatever became of its file's time, and beside a damaged lease.)
  const damaged = await f.setup();
  f.advance(1);
  await damaged.ask(damaged.main, 'renew', { roster: damaged.both });
  await f.start();
  writeFileSync(join(f.folder, 'setup-leases', damaged.id + '.json'), '{');
  f.advance(65 * DAY + 1);
  assert.equal(await setup.hears(), undefined);
  await assert.rejects(f.settle());
  assert.deepEqual(Object.keys(f.kept(setup.id)), [other.computer]);
  f.advance(300 * DAY);
  await assert.rejects(f.settle());
  assert.deepEqual(readdirSync(f.notes), []);
});

for (const restarted of [false, true]) test(`past the most setups, the one that left something longest ago goes, never the new one${restarted ? ', after a restart' : ''}`, async t => {
  const f = await fixture(t, { maxRemovals: 2 });
  const [first, second, third] = [await f.removed(), await f.removed(), await f.removed()];
  await second.leaves();
  f.advance(100 * DAY);
  await first.leaves();
  f.advance(DAY);
  // (The second has the oldest one of all, and the newest. The first was written to last, but that left nothing.)
  const other = identity();
  await second.ask(second.main, 'remove', { target: other.computer, targetSign: other.sign, operation: OP, note: NOTE });
  await first.done();
  if (restarted) await f.start();
  f.advance(DAY);
  assert.equal((await third.leaves()).kept, true);
  assert.deepEqual([f.kept(first.id), await second.hears(), await third.hears()], [undefined, NOTE, NOTE]);
  assert.equal(readdirSync(f.notes).length, 2);
});

test('a setup keeps 32 rows and 48 KB at most, the latest first', async t => {
  const f = await fixture(t);
  const setup = await f.removed();
  const leave = async (note: string) => {
    const gone = identity();
    f.advance(1);
    assert.equal((await setup.ask(setup.main, 'remove', { target: gone.computer, targetSign: gone.sign, operation: OP, note })).kept, true);
    return gone;
  };
  const small: Who[] = [];
  for (let n = 0; n < 40; n++) small.push(await leave('a'));
  assert.deepEqual(new Set(Object.keys(f.kept(setup.id))), new Set(small.slice(-32).map(each => each.computer)));
  const large: Who[] = [];
  for (let n = 0; n < 6; n++) large.push(await leave('a'.repeat(10_900)));
  assert.deepEqual(new Set(Object.keys(f.kept(setup.id))), new Set(large.slice(-4).map(each => each.computer)));
  // What they say as they're done counts, too.
  const many: Who[] = [];
  for (let n = 0; n < 32; n++) many.push(await leave('a'));
  for (const each of many) await setup.done(each, { source: each.computer, more: 'm'.repeat(1200) });
  assert.ok(statSync(f.file(setup.id)).size <= 48 * 1024);
  assert.ok(Object.keys(f.kept(setup.id)).length > 20);
});

const removals = (stage: (file: string, text: string) => Promise<void>): Partial<Disk> => ({
  stage: (file, text) => file.includes('setup-removals') ? stage(file, text) : durable.stage(file, text),
});

test('a disk that is full or slow, or files that are damaged, never hold up a lease', async t => {
  const f = await fixture(t);
  const setup = await f.removed();
  await setup.leaves();
  // (Each with another number floor, so it's saved.)
  let high = 0;
  const renews = async () => { f.advance(1000); return (await setup.ask(setup.main, 'renew', { roster: setup.alone, high: ++high })).lease?.high; };
  f.disk(removals(async () => { throw new Error('no space left'); }));
  assert.deepEqual(await setup.leaves('newer'), { status: 200, kept: false });
  assert.equal((await setup.done()).status, 503);
  f.disk({ publish: async (staged, file) => { if (file.includes('setup-removals')) throw new Error('no space left'); await durable.publish(staged, file); } });
  assert.deepEqual(await setup.leaves('newer'), { status: 200, kept: false });
  assert.deepEqual(readdirSync(f.notes), [setup.id + '.json'], 'nothing half written stays');
  assert.equal(await setup.hears(), NOTE, 'as it was');
  assert.equal(await renews(), 1);

  // Slow: many at once take one writer, and wait no longer than two seconds for an answer.
  let writing = 0, most = 0, go = () => {};
  const held = new Promise<void>(resolve => { go = resolve; setTimeout(resolve, 8000).unref(); });
  f.disk(removals(async (file, text) => { most = Math.max(most, ++writing); await held; await durable.stage(file, text); writing -= 1; }));
  const others = await Promise.all(Array.from({ length: 4 }, () => f.removed()));
  const began = Date.now();
  let answered = 0;
  const slow = Array.from({ length: 80 }, async (_, n) => { const said = await others[n % 4]!.leaves('newer'); answered += 1; return said; });
  await new Promise(resolve => setTimeout(resolve, 100));
  const before = Date.now();
  for (let n = 2; n < 5; n++) assert.equal(await renews(), n);
  assert.ok(Date.now() - before < 1000);
  assert.equal(answered, 80 - 64, 'no more than that wait');
  // (Not known is never “nothing there”.)
  const busy = [setup.done(), setup.ask(setup.lost, 'removal'), setup.ask(setup.main, 'removal')];
  assert.deepEqual((await Promise.all(busy)).map(({ status }) => status), [503, 503, 503]);
  assert.ok((await Promise.all(slow)).every(({ status, kept }) => status === 200 && kept === false));
  assert.ok(Date.now() - began < 4000);
  assert.equal(most, 1);
  go();
  f.disk({});
  while ((await setup.ask(setup.lost, 'removal')).status === 503) await new Promise(resolve => setTimeout(resolve, 50));

  for (const damaged of ['{"v":1,"remo', '{"v":1,"removals":{"x":7}}', '[]', '']) {
    writeFileSync(f.file(setup.id), damaged);
    assert.equal((await setup.ask(setup.lost, 'removal')).status, 403);
    assert.ok(await renews());
  }
  assert.equal((await setup.leaves()).kept, true);
  await f.start();
  writeFileSync(f.file(setup.id), '');
  writeFileSync(join(f.notes, 'x.json.tmp'), '');
  await f.start();
  await f.settle();
  assert.ok(!existsSync(f.file(setup.id)) && !existsSync(join(f.notes, 'x.json.tmp')));
  // Without its folder, too.
  await f.start();
  rmSync(f.notes, { recursive: true });
  writeFileSync(f.notes, 'not a folder');
  await f.start();
  assert.ok(await renews());
  assert.equal((await setup.leaves()).kept, false);
  assert.equal((await setup.done()).status, 503);
  assert.equal((await setup.ask(setup.lost, 'removal')).status, 503);
});

test('one that can\'t erase itself says why, and is done with it later all the same', async t => {
  const f = await fixture(t);
  const setup = await f.removed();
  await setup.leaves();
  const said = async () => {
    const { done } = await setup.ask(setup.main, 'removal');
    return JSON.parse(Buffer.from(done[setup.lost.computer].d, 'base64url').toString()).body.removal;
  };
  assert.deepEqual(await setup.done(setup.lost, { removal: 'review' }), { status: 200, kept: true });
  assert.deepEqual([await said(), await setup.hears()], ['review', NOTE]);
  assert.deepEqual(await setup.done(), { status: 200, kept: true });
  assert.deepEqual([await said(), await setup.hears()], ['completed', undefined]);
  await setup.done(setup.lost, { removal: 'review' });
  assert.equal(await said(), 'completed');
  // The next main hasn't heard, and leaves it again. A removal of its own is another matter.
  assert.deepEqual(await setup.leaves(), { status: 200, kept: true, done: true });
  assert.deepEqual([await said(), await setup.hears()], ['completed', undefined]);
  assert.deepEqual(await setup.leaves(NOTE, { operation: 'p'.repeat(22) }), { status: 200, kept: true });
  assert.equal(await setup.hears(), NOTE);
});

test('files that can\'t be read keep no others from being deleted', async t => {
  const said: string[] = [];
  const f = await fixture(t, { log: line => { said.push(line); } });
  const setup = await f.removed();
  await setup.leaves();
  f.advance(400 * DAY);
  for (let n = 0; n < 40; n++) mkdirSync(join(f.notes, `set_${'0'.repeat(20)}${10 + n}.json`));
  await f.start();
  for (let n = 0; n < 3; n++) await f.settle();
  assert.equal(f.kept(setup.id), undefined);
  // Once each, and no more, a round.
  said.length = 0;
  for (const name of readdirSync(f.notes).slice(1)) rmSync(join(f.notes, name), { recursive: true });
  await f.settle();
  assert.equal(said.length, 1);
});

// What beta 103 and 104 send, and what they read of an answer.
test('computers that know nothing of it get the same answers as before', async t => {
  const f = await fixture(t);
  const setup = await f.setup();
  const before = Object.keys(await setup.ask(setup.main, 'read')).sort();
  assert.deepEqual(before, ['lease', 'relayHost', 'remaining', 'startsIn', 'status', 'takeoverIn']);
  await setup.removes();
  const record = readFileSync(join(f.folder, 'setup-leases', setup.id + '.json'), 'utf8');
  await setup.leaves();
  assert.equal(readFileSync(join(f.folder, 'setup-leases', setup.id + '.json'), 'utf8'), record);
  f.advance(1000);
  assert.deepEqual(Object.keys(await setup.ask(setup.main, 'renew', { roster: setup.alone })).sort(), before);
  for (const action of ['read', 'renew', 'claim', 'transfer'])
    assert.deepEqual(await setup.ask(setup.lost, action, { roster: setup.both }), { status: 403 });
});

/** Studio took Lab out while Spare slept, and is off since: also before it left anything for Lab, without
 * `leaves`. Spare leads, by its old list. */
async function tookOver(f: Awaited<ReturnType<typeof fixture>>, leaves = true) {
  const setup = await f.setup(), spare = identity();
  const all = { ...setup.both, [spare.computer]: spare.sign }, { [setup.lost.computer]: _, ...heard } = all;
  for (const more of [{ roster: all }, { roster: heard, removed: [setup.lost.computer] }]) { f.advance(1); assert.equal((await setup.ask(setup.main, 'renew', more)).status, 200); }
  if (leaves) await setup.leaves();
  f.advance(200_000);
  assert.equal((await setup.ask(spare, 'claim')).lease.holder, spare.computer);
  return {
    ...setup, spare, all, heard,
    async renews(roster: object = all) { f.advance(1000); return (await setup.ask(spare, 'renew', { term: 2, roster })).lease.holder === spare.computer; },
    lists: () => Object.keys(JSON.parse(readFileSync(join(f.folder, 'setup-leases', setup.id + '.json'), 'utf8')).roster).sort(),
    /** Lab, as Spare has been gone for long. */
    async leads() { f.advance(200_000); return setup.ask(setup.lost, 'claim', { term: 2 }); },
  };
}

test('one that was removed never leads, though the one that took over still lists it', async t => {
  const f = await fixture(t);
  const setup = await tookOver(f);
  assert.ok(await setup.renews());
  assert.deepEqual(setup.lists(), Object.keys(setup.heard).sort());
  assert.equal((await setup.ask(setup.lost, 'read')).status, 403);
  // (From the one that left it, as it led: Spare may never have heard of it.)
  assert.deepEqual(await setup.ask(setup.lost, 'removal'),
    { status: 200, removal: NOTE, holder: setup.main.computer, sign: setup.main.sign, term: 1 });
  assert.ok(await setup.renews());
  f.advance(1);
  assert.equal((await setup.ask(setup.spare, 'transfer', { term: 2, roster: setup.all, target: setup.lost.computer })).lease.holder, setup.spare.computer);
  // With new keys, or as another, it's in it again.
  const again = identity(), more = { ...setup.all, [again.computer]: again.sign };
  assert.ok(await setup.renews(more));
  assert.deepEqual(setup.lists(), [...Object.keys(setup.heard), again.computer].sort());
  await setup.done();
  assert.ok(await setup.renews(more));
  assert.equal((await setup.leads()).status, 403);
  assert.equal((await setup.ask(again, 'claim', { term: 2 })).lease.holder, again.computer);
});

test('one that was removed never leads, though its main slept before it left anything for it', async t => {
  const f = await fixture(t);
  const setup = await tookOver(f, false);
  assert.ok(await setup.renews());
  assert.deepEqual(setup.lists(), Object.keys(setup.heard).sort());
  // Also after the relay started again, and under the next one with an older list still.
  await f.start();
  const third = identity(), more = { ...setup.all, [third.computer]: third.sign };
  assert.ok(await setup.renews(more));
  f.advance(1);
  assert.equal((await setup.ask(setup.spare, 'transfer', { term: 2, roster: more, target: third.computer })).lease.holder, third.computer);
  f.advance(61_000);
  assert.equal((await setup.ask(third, 'renew', { term: 3, roster: more })).lease.holder, third.computer);
  assert.deepEqual(setup.lists(), [...Object.keys(setup.heard), third.computer].sort());
  f.advance(200_000);
  assert.equal((await setup.ask(setup.lost, 'claim', { term: 3 })).status, 403);
});

test('only the main says who was removed, never itself, and one its list just misses isn\'t', async t => {
  const f = await fixture(t);
  const setup = await f.setup(), added = identity(), all = { ...setup.both, [added.computer]: added.sign };
  const renews = async (more: object) => { f.advance(1000); assert.equal((await setup.ask(setup.main, 'renew', more)).lease.holder, setup.main.computer); };
  const lists = () => Object.keys(JSON.parse(readFileSync(join(f.folder, 'setup-leases', setup.id + '.json'), 'utf8')).roster).sort();
  await renews({ roster: all });
  await renews({ roster: setup.both });
  assert.deepEqual(lists(), Object.keys(setup.both).sort());
  await renews({ roster: all });
  await setup.ask(setup.lost, 'renew', { roster: all, removed: [added.computer] });
  await setup.ask(setup.lost, 'claim', { roster: all, removed: [added.computer] });
  await renews({ roster: all, removed: [setup.main.computer, 'x', 7] });
  await renews({ roster: all, removed: 'x' });
  assert.deepEqual(lists(), Object.keys(all).sort());
  // What the largest setup says, with the 64 a box names at most, is taken.
  const full = Object.fromEntries([[setup.main.computer, setup.main.sign], ...Array.from({ length: 127 }, () => { const { computer, sign } = identity(); return [computer, sign]; })]);
  const gone = Array.from({ length: 64 }, () => identity().computer);
  await renews({ roster: full, removed: gone, connection: randomBytes(16).toString('base64url') });
  assert.deepEqual(lists(), Object.keys(full).sort());
  // The latest 128 of them.
  const many = Array.from({ length: 200 }, () => identity().computer);
  for (let n = 0; n < many.length; n += 50) await renews({ roster: all, removed: many.slice(n, n + 50) });
  assert.deepEqual(JSON.parse(readFileSync(join(f.folder, 'setup-leases', setup.id + '.json'), 'utf8')).removed, many.slice(-128));
});
