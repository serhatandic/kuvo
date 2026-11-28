// Random and malformed input, from a seeded generator so every run sends the same: the relay
// answers each with a known close or answer, and keeps relaying for everyone else.
import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { WebSocket as Client } from 'ws';
import { SetupLeases } from '../src/leases.ts';
import { addressOf, createRelay } from '../src/relay.ts';
import { Registrations } from '../src/registrations.ts';

function generator(seed: number) {
  let state = seed >>> 0;
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const below = (n: number) => Math.floor(next() * n);
  const pick = <T>(items: readonly T[]) => items[below(items.length)]!;
  const bytes = (length: number) => Buffer.from(Array.from({ length }, () => below(256)));
  return { next, below, pick, bytes };
}

// Values a JSON field might be given instead of the one it wants.
function oddValue(random: ReturnType<typeof generator>, depth = 0): unknown {
  const simple = [null, true, false, 0, -1, 1e308, -0, 2 ** 53, 1.5, '', 'x'.repeat(random.below(300)), '__proto__', 'constructor', 'ab'.repeat(16)];
  const kind = random.below(depth > 3 ? 1 : 4);
  if (kind === 0) return random.pick(simple);
  if (kind === 1) return Array.from({ length: random.below(80) }, () => oddValue(random, depth + 1));
  if (kind === 2) return random.bytes(random.below(40)).toString('base64url');
  return Object.fromEntries(Array.from({ length: random.below(6) }, () => [random.pick(['token', 'environment', 'topic', 'senders', '__proto__', 'constructor', 'x']), oddValue(random, depth + 1)]));
}

const KNOWN_CLOSES = new Set([4000, 4001, 4003, 1009, 1005, 1006]);

test('random and malformed frames get a known close or answer, and the relay keeps working', { timeout: 60_000 }, async () => {
  const random = generator(0x6b75766f);
  const relay = createRelay({ registrations: new Registrations(), push: async () => ({ ok: true }), pingIntervalMs: 60_000, helloTimeoutMs: 200 });
  await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
  const url = `ws://127.0.0.1:${(relay.server.address() as AddressInfo).port}`;
  try {
    const seen = new Map<number, number>();
    for (let round = 0; round < 300; round++) {
      const socket = new Client(url);
      const closed = new Promise<number>(resolve => socket.on('close', code => resolve(code)));
      socket.on('error', () => {});
      await new Promise<void>((resolve, reject) => { socket.on('open', () => resolve()); socket.on('close', () => reject(new Error('refused'))); });
      const welcomed = random.next() < 0.6;
      const secret = randomBytes(32);
      if (welcomed) {
        const welcome = new Promise(resolve => socket.once('message', resolve));
        socket.send(Buffer.concat([Buffer.from([1]), secret]));
        await welcome;
      }
      for (let frame = random.below(4) + 1; frame > 0; frame--) {
        const kind = random.pick([0, 1, 2, 2, 3, 4, 4, 5, 5, 6, 7, 8, 255]);
        const shape = random.below(6);
        let body: Buffer;
        if (shape === 0) body = random.bytes(random.below(40));
        else if (shape === 1) body = Buffer.concat([random.bytes(16), random.bytes(random.below(2000))]);
        else if (shape === 2) body = Buffer.from(JSON.stringify(oddValue(random)));
        else if (shape === 3) body = Buffer.concat([addressOf(secret), random.bytes(random.below(100))]);
        else if (shape === 4) body = random.bytes(random.pick([0, 15, 16, 17, 31, 32, 33]));
        else body = Buffer.from('['.repeat(random.below(20_000)));
        if (random.next() < 0.05) socket.send(body.toString('latin1'));
        else socket.send(Buffer.concat([Buffer.from([kind]), body]));
      }
      // Answered in order: an answer to this, or a close, settles what went before.
      const nobody = addressOf(randomBytes(32));
      const answered = new Promise<string>(resolve => socket.on('message', data => {
        if (Buffer.compare(data as Buffer, Buffer.concat([Buffer.from([3]), nobody])) === 0) resolve('answered');
      }));
      if (socket.readyState === socket.OPEN) socket.send(Buffer.concat([Buffer.from([2]), nobody]));
      const outcome = await Promise.race([answered, closed]);
      if (outcome === 'answered') {
        assert.ok(welcomed, 'only a welcomed device is answered');
        socket.close();
        await closed;
      } else {
        assert.ok(KNOWN_CLOSES.has(outcome as number), `closed with ${outcome}`);
        seen.set(outcome as number, (seen.get(outcome as number) ?? 0) + 1);
      }
    }
    assert.ok((seen.get(4000) ?? 0) > 50, 'malformed frames were sent');
    // Still relaying, between two new devices.
    const pair = await Promise.all([0, 1].map(async () => {
      const secret = randomBytes(32);
      const socket = new Client(url);
      const welcome = new Promise(resolve => socket.once('message', resolve));
      await new Promise(resolve => socket.on('open', resolve));
      socket.send(Buffer.concat([Buffer.from([1]), secret]));
      await welcome;
      return { socket, address: addressOf(secret) };
    }));
    const delivered = new Promise(resolve => pair[1].socket.once('message', resolve));
    pair[0].socket.send(Buffer.concat([Buffer.from([2]), pair[1].address, Buffer.from('still relaying')]));
    assert.deepEqual(await delivered, Buffer.concat([Buffer.from([2]), pair[0].address, Buffer.from('still relaying')]));
    for (const { socket } of pair) socket.close();
    assert.equal((await fetch(url.replace('ws:', 'http:') + '/health')).status, 200);
  } finally {
    await relay.close();
  }
});

