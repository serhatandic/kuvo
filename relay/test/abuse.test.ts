// What one sender, or many, may hold of the relay: connections, memory, slow requests and what's
// kept on disk. Every relay here is a local one on loopback.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { chmodSync, mkdtempSync, rmSync } from 'node:fs';
import { connect, type AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { WebSocket as Client } from 'ws';
import { addressGroup } from '../src/limits.ts';
import { addressOf, createRelay } from '../src/relay.ts';
import { Registrations } from '../src/registrations.ts';

async function smallRelay(options: Partial<Parameters<typeof createRelay>[0]>) {
  const relay = createRelay({ registrations: new Registrations(), pingIntervalMs: 60_000, ...options });
  await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
  return { relay, url: `ws://127.0.0.1:${(relay.server.address() as AddressInfo).port}` };
}

function hello(socket: Client, secret = randomBytes(32)) {
  return new Promise<Buffer>((resolve, reject) => {
    socket.once('message', data => resolve(data as Buffer));
    socket.once('close', code => reject(new Error(`closed ${code} before its welcome`)));
    socket.on('open', () => socket.send(Buffer.concat([Buffer.from([1]), secret])));
  });
}
const closeCode = (socket: Client) => new Promise<number>(resolve => socket.on('close', code => resolve(code)));
const bytes = (...parts: (number[] | Buffer | string)[]) => Buffer.concat(parts.map(p => typeof p === 'string' ? Buffer.from(p) : Buffer.isBuffer(p) ? p : Buffer.from(p)));
const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
async function until(what: string, ok: () => boolean, ms = 5000) {
  for (const end = performance.now() + ms; !ok(); await pause(20)) if (performance.now() > end) assert.fail(`never: ${what}`);
}

test('a device that takes in nothing of what waits for it is dropped, though the relay holds back its reading', { timeout: 15_000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now, holdBytes: 16 * 1024, messagesPerSecond: 1000 });
  try {
    const secret = randomBytes(32);
    const client = new Client(url);
    const closed = closeCode(client);
    await hello(client, secret);
    // It stops reading and sends itself more than the network between holds: the relay keeps
    // what it can't pass on, and stops reading the device until that goes.
    client.pause();
    const chunk = bytes([2], addressOf(secret), randomBytes(60_000));
    for (let i = 0; i < 200; i++) client.send(chunk);
    let last = -1, same = 0;
    await until('the relay holds back its reading', () => {
      const now = client.bufferedAmount;
      same = now > 0 && now === last ? same + 1 : 0;
      last = now;
      return same >= 5;
    });
    for (let window = 0; window < 6; window++) t.mock.timers.tick(100);
    const outcome = await Promise.race([closed, pause(2000).then(() => 'still connected')]);
    assert.equal(outcome, 1006);
    await until('the relay lets it go', () => relay.connections() === 0);
  } finally {
    await relay.close();
  }
});

test('what waits to go out stays within the relay\'s budget: those with the most waiting go first', { timeout: 15_000 }, async () => {
  const { relay, url } = await smallRelay({ holdBytes: 64 * 1024, dropBytes: 64 * 1024 * 1024, waitingBytes: 256 * 1024, messagesPerSecond: 1000 });
  try {
    const pairs = await Promise.all(Array.from({ length: 6 }, async () => {
      const secret = randomBytes(32);
      const receiver = new Client(url);
      await hello(receiver, secret);
      receiver.pause();
      const sender = new Client(url);
      await hello(sender);
      return { receiver, receiverClosed: closeCode(receiver), sender, senderClosed: closeCode(sender), to: addressOf(secret) };
    }));
    const outcome = new Map<Client, number>();
    for (const pair of pairs) {
      void pair.receiverClosed.then(code => outcome.set(pair.receiver, code));
      void pair.senderClosed.then(code => outcome.set(pair.sender, code));
    }
    for (const { sender, to } of pairs) {
      const chunk = bytes([2], to, randomBytes(60_000));
      for (let i = 0; i < 100; i++) sender.send(chunk);
    }
    await until('one is cut off', () => relay.connections() < 12);
    // Reading again, a receiver cut off sees it was.
    for (const pair of pairs) pair.receiver.resume();
    await until('a receiver sees it was cut off', () => pairs.some(pair => outcome.has(pair.receiver)));
    assert.ok(pairs.every(pair => !outcome.has(pair.sender)), 'no sender is cut off');
    for (const pair of pairs) { pair.receiver.terminate(); pair.sender.terminate(); }
  } finally {
    await relay.close();
  }
});

test('the relay takes only so many connections at once, from everyone', async () => {
  const { relay, url } = await smallRelay({ maxConnections: 2, trustProxy: true });
  try {
    const from = (address: string) => new Client(url, { headers: { 'x-forwarded-for': address } });
    const first = from('203.0.113.1');
    const second = from('203.0.113.2');
    await Promise.all([hello(first), hello(second)]);
    assert.equal(await closeCode(from('203.0.113.3')), 4005);
    first.close();
    await closeCode(first);
    const again = from('203.0.113.3');
    await hello(again);
    second.close();
    again.close();
  } finally {
    await relay.close();
  }
});

