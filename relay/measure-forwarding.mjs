// Local, paced binary WebSocket traffic. The driver and both endpoints run
// outside the measured process. No real keys, storage, or external services.
import { fork } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import assert from 'node:assert/strict';
import WebSocket from 'ws';
import { createRelay, Kind } from './src/relay.ts';

if (process.argv.includes('--relay')) {
  const relay = createRelay({});
  relay.server.listen(0, '127.0.0.1');
  await once(relay.server, 'listening');
  process.send(relay.server.address().port);
  await once(process, 'message');
  relay.takeCapacity();
  const start = process.cpuUsage();
  process.send('ready');
  await once(process, 'message');
  process.send({ ...process.cpuUsage(start), ...relay.takeCapacity() });
  await relay.close();
} else {
  // The observed minute was four times a single remote view's 15 fps cap.
  const scale = process.argv.includes('--single-view') ? 1 : 4;
  const count = 900 * scale;
  const bytes = 34_250_000 * scale;
  const env = { ...process.env };
  if (process.argv.includes('--js')) env.WS_NO_BUFFER_UTIL = '1';
  const child = fork(new URL(import.meta.url), ['--relay'], { env });
  const timeout = setTimeout(() => {
    child.kill();
    throw new Error('Relay did not finish within 90 seconds');
  }, 90_000);
  try {
    const [port] = await once(child, 'message');
    async function connect() {
      const socket = new WebSocket('ws://127.0.0.1:' + port);
      await once(socket, 'open');
      socket.send(Buffer.concat([Buffer.from([Kind.Hello]), randomBytes(32)]));
      const [hello] = await once(socket, 'message');
      assert.equal(hello[0], Kind.Hello);
      return { socket, address: hello.subarray(1) };
    }
    const from = await connect();
    const to = await connect();
    const frame = randomBytes(Math.ceil(bytes / count));
    frame[0] = Kind.Send;
    to.address.copy(frame, 1);
    const expected = Buffer.from(frame);
    from.address.copy(expected, 1);
    let received = 0;
    const done = Promise.withResolvers();
    to.socket.on('message', data => {
      assert.deepEqual(data, expected.subarray(0, size(received)));
      if (++received === count) done.resolve();
    });
    function size(i) {
      return Math.floor(bytes / count) + Number(i < bytes % count);
    }
    child.send('start');
    await once(child, 'message');
    const start = performance.now();
    for (let i = 0; i < count; ++i) {
      const remaining = start + (i + 1) * 60_000 / count - performance.now();
      if (remaining > 0) await delay(remaining);
      from.socket.send(frame.subarray(0, size(i)));
    }
    await done.promise;
    child.send('stop');
    const [stats] = await once(child, 'message');
    assert.equal(stats.bytes_in, bytes);
    assert.equal(stats.bytes_out, bytes);
    const cpuMs = (stats.user + stats.system) / 1000;
    console.log({ ...stats, received, elapsedMs: performance.now() - start, cpuMs, msPerMB: cpuMs / (bytes / 1e6) });
  } finally {
    clearTimeout(timeout);
    child.kill();
  }
}
