import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign, type KeyObject } from 'node:crypto';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { test, type TestContext } from 'node:test';
import { SetupLeases } from '../src/leases.ts';
import { createRelay } from '../src/relay.ts';

const id = () => randomBytes(32).toString('base64url');
function identity() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { computer: id(), sign: publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url'), privateKey };
}

async function fixture(t: TestContext) {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-lease-test-'));
  const a = identity(), b = identity(), c = identity();
  const roster = Object.fromEntries([a, b, c].map(each => [each.computer, each.sign]));
  const setup = 'set_' + randomBytes(16).toString('base64url');
  let now = Date.now();
  let relay: ReturnType<typeof createRelay> | undefined;
  let url: string;
  async function start(Leases = SetupLeases) {
    await relay?.close();
    relay = createRelay({ leases: new Leases(folder, () => now),
      leaseRelayHostIPs: ['127.0.0.1'] });
    const server = relay.server;
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    const address = server.address();
    if (!address || typeof address === 'string') throw new Error('No relay port');
    url = 'http://127.0.0.1:' + address.port + '/setup-lease';
  }
  t.after(async () => {
    await relay?.close();
    rmSync(folder, { recursive: true, force: true });
  });
  await start();
  async function request(who: typeof a, action: string, options: Record<string, unknown> = {}, signer: KeyObject = who.privateKey) {
    const bytes = Buffer.from(JSON.stringify({ action, setup, at: now, computer: who.computer, sign: who.sign,
      term: 1, high: 0, ...options }));
    const response = await fetch(url, { method: 'POST', body: JSON.stringify({
      data: bytes.toString('base64url'),
      signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), signer).toString('base64url'),
    }) });
    const body = await response.json().catch(() => ({}));
    return { status: response.status, ...body };
  }
  return { a, b, c, roster, request, start, advance: (ms: number) => { now += ms; },
    bootstrap: (high = 0) => request(a, 'claim', { term: 0, bootstrap: true, roster, high }) };
}

test('setup lease authenticates the setup roster and renews only for the current holder', async t => {
  const f = await fixture(t);
  assert.deepEqual(await f.request(f.b, 'read'), { status: 200, lease: null });
  assert.deepEqual(await f.request(f.b, 'claim', { term: 0 }), { status: 200, lease: null });
  const first = await f.bootstrap(300);
  assert.equal(first.lease.holder, f.a.computer);
  assert.equal(first.lease.term, 1);
  assert.equal(first.relayHost, true);
  assert.equal((await f.request(identity(), 'read')).status, 403);
  assert.equal((await f.request(f.a, 'renew', { roster: f.roster }, f.b.privateKey)).status, 403);
  f.advance(10_000);
  assert.deepEqual((await f.request(f.b, 'renew', { roster: f.roster, high: 900 })).lease, first.lease);
  const { [f.c.computer]: _, ...updatedRoster } = f.roster;
  const next = await f.request(f.a, 'renew', { roster: updatedRoster, high: 400 });
  assert.equal(next.lease.high, 400);
  assert.equal(next.lease.expires, first.lease.expires + 10_000);
  assert.equal((await f.request(f.c, 'read')).status, 403);
  assert.equal((await f.request(f.a, 'renew', { roster: f.roster, high: 900 })).lease.high, 400, 'replaying a write cannot extend the lease');
});

test('a count outside the recovery range cannot spend the next grant', async t => {
  const f = await fixture(t);
  await f.bootstrap(700);
  const impossible = Number.MAX_SAFE_INTEGER - 2;
  f.advance(1);
  await f.request(f.c, 'renew', { roster: f.roster, term: impossible });
  assert.equal((await f.request(f.a, 'renew', { roster: f.roster })).lease.term, 1);
  f.advance(1);
  assert.equal((await f.request(f.a, 'renew', { roster: f.roster, termFloor: impossible })).lease.term, 1);
  f.advance(125_000);
  await f.request(f.c, 'renew', { roster: f.roster, term: impossible });
  assert.equal((await f.request(f.b, 'claim')).lease.term, 2);
  await f.start();
  f.advance(125_000);
  assert.equal((await f.request(f.a, 'claim', { term: 2 })).lease.term, 3);
});