test('one IPv6 network counts as one address', async () => {
  assert.equal(addressGroup('2001:db8:1:2::1'), '2001:db8:1:2::/64');
  assert.equal(addressGroup('2001:0db8:0001:0002:abcd:0:0:9'), '2001:db8:1:2::/64');
  assert.equal(addressGroup('::ffff:198.51.100.7'), '198.51.100.7');
  assert.equal(addressGroup('fe80::1%en0'), 'fe80:0:0:0::/64');
  const { relay, url } = await smallRelay({ connectionsPerAddress: 1, trustProxy: true });
  try {
    const from = (address: string) => new Client(url, { headers: { 'x-forwarded-for': address } });
    const first = from('2001:db8:1:2::1');
    await hello(first);
    assert.equal(await closeCode(from('2001:db8:1:2:abcd::9')), 4005);
    const otherNetwork = from('2001:db8:1:3::1');
    await hello(otherNetwork);
    first.close();
    otherNetwork.close();
  } finally {
    await relay.close();
  }
});

test('one address registers only so many new phones an hour; a phone registering again is not counted', async () => {
  const registrations = new Registrations();
  const { relay, url } = await smallRelay({ registrations, registrationsPerHour: 2 });
  try {
    const register = async (socket: Client, secret: Buffer, token: string) => {
      socket.send(bytes([4], JSON.stringify({ token, environment: 'sandbox', topic: 't', senders: [] })));
      // Answered in order: once this comes back, the registration was dealt with.
      const nobody = addressOf(randomBytes(32));
      const answer = new Promise(resolve => socket.once('message', resolve));
      socket.send(bytes([2], nobody));
      assert.deepEqual(await answer, bytes([3], nobody));
      return addressOf(secret).toString('base64url');
    };
    const phones = await Promise.all([0, 1, 2].map(async () => {
      const secret = randomBytes(32);
      const socket = new Client(url);
      await hello(socket, secret);
      return { socket, secret };
    }));
    const first = await register(phones[0].socket, phones[0].secret, 'a1'.repeat(16));
    await register(phones[1].socket, phones[1].secret, 'b2'.repeat(16));
    const third = await register(phones[2].socket, phones[2].secret, 'c3'.repeat(16));
    assert.equal(registrations.size, 2);
    assert.equal(registrations.get(third), undefined);
    // The first phone again, with a new token: kept.
    await register(phones[0].socket, phones[0].secret, 'd4'.repeat(16));
    assert.equal(registrations.get(first)?.token, 'd4'.repeat(16));
    for (const { socket } of phones) socket.close();
  } finally {
    await relay.close();
  }
});

test('push registrations that can\'t be saved are kept for a later save, and nothing throws', () => {
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-relay-test-'));
  try {
    const kept = new Registrations(folder);
    const phone = randomBytes(16).toString('base64url');
    assert.ok(kept.set(phone, { token: 'ab'.repeat(16), environment: 'sandbox', topic: 't', senders: [] }));
    // The disk refuses (full, or not writable): the relay carries on.
    chmodSync(folder, 0o500);
    assert.doesNotThrow(() => kept.flush());
    chmodSync(folder, 0o700);
    kept.flush();
    assert.ok(new Registrations(folder).get(phone));
  } finally {
    chmodSync(folder, 0o700);
    rmSync(folder, { recursive: true, force: true });
  }
});

test('an HTTP request that never finishes is closed, while WebSockets stay', { timeout: 15_000 }, async () => {
  const { relay, url } = await smallRelay({ requestTimeoutMs: 300, headersTimeoutMs: 200 });
  try {
    const port = (relay.server.address() as AddressInfo).port;
    const slow = (start: string) => new Promise<string>(resolve => {
      const socket = connect(port, '127.0.0.1', () => socket.write(start));
      socket.on('close', () => resolve('closed'));
      // Read what's answered (a 408), or the close never shows.
      socket.resume();
      socket.on('error', () => {});
      setTimeout(() => { resolve('still open'); socket.destroy(); }, 4000);
    });
    const [body, headers] = await Promise.all([
      // A lease whose body never comes, and headers that never end.
      slow('POST /setup-lease HTTP/1.1\r\nHost: relay\r\nContent-Length: 1000\r\n\r\n{'),
      slow('GET /health HTTP/1.1\r\nHost: relay\r\n'),
    ]);
    assert.equal(body, 'closed');
    assert.equal(headers, 'closed');
    const secret = randomBytes(32);
    const device = new Client(url);
    await hello(device, secret);
    await pause(1500);
    const echoed = new Promise(resolve => device.once('message', resolve));
    device.send(bytes([2], addressOf(secret), 'still here'));
    assert.deepEqual(await echoed, bytes([2], addressOf(secret), 'still here'));
    device.close();
  } finally {
    await relay.close();
  }
});
