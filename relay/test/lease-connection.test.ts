// The main computer's lease renewed on its open connection: who may, what it can change, and that
// it's never held longer, or by more than one, than with signed requests. The real relay on
// loopback, its clocks set by the test; each connection is a real WebSocket.
import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { WebSocket } from 'ws';
import { SetupLeases, type Disk, durable } from '../src/leases.ts';
import { addressOf, createRelay, type RelayOptions } from '../src/relay.ts';

function identity() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { computer: randomBytes(32).toString('base64url'), sign: publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url'),
    privateKey, secret: randomBytes(32) };
}
type Who = ReturnType<typeof identity>;
const addressText = (who: Who) => addressOf(who.secret).toString('base64url');

async function fixture(t: TestContext, options: Partial<RelayOptions> = {}) {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-lease-connection-'));
  const a = identity(), b = identity(), c = identity();
  const roster = Object.fromEntries([a, b, c].map(each => [each.computer, each.sign]));
  const setup = 'set_' + randomBytes(16).toString('base64url');
  let now = Date.now(), port = 0;
  let faulty: Partial<Disk> = {};
  const disk: Disk = {
    stage: (file, text) => (faulty.stage ?? durable.stage)(file, text),
    publish: (staged, file) => (faulty.publish ?? durable.publish)(staged, file),
  };
  const relays: ReturnType<typeof createRelay>[] = [], sockets: WebSocket[] = [];
  async function start() {
    const relay = createRelay({ leases: new SetupLeases(folder, () => now, { disk }), setupsPerHour: 1000, ...options });
    relays.push(relay);
    await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
    port = (relay.server.address() as AddressInfo).port;
  }
  t.after(async () => {
    faulty = {};
    for (const socket of sockets) socket.terminate();
    for (const relay of relays) await relay.close();
    rmSync(folder, { recursive: true, force: true });
  });
  await start();
  const sizes: number[][] = [];
  async function request(who: Who, action: string, fields: Record<string, unknown> = {}) {
    const bytes = Buffer.from(JSON.stringify({ action, setup, at: now, computer: who.computer, sign: who.sign, term: 1, high: 0, connection: addressText(who), ...fields }));
    const body = JSON.stringify({ data: bytes.toString('base64url'),
      signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), who.privateKey).toString('base64url') });
    const response = await fetch(`http://127.0.0.1:${port}/setup-lease`, { method: 'POST', body });
    const reply = await response.text();
    sizes.push([Buffer.byteLength(body), Buffer.byteLength(reply)]);
    return { status: response.status, ...JSON.parse(reply || '{}') };
  }
  // A computer's connection. `renew` says so with a pass, and gives the relay's answer to it.
  async function connect(who: Who) {
    const socket = new WebSocket(`ws://127.0.0.1:${port}`);
    sockets.push(socket);
    const heard: Buffer[] = [];
    const waiting: ((bytes: Buffer) => void)[] = [];
    let pings = 0;
    socket.on('ping', () => { pings += 1; });
    socket.on('message', data => { const next = waiting.shift(); if (next) next(data as Buffer); else heard.push(data as Buffer); });
    const closed = new Promise<number>(resolve => socket.on('close', resolve));
    const next = () => new Promise<Buffer>((resolve, reject) => {
      const first = heard.shift();
      if (first) return resolve(first);
      waiting.push(resolve);
      setTimeout(() => reject(new Error('nothing arrived')), 2000).unref();
    });
    await new Promise(resolve => socket.on('open', resolve));
    socket.send(Buffer.concat([Buffer.from([1]), who.secret]));
    assert.equal((await next())[0], 1);
    const say = (pass: string, at = now) => {
      const time = Buffer.alloc(8);
      time.writeBigUInt64BE(BigInt(at));
      socket.send(Buffer.concat([Buffer.from([8]), Buffer.from(pass, 'base64url'), time]));
    };
    const answer = async () => {
      const bytes = await next();
      assert.equal(bytes[0], 8);
      const at = Number(bytes.readBigUInt64BE(1));
      return bytes.length === 9 ? { at } : { at, expires: Number(bytes.readBigUInt64BE(9)), remaining: bytes.readUInt32BE(17) };
    };
    return { socket, closed, say, answer, pings: () => pings, renew: (pass: string, at = now) => { say(pass, at); return answer(); } };
  }
  return { a, b, c, roster, setup, request, connect, start, sizes,
    now: () => now, advance: (ms: number) => { now += ms; },
    disk: (next: Partial<Disk>) => { faulty = next; },
    stop: () => relays.at(-1)!.close(),
    record: () => readFileSync(join(folder, 'setup-leases', setup + '.json'), 'utf8'),
    claim: (fields = {}) => request(a, 'claim', { term: 0, bootstrap: true, roster, ...fields }),
    renew: (fields = {}) => request(a, 'renew', { roster, ...fields }) };
}

