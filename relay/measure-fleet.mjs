// What each thing computers ask of the relay costs it: its processor time, disk and memory, with many
// connected at once. Linux, the relay's own code on this computer, made-up keys, nothing else.
//   node --experimental-strip-types measure-fleet.mjs [--computers 2000] [--seconds 20] [--nginx] [--only name,…]
//   … --mix '{"self":6,"mail":4,"mailBytes":400,"read":0.75,"renew":0.75}' (per computer a minute) [--ping ms]
//   (`pass`: a lease renewed on the main's connection, in place of `renew`)
// --nginx: as deployed, with nginx taking the connections and ending TLS; its workers are counted apart.
// --nginx-also '…': more settings for its server, to try them.
import { execFileSync, fork, spawn } from 'node:child_process';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { parseArgs } from 'node:util';
import WebSocket from 'ws';

const { values } = parseArgs({ options: {
  relay: { type: 'string' }, port: { type: 'string' }, computers: { type: 'string', default: '2000' }, seconds: { type: 'string', default: '20' },
  nginx: { type: 'boolean', default: false }, 'nginx-also': { type: 'string', default: '' }, only: { type: 'string' }, mix: { type: 'string' }, ping: { type: 'string', default: '30000' } } });

if (values.relay) {
  const [{ createRelay }, { SetupLeases }, { Custody }] = await Promise.all(['relay', 'leases', 'custody'].map(name => import(`./src/${name}.ts`)));
  const leases = new SetupLeases(values.relay), custody = new Custody(values.relay, leases, Date.now, {});
  const relay = createRelay({ leases, custody, trustProxy: true, pingIntervalMs: Number(values.ping), log: line => console.error(line) });
  relay.server.listen(Number(values.port), '127.0.0.1');
  await once(relay.server, 'listening');
  process.send('ready');
  process.on('SIGTERM', async () => { await relay.close(); process.exit(0); });
} else await measure();

