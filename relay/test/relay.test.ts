import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { after, before, test, type TestContext } from 'node:test';
import { WebSocket as Client } from 'ws';
import { addressOf, createRelay } from '../src/relay.ts';

// ---- A relay on a free port ----
const relay = createRelay({ messagesPerSecond: 50, pingIntervalMs: 60_000 });
let url = '';
before(async () => {
  await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
  url = `ws://127.0.0.1:${(relay.server.address() as AddressInfo).port}`;
});
after(() => relay.close());

// A device: a WebSocket that's said hello, with what it received queued up.
interface Device { address: Buffer; send(bytes: Buffer): void; next(): Promise<Buffer>; closed: Promise<number>; socket: WebSocket }

async function device(secret = randomBytes(32), at = url): Promise<Device> {
  const socket = new WebSocket(at);
  socket.binaryType = 'arraybuffer';
  const queue: Buffer[] = [];
  const waiting: ((b: Buffer) => void)[] = [];
  socket.onmessage = event => {
    const bytes = Buffer.from(event.data as ArrayBuffer);
    const resolve = waiting.shift();
    if (resolve) resolve(bytes); else queue.push(bytes);
  };
  const closed = new Promise<number>(resolve => { socket.onclose = event => resolve(event.code); });
  await new Promise(resolve => { socket.onopen = resolve; });
  const next = () => new Promise<Buffer>((resolve, reject) => {
    const queued = queue.shift();
    if (queued) return resolve(queued);
    waiting.push(resolve);
    setTimeout(() => reject(new Error('nothing arrived')), 2000).unref();
  });
  socket.send(Buffer.concat([Buffer.from([1]), secret]));
  const welcome = await next();
  assert.equal(welcome[0], 1);
  assert.deepEqual(welcome.subarray(1), addressOf(secret));
  return { address: addressOf(secret), send: bytes => socket.send(bytes), next, closed, socket };
}

const bytes = (...parts: (number[] | Buffer | string)[]) => Buffer.concat(parts.map(p => typeof p === 'string' ? Buffer.from(p) : Buffer.isBuffer(p) ? p : Buffer.from(p)));

// Once the relay has answered something sent after it, it has taken in all a device sent before:
// it reads each connection's messages in order.
async function settled(device: Device) {
  const nobody = addressOf(randomBytes(32));
  device.send(bytes([2], nobody, 'ping'));
  assert.deepEqual(await device.next(), bytes([3], nobody));
}

test('relay capacity counts all sockets and only the current interval of traffic', async t => {
  const server = createRelay({});
  t.after(() => server.close());
  await new Promise<void>(resolve => server.server.listen(0, '127.0.0.1', resolve));
  const at = `ws://127.0.0.1:${(server.server.address() as AddressInfo).port}`;
  const a = await device(undefined, at);
  const b = await device(undefined, at);
  assert.deepEqual(server.takeCapacity(), { connections: 2, bytes_in: 66, bytes_out: 34 });
  const packet = bytes([2], b.address, 'hello');
  a.send(packet);
  await b.next();
  await settled(b); // Unreachable replies omit the four-byte payload.
  const totals = server.takeCapacity();
  assert.deepEqual(totals, { connections: 2, bytes_in: packet.length + 21, bytes_out: packet.length + 17 });
  assert.deepEqual(server.takeCapacity(), { connections: 2, bytes_in: 0, bytes_out: 0 });
  b.socket.close();
  await a.next(); // Left
  assert.equal(server.takeCapacity().connections, 1);

  const page = readFileSync(new URL('../../docs/telemetry.md', import.meta.url), 'utf8');
  const published = page.split('<!-- events:end -->')[1]!.split('\n## ').find(section => section.includes('`relay_capacity`'));
  assert.deepEqual(published?.split('`').filter((_, i) => i % 2 === 1), ['relay_capacity', ...Object.keys(totals)]);
});

test('the address matches the shared vectors', () => {
  const vectors = JSON.parse(readFileSync(new URL('../../protocol/vectors/link.json', import.meta.url), 'utf8'));
  for (const { secret, address } of vectors.addresses) {
    assert.equal(addressOf(Buffer.from(secret, 'hex')).toString('hex'), address);
  }
});