test('random and malformed setup-lease requests get a 4xx, never a failure, and leases keep working', { timeout: 60_000 }, async () => {
  const random = generator(0x6c656173);
  const folder = mkdtempSync(join(tmpdir(), 'kuvo-lease-fuzz-'));
  const relay = createRelay({ registrations: new Registrations(), leases: new SetupLeases(folder), pingIntervalMs: 60_000, setupsPerHour: 1000 });
  await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
  const url = `http://127.0.0.1:${(relay.server.address() as AddressInfo).port}/setup-lease`;
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const signKey = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64url');
  const computer = randomBytes(32).toString('base64url');
  const signed = (body: unknown, by = privateKey) => {
    const data = Buffer.from(typeof body === 'string' ? body : JSON.stringify(body));
    return JSON.stringify({ data: data.toString('base64url'), signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), data]), by).toString('base64url') });
  };
  const good = () => ({ action: 'claim', setup: 'set_' + randomBytes(16).toString('base64url'), at: Date.now(), computer, sign: signKey, term: 0, high: 0, bootstrap: true, roster: { [computer]: signKey } });
  try {
    const statuses = new Map<number, number>();
    for (let round = 0; round < 400; round++) {
      const shape = random.below(5);
      let body: string;
      if (shape === 0) body = random.bytes(random.below(300)).toString('latin1');
      else if (shape === 1) body = JSON.stringify(oddValue(random));
      else if (shape === 2) body = JSON.stringify({ data: oddValue(random), signature: oddValue(random) });
      else if (shape === 3) {
        // Signed, with one field given something else.
        const fields = good() as Record<string, unknown>;
        fields[random.pick(Object.keys(fields))] = oddValue(random);
        if (random.next() < 0.3) fields.action = random.pick(['read', 'renew', 'transfer', 'claim', 'other']);
        body = signed(fields);
      } else body = signed(random.bytes(random.below(200)).toString('latin1'));
      const method = random.next() < 0.1 ? random.pick(['GET', 'PUT', 'DELETE']) : 'POST';
      const response = await fetch(url, { method, body: method === 'GET' ? undefined : body });
      await response.arrayBuffer();
      statuses.set(response.status, (statuses.get(response.status) ?? 0) + 1);
      assert.ok([200, 400, 403, 405, 413].includes(response.status), `answered ${response.status}`);
    }
    assert.ok((statuses.get(400) ?? 0) > 100);
    const response = await fetch(url, { method: 'POST', body: signed(good()) });
    assert.equal(response.status, 200);
    assert.equal(((await response.json()) as { lease: { holder: string } }).lease.holder, computer);
  } finally {
    await relay.close();
    rmSync(folder, { recursive: true, force: true });
  }
});
