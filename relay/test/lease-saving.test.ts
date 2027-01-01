// What of a setup lease is on disk, and when: routine renewals, changes others rely on, saves that
// fail or hang, and starting again after a crash. The real HTTP relay on loopback with folders of
// its own and an injected clock; a crash is a relay left behind without `close`.
import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { durable, SetupLeases, type Disk } from '../src/leases.ts';
import { createRelay } from '../src/relay.ts';

const MINUTE = 60_000;
function identity() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { computer: randomBytes(32).toString('base64url'), sign: publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url'), privateKey };
}
type Who = ReturnType<typeof identity>;
const newSetup = () => 'set_' + randomBytes(16).toString('base64url');

async function fixture(t: TestContext, max?: number) {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-lease-saving-'));
  const a = identity(), b = identity(), c = identity();
  const roster = Object.fromEntries([a, b, c].map(each => [each.computer, each.sign]));
  const setup = newSetup();
  let now = Date.now();
  let url = '';
  // What the disk does with a save; null is the real one.
  let faulty: Partial<Disk> = {};
  const disk: Disk = {
    stage: (file, text) => (faulty.stage ?? durable.stage)(file, text),
    publish: (staged, file) => (faulty.publish ?? durable.publish)(staged, file),
  };
  const relays: ReturnType<typeof createRelay>[] = [];
  let leases!: SetupLeases;
  // Starts a relay on the folder; the one before is left as it is, as after a crash.
  async function start() {
    leases = new SetupLeases(folder, () => now, { disk, max });
    const relay = createRelay({ leases, setupsPerHour: 1000, setupsPerDay: { network: 1000, prefix: 1000 } });
    relays.push(relay);
    await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
    url = `http://127.0.0.1:${(relay.server.address() as { port: number }).port}/setup-lease`;
  }
  t.after(async () => {
    faulty = {};
    for (const relay of relays) await relay.close();
    rmSync(folder, { recursive: true, force: true });
  });
  await start();
  async function request(who: Who, action: string, fields: Record<string, unknown> = {}) {
    const bytes = Buffer.from(JSON.stringify({ action, setup, at: now, computer: who.computer, sign: who.sign, term: 1, high: 0, ...fields }));
    const response = await fetch(url, { method: 'POST', body: JSON.stringify({ data: bytes.toString('base64url'),
      signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), who.privateKey).toString('base64url') }) });
    return { status: response.status, ...await response.json().catch(() => ({})) };
  }
  return {
    a, b, c, roster, setup, folder, request, start,
    leases: () => leases,
    now: () => now,
    advance: (ms: number) => { now += ms; },
    disk: (next: Partial<Disk>) => { faulty = next; },
    stop: () => relays.at(-1)!.close(),
    bootstrap: (fields = {}) => request(a, 'claim', { term: 0, bootstrap: true, roster, ...fields }),
    renew: (fields = {}) => request(a, 'renew', { roster, ...fields }),
    record: (of = setup) => JSON.parse(readFileSync(join(folder, 'setup-leases', of + '.json'), 'utf8')),
  };
}

const broken = () => Promise.reject(new Error('the disk failed'));

test('a later signed renewal recovers only after expiry, restart grace and a durable claim', async t => {
  const f = await fixture(t);
  const first = await f.bootstrap({ high: 700 });
  const renewal = { term: 5, roster: f.roster, high: 400 };
  f.advance(60_000);
  await f.start();
  f.advance(119_999);
  assert.equal((await f.request(f.b, 'renew', renewal)).lease.holder, first.lease.holder);
  f.advance(1);
  f.disk({ stage: broken });
  assert.equal((await f.request(f.b, 'renew', renewal)).status, 503);
  assert.equal(f.record().term, 1);
  f.disk({});
  const recovered = await f.request(f.b, 'renew', renewal);
  assert.equal(recovered.lease.holder, f.b.computer);
  assert.equal(recovered.lease.term, 6);
  assert.equal(recovered.lease.high, 700);
  assert.equal(f.record().term, 6);
  f.advance(1);
  assert.deepEqual((await f.request(f.b, 'renew', renewal)).lease, recovered.lease);
  assert.deepEqual((await f.request(f.c, 'renew', { ...renewal, term: 7 })).lease, recovered.lease);
  await f.start();
  assert.equal((await f.request(f.a, 'read')).lease.holder, f.b.computer);
});