async function measure() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'kuvo-fleet-')), data = path.join(root, 'data');
  fs.mkdirSync(data);
  const freePort = async () => { const server = net.createServer().listen(0, '127.0.0.1'); await once(server, 'listening'); const { port } = server.address(); server.close(); return port; };
  const relayPort = await freePort(), edgePort = await freePort();
  const own = new URL(import.meta.url);
  let relay;
  const startRelay = async () => {
    relay = fork(own, ['--relay', data, '--port', String(relayPort), '--ping', values.ping], { execArgv: ['--experimental-strip-types', '--disable-warning=ExperimentalWarning'] });
    await once(relay, 'message');
  };
  const stopRelay = async () => { if (relay.exitCode !== null) return; const ended = once(relay, 'exit'); relay.kill('SIGTERM'); await ended; };
  let nginx;
  if (values.nginx) {
    execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-days', '2', '-subj', '/CN=localhost', '-keyout', path.join(root, 'key.pem'), '-out', path.join(root, 'cert.pem')], { stdio: 'ignore' });
    fs.writeFileSync(path.join(root, 'nginx.conf'), `
      worker_processes 2; daemon off; pid ${root}/nginx.pid; error_log ${root}/error.log; worker_rlimit_nofile 200000;
      events { worker_connections 60000; }
      http {
        access_log ${root}/access.log; client_body_temp_path ${root}/body; proxy_temp_path ${root}/proxy; fastcgi_temp_path ${root}/f; uwsgi_temp_path ${root}/u; scgi_temp_path ${root}/s;
        map $http_upgrade $connection_upgrade { default upgrade; '' ''; }
        upstream relay { server 127.0.0.1:${relayPort}; keepalive 16; }
        server {
          listen 127.0.0.1:${edgePort} ssl backlog=8192; ssl_certificate ${root}/cert.pem; ssl_certificate_key ${root}/key.pem; ssl_session_cache shared:s:10m;
          proxy_http_version 1.1; proxy_set_header Host $host; proxy_set_header X-Forwarded-For $http_x_from; proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection $connection_upgrade;
          proxy_read_timeout 300s; proxy_send_timeout 300s; proxy_buffering off; ${values['nginx-also']}
          location / { proxy_pass http://relay; }
        }
      }`);
    nginx = spawn('nginx', ['-p', root, '-c', path.join(root, 'nginx.conf')], { stdio: 'inherit' });
    await delay(1000);
  }
  await startRelay();

  const read = file => { try { return fs.readFileSync(file, 'utf8'); } catch { return ''; } };
  const cpu = pid => { let ms = 0; try { for (const task of fs.readdirSync(`/proc/${pid}/task`)) ms += Number(read(`/proc/${pid}/task/${task}/schedstat`).split(' ')[0]) / 1e6; } catch { /* gone */ } return ms; };
  const memory = pid => Number(/VmRSS:\s+(\d+)/.exec(read(`/proc/${pid}/status`))?.[1] ?? 0) * 1024;
  const workers = () => nginx ? read(`/proc/${nginx.pid}/task/${nginx.pid}/children`).trim().split(' ') : [];
  const used = () => {
    const io = Object.fromEntries(read(`/proc/${relay.pid}/io`).split('\n').filter(Boolean).map(line => line.split(': ')));
    return { relay: cpu(relay.pid), nginx: workers().reduce((sum, pid) => sum + cpu(pid), 0), disk: Number(io.write_bytes ?? 0),
      memory: memory(relay.pid), nginxMemory: workers().reduce((sum, pid) => sum + memory(pid), 0) };
  };

  const web = nginx ? 'wss' : 'ws', at = nginx ? edgePort : relayPort;
  const from = n => ({ [nginx ? 'x-from' : 'x-forwarded-for']: `10.${n >> 16 & 255}.${n >> 8 & 255}.${n & 255}` });
  const computers = Number(values.computers), seconds = Number(values.seconds);
  const fleet = [];
  async function connect(n, secret = randomBytes(32)) {
    const socket = new WebSocket(`${web}://127.0.0.1:${at}`, { headers: from(n), rejectUnauthorized: false, perMessageDeflate: false });
    socket.on('error', () => {});
    await once(socket, 'open');
    socket.send(Buffer.concat([Buffer.from([1]), secret]));
    const [hello] = await once(socket, 'message');
    return { n, secret, socket, address: hello.subarray(1) };
  }
  async function gather(many) {
    let next = 0;
    await Promise.all(Array.from({ length: 100 }, async () => {
      while (next < many) {
        const n = next++;
        for (let tries = 0; ; tries++) try { fleet[n] = await connect(n, fleet[n]?.secret); break; } catch (error) { if (tries > 20) throw error; await delay(250); }
      }
    }));
  }

  // Setups of two, as computers sign for their lease.
  const agent = new (nginx ? https : http).Agent({ keepAlive: true, maxSockets: 32, rejectUnauthorized: false });
  const setups = [];
  function identity() {
    const { publicKey, privateKey } = generateKeyPairSync('ed25519');
    return { key: randomBytes(32).toString('base64url'), sign: publicKey.export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64url'), privateKey };
  }
  async function lease(setup, who, action, more = {}) {
    const bytes = Buffer.from(JSON.stringify({ action, setup: setup.id, computer: who.key, sign: who.sign, at: Date.now(), term: setup.term, bootstrap: false, alwaysOn: false, ...more }));
    const body = JSON.stringify({ data: bytes.toString('base64url'), signature: sign(null, Buffer.concat([Buffer.from('kuvo-link setup lease v1\0'), bytes]), who.privateKey).toString('base64url') });
    const answer = await new Promise((resolve, reject) => {
      const request = (nginx ? https : http).request({ host: '127.0.0.1', port: at, path: '/setup-lease', method: 'POST', agent,
        headers: { ...from(setup.n), 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) } }, response => { let text = ''; response.on('data', chunk => { text += chunk; }).on('end', () => resolve({ status: response.statusCode, text })); });
      request.on('error', reject).end(body);
    });
    if (answer.status !== 200) throw new Error(`${action}: ${answer.status}`);
    return JSON.parse(answer.text);
  }
  // A rented computer asking whether anything is held for it (`custody.ts`).
  async function take(setup) {
    const bytes = Buffer.from(JSON.stringify({ action: 'take', setup: setup.id, computer: setup.member.key, at: Date.now() }));
    const body = JSON.stringify({ data: bytes.toString('base64url'), signature: sign(null, Buffer.concat([Buffer.from('kuvo-link custody v1\0'), bytes]), setup.member.privateKey).toString('base64url') });
    const status = await new Promise((resolve, reject) => {
      const request = (nginx ? https : http).request({ host: '127.0.0.1', port: at, path: '/custody', method: 'POST', agent,
        headers: { ...from(setup.n), 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) } }, response => response.resume().on('end', () => resolve(response.statusCode)));
      request.on('error', reject).end(body);
    });
    if (status !== 200) throw new Error(`take: ${status}`);
  }
  // The lease renewed on the main's own connection, with the pass its signed renewal gave.
  const passes = new Map();
  let refused = 0;
  async function givePass(setup) {
    const main = fleet[setup.n * 2];
    const { pass } = await lease(setup, setup.main, 'renew', { high: setup.high, roster: roster(setup), connection: main.address.toString('base64url') });
    if (!pass) throw new Error('no pass');
    passes.set(setup, Buffer.from(pass, 'base64url'));
    main.socket.on('message', data => { if (data[0] === 8 && data.length === 9) refused += 1; });
  }
  function renewOnConnection(setup) {
    const time = Buffer.alloc(8);
    time.writeBigUInt64BE(BigInt(setup.said = Math.max(Date.now(), (setup.said ?? 0) + 1)));
    fleet[setup.n * 2].socket.send(Buffer.concat([Buffer.from([8]), passes.get(setup), time]));
  }
  const roster = setup => ({ [setup.main.key]: setup.main.sign, [setup.member.key]: setup.member.sign });
  const renew = (setup, high = setup.high) => lease(setup, setup.main, 'renew', { high: setup.high = high, roster: roster(setup) });
  async function makeSetups(many) {
    let next = 0;
    await Promise.all(Array.from({ length: 16 }, async () => {
      while (next < many) {
        const n = next++, setup = { n, id: 'set_' + randomBytes(16).toString('base64url'), main: identity(), member: identity(), term: 0, high: 200 };
        await lease(setup, setup.main, 'claim', { high: 200, bootstrap: true, roster: roster(setup) });
        setup.term = 1;
        setups[n] = setup;
      }
    }));
  }

  const send = (one, to, payload) => one.socket.send(Buffer.concat([Buffer.from([2]), to.address, payload]));
  const nothing = Buffer.alloc(0), small = randomBytes(400), large = randomBytes(48_000);
  let baseline;
  const rows = [];
  // Runs `each(i)` so many times a second for a while, and says what that added to being connected.
  async function costs(name, perSecond, each) {
    if (values.only && !values.only.split(',').includes(name)) return;
    const before = used(), start = performance.now();
    let count = 0, going = 0;
    const waits = [];
    while (performance.now() - start < seconds * 1000) {
      const due = Math.floor((performance.now() - start) / 1000 * perSecond);
      while (count < due && going < 2000) {
        const asked = performance.now(), done = each(count++);
        if (done) { going += 1; done.catch(error => { throw error; }).finally(() => { going -= 1; waits.push(performance.now() - asked); }); }
      }
      await delay(5);
    }
    while (going) await delay(5);
    await delay(250);
    const after = used(), took = (performance.now() - start) / 1000;
    const row = { name, took, count, relay: after.relay - before.relay, nginx: after.nginx - before.nginx, disk: after.disk - before.disk, memory: after.memory, nginxMemory: after.nginxMemory };
    if (!perSecond) baseline = row;
    if (perSecond) row.each = { relayMicros: (row.relay / took - (baseline?.relay ?? 0) / (baseline?.took ?? 1)) * took * 1000 / count, nginxMicros: (row.nginx / took - (baseline?.nginx ?? 0) / (baseline?.took ?? 1)) * took * 1000 / count, disk: row.disk / count };
    if (waits.length) { waits.sort((a, b) => a - b); row.wait = { half: waits[waits.length >> 1], slowest1of100: waits[Math.floor(waits.length * 0.99)] }; }
    rows.push(row);
    console.log(JSON.stringify(row));
  }

  try {
    const empty = used();
    await delay(5000);
    console.log(JSON.stringify({ name: 'nobody connected', relayMsASecond: (used().relay - empty.relay) / 5, memory: used().memory, nginxMemory: used().nginxMemory }));
    const before = used(), began = performance.now();
    await gather(computers);
    const joined = used();
    console.log(JSON.stringify({ name: 'all connecting', computers, took: (performance.now() - began) / 1000, relayMicrosEach: (joined.relay - before.relay) * 1000 / computers, nginxMicrosEach: (joined.nginx - before.nginx) * 1000 / computers,
      memoryEach: (joined.memory - before.memory) / computers, nginxMemoryEach: (joined.nginxMemory - before.nginxMemory) / computers }));
    await delay(3000);
    if (values.mix) {
      const mix = { self: 0, mail: 0, mailBytes: 400, read: 0, renew: 0, pass: 0, ...JSON.parse(values.mix) }, payload = randomBytes(mix.mailBytes);
      await makeSetups(computers / 2);
      if (mix.pass) for (let n = 0; n < setups.length; n += 16) await Promise.all(setups.slice(n, n + 16).map(givePass));
      const second = computers / 60, fractional = { self: 0, mail: 0, read: 0, renew: 0, pass: 0 };
      const kinds = {
        self: i => { const one = fleet[i % computers]; send(one, one, nothing); },
        mail: i => { send(fleet[i % computers], fleet[i % computers ^ 1], payload); },
        read: i => { const setup = setups[i % setups.length]; return lease(setup, setup.member, 'read'); },
        renew: i => renew(setups[i % setups.length]),
        pass: i => { renewOnConnection(setups[i % setups.length]); },
      };
      const total = Object.keys(kinds).reduce((sum, kind) => sum + mix[kind], 0), sent = { ...fractional };
      await costs('mix', total * second, i => {
        // The kind furthest behind its share goes next.
        const kind = Object.keys(kinds).reduce((most, kind) => mix[kind] / total * (i + 1) - sent[kind] > mix[most] / total * (i + 1) - sent[most] ? kind : most);
        return kinds[kind](sent[kind]++);
      });
      const row = rows.at(-1);
      if (row) console.log(JSON.stringify({ mix, sent, refused, percentOfOneCore: { relay: row.relay / row.took / 10, nginx: row.nginx / row.took / 10 } }));
    } else {
      await makeSetups(200);
      await costs('connected', 0, () => {});
      await costs('to itself', 2000, i => { const one = fleet[i % computers]; send(one, one, nothing); });
      await costs('mail of 400 B', 2000, i => { send(fleet[i % computers], fleet[i % computers ^ 1], small); });
      await costs('mail of 48 KB', 200, i => { send(fleet[i % computers], fleet[i % computers ^ 1], large); });
      await costs('mail to one who is away', 2000, i => { send(fleet[i % computers], { address: small.subarray(0, 16) }, small); });
      await costs('lease read', 200, i => lease(setups[i % 200], setups[i % 200].member, 'read'));
      await costs('lease renewed', 200, i => renew(setups[i % 200]));
      await costs('lease renewed with more numbers', 100, i => renew(setups[i % 200], setups[i % 200].high + 1));
      await costs('held mail asked for', 200, i => take(setups[i % 200]));
      await costs('health check', 200, () => new Promise((resolve, reject) => { (nginx ? https : http).get({ host: '127.0.0.1', port: at, path: '/health', agent }, answer => answer.resume().on('end', resolve)).on('error', reject); }));
      await costs('a new connection', 100, async i => { const one = await connect(1_000_000 + i); const closed = once(one.socket, 'close'); one.socket.close(); await closed; });
      if (!values.only) {
        await stopRelay();
        await delay(500);
        await startRelay();
        const again = used(), back = performance.now();
        await gather(computers);
        console.log(JSON.stringify({ name: 'all back after a restart', took: (performance.now() - back) / 1000, relay: used().relay - again.relay, nginx: used().nginx - again.nginx }));
      }
    }
  } finally {
    for (const one of fleet) one?.socket.terminate();
    await stopRelay();
    if (nginx) { const ended = once(nginx, 'exit'); nginx.kill('SIGTERM'); await ended; }
    fs.rmSync(root, { recursive: true, force: true });
  }
  process.exit(0);
}