test('what one device sends reaches the other, marked with the sender', async () => {
  const phone = await device();
  const mac = await device();
  phone.send(bytes([2], mac.address, 'hello'));
  const delivered = await mac.next();
  assert.deepEqual(delivered, bytes([2], phone.address, 'hello'));
  mac.send(bytes([2], phone.address, 'back'));
  assert.deepEqual(await phone.next(), bytes([2], mac.address, 'back'));
  phone.socket.close();
  mac.socket.close();
});

test('sending to nobody says so', async () => {
  const phone = await device();
  const nobody = addressOf(randomBytes(32));
  phone.send(bytes([2], nobody, 'x'));
  assert.deepEqual(await phone.next(), bytes([3], nobody));
  phone.socket.close();
});

test('a reconnecting device replaces its old connection', async () => {
  const secret = randomBytes(32);
  const first = await device(secret);
  const second = await device(secret);
  assert.equal(await first.closed, 4002);
  const other = await device();
  other.send(bytes([2], second.address, 'to the new one'));
  assert.deepEqual(await second.next(), bytes([2], other.address, 'to the new one'));
  second.socket.close();
  other.socket.close();
});

test('a host replaced by a new connection is said so to each device that sent to it, first', async () => {
  const secret = randomBytes(32);
  const host = await device(secret);
  const phone = await device();
  const other = await device();
  phone.send(bytes([2], host.address, 'hi'));
  other.send(bytes([2], host.address, 'hi too'));
  await host.next();
  await host.next();

  const again = await device(secret);
  again.send(bytes([2], phone.address, 'back'));
  // Told it was replaced before anything from the new connection.
  assert.deepEqual(await phone.next(), bytes([7], host.address, [0]));
  assert.deepEqual(await phone.next(), bytes([2], host.address, 'back'));
  assert.deepEqual(await other.next(), bytes([7], host.address, [0]));
  assert.equal(await host.closed, 4002);
  for (const each of [again, phone, other]) each.socket.close();
});

test('a host whose connection closes is said gone, once, to those that sent to it', async () => {
  const host = await device();
  const phone = await device();
  const quiet = await device();
  phone.send(bytes([2], host.address, 'hi'));
  await host.next();
  host.socket.close();
  assert.deepEqual(await phone.next(), bytes([7], host.address, [1]));
  // Not told twice, and one that never sent to it isn't told at all.
  await settled(phone);
  await settled(quiet);
  for (const each of [phone, quiet]) each.socket.close();
});

test('a device that reconnected isn\'t told about what its old connection sent to', async () => {
  const secret = randomBytes(32);
  const host = await device();
  const phone = await device(secret);
  const witness = await device();
  phone.send(bytes([2], host.address, 'hi'));
  witness.send(bytes([2], host.address, 'hi'));
  await host.next();
  await host.next();
  const phoneAgain = await device(secret);
  await phone.closed;
  host.socket.close();
  // The relay has dealt with the host leaving once the witness hears of it.
  assert.deepEqual(await witness.next(), bytes([7], host.address, [1]));
  await settled(phoneAgain);
  for (const each of [phoneAgain, witness]) each.socket.close();
});

test('sending to itself notes nothing, and past its limits a connection notes no more', async () => {
  const { relay: small, url: at } = await smallRelay({ messagesPerSecond: 50, listenersPerConnection: 1, targetsPerConnection: 1 });
  try {
    const phone = await device(undefined, at);
    const host = await device(undefined, at);
    const another = await device(undefined, at);
    // To itself first: it doesn't take the one place it has.
    phone.send(bytes([2], phone.address, 'me'));
    await phone.next();
    phone.send(bytes([2], host.address, 'hi'));
    await host.next();
    // The host's one listener taken: another sending to it isn't noted.
    const extra = await device(undefined, at);
    extra.send(bytes([2], host.address, 'me too'));
    await host.next();
    // Its one place taken: sending to another notes nothing.
    phone.send(bytes([2], another.address, 'hi'));
    await another.next();
    another.socket.close();
    await another.closed;
    host.socket.close();
    assert.deepEqual(await phone.next(), bytes([7], host.address, [1]));
    await settled(phone);
    await settled(extra);
    phone.socket.close();
    extra.socket.close();
  } finally {
    await small.close();
  }
});