test('a routine renewal writes nothing, and keeps being answered while the disk takes no writes', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap({ high: 200 })).lease;
  const saved = f.record();
  f.disk({ stage: broken });
  for (let round = 1; round <= 6; round++) {
    f.advance(10_000);
    const renewed = await f.renew({ high: 200 });
    assert.equal(renewed.status, 200);
    assert.equal(renewed.lease.expires, first.expires + round * 10_000);
    assert.equal(renewed.remaining, MINUTE);
  }
  assert.deepEqual(f.record(), saved);
  // Others see the renewed lease, and can't take it over at the time on disk.
  const seen = await f.request(f.b, 'claim', { alwaysOn: true });
  assert.equal(seen.lease.holder, f.a.computer);
  assert.equal(seen.lease.expires, first.expires + MINUTE);
});

test('a new roster, number floor, holder or handover is on disk once it is answered', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  assert.equal(f.record().term, 1);
  f.advance(1000);
  await f.renew({ high: 400 });
  assert.equal(f.record().high, 400);
  f.advance(1000);
  const { [f.c.computer]: _, ...smaller } = f.roster;
  await f.renew({ roster: smaller });
  assert.deepEqual(f.record().roster, smaller);
  assert.equal(f.record().high, 400);
  f.advance(1000);
  const moved = await f.request(f.a, 'transfer', { roster: smaller, target: f.b.computer });
  assert.equal(f.record().holder, f.b.computer);
  assert.equal(f.record().term, 2);
  assert.equal(f.record().starts, moved.lease.expires - MINUTE);
  f.advance(5 * MINUTE);
  await f.request(f.a, 'claim', { term: 2 });
  assert.equal(f.record().holder, f.a.computer);
  assert.equal(f.record().term, 3);
});

test('after a crash nobody takes over, or is handed, a lease while its last renewal could still count', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(50_000);
  const last = (await f.renew()).lease;
  // Nothing of the renewal is on disk; the record there ends in ten seconds.
  assert.ok(f.record().expires < last.expires);
  f.advance(5000);
  await f.start();
  // Never reported ending earlier than it was: a computer that saw it refuses that.
  const read = await f.request(f.b, 'read');
  assert.ok(read.lease.expires >= last.expires);
  assert.equal(read.lease.term, 1);
  // A handover before any renewal starts only once the departing holder's last grant is over.
  const moved = await f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer });
  assert.equal(moved.lease.holder, f.b.computer);
  assert.ok(f.now() + moved.startsIn >= last.expires);

  const g = await fixture(t);
  await g.bootstrap();
  g.advance(10 * MINUTE);
  // Its holder is away for good after this one.
  const gone = await g.request(g.a, 'claim', { alwaysOn: true });
  g.advance(59_000);
  const end = (await g.request(g.a, 'renew', { term: 2, roster: g.roster })).lease.expires;
  assert.equal(gone.lease.term, 2);
  await g.start();
  g.advance(2 * MINUTE - 1);
  const early = await g.request(g.b, 'claim', { term: 2, alwaysOn: true });
  assert.equal(early.lease.term, 2);
  assert.ok(early.lease.expires >= end);
  g.advance(1);
  const taken = await g.request(g.b, 'claim', { term: 2, alwaysOn: true });
  assert.equal(taken.lease.holder, g.b.computer);
  assert.equal(taken.lease.term, 3);
});

test('a relay that closes leaves its renewals for the next one, and a stale copy of them never wins', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(50_000);
  const last = (await f.renew()).lease;
  const left = join(f.folder, 'setup-lease-renewals.json');
  assert.equal(existsSync(left), false);
  await f.stop();
  const copy = readFileSync(left, 'utf8');
  f.advance(70_000);
  await f.start();
  // Taken up, and gone: a crash from here on must not find it.
  assert.equal(existsSync(left), false);
  const read = await f.request(f.b, 'read');
  assert.deepEqual(read.lease, last);
  assert.equal(read.remaining, 0);
  // The holder moves on, with the lease in other hands, and the old copy is back.
  f.advance(2 * MINUTE);
  assert.equal((await f.request(f.b, 'claim', { alwaysOn: true })).lease.term, 2);
  await f.stop();
  writeFileSync(left, copy);
  await f.start();
  const after = await f.request(f.a, 'read');
  assert.equal(after.lease.holder, f.b.computer);
  assert.equal(after.lease.term, 2);
  // One that can't be read is a crash like any other.
  await f.stop();
  writeFileSync(left, '{"v":1,"floor":');
  await f.start();
  assert.equal((await f.request(f.a, 'read')).lease.term, 2);
  assert.equal((await f.request(f.b, 'renew', { term: 2, roster: f.roster })).status, 200);
});