test('when every computer followed the later main it can reclaim after restart grace, with the restored roster', async t => {
  const f = await fixture(t);
  await f.bootstrap(700);
  const term = 250_000; // more than five months of consecutive one-minute grants
  const renewal = { term, roster: { [f.b.computer]: f.b.sign }, high: 900 };
  await f.start();
  f.advance(119_999);
  assert.equal((await f.request(f.b, 'renew', renewal)).lease.holder, f.a.computer);
  f.advance(1);
  const [b, other] = await Promise.all([f.request(f.b, 'renew', renewal), f.request(f.c, 'renew', { ...renewal, roster: f.roster })]);
  assert.deepEqual(b.lease, other.lease);
  assert.equal(b.lease.term, term + 1);
  assert.equal(b.raised, undefined);
  assert.equal(b.lease.high, 900);
  assert.equal((await f.request(f.a, 'read')).lease.term, term + 1);
  await f.start();
  assert.deepEqual((await f.request(f.c, 'read')).lease, b.lease);
});

test('only a current signed renewal can pass a turn from before the relay restarted counting', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap(700)).lease;
  f.advance(1);
  const options = { roster: f.roster, termFloor: 9 };
  assert.deepEqual((await f.request(f.b, 'renew', options)).lease, first);
  assert.equal((await f.request(f.a, 'renew', options, f.b.privateKey)).status, 403);
  const raised = (await f.request(f.a, 'renew', options)).lease;
  assert.deepEqual(raised, { ...first, term: 9, expires: first.expires + 1 });
  await f.start();
  f.advance(1);
  assert.deepEqual((await f.request(f.b, 'read')).lease, raised);
  assert.deepEqual((await f.request(f.a, 'renew', { ...options, termFloor: 10 })).lease, raised);
  assert.equal((await f.request(f.a, 'renew', { ...options, term: 9, termFloor: 2 })).lease.term, 9);
  f.advance(125_000);
  assert.equal((await f.request(f.b, 'claim', { term: 9, termFloor: 16 })).lease.term, 10);
});

const previous = process.env.KUVO_CONFORMANCE_EARLIER_RELAY;
test('a grant, its number range and removals survive upgrading the relay and going back', {
  skip: !previous && 'Set KUVO_CONFORMANCE_EARLIER_RELAY to the earlier relay folder.',
}, async t => {
  const earlier = await import(pathToFileURL(join(previous!, 'src/leases.ts')).href);
  const f = await fixture(t);
  await f.start(earlier.SetupLeases);
  await f.bootstrap(700);
  f.advance(1);
  const { [f.c.computer]: _, ...roster } = f.roster;
  const renewal = { roster, removed: [f.c.computer], termFloor: 4 };
  const before = await f.request(f.a, 'renew', renewal);
  assert.equal(before.lease.term, 1);
  assert.equal(before.raised, undefined);
  await f.start();
  assert.deepEqual((await f.request(f.b, 'read')).lease, before.lease);
  f.advance(1);
  const next = await f.request(f.a, 'renew', renewal);
  assert.equal(next.raised, true);
  assert.equal(next.lease.term, 4);
  await f.start(earlier.SetupLeases);
  assert.deepEqual((await f.request(f.b, 'read')).lease, next.lease);
  assert.equal((await f.request(f.c, 'read')).status, 403);
  f.advance(125_000);
  const after = await f.request(f.b, 'claim', { term: 4 });
  assert.equal(after.lease.term, 5);
  assert.equal(after.lease.holder, f.b.computer);
  assert.equal(after.lease.high, 700);
});