test('the main computer keeps its lease on its connection, moving only the time', async t => {
  const f = await fixture(t, { leaseRelayHostIPs: ['127.0.0.1'] });
  const main = await f.connect(f.a);
  const first = await f.claim({ high: 200 });
  assert.equal(first.relayHost, true);
  const saved = f.record();
  f.disk({ stage: () => Promise.reject(new Error('a renewal needs no disk')) });
  for (let round = 1; round <= 5; round++) {
    f.advance(40_000);
    assert.deepEqual(await main.renew(first.pass), { at: f.now(), expires: first.lease.expires + round * 40_000, remaining: 60_000 });
  }
  const { lease, relayHost } = await f.request(f.b, 'read');
  assert.deepEqual(lease, { ...first.lease, expires: first.lease.expires + 200_000 });
  assert.equal(relayHost, true);
  assert.equal(f.record(), saved);
});

test('only a computer connected there gets a pass, and one that doesn\'t ask gets the answer it always got', async t => {
  const f = await fixture(t);
  assert.equal((await f.claim()).pass, undefined, 'not connected');
  const main = await f.connect(f.a);
  f.advance(1);
  assert.equal((await f.renew({ connection: undefined })).pass, undefined, 'an earlier version');
  f.advance(1);
  assert.equal((await f.renew({ connection: 'short' })).pass, undefined);
  assert.equal((await f.request(f.b, 'read')).pass, undefined);
  assert.equal((await f.request(f.b, 'renew', { roster: f.roster })).pass, undefined, 'not its lease');
  f.advance(1);
  const at = f.now(), { pass } = await f.renew();
  assert.equal(Buffer.from(pass, 'base64url').length, 16);
  assert.equal((await f.renew({ at })).pass, undefined, 'the same request again');
  f.advance(1);
  assert.equal((await main.renew(pass)).remaining, 60_000);
});

test('a pass is good only on its computer\'s connection, once at a time said, and until the next one', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a), other = await f.connect(f.b);
  const { pass, lease } = await f.claim();
  f.advance(1000);
  assert.deepEqual(await other.renew(pass), { at: f.now() });
  assert.deepEqual(await main.renew(randomBytes(16).toString('base64url')), { at: f.now() });
  assert.equal((await main.renew(pass)).expires, lease.expires + 1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() }, 'said twice');
  f.advance(1000);
  const next = (await f.renew()).pass;
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() }, 'the pass before');
  assert.equal((await main.renew(next)).expires, lease.expires + 3000);
});

test('a renewal held up on its way, or said by a clock that jumped, renews nothing', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  const said = f.now() + 1;
  f.advance(30_002);
  assert.deepEqual(await main.renew(pass, said), { at: said });
  assert.deepEqual(await main.renew(pass, f.now() + 30_001), { at: f.now() + 30_001 });
  assert.equal((await f.request(f.b, 'read')).lease.expires, lease.expires);
  assert.equal((await main.renew(pass)).expires, lease.expires + 30_002);
});

test('a later main recovering on a signed renewal gets a pass only after confirming the roster', async t => {
  const f = await fixture(t);
  const connection = await f.connect(f.a);
  for (const member of [identity(), identity()]) f.roster[member.computer] = member.sign;
  const first = await f.claim({ high: 700 });
  f.advance(120_000);
  const fields = { high: 900, alwaysOn: false, bootstrap: false };
  const claim = await f.renew({ ...fields, term: 2 });
  assert.equal(claim.lease.term, 3);
  assert.equal(claim.pass, undefined);
  assert.equal(claim.raised, undefined);
  f.advance(1);
  assert.deepEqual(await connection.renew(first.pass), { at: f.now() });
  const confirmed = await f.renew({ ...fields, term: 3 });
  const [, recovery, confirmation] = f.sizes;
  t.diagnostic(`Five computers, reclaim ${recovery.join('/')}, confirm ${confirmation.join('/')}`);
  assert.ok(recovery[0] < 1200 && recovery[1] < 250);
  assert.ok(confirmation[0] < 1200 && confirmation[1] < 300);
  f.advance(40_000);
  assert.equal((await connection.renew(confirmed.pass)).remaining, 60_000);
});

