// What a connection may do while it's turned away, cut off or half gone: the relay goes on for
// everyone else. Each relay is a process of its own on loopback, so one that ends shows.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { connect, type Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { WebSocket as Client } from 'ws';
import { addressOf, createRelay } from '../src/relay.ts';

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

// A relay as it's served, with small limits; `alive` asks it something, or says how it ended.
async function ownRelay(t: TestContext, options: object) {
  const data = mkdtempSync(join(tmpdir(), 'kuvo-relay-'));
  const child = spawn(process.execPath, ['--experimental-strip-types', '--disable-warning=ExperimentalWarning', '--input-type=module', '-e', `
    import { createRelay } from ${JSON.stringify(new URL('../src/relay.ts', import.meta.url).href)};
    import { SetupLeases } from ${JSON.stringify(new URL('../src/leases.ts', import.meta.url).href)};
    import { Custody } from ${JSON.stringify(new URL('../src/custody.ts', import.meta.url).href)};
    const leases = new SetupLeases(${JSON.stringify(data)}), custody = new Custody(${JSON.stringify(data)}, leases);
    const relay = createRelay({ leases, custody, pingIntervalMs: 60_000, ...${JSON.stringify(options)} });
    relay.server.listen(0, '127.0.0.1', () => console.log(relay.server.address().port));
  `], { stdio: ['ignore', 'pipe', 'pipe'] });
  let said = '';
  child.stderr.on('data', chunk => { said += chunk; });
  const ended = once(child, 'exit');
  t.after(async () => { child.kill(); await ended; rmSync(data, { recursive: true, force: true }); });
  const port = Number(String((await once(child.stdout, 'data'))[0]).trim());
  return {
    port,
    url: `ws://127.0.0.1:${port}`,
    alive: async () => {
      await pause(200);
      assert.equal(child.exitCode, null, `the relay ended: ${said}`);
      assert.equal(await (await fetch(`http://127.0.0.1:${port}/health`)).text(), 'ok');
    },
  };
}

const plain = (port: number) => new Promise<Socket>((resolve, reject) => {
  const socket = connect(port, '127.0.0.1', () => resolve(socket));
  socket.on('error', reject);
});
const upgrade = `GET / HTTP/1.1\r\nHost: relay\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: ${randomBytes(16).toString('base64')}\r\n\r\n`;
const notAFrame = Buffer.from([0xff, 0x80, 0, 0, 0, 0]);

async function helloed(url: string) {
  const secret = randomBytes(32);
  const socket = new Client(url);
  await once(socket, 'open');
  socket.send(Buffer.concat([Buffer.from([1]), secret]));
  await once(socket, 'message');
  return { socket, address: addressOf(secret) };
}
async function echoes({ socket, address }: Awaited<ReturnType<typeof helloed>>) {
  const answer = once(socket, 'message');
  socket.send(Buffer.concat([Buffer.from([2]), address, Buffer.from('still here')]));
  assert.equal((await answer)[0].subarray(17).toString(), 'still here');
}

test('a refused connection is closed cleanly, whatever it still sends', { timeout: 20_000 }, async t => {
  const relay = await ownRelay(t, { connectionsPerAddress: 1 });
  const kept = await helloed(relay.url);
  for (const sends of ['nothing', 'after it is refused', 'with its upgrade']) {
    const socket = await plain(relay.port);
    let told = Buffer.alloc(0);
    socket.on('data', chunk => { told = Buffer.concat([told, chunk]); });
    const closed = once(socket, 'close');
    if (sends === 'with its upgrade') socket.write(Buffer.concat([Buffer.from(upgrade), notAFrame]));
    else { socket.write(upgrade); await once(socket, 'data'); if (sends !== 'nothing') socket.write(notAFrame); }
    const from = performance.now();
    await closed;
    assert.ok(performance.now() - from < 5000, 'dropped after a moment');
    assert.ok(told.includes('too many connections'), 'told why');
    await relay.alive();
  }
  await echoes(kept);
});

test('a connection that breaks off or sends nonsense at any point ends only itself', { timeout: 60_000 }, async t => {
  const relay = await ownRelay(t, { helloTimeoutMs: 100 });
  const kept = await helloed(relay.url);
  const post = (path: string, length: number, body: string) => `POST ${path} HTTP/1.1\r\nHost: relay\r\nContent-Type: application/json\r\nContent-Length: ${length}\r\n\r\n${body}`;
  const starts: (string | Buffer)[] = [
    '', 'nonsense\r\n\r\n', 'GET / HTTP/1.1\r\nHost', 'CONNECT relay:1 HTTP/1.1\r\nHost: relay\r\n\r\n',
    upgrade.replace('GET', 'POST'), upgrade.replace('13', '7'), upgrade.replace('websocket', 'other'), upgrade,
    Buffer.concat([Buffer.from(upgrade), notAFrame]),
    upgrade.replace('\r\n\r\n', '\r\nExpect: 100-continue\r\n\r\n'),
    ...['/health', '/setup-lease', '/custody', '/setup-code', '/elsewhere'].flatMap(path => [
      post(path, 1000, '{'), post(path, 2, '{}'), post(path, 1_000_000, 'x'.repeat(100_000)), post(path, 2, '{}').repeat(20),
    ]),
  ];
  for (const start of starts) {
    for (const end of ['at once', 'reset', 'after an answer', 'nonsense'] as const) {
      const socket = await plain(relay.port);
      socket.write(start);
      if (end === 'at once') socket.end();
      else if (end === 'reset') socket.resetAndDestroy();
      else {
        await Promise.race([once(socket, 'data'), once(socket, 'close'), pause(50)]);
        if (end === 'nonsense') { socket.write(notAFrame); socket.write(randomBytes(200)); await pause(10); }
        socket.resetAndDestroy();
      }
    }
  }
  // Past its hello wait, a connection still being closed sends nonsense too.
  const late = await plain(relay.port);
  late.write(upgrade);
  await pause(300);
  late.write(notAFrame);
  await relay.alive();
  await echoes(kept);
});

test('a connection the host can\'t take in is counted, and no address to listen on still ends the start', async () => {
  const relay = createRelay({}), other = createRelay({});
  try {
    await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
    // As Node says it when the host is short of something.
    relay.server.emit('error', Object.assign(new Error('accept ENFILE'), { code: 'ENFILE' }));
    assert.equal(relay.refusals().connections, 1);
    assert.throws(() => other.server.emit('error', new Error('listen EADDRINUSE')), /EADDRINUSE/);
  } finally {
    await relay.close();
    await other.close();
  }
});
