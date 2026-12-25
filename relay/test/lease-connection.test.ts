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
import { addressOf, createRelay } from '../src/relay.ts';

function identity() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { computer: randomBytes(32).toString('base64url'), sign: publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url'),
    privateKey, secret: randomBytes(32) };
}
type Who = ReturnType<typeof identity>;
const addressText = (who: Who) => addressOf(who.secret).toString('base64url');

async function fixture(t: TestContext, options: { pingIntervalMs?: number } = {}) {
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
  async function request(who: Who, action: string, fields: Record<string, unknown> = {}) {
    const bytes = Buffer.from(JSON.stringify({ action, setup, at: now, computer: who.computer, sign: who.sign, term: 1, high: 0, connection: addressText(who), ...fields }));
    const response = await fetch(`http://127.0.0.1:${port}/setup-lease`, { method: 'POST', body: JSON.stringify({ data: bytes.toString('base64url'),
      signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), who.privateKey).toString('base64url') }) });
    return { status: response.status, ...await response.json().catch(() => ({})) };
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
  return { a, b, c, roster, setup, request, connect, start,
    now: () => now, advance: (ms: number) => { now += ms; },
    disk: (next: Partial<Disk>) => { faulty = next; },
    stop: () => relays.at(-1)!.close(),
    record: () => readFileSync(join(folder, 'setup-leases', setup + '.json'), 'utf8'),
    claim: (fields = {}) => request(a, 'claim', { term: 0, bootstrap: true, roster, ...fields }),
    renew: (fields = {}) => request(a, 'renew', { roster, ...fields }) };
}

test('the main computer keeps its lease on its connection, moving only the time', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  const first = await f.claim({ high: 200 });
  const saved = f.record();
  f.disk({ stage: () => Promise.reject(new Error('a renewal needs no disk')) });
  for (let round = 1; round <= 5; round++) {
    f.advance(40_000);
    assert.deepEqual(await main.renew(first.pass), { at: f.now(), expires: first.lease.expires + round * 40_000, remaining: 60_000 });
  }
  const { lease, relayHost } = await f.request(f.b, 'read');
  assert.deepEqual(lease, { ...first.lease, expires: first.lease.expires + 200_000 });
  assert.equal(relayHost, first.relayHost);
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
  const others = await Promise.all(Array.from({ length: 3 }, () => {
    const other = identity(), setup = 'set_' + randomBytes(16).toString('base64url');
    return f.request(other, 'claim', { setup, term: 0, bootstrap: true, roster: { [other.computer]: other.sign }, connection: addressText(f.a) });
  }));
  assert.ok(others.every(other => other.pass && other.pass !== pass));
  f.advance(1000);
  assert.equal((await main.renew(pass)).expires, lease.expires + 1000);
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

test('a renewal of a wrong length closes the connection', async t => {
  const f = await fixture(t);
  const main = await f.connect(f.a);
  main.socket.send(Buffer.concat([Buffer.from([8]), randomBytes(23)]));
  assert.equal(await main.closed, 4000);
});

test('a connection that has just renewed isn\'t pinged as well', { timeout: 10_000 }, async t => {
  const f = await fixture(t, { pingIntervalMs: 400 });
  const main = await f.connect(f.a), other = await f.connect(f.b);
  let { pass } = await f.claim();
  for (let round = 0; round < 20; round++) {
    f.advance(1);
    assert.ok((await main.renew(pass)).expires);
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.ok(other.pings() >= 3, `${other.pings()} pings to the other one`);
  assert.ok(main.pings() <= 1, `${main.pings()} pings to the main one`);
  const before = main.pings();
  await new Promise(resolve => setTimeout(resolve, 1300));
  assert.ok(main.pings() > before, 'it goes on once renewals stop');
});

test('a connection that renews every 40 seconds is never quiet for more than a minute, whatever stops it', { timeout: 20_000 }, async t => {
  // A hundredth of the real times: 300 ms between checks, 400 ms between renewals.
  const f = await fixture(t, { pingIntervalMs: 300 });
  const main = await f.connect(f.a);
  let { pass } = await f.claim(), last = performance.now(), longest = 0;
  const heard = () => { const now = performance.now(); longest = Math.max(longest, now - last); last = now; };
  main.socket.on('ping', heard);
  main.socket.on('message', heard);
  for (let round = 0; round < 12; round++) {
    f.advance(1);
    assert.ok((await main.renew(pass)).expires);
    await new Promise(resolve => setTimeout(resolve, 400));
  }
  // Renewals stop: the relay's pings are back by its second check.
  await new Promise(resolve => setTimeout(resolve, 1500));
  t.diagnostic(`longest quiet: ${Math.round(longest)} ms, a hundredth of the real time`);
  assert.ok(longest < 700, `${longest} ms`);
});
