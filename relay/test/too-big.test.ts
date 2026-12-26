// Real relay over HTTP: a request that's too big is refused, and the next one on the same
// connection is answered at once.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { Agent, request } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { Custody } from '../src/custody.ts';
import { SetupLeases } from '../src/leases.ts';
import { createRelay } from '../src/relay.ts';

for (const path of ['/setup-lease', '/custody', '/setup-code']) for (const length of ['told', 'untold']) {
  test(`${path} refuses a body that's too big (its length ${length}) and answers the next request on that connection at once`, { timeout: 5000 }, async t => {
    const root = mkdtempSync(join(tmpdir(), 'kuvo-too-big-'));
    const leases = new SetupLeases(root);
    const relay = createRelay({ leases, custody: new Custody(root, leases) });
    const agent = new Agent({ keepAlive: true, maxSockets: 1 });
    t.after(async () => { agent.destroy(); await relay.close(); rmSync(root, { recursive: true, force: true }); });
    await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
    const { port } = relay.server.address() as AddressInfo;
    const send = (method: string, path: string, body = Buffer.alloc(0)) => new Promise<{ status?: number; port?: number }>((resolve, reject) => {
      let from: number | undefined;
      const sent = request({ port, host: '127.0.0.1', agent, method, path, headers: { 'content-type': 'application/json',
        ...(length === 'told' ? { 'content-length': body.length } : method === 'POST' ? { 'transfer-encoding': 'chunked' } : {}) } }, answer => {
        answer.resume().on('end', () => resolve({ status: answer.statusCode, port: from }));
      }).on('error', reject).on('socket', socket => { from = socket.localPort; socket.once('connect', () => { from = socket.localPort; }); });
      sent.end(body);
    });
    const big = await send('POST', path, Buffer.alloc(5_000_000, 'a'));
    assert.equal(big.status, 413);
    assert.deepEqual(await send('GET', '/health'), { status: 200, port: big.port });
  });
}