test('an end of lease reported after a crash is never reported earlier by a later start', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(5 * MINUTE);
  await f.start();
  const seen = (await f.request(f.b, 'read')).lease;
  await f.stop();
  f.advance(5 * MINUTE);
  await f.start();
  assert.ok((await f.request(f.b, 'read')).lease.expires >= seen.expires);
});

test('a save that fails grants nothing and changes nothing, and the next one works', async t => {
  const f = await fixture(t, 1);
  // The first lease of a setup: refused, not counted, then given.
  f.disk({ stage: broken });
  assert.equal((await f.bootstrap()).status, 503);
  assert.deepEqual(await f.request(f.a, 'read'), { status: 200, lease: null });
  f.disk({});
  const first = (await f.bootstrap()).lease;
  assert.equal(first.term, 1);
  f.disk({ stage: broken });
  f.advance(1000);
  assert.equal((await f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer })).status, 503);
  assert.deepEqual((await f.request(f.b, 'read')).lease, first);
  const { [f.c.computer]: _, ...smaller } = f.roster;
  assert.equal((await f.renew({ roster: smaller })).status, 503);
  assert.equal((await f.request(f.c, 'read')).status, 200, 'still a member: its removal was not saved');
  f.disk({});
  f.advance(1000);
  assert.equal((await f.renew({ roster: smaller })).status, 200);
  assert.equal((await f.request(f.c, 'read')).status, 403);
});

test('a save that may have reached the disk is never answered from, and blocks renewals until one is certain', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap()).lease;
  f.advance(1000);
  // The handover's record takes its name, and then its folder can't be flushed.
  const unsure: Partial<Disk> = { publish: async (staged, file) => { await durable.publish(staged, file); throw new Error('the disk failed'); } };
  f.disk(unsure);
  assert.equal((await f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer })).status, 503);
  assert.equal(f.record().holder, f.b.computer);
  // Told to nobody: a power cut could still undo it.
  assert.deepEqual((await f.request(f.b, 'read')).lease, first);
  // A renewal would last past the start of the handover that may be on disk, so it isn't given
  // from memory.
  f.disk({ stage: broken });
  f.advance(1000);
  assert.equal((await f.renew()).status, 503);
  f.disk({});
  const renewed = await f.renew();
  assert.equal(renewed.lease.holder, f.a.computer);
  assert.equal(f.record().holder, f.a.computer);
  assert.equal(f.record().expires, renewed.lease.expires);

  // The same where the relay dies before it's certain: the handover on disk starts after all the
  // old holder was granted.
  f.disk(unsure);
  f.advance(1000);
  assert.equal((await f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer })).status, 503);
  f.disk({});
  await f.start();
  const found = await f.request(f.b, 'read');
  assert.equal(found.lease.holder, f.b.computer);
  assert.ok(f.now() + found.startsIn >= renewed.lease.expires);
});

test('changes to one setup wait for its save under way, in order, and other setups go on', { timeout: 20_000 }, async t => {
  const f = await fixture(t);
  await f.bootstrap();
  const other = newSetup();
  await f.bootstrap({ setup: other });
  f.advance(1000);
  let release!: () => void;
  let began!: () => void;
  const released = new Promise<void>(resolve => { release = resolve; });
  const staging = new Promise<void>(resolve => { began = resolve; });
  f.disk({ stage: async (file, text) => { began(); await released; await durable.stage(file, text); } });
  const move = f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer });
  await staging;
  // Not yet so for anyone, and a renewal of the old term doesn't slip in before it.
  assert.equal((await f.request(f.b, 'read')).lease.term, 1);
  f.advance(1000);
  let renewed = false;
  const renewal = f.renew().then(answer => { renewed = true; return answer; });
  const elsewhere = await f.renew({ setup: other });
  assert.equal(elsewhere.remaining, MINUTE);
  assert.equal(renewed, false);
  release();
  const moved = await move;
  assert.equal(moved.lease.term, 2);
  assert.deepEqual((await renewal).lease, moved.lease);
});