test('anything before hello, or a short secret, closes the connection', async () => {
  for (const [first, code] of [[bytes([2], randomBytes(16), 'x'), 4000], [bytes([1], randomBytes(8)), 4001]] as const) {
    const socket = new WebSocket(url);
    const closed = new Promise<number>(resolve => { socket.onclose = event => resolve(event.code); });
    await new Promise(resolve => { socket.onopen = resolve; });
    socket.send(first);
    assert.equal(await closed, code);
  }
});

test('a device a little over its rate is held back, and loses nothing', async () => {
  const sender = await device();
  const receiver = await device();
  // The bucket holds 100; 130 at once goes 30 over, which waits rather than closing.
  for (let i = 0; i < 130; i++) sender.send(bytes([2], receiver.address, `m${i}`));
  for (let i = 0; i < 130; i++) assert.deepEqual(await receiver.next(), bytes([2], sender.address, `m${i}`));
  sender.send(bytes([2], receiver.address, 'after'));
  assert.deepEqual(await receiver.next(), bytes([2], sender.address, 'after'));
  sender.socket.close();
  receiver.socket.close();
});

// A relay of its own, with small limits, for the tests that need them.
async function smallRelay(options: Partial<Parameters<typeof createRelay>[0]>) {
  const small = createRelay({ pingIntervalMs: 60_000, ...options });
  await new Promise<void>(resolve => small.server.listen(0, '127.0.0.1', resolve));
  return { relay: small, url: `ws://127.0.0.1:${(small.server.address() as AddressInfo).port}` };
}

test('one address gets only so many connections', async () => {
  const { relay: small, url } = await smallRelay({ connectionsPerAddress: 3 });
  try {
    const sockets = await Promise.all([0, 1, 2].map(() => new Promise<Client>(resolve => {
      const socket = new Client(url);
      socket.on('open', () => resolve(socket));
    })));
    const fourth = new Client(url);
    assert.equal(await new Promise(resolve => fourth.on('close', resolve)), 4005);
    // One goes, and there's room again.
    sockets[0].close();
    await new Promise(resolve => sockets[0].on('close', resolve));
    const again = new Client(url);
    await new Promise(resolve => again.on('open', resolve));
    for (const socket of [...sockets, again]) socket.close();
  } finally {
    await small.close();
  }
});

test('a device that takes nothing in is cut off before it piles up', async () => {
  const { relay: small, url } = await smallRelay({ holdBytes: 16 * 1024, dropBytes: 96 * 1024, messagesPerSecond: 1000 });
  try {
    const hello = (socket: Client, secret: Buffer) => new Promise<void>(resolve => {
      socket.once('message', () => resolve());
      socket.on('open', () => socket.send(Buffer.concat([Buffer.from([1]), secret])));
    });
    const stuckSecret = randomBytes(32);
    const stuck = new Client(url);
    await hello(stuck, stuckSecret);
    const stuckClosed = new Promise(resolve => stuck.on('close', resolve));
    // It stops reading: everything for it waits on the relay.
    stuck.pause();
    const senders = await Promise.all(Array.from({ length: 8 }, async () => {
      const socket = new Client(url);
      await hello(socket, randomBytes(32));
      return socket;
    }));
    const chunk = bytes([2], addressOf(stuckSecret), randomBytes(60_000));
    for (let i = 0; i < 40; i++) for (const socket of senders) socket.send(chunk);
    for (let i = 0; i < 100 && small.connections() === 9; i++) await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(small.connections(), 8);
    stuck.resume();
    await stuckClosed;
    for (const socket of senders) socket.terminate();
  } finally {
    await small.close();
  }
});

test('a device that sends too fast is cut off', async () => {
  const flooder = await device();
  for (let i = 0; i < 200; i++) flooder.send(bytes([2], flooder.address, 'x'));
  assert.equal(await flooder.closed, 4003);
});