test('a signed floor passes the last grant of an enrolled computer even after its last checkpoint', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap(700)).lease;
  f.advance(1);
  const renew = { term: 5, roster: f.roster, high: 900 };
  assert.deepEqual((await f.request(f.b, 'renew', renew)).lease, first);
  assert.equal((await f.request(f.c, 'renew', { ...renew, term: 8 }, f.b.privateKey)).status, 403);
  assert.equal((await f.request(f.b, 'claim', { term: 9 })).lease.term, 1);
  assert.equal((await f.request(f.c, 'read')).lease.term, 1);
  const changed = await f.request(f.a, 'renew', { roster: f.roster, termFloor: 4 });
  const raised = changed.lease;
  assert.equal(changed.raised, true);
  assert.deepEqual(raised, { ...first, term: 6, expires: first.expires + 1 });
  const stale = await f.request(f.a, 'renew', { roster: f.roster, termFloor: 6 });
  assert.deepEqual(stale.lease, raised);
  assert.equal(stale.raised, undefined);
  await f.start();
  assert.deepEqual((await f.request(f.b, 'read')).lease, raised);
});

test('a floor that raced another signed write can be tried again', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap(700)).lease;
  const request = { termFloor: 4, roster: f.roster };
  assert.equal((await f.request(f.a, 'renew', request)).status, 409);
  assert.deepEqual((await f.request(f.b, 'read')).lease, first);
  f.advance(1);
  assert.equal((await f.request(f.a, 'renew', request)).lease.term, 4);
});

test('a computer removed before the holder renews contributes no count', async t => {
  const f = await fixture(t);
  await f.bootstrap();
  f.advance(1);
  await f.request(f.c, 'renew', { term: 5, roster: f.roster });
  const { [f.c.computer]: _, ...roster } = f.roster;
  const raised = await f.request(f.a, 'renew', { roster, removed: [f.c.computer], termFloor: 4 });
  assert.equal(raised.lease.term, 4);
  assert.equal((await f.request(f.c, 'renew', { term: 9, roster: f.roster })).status, 403);
  f.advance(1);
  assert.equal((await f.request(f.a, 'renew', { term: 4, roster: f.roster, termFloor: 6 })).lease.term, 6);
});

test('setup lease permits one claim after expiry and gives always-on computers a minute first', async t => {
  const f = await fixture(t);
  f.advance(120_000);
  const first = (await f.bootstrap(700)).lease;
  f.advance(59_999);
  assert.equal((await f.request(f.b, 'claim', { alwaysOn: true })).lease.holder, f.a.computer);
  f.advance(1);
  const laptop = await f.request(f.c, 'claim');
  assert.equal(laptop.takeoverIn, 60_000);
  assert.equal(laptop.lease.term, 1);
  const claims = await Promise.all([f.request(f.b, 'claim', { alwaysOn: true }), f.request(f.c, 'claim', { alwaysOn: true })]);
  assert.equal(claims[0].lease.term, 2);
  assert.deepEqual(claims[0].lease, claims[1].lease);
  assert.equal(claims[0].lease.high, first.high);
  assert.deepEqual((await f.request(f.a, 'renew', { roster: f.roster, high: 900 })).lease, claims[0].lease);
  f.advance(119_999);
  assert.equal((await f.request(f.a, 'claim', { term: 2 })).lease.term, 2);
  f.advance(1);
  assert.equal((await f.request(f.a, 'claim', { term: 2 })).lease.term, 3);
});

test('setup lease survives relay restart and leaves two minutes for the holder to renew', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap(600)).lease;
  f.advance(70_000);
  await f.start();
  assert.deepEqual((await f.request(f.b, 'read')).lease, first);
  f.advance(119_999);
  assert.equal((await f.request(f.b, 'claim', { alwaysOn: true })).lease.term, 1);
  const renewed = await f.request(f.a, 'renew', { roster: f.roster, high: 500 });
  assert.equal(renewed.lease.term, 1);
  assert.equal(renewed.lease.high, 600);
  f.advance(1);
  assert.equal((await f.request(f.b, 'claim', { alwaysOn: true })).lease.holder, f.a.computer);
  f.advance(59_999);
  assert.equal((await f.request(f.b, 'claim', { alwaysOn: true })).lease.term, 2);
});