test('saves waiting for a stuck disk are bounded, and routine renewals and the limits stay as they were', { timeout: 30_000 }, async t => {
  const f = await fixture(t);
  await f.bootstrap();
  let release!: () => void;
  const released = new Promise<void>(resolve => { release = resolve; });
  let writing = 0, most = 0, waiting = 0, full!: () => void;
  const filled = new Promise<void>(resolve => { full = resolve; });
  f.disk({ stage: async (file, text) => {
    most = Math.max(most, ++writing);
    await released;
    await durable.stage(file, text);
    writing--;
  } });
  // 128 may be under way or waiting; the rest are refused at once.
  const statuses: number[] = [];
  const asked: Promise<void>[] = [];
  for (let i = 0; i < 140; i++) {
    asked.push(f.bootstrap({ setup: newSetup() }).then(answer => {
      statuses.push(answer.status);
      if (answer.status === 503 && ++waiting === 12) full();
    }));
    // A few connections at a time: more than the system's queue for them are reset.
    if (i % 20 === 19) await f.request(f.a, 'read');
  }
  await filled;
  assert.deepEqual(statuses, Array(12).fill(503));
  f.advance(1000);
  assert.equal((await f.renew()).remaining, MINUTE);
  release();
  await Promise.all(asked);
  assert.equal(statuses.filter(status => status === 200).length, 128);
  assert.ok(most <= 3, `${most} at once`);
  assert.equal(readdirSync(join(f.folder, 'setup-leases')).filter(name => name.endsWith('.json')).length, 129);
});

test('closing waits for a save under way and takes no more', { timeout: 20_000 }, async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(1000);
  let release!: () => void;
  let began!: () => void;
  const released = new Promise<void>(resolve => { release = resolve; });
  const staging = new Promise<void>(resolve => { began = resolve; });
  const order: string[] = [];
  f.disk({
    stage: async (file, text) => {
      if (file.includes('renewals')) { order.push('renewals'); return durable.stage(file, text); }
      began();
      await released;
      order.push('handover');
      await durable.stage(file, text);
    },
  });
  const move = f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer });
  await staging;
  const closed = f.leases().close();
  assert.equal((await f.renew({ setup: newSetup(), term: 0 })).status, 503);
  release();
  await closed;
  assert.deepEqual(order, ['handover', 'renewals']);
  assert.equal((await move).lease.term, 2);
  await f.start();
  assert.equal((await f.request(f.b, 'read')).lease.holder, f.b.computer);
});

test('a lease that ended is written as it was, and one in use is left in memory', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(30_000);
  const last = (await f.renew()).lease;
  f.advance(MINUTE);
  await f.leases().settle();
  assert.ok(f.record().expires < last.expires);
  f.advance(2 * MINUTE + 1);
  await f.leases().settle();
  assert.equal(f.record().expires, last.expires);
  assert.equal(f.record().holder, f.a.computer);
  assert.equal(f.record().term, 1);
});

test('a record and roster of an earlier relay are taken as they are', async t => {
  const f = await fixture(t);
  await f.stop();
  const record = { holder: f.a.computer, term: 7, starts: f.now() - 30_000, expires: f.now() + 30_000, high: 900, roster: f.roster, lastWrite: f.now() - 30_000, relayHost: true };
  writeFileSync(join(f.folder, 'setup-leases', f.setup + '.json'), JSON.stringify(record));
  rmSync(join(f.folder, 'setup-lease-renewals.json'));
  await f.start();
  f.advance(1000);
  const renewed = await f.renew({ term: 7, high: 900 });
  assert.equal(renewed.lease.term, 7);
  assert.equal(renewed.lease.high, 900);
  assert.deepEqual(f.record(), record, 'nothing written for it');
  assert.deepEqual(f.leases().signingRoster(f.setup), f.roster);
});