test('phone push registrations are closed: one is refused, a push goes nowhere, and the line stays up', { timeout: 10_000 }, async () => {
  const own = createRelay({ pingIntervalMs: 60_000 });
  await new Promise<void>(resolve => own.server.listen(0, '127.0.0.1', resolve));
  const at = `ws://127.0.0.1:${(own.server.address() as AddressInfo).port}`;
  try {
    const phone = await device(randomBytes(32), at);
    const mac = await device(randomBytes(32), at);
    // An old phone registers, and an old box pushes to it, as they did for the retired app.
    phone.send(bytes([4], JSON.stringify({ token: 'ab'.repeat(32), environment: 'sandbox', topic: 'run.kuvo.code.ios', senders: [mac.address.toString('base64url')] })));
    phone.send(bytes([4], 'not json'));
    mac.send(bytes([5], phone.address, [5, 0, 0, 0, 0, 1]));
    // Neither is closed for it, and nothing answers the push: the next thing each hears is the
    // answer to what it sent after.
    await settled(phone);
    await settled(mac);
    mac.send(bytes([2], phone.address, 'still relaying'));
    assert.deepEqual(await phone.next(), bytes([2], mac.address, 'still relaying'));
    for (const d of [phone, mac]) d.socket.close();
  } finally {
    await own.close();
  }
});

// ---- What a connection may and mayn't do ----

// A ws client that's said hello, for relays of their own.
function hello(socket: Client, secret = randomBytes(32)) {
  return new Promise<Buffer>(resolve => {
    socket.once('message', data => resolve(data as Buffer));
    socket.on('open', () => socket.send(Buffer.concat([Buffer.from([1]), secret])));
  });
}
const closeCode = (socket: Client) => new Promise<number>(resolve => socket.on('close', code => resolve(code)));

test('a connection that never says hello is closed', async () => {
  const { relay: small, url } = await smallRelay({ helloTimeoutMs: 100 });
  try {
    const silent = new Client(url);
    assert.equal(await closeCode(silent), 4000);
    assert.equal(small.connections(), 0);
  } finally {
    await small.close();
  }
});

test('text or an unknown kind closes the connection', async () => {
  for (const send of [
    (socket: WebSocket) => socket.send('hello as text'),
    (socket: WebSocket) => socket.send(bytes([9], 'what is this')),
    (socket: WebSocket) => socket.send(bytes([6], 'only the relay ever sent this')),
  ]) {
    const phone = await device();
    send(phone.socket);
    assert.equal(await phone.closed, 4000);
  }
});

test('a device that left is unreachable, and stops counting', async () => {
  const phone = await device();
  const mac = await device();
  const before = relay.connections();
  mac.socket.close();
  await mac.closed;
  for (let i = 0; i < 50 && relay.connections() === before; i++) await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(relay.connections(), before - 1);
  phone.send(bytes([2], mac.address, 'still there?'));
  assert.deepEqual(await phone.next(), bytes([3], mac.address));
  phone.socket.close();
});

// The relay's clock is advanced explicitly; the WebSocket traffic still goes over loopback.
async function pingAfter(t: TestContext, socket: Client, closed: Promise<number>, elapsed = 100) {
  const pinged = once(socket, 'ping').then(() => true);
  t.mock.timers.tick(elapsed);
  assert.equal(await Promise.race([pinged, closed.then(() => false)]), true, 'the relay closed before its grace expired');
}

async function selfEcho(socket: Client, address: Buffer, closed: Promise<number>) {
  const message = once(socket, 'message').then(([data]) => data);
  socket.send(bytes([2], address));
  assert.deepEqual(await Promise.race([message, closed.then(() => null)]), bytes([2], address));
}

test('a pong arriving after one missed ping window keeps the connection', { timeout: 4000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now });
  try {
    const client = new Client(url, { autoPong: false });
    const closed = closeCode(client);
    await hello(client);
    await pingAfter(t, client, closed); // No pong in this window.
    await pingAfter(t, client, closed);
    // A late pong is activity. Fence it with a client ping and its automatic server pong.
    const acknowledged = once(client, 'pong');
    client.pong();
    client.ping();
    await acknowledged;
    await pingAfter(t, client, closed);
    await pingAfter(t, client, closed);
    assert.equal(small.connections(), 1);
  } finally {
    await small.close();
  }
});