test('a later report of a saved count needs a fresh signature from the holder and then goes quiet', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  for (const member of [identity(), identity()]) f.roster[member.computer] = member.sign;
  await f.claim({ high: 700 });
  f.advance(1);
  const fields = { high: 700, alwaysOn: false, bootstrap: false };
  const raised = await f.renew({ ...fields, termFloor: 4 });
  assert.equal(raised.lease.term, 4);
  f.advance(1);
  const old = await f.request(f.b, 'renew', { term: 5, high: 900, roster: f.roster });
  assert.deepEqual(old.lease, raised.lease);
  assert.deepEqual(await main.renew(raised.pass), { at: f.now() });
  assert.deepEqual((await f.request(f.a, 'read')).lease, raised.lease);
  const next = await f.renew({ ...fields, term: 4 });
  assert.deepEqual(next.lease, { ...raised.lease, term: 6, expires: raised.lease.expires + 1 });
  const [, floor, , , saved] = f.sizes;
  t.diagnostic(`Five computers, signed request/reply with a floor ${floor.join('/')}, after a refused pass ${saved.join('/')}`);
  assert.ok(floor[0] < 1200 && floor[1] < 300);
  assert.ok([18, 19].includes(floor[0] - saved[0]));
  assert.equal(floor[1], saved[1]);
  f.advance(1);
  assert.equal((await main.renew(next.pass)).remaining, 60_000);
  assert.deepEqual(await main.renew(raised.pass), { at: f.now() });
});

test('once its lease has ended and another leads, the computer from before renews nothing', async t => {
  const f = await fixture(t);
  f.advance(120_000);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  // Ended, not yet taken: a renewal doesn't bring it back.
  f.advance(60_000);
  assert.deepEqual(await main.renew(pass), { at: f.now() });
  // Both at once: the claim holds, whichever comes first.
  const [claimed, late] = await Promise.all([f.request(f.b, 'claim', { alwaysOn: true }), main.renew(pass)]);
  assert.equal(claimed.lease.holder, f.b.computer);
  assert.equal(claimed.lease.term, lease.term + 1);
  assert.deepEqual(late, { at: f.now() });
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() });
  assert.deepEqual((await f.request(f.c, 'read')).lease, claimed.lease);
});

test('back after another took over, the computer from before can\'t renew with its old pass or a request', async t => {
  const f = await fixture(t);
  f.advance(120_000);
  const main = await f.connect(f.a);
  const { pass } = await f.claim();
  main.socket.terminate();
  await main.closed;
  f.advance(60_000);
  const claimed = await f.request(f.b, 'claim', { alwaysOn: true });
  assert.equal(claimed.lease.holder, f.b.computer);
  const back = await f.connect(f.a);
  f.advance(1000);
  assert.deepEqual(await back.renew(pass), { at: f.now() });
  const refused = await f.renew();
  assert.deepEqual(refused.lease, claimed.lease);
  assert.equal(refused.pass, undefined);
  assert.deepEqual(await back.renew(pass), { at: f.now() });
  assert.deepEqual((await f.request(f.c, 'read')).lease, claimed.lease);
});

test('someone else who signs with a computer\'s address gets nothing of its lease, and it goes on', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  const claimsThere = () => {
    const other = identity(), setup = 'set_' + randomBytes(16).toString('base64url');
    return f.request(other, 'claim', { setup, term: 0, bootstrap: true, roster: { [other.computer]: other.sign }, connection: addressText(f.a) });
  };
  const others = [await claimsThere(), await claimsThere(), await claimsThere()];
  assert.ok(others.every(other => other.pass && other.pass !== pass));
  f.advance(1000);
  assert.equal((await main.renew(pass)).expires, lease.expires + 1000);
  // A connection keeps four passes. One more pushes out the main's, which then signs a request.
  const fourth = await claimsThere();
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() });
  const again = await f.renew();
  assert.equal(again.lease.expires, lease.expires + 2000);
  f.advance(1000);
  assert.equal((await main.renew(again.pass)).expires, lease.expires + 3000);
  assert.deepEqual(await main.renew(others[0].pass), { at: f.now() }, 'the oldest is gone');
  assert.ok((await main.renew(fourth.pass)).expires);
});

test('after handing over, the computer from before renews nothing', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  f.advance(1000);
  const handed = await f.request(f.a, 'transfer', { roster: f.roster, target: f.b.computer });
  assert.equal(handed.lease.holder, f.b.computer);
  assert.equal(handed.pass, undefined);
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() });
  assert.equal((await f.request(f.c, 'read')).lease.expires, lease.expires + 60_000);
});

test('a relay that starts again knows no passes, and still keeps the lease from everyone else as before', async t => {
  const f = await fixture(t);
  f.advance(120_000);
  const main = await f.connect(f.a);
  const { pass } = await f.claim();
  f.advance(40_000);
  const renewed = await main.renew(pass);
  // As in a crash: the renewal was only in memory.
  await f.start();
  const back = await f.connect(f.a);
  assert.deepEqual(await back.renew(pass), { at: f.now() });
  f.advance(61_000);
  const early = await f.request(f.b, 'claim', { alwaysOn: true });
  assert.equal(early.lease.holder, f.a.computer);
  assert.ok(early.lease.expires >= renewed.expires!);
  const again = await f.renew();
  assert.equal(again.lease.term, 1);
  f.advance(1);
  assert.equal((await back.renew(again.pass)).remaining, 60_000);
});