function firstClaims(t: TestContext) {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-lease-test-'));
  const relays: ReturnType<typeof createRelay>[] = [];
  t.after(async () => {
    for (const relay of relays) await relay.close();
    rmSync(folder, { recursive: true, force: true });
  });
  const warnings: string[] = [];
  let now = Date.UTC(2026, 10, 7, 12);
  async function start(relayHost: boolean, daily = false) {
    const relay = createRelay({ leases: new SetupLeases(folder, Date.now, { max: daily ? 10 : 3, log: line => warnings.push(line) }),
      trustProxy: true, setupClock: () => now, setupsPerDay: daily ? { network: 2, prefix: 3 } : undefined,
      setupsPerHour: 2, leaseRelayHostIPs: relayHost ? ['127.0.0.1'] : [] });
    relays.push(relay);
    await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
    return 'http://127.0.0.1:' + (relay.server.address() as { port: number }).port + '/setup-lease';
  }
  const who = identity();
  async function bootstrap(url: string, address = '127.0.0.1') {
    const bytes = Buffer.from(JSON.stringify({ action: 'claim', setup: 'set_' + randomBytes(16).toString('base64url'), at: Date.now(),
      computer: who.computer, sign: who.sign, term: 0, high: 0, bootstrap: true, roster: { [who.computer]: who.sign } }));
    const response = await fetch(url, { method: 'POST', headers: { 'x-forwarded-for': address }, body: JSON.stringify({ data: bytes.toString('base64url'),
      signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), who.privateKey).toString('base64url') }) });
    return { status: response.status, holder: ((await response.json().catch(() => ({}))) as { lease?: { holder: string } }).lease?.holder };
  }
  return { start, bootstrap, warnings, folder, who, advance: (hours: number) => { now += hours * 3_600_000; } };
}

test('first claims count by IPv4 or /64 and across a /48 even after the hourly allowance refills', async t => {
  const { start, bootstrap, advance } = firstClaims(t);
  const url = await start(false, true);
  for (const ip of ['192.0.2.1', '::ffff:192.0.2.1', '2001:db8:1:2::1', '2001:db8:1:2::2']) {
    assert.equal((await bootstrap(url, ip)).status, 200);
  }
  advance(2);
  assert.equal((await bootstrap(url, '192.0.2.1')).status, 429);
  assert.equal((await bootstrap(url, '2001:0db8:1:2::3')).status, 429);
  assert.equal((await bootstrap(url, '2001:db8:1:3::1')).status, 200);
  assert.equal((await bootstrap(url, '2001:db8:1:4::1')).status, 429);
  assert.equal((await bootstrap(url, '2001:db8:2:4::1')).status, 200);
  advance(24);
  assert.equal((await bootstrap(url, '2001:db8:1:2::1')).status, 200);
});

test('one address starts only so many setups an hour, computers on the relay\'s host aside, and the relay keeps only so many', async t => {
  const { start, bootstrap, warnings, folder, who } = firstClaims(t);
  const elsewhere = await start(false);
  assert.deepEqual(await bootstrap(elsewhere), { status: 200, holder: who.computer });
  assert.deepEqual(await bootstrap(elsewhere), { status: 200, holder: who.computer });
  assert.equal((await bootstrap(elsewhere)).status, 429);
  assert.equal(warnings.length, 1, 'warn once at half capacity');
  const onHost = await start(true);
  assert.deepEqual(await bootstrap(onHost), { status: 200, holder: who.computer });
  // Three kept: a fourth is refused, though its address may start more.
  assert.equal((await bootstrap(onHost)).status, 503);
  assert.equal(readdirSync(join(folder, 'setup-leases')).filter(name => name.endsWith('.json')).length, 3);
});

test('setup lease handover fences the old term and delays writes until its grant expires', async t => {
  const f = await fixture(t);
  const first = (await f.bootstrap(30)).lease;
  f.advance(10_000);
  const moved = await f.request(f.a, 'transfer', { roster: f.roster, high: 40, target: f.b.computer });
  assert.equal(moved.lease.holder, f.b.computer);
  assert.equal(moved.lease.term, 2);
  assert.equal(moved.startsIn, 50_000);
  assert.equal(moved.lease.expires, first.expires + 60_000);
  assert.deepEqual((await f.request(f.a, 'renew', { roster: f.roster, high: 99 })).lease, moved.lease);
  f.advance(50_000);
  const renewed = await f.request(f.b, 'renew', { term: 2, roster: f.roster });
  assert.equal(renewed.startsIn, 0);
  assert.equal(renewed.lease.high, 40);
});