test('a device that stops answering pings is dropped after three quiet windows', { timeout: 4000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now });
  try {
    const gone = new Client(url, { autoPong: false });
    const closed = closeCode(gone);
    await hello(gone);
    await pingAfter(t, gone, closed);
    await pingAfter(t, gone, closed);
    t.mock.timers.tick(100);
    assert.equal(await closed, 1006);
    assert.equal(small.connections(), 0);
  } finally {
    await small.close();
  }
});

test('the relay does not expire a connection while it holds back its reading', { timeout: 4000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now, messagesPerSecond: 1 });
  try {
    const client = new Client(url, { autoPong: false });
    const closed = closeCode(client);
    const secret = randomBytes(32);
    await hello(client, secret);
    const address = addressOf(secret);
    // The token bucket starts with two messages. The second one pauses the relay's reads.
    await selfEcho(client, address, closed);
    await selfEcho(client, address, closed);
    for (let window = 0; window < 6; window++) await pingAfter(t, client, closed);
    assert.equal(small.connections(), 1);
    // The refill at one second lets the queued request pass, on the same socket.
    const resumed = selfEcho(client, address, closed);
    t.mock.timers.tick(450);
    await resumed;
    assert.equal(small.connections(), 1);
  } finally {
    await small.close();
  }
});

test('both computer heartbeat cadences keep their connections even without pongs', { timeout: 4000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now });
  try {
    const clients = await Promise.all([[99, 201, 301, 401], [33, 66, 99, 132, 165, 198, 231, 264, 297, 330, 363, 396]].map(async times => {
      const socket = new Client(url, { autoPong: false });
      const closed = closeCode(socket);
      const secret = randomBytes(32);
      await hello(socket, secret);
      return { socket, closed, address: addressOf(secret), times };
    }));
    // The first client echoes every relay interval, with a little timing variation around a
    // watchdog tick. The second echoes three times per interval. Neither needs a timely pong.
    let previous = 0;
    for (const at of [...new Set(clients.flatMap(client => client.times))].sort((a, b) => a - b)) {
      t.mock.timers.tick(at - previous);
      previous = at;
      for (const client of clients) if (client.times.includes(at)) await selfEcho(client.socket, client.address, client.closed);
    }
    assert.equal(small.connections(), 2);
  } finally {
    await small.close();
  }
});

test('connections are pinged once an interval each, a share of them at a time', { timeout: 8000 }, async t => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'], now: 0 });
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100, pingClock: Date.now });
  try {
    const clients = await Promise.all(Array.from({ length: 40 }, async () => {
      const socket = new Client(url, { autoPong: false });
      const secret = randomBytes(32);
      await hello(socket, secret);
      const client = { socket, closed: closeCode(socket), address: addressOf(secret), pings: 0 };
      socket.on('ping', () => { client.pings++; });
      return client;
    }));
    let before = 0;
    for (let step = 1; step <= 40; step++) {
      t.mock.timers.tick(5);
      // Its own echo follows any ping it was sent.
      await Promise.all(clients.map(client => selfEcho(client.socket, client.address, client.closed)));
      const pings = clients.reduce((sum, client) => sum + client.pings, 0);
      assert.equal(pings - before, 2);
      before = pings;
      if (step === 20) assert.ok(clients.every(client => client.pings === 1));
    }
    assert.ok(clients.every(client => client.pings === 2));
    for (const client of clients) client.socket.terminate();
  } finally {
    await small.close();
  }
});