test('a new connection of the main computer goes on with the lease, and the old one is no longer heard', async t => {
  const f = await fixture(t);
  const old = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  const main = await f.connect(f.a);
  assert.equal(await old.closed, 4002);
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() }, 'the pass went with its connection');
  const next = (await f.renew()).pass;
  assert.notEqual(next, pass);
  f.advance(1000);
  assert.equal((await main.renew(next)).expires, lease.expires + 2000);
});

test('with the disk failing under a change of the roster, nothing is granted on the connection either', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  f.disk({ publish: () => Promise.reject(new Error('the disk failed')) });
  const { [f.c.computer]: _, ...fewer } = f.roster;
  f.advance(1000);
  assert.equal((await f.request(f.a, 'renew', { roster: fewer })).status, 503);
  f.advance(1000);
  assert.deepEqual(await main.renew(pass), { at: f.now() });
  assert.equal((await f.request(f.b, 'read')).lease.expires, lease.expires);
  f.disk({});
  f.advance(1000);
  assert.equal((await main.renew(pass)).expires, lease.expires + 3000);
});

test('a renewal during the save that removes a computer waits for it, and doesn\'t bring the computer back', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const { pass, lease } = await f.claim();
  // Every save is held until it's let go on.
  const saves: { go: () => void }[] = [];
  let began = () => {};
  f.disk({ stage: async (file, text) => { await new Promise<void>(go => { saves.push({ go }); began(); }); await durable.stage(file, text); } });
  const { [f.c.computer]: _, ...fewer } = f.roster;
  f.advance(1000);
  const saving = new Promise<void>(resolve => { began = resolve; });
  const removed = f.request(f.a, 'renew', { roster: fewer });
  await saving;
  f.advance(1000);
  main.say(pass);
  // The relay has read the renewal once it answers what came after it.
  const other = f.now() + 1;
  assert.deepEqual(await main.renew(randomBytes(16).toString('base64url'), other), { at: other });
  saves[0]!.go();
  assert.equal((await removed).status, 200);
  saves[1]?.go();
  assert.equal((await main.answer()).expires, lease.expires + 2000);
  assert.equal(saves.length, 1, 'the renewal needed no save');
  assert.deepEqual(JSON.parse(f.record()).roster, fewer);
  assert.equal((await f.request(f.c, 'read')).status, 403);
});

test('a renewal of a wrong length closes the connection', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  main.socket.send(Buffer.concat([Buffer.from([8]), randomBytes(23)]));
  assert.equal(await main.closed, 4000);
});

test('renewals take the place of pings, and a connection is never quiet for a minute, whenever they come and stop', { timeout: 60_000 }, async t => {
  // The relay's checks run by the test's clock alone, and each ping is counted as it goes out.
  t.mock.timers.enable({ apis: ['setInterval'] });
  let clock = 0;
  const pings: number[] = [];
  t.mock.method(WebSocket.prototype, 'ping', () => { pings.push(clock); });
  let longest = 0;
  // How long after a check of its connection the first renewal comes, in seconds.
  for (let phase = 0; phase < 30; phase += 2.5) {
    const f = await fixture(t, { pingIntervalMs: 30_000, pingClock: () => clock });
    const main = await f.connect(f.a), { pass } = await f.claim();
    const goOn = async (until: number, each = async () => {}) => {
      while (clock < until) { clock += 500; f.advance(500); t.mock.timers.tick(500); await each(); }
    };
    // Until its first ping, which says when it's checked: every 30 seconds from then on.
    pings.length = 0;
    while (pings.length === 0) await goOn(clock + 500);
    const checked = pings[0]!, first = checked + phase * 1000, last = first + 9 * 40_000;
    const renewals: number[] = [];
    const renew = async () => {
      if (clock < first || (clock - first) % 40_000 !== 0) return;
      assert.ok((await main.renew(pass)).expires);
      renewals.push(clock);
    };
    await renew();
    await goOn(last, renew);
    assert.equal(renewals.length, 10);
    // They stop.
    await goOn(last + 75_000);
    const expected = [];
    for (let check = checked; check <= clock; check += 30_000) {
      const before = renewals.findLast(at => at < check);
      if (before === undefined || check - before >= 30_000) expected.push(check);
    }
    assert.deepEqual(pings, expected, `renewals from ${phase} s after a check`);
    const said = [...pings, ...renewals].sort((a, b) => a - b);
    for (let n = 1; n < said.length; n++) longest = Math.max(longest, said[n]! - said[n - 1]!);
    main.socket.terminate();
    await f.stop();
  }
  t.diagnostic(`longest quiet: ${longest / 1000} s`);
  assert.ok(longest < 60_000);
});
