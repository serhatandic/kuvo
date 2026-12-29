// What one sender, or many, may hold of the relay: connections, memory and slow requests. Every relay here is a local one on loopback.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { connect, type AddressInfo, type Socket } from 'node:net';
import { test } from 'node:test';
import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import { WebSocket as Client } from 'ws';
import { addressGroup } from '../src/address.ts';
import { addressOf, createRelay } from '../src/relay.ts';

async function smallRelay(options: Partial<Parameters<typeof createRelay>[0]>) {
  const relay = createRelay({ pingIntervalMs: 60_000, ...options });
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
  const accepted = new Promise<Socket>(resolve => relay.server.once('connection', resolve));
  const client = new Client(url);
  try {
    const secret = randomBytes(32);
    const closed = closeCode(client);
    await hello(client, secret);
    const socket = await accepted;
    // Fill the return path without piling up writes on the client. Only advance
    // the ping clock while the relay has bytes waiting and has paused reading.
    client.pause();
    const chunk = bytes([2], addressOf(secret), randomBytes(60_000));
    await until('the relay lets it go', () => {
      if (relay.connections() === 0) return true;
      if (!socket.isPaused()) client.send(chunk);
      else if (socket.writableLength > 0) t.mock.timers.tick(100);
      return false;
    });
    assert.equal(relay.refusals().slow, 1, 'dropped for what waits for it');
    assert.equal(relay.takeCapacity().connections, 0);
    // A paused client can have unread data ahead of the disconnect.
    client.resume();
    assert.equal(await closed, 1006);
  } finally {
    client.terminate();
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

test('small messages waiting for a stuck device keep only themselves in memory, not what was read with them', { timeout: 20_000 }, async () => {
  setFlagsFromString('--expose-gc');
  const collect = runInNewContext('gc') as () => void;
  const { relay, url } = await smallRelay({ holdBytes: 64 * 1024 * 1024, dropBytes: 64 * 1024 * 1024, messagesPerSecond: 10_000 });
  try {
    const stuckSecret = randomBytes(32), senderSecret = randomBytes(32);
    const stuck = new Client(url), sender = new Client(url);
    await Promise.all([hello(stuck, stuckSecret), hello(sender, senderSecret)]);
    let echoes = 0;
    sender.on('message', () => { echoes++; });
    const large = bytes([2], addressOf(senderSecret), randomBytes(60_000));
    const small = bytes([2], addressOf(stuckSecret), randomBytes(20));
    stuck.pause();
    // More than the system takes in for it: from here on, everything for it waits in the relay.
    const filling = bytes([2], addressOf(stuckSecret), randomBytes(60_000));
    for (let i = 0; i < 150; i++) sender.send(filling);
    sender.send(large);
    await until('it is filled', () => echoes === 1);
    collect();
    const before = process.memoryUsage().arrayBuffers;
    for (let i = 0; i < 400; i++) { sender.send(small); sender.send(large); }
    await until('all is passed on', () => echoes === 401);
    // What nothing holds may take a few collections to go; what waits for the stuck device stays.
    const kept = () => { collect(); return process.memoryUsage().arrayBuffers - before; };
    await until('what was read with the waiting messages is let go', () => kept() < 4 * 1024 * 1024);
    stuck.terminate();
    sender.terminate();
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
  assert.equal(addressGroup('::ffff:c633:6407'), '198.51.100.7');
  assert.equal(addressGroup('2001:0db8:0001:0002::', 48), '2001:db8:1::/48');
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