test('messages read together, in pieces or of any size arrive whole, each marked with its sender', { timeout: 8000 }, async () => {
  const { relay: small, url } = await smallRelay({ messagesPerSecond: 1000 });
  try {
    const join = async () => {
      const socket = new Client(url);
      const secret = randomBytes(32);
      await hello(socket, secret);
      const got: Buffer[] = [];
      const device = { socket, address: addressOf(secret), got, more: () => {} };
      socket.on('message', data => { got.push(data as Buffer); device.more(); });
      return device;
    };
    const [sender, one, two] = await Promise.all([join(), join(), join()]);
    const nobody = addressOf(randomBytes(32));
    const expected = new Map([[one, [] as Buffer[]], [two, []], [sender, []]]);
    // Written in one go, so the relay reads many at once, from empty to the largest.
    const raw = (sender.socket as unknown as { _socket: { cork(): void; uncork(): void } })._socket;
    raw.cork();
    for (const size of [0, 1, 20, 3000, 65_000, 5, 40_000, 0, 33_000, 7]) {
      for (const to of [one, two]) {
        const payload = randomBytes(size);
        const message = bytes([2], to.address, payload);
        if (size > 10) {
          sender.socket.send(message.subarray(0, 9), { fin: false });
          sender.socket.send(message.subarray(9), { fin: true });
        } else sender.socket.send(message);
        expected.get(to)!.push(bytes([2], sender.address, payload));
      }
      sender.socket.send(bytes([2], nobody, 'x'));
      expected.get(sender)!.push(bytes([3], nobody));
    }
    raw.uncork();
    for (const [device, messages] of expected) {
      await new Promise<void>(resolve => {
        device.more = () => { if (device.got.length >= messages.length) resolve(); };
        device.more();
      });
      assert.deepEqual(device.got, messages);
      device.socket.terminate();
    }
  } finally {
    await small.close();
  }
});

test('a device still sending is there, though its pongs are held up behind what it sends (#144)', async () => {
  const { relay: small, url } = await smallRelay({ pingIntervalMs: 100 });
  try {
    // A phone sending a picture on a slow connection: each pong waits behind it, so none comes
    // in time, but its messages keep coming.
    const sending = new Client(url, { autoPong: false });
    const secret = randomBytes(32);
    await hello(sending, secret);
    let pings = 0;
    const closed = closeCode(sending).then(() => 'closed');
    const pinged = new Promise<string>(resolve => sending.on('ping', () => {
      sending.send(bytes([2], addressOf(secret), 'more of the picture'));
      if (++pings === 4) resolve('carried on');
    }));
    assert.equal(await Promise.race([closed, pinged]), 'carried on');
    sending.close();
  } finally {
    await small.close();
  }
});

test('the health check answers, and nothing else does', async () => {
  const base = url.replace('ws://', 'http://');
  const health = await fetch(`${base}/health`);
  assert.equal(health.status, 200);
  assert.equal(await health.text(), 'ok');
  assert.equal((await fetch(`${base}/anything`)).status, 404);
});

test('a message over the largest allowed closes the connection', async () => {
  const phone = await device();
  const mac = await device();
  phone.send(bytes([2], mac.address, randomBytes(66_000)));
  assert.equal(await phone.closed, 1009);
  mac.socket.close();
});

test('behind the proxy, connections count by the address it saw', async () => {
  const { relay: small, url } = await smallRelay({ connectionsPerAddress: 1, trustProxy: true });
  try {
    const from = (forwarded: string) => new Client(url, { headers: { 'x-forwarded-for': forwarded } });
    const first = from('203.0.113.1');
    const second = from('203.0.113.2');
    await Promise.all([hello(first), hello(second)]);
    // The proxy adds the address it saw last: what comes before it could be anyone's.
    const third = from('198.51.100.9, 203.0.113.1');
    assert.equal(await closeCode(third), 4005);
    first.close();
    second.close();
  } finally {
    await small.close();
  }
  // Not behind a proxy: the header is anyone's to send, and isn't believed.
  const { relay: direct, url: directURL } = await smallRelay({ connectionsPerAddress: 1 });
  try {
    const first = new Client(directURL, { headers: { 'x-forwarded-for': '203.0.113.1' } });
    await hello(first);
    const second = new Client(directURL, { headers: { 'x-forwarded-for': '203.0.113.2' } });
    assert.equal(await closeCode(second), 4005);
    first.close();
  } finally {
    await direct.close();
  }
});
