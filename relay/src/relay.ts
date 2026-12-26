// The relay: one WebSocket per device, binary messages whose first byte says what they are
// (kuvo-ai's protocol/PROTOCOL.md, "The relay"). It passes payloads between addresses, keeps
// setup leases, and never reads the encrypted payloads it carries.
import { createHash } from 'node:crypto';
import { createServer, type Server } from 'node:http';
import type { IncomingMessage } from 'node:http';
import { WebSocketServer, type WebSocket } from 'ws';
import type { Custody } from './custody.ts';
import { PASS_LENGTH, type Passes, type SetupLeases } from './leases.ts';
import { SetupCodes } from './setup-code.ts';
import { addressGroup } from './address.ts';
import { PerHour, SetupStarts } from './limits.ts';

export const SECRET_LENGTH = 32;
export const ADDRESS_LENGTH = 16;
export const MAX_PAYLOAD = 65_600;

// How many shares the connections are checked and pinged in, one after the other.
const PING_SHARES = 20;

export const Kind = { Hello: 1, Send: 2, Unreachable: 3, Left: 7, Lease: 8 } as const;
// The retired phone app's push registration (4) and pushes (5, answered by 6): an old phone or
// box may still send them, so they're read and dropped, never kept or answered.
const RETIRED_KINDS: ReadonlySet<number> = new Set([4, 5]);
// Why a device that was sent to left (`Kind.Left`): another connection took its address, or its
// connection closed with none after it.
export const Left = { Replaced: 0, Gone: 1 } as const;
export const Close = { Malformed: 4000, BadSecret: 4001, Replaced: 4002, TooFast: 4003, TooMany: 4005 } as const;

// Who the relay turned away or cut off since they were last counted: past a limit, too many
// connections or setups from one address, and devices taking in nothing or too little of what
// waits for them.
export interface Refusals {
  connections: number;
  setups: number;
  slow: number;
}

interface Capacity {
  connections: number;
  bytes_in: number;
  bytes_out: number;
}

export interface RelayOptions {
  setupClock?: () => number;
  leases?: SetupLeases;
  custody?: Custody;
  leaseRelayHostIPs?: string[];
  // Messages a connection may send per second, on average; past that it's held back.
  messagesPerSecond?: number;
  // Connections from one IP address (an IPv6 network, by its /64) at once, and from everyone.
  connectionsPerAddress?: number;
  maxConnections?: number;
  // What may wait to go out to a device before the senders to it are held back, and before
  // it's cut off as too slow to keep up.
  holdBytes?: number;
  dropBytes?: number;
  // What may wait to go out to all devices together; past it, those with the most waiting are
  // cut off.
  waitingBytes?: number;
  // New setups (their first lease) one address may start in an hour. Computers on the relay's
  // own host start setups freely.
  setupsPerHour?: number;
  setupsPerDay?: { network: number; prefix: number };
  // How long an HTTP request (a lease, the health check, a WebSocket's upgrade) may take, and
  // its headers.
  requestTimeoutMs?: number;
  headersTimeoutMs?: number;
  // Take the client's address from X-Forwarded-For (set when a proxy on this host ends TLS).
  trustProxy?: boolean;
  // How long a new connection has to say hello.
  helloTimeoutMs?: number;
  // Who a connection's leaving is told to, at most: those that sent to it, and those it sent to.
  listenersPerConnection?: number;
  targetsPerConnection?: number;
  pingIntervalMs?: number;
  // Monotonic milliseconds for connection activity (the relay tests advance this clock).
  pingClock?: () => number;
  // Where it says what's worth a look on the host (a lease it couldn't read or save): never an
  // address or anything sent.
  log?: (line: string) => void;
}

// An address as the devices are found by: a character a byte, the cheapest to make for each message.
const addressKey = (bytes: Buffer, start: number) => bytes.toString('latin1', start, start + ADDRESS_LENGTH);

export function addressOf(secret: Buffer): Buffer {
  return createHash('sha256').update('kuvo-link address v1').update(secret).digest().subarray(0, ADDRESS_LENGTH);
}

interface Device {
  socket: WebSocket;
  address: string;
  addressBytes: Buffer;
  tokens: number;
  refilled: number;
  // While held back: the check that lets it go on, and the device it waits to drain, if any.
  held?: NodeJS.Timeout;
  waitingOn?: Device;
  // On this connection: the devices that sent to it, told when it leaves, and those it sent to.
  heardFrom: Set<Device>;
  sentTo: Set<Device>;
  // What its computer may renew its setup's lease with on this connection.
  passes: Passes;
}

// Where a connection comes from, for counting connections per address.
function clientAddress(request: IncomingMessage, trustProxy: boolean): string {
  const forwarded = trustProxy ? request.headers['x-forwarded-for'] : undefined;
  // The proxy appends the address it saw, so the last one is the one to believe.
  const last = (Array.isArray(forwarded) ? forwarded.at(-1) : forwarded)?.split(',').at(-1)?.trim();
  return last || request.socket.remoteAddress || '?';
}

export function createRelay(options: RelayOptions): { server: Server; connections: () => number; takeCapacity: () => Capacity; refusals: () => Refusals; close: () => Promise<void> } {
  const log = options.log ?? (() => {});
  // A phone sending a 10 MB file is ~220 messages at once, so the bucket holds a few such bursts.
  const rate = options.messagesPerSecond ?? 500;
  const perAddress = options.connectionsPerAddress ?? 64;
  const connectionsAtMost = options.maxConnections ?? 24_000;
  const holdBytes = options.holdBytes ?? 2 * 1024 * 1024;
  const dropBytes = options.dropBytes ?? 8 * 1024 * 1024;
  const waitingAtMost = options.waitingBytes ?? 96 * 1024 * 1024;
  const setupsFrom = new SetupStarts(options.setupsPerHour, options.setupsPerDay, options.setupClock);
  const codes = new SetupCodes(options.setupClock);
  const codeSweep = setInterval(() => codes.expire(), 1000).unref();
  const custodyFrom = new PerHour(3600);
  let custodyRequests = 0;
  const custodySweep = options.custody ? setInterval(() => {
    try { options.custody!.expire(); } catch { log('Could not expire relay custody.'); }
    void options.custody!.wakePending().catch(() => {});
  }, 5_000) : undefined;
  custodySweep?.unref();
  const leaseSweep = options.leases ? setInterval(() => {
    void options.leases!.settle().catch(() => log('Could not save ended setup leases.'));
  }, 5_000) : undefined;
  leaseSweep?.unref();
  const noRefusals = (): Refusals => ({ connections: 0, setups: 0, slow: 0 });
  let refused = noRefusals();
  const devices = new Map<string, Device>();
  const fromAddress = new Map<string, number>();
  const listenersAtMost = options.listenersPerConnection ?? 1024;
  const targetsAtMost = options.targetsPerConnection ?? 256;

  // A device that sent to another, to be told when that one leaves; past either limit, nothing
  // more is noted, and those devices just aren't told.
  function heard(from: Device, target: Device) {
    if (target.heardFrom.size >= listenersAtMost || from.sentTo.size >= targetsAtMost) return;
    target.heardFrom.add(from);
    from.sentTo.add(target);
  }

  // A connection leaving, once: each device that sent to it on it, still connected, is told why
  // (`Kind.Left`), and it's forgotten on both sides. A device comes back to the list only by
  // sending again.
  function leave(device: Device, why: number) {
    if (device.heardFrom.size === 0 && device.sentTo.size === 0) return;
    const notice = Buffer.concat([Buffer.from([Kind.Left]), device.addressBytes, Buffer.from([why])]);
    for (const listener of device.heardFrom) {
      listener.sentTo.delete(device);
      if (listener.socket.readyState === listener.socket.OPEN && devices.get(listener.address) === listener) deliver(listener.socket, notice);
    }
    for (const target of device.sentTo) target.heardFrom.delete(device);
    device.heardFrom.clear();
    device.sentTo.clear();
  }

  // HTTP requests are short: a slow one (a body or headers trickling in) is closed rather than
  // kept for Node's five minutes. A WebSocket, once upgraded, isn't counted.
  const requestTimeout = options.requestTimeoutMs ?? 15_000;
  const server = createServer({
    requestTimeout,
    headersTimeout: Math.min(requestTimeout, options.headersTimeoutMs ?? 10_000),
    connectionsCheckingInterval: Math.min(1000, requestTimeout / 3),
  }, (request, response) => {
    if (request.url === '/health') {
      response.writeHead(200, { 'content-type': 'text/plain' }).end('ok');
    } else if (request.url === '/setup-code') {
      void codes.handle(request, response, clientAddress(request, options.trustProxy === true).replace(/^::ffff:(?=\d+\.)/i, ''));
    } else if (request.url === '/custody' && options.custody) {
      // Bound unauthenticated bodies and signature work, before reading a byte of body.
      const address = clientAddress(request, options.trustProxy === true);
      if (custodyRequests >= 64 || !custodyFrom.take(address)) { response.writeHead(429).end(); return; }
      custodyRequests++;
      void options.custody.handle(request, response).catch(() => {
        log('Could not read or save relay custody.');
        if (!response.headersSent) response.writeHead(503).end();
      }).finally(() => { custodyRequests--; });
    } else if (request.url === '/setup-lease' && options.leases) {
      const address = clientAddress(request, options.trustProxy === true).replace(/^::ffff:(?=\d+\.)/i, '');
      const relayHost = options.leaseRelayHostIPs?.includes(address) ?? false;
      const mayStart = () => {
        if (relayHost || setupsFrom.take(address)) return true;
        refused.setups += 1;
        return false;
      };
      void options.leases.handle(request, response, relayHost, mayStart, address => address.length === ADDRESS_LENGTH ? devices.get(addressKey(address, 0))?.passes : undefined).catch(() => {
        log('Could not read or save a setup lease.');
        if (!response.headersSent) response.writeHead(503).end();
      });
    } else {
      response.writeHead(404).end();
    }
  });
  const sockets = new WebSocketServer({ server, maxPayload: MAX_PAYLOAD + ADDRESS_LENGTH + 1 });
  // The server's own errors come here too. Not being able to listen ends it, as ever; one
  // connection it couldn't take in (the host is short of something) is only that connection.
  sockets.on('error', error => {
    if (!server.listening) throw error;
    refused.connections += 1;
  });

  // Whole WebSocket messages across the server, including hellos and relay replies.
  let bytesIn = 0;
  let bytesOut = 0;

  // ---- Keeping connections honest: pings, and a token bucket per device ----
  // A connection is there while it answers pings, or sends: a phone sending a picture on a slow
  // connection has its pong behind it, later than the next ping (#144).
  const pingInterval = options.pingIntervalMs ?? 30_000;
  const pingClock = options.pingClock ?? (() => performance.now());
  // Each connection's line: when it was last heard from, and what went out to it (`sent`, of
  // which `out` had left the relay at the last check, and for how many checks that didn't move).
  // `renewed`: when it last got the answer to a lease renewal on it.
  interface Line { heard: number; sent: number; out: number; stuck: number; renewed: number }
  const lines = new WeakMap<WebSocket, Line>();
  const noteActivity = (socket: WebSocket) => { const line = lines.get(socket); if (line) line.heard = pingClock(); };
  const deliver = (socket: WebSocket, bytes: Buffer) => {
    const line = lines.get(socket);
    if (line) line.sent += bytes.length;
    socket.send(bytes);
    bytesOut += bytes.length;
  };
  // Each connection is checked once every interval, a share of them at a time, so a check of all
  // never holds up what's being passed on. A new one joins the smallest share, the one checked
  // last when there are several.
  const shares = Array.from({ length: PING_SHARES }, () => new Set<WebSocket>());
  let turn = 0;
  function joinShare(socket: WebSocket) {
    let smallest = shares[(turn + PING_SHARES - 1) % PING_SHARES]!;
    for (let ahead = PING_SHARES - 2; ahead >= 0; ahead--) {
      const share = shares[(turn + ahead) % PING_SHARES]!;
      if (share.size < smallest.size) smallest = share;
    }
    smallest.add(socket);
    socket.on('close', () => smallest.delete(socket));
  }
  const pinger = setInterval(() => {
    const now = pingClock();
    const share = shares[turn]!;
    turn = (turn + 1) % PING_SHARES;
    for (const socket of share) {
      const line = lines.get(socket);
      if (!line) continue;
      // A single late pong or binary heartbeat is not a lost connection. Reading we have
      // paused ourselves is not missing activity, either.
      if (!socket.isPaused && now - line.heard >= 3 * pingInterval) {
        socket.terminate();
        continue;
      }
      // What waits for it not moving at all, for three checks: it takes nothing in (gone without
      // a word, or not reading), whether or not we hold back its reading.
      const waiting = socket.bufferedAmount;
      const out = line.sent - waiting;
      line.stuck = waiting > 0 && out <= line.out ? line.stuck + 1 : 0;
      line.out = out;
      if (line.stuck >= 3) {
        refused.slow += 1;
        socket.terminate();
        continue;
      }
      // A renewal and its answer within the interval were a ping and its answer.
      if (now - line.renewed < pingInterval) continue;
      socket.ping();
    }
  }, pingInterval / PING_SHARES);
  pinger.unref();

  function refill(device: Device) {
    const now = Date.now();
    device.tokens = Math.min(rate * 2, device.tokens + ((now - device.refilled) / 1000) * rate);
    device.refilled = now;
  }

  // A device sending faster than it may, or faster than the one it sends to takes it in, stops
  // being read until that passes: TCP then slows it down, and nothing piles up here.
  function blocked(device: Device): boolean {
    refill(device);
    const target = device.waitingOn;
    const waiting = target !== undefined && devices.get(target.address) === target && target.socket.bufferedAmount > holdBytes / 2;
    if (!waiting) device.waitingOn = undefined;
    return device.tokens < 1 || waiting;
  }

  // Devices with a good deal waiting for them, so the total stays within the budget without
  // adding up every connection on every send: past it, those with the most waiting go.
  const backedUp = new Set<Device>();
  function keepWithinBudget(target: Device) {
    if (target.socket.readyState === target.socket.OPEN) backedUp.add(target);
    let total = 0;
    for (const device of backedUp) {
      const waiting = device.socket.bufferedAmount;
      if (waiting <= holdBytes / 4 || device.socket.readyState !== device.socket.OPEN) backedUp.delete(device);
      else total += waiting;
    }
    while (total > waitingAtMost) {
      let most: Device | undefined;
      for (const device of backedUp) if (!most || device.socket.bufferedAmount > most.socket.bufferedAmount) most = device;
      if (!most) return;
      total -= most.socket.bufferedAmount;
      backedUp.delete(most);
      refused.slow += 1;
      most.socket.terminate();
    }
  }

  // The main computer's lease renewed on its own connection. Told with the time it said, or with
  // nothing but that when it isn't renewed: it then asks with a signed request.
  async function renewLease(device: Device, said: Buffer) {
    let renewed: { expires: number; remaining: number } | undefined;
    try { renewed = await options.leases?.renewOnConnection(device.passes, said.subarray(1, 1 + PASS_LENGTH), Number(said.readBigUInt64BE(1 + PASS_LENGTH))); }
    catch { log('Could not read or save a setup lease.'); }
    if (device.socket.readyState !== device.socket.OPEN || devices.get(device.address) !== device) return;
    const answer = Buffer.alloc(renewed ? 21 : 9);
    answer[0] = Kind.Lease;
    said.copy(answer, 1, 1 + PASS_LENGTH);
    if (renewed) {
      answer.writeBigUInt64BE(BigInt(renewed.expires), 9);
      answer.writeUInt32BE(renewed.remaining, 17);
      const line = lines.get(device.socket);
      if (line) line.renewed = pingClock();
    }
    deliver(device.socket, answer);
  }

  function holdBack(device: Device) {
    if (device.held) return;
    device.socket.pause();
    const check = () => {
      if (device.socket.readyState !== device.socket.OPEN) return;
      if (blocked(device)) { device.held = setTimeout(check, 20); return; }
      device.held = undefined;
      // Give the socket a full activity window after we start reading it again.
      noteActivity(device.socket);
      device.socket.resume();
    };
    device.held = setTimeout(check, 20);
  }

  // Told why, but no longer read, so its answer to the close never comes: it's dropped a moment
  // after, rather than keeping its place for ws's 30 seconds.
  function turnAway(socket: WebSocket, code: number, why: string) {
    socket.close(code, why);
    socket.pause();
    setTimeout(() => socket.terminate(), 1000).unref();
  }

  sockets.on('connection', (socket, request) => {
    // Before anything else: also one that's refused can still break off or send what isn't a frame.
    socket.on('error', () => socket.terminate());
    const client = addressGroup(clientAddress(request, options.trustProxy ?? false));
    const count = (fromAddress.get(client) ?? 0) + 1;
    fromAddress.set(client, count);
    let counted = true;
    const uncount = () => {
      if (!counted) return;
      counted = false;
      const left = (fromAddress.get(client) ?? 1) - 1;
      if (left > 0) fromAddress.set(client, left); else fromAddress.delete(client);
    };
    if (count > perAddress || sockets.clients.size > connectionsAtMost) {
      uncount();
      refused.connections += 1;
      return turnAway(socket, Close.TooMany, 'too many connections');
    }
    lines.set(socket, { heard: pingClock(), sent: 0, out: -Infinity, stuck: 0, renewed: -Infinity });
    joinShare(socket);
    socket.on('pong', () => noteActivity(socket));
    let device: Device | undefined;
    const helloTimer = setTimeout(() => socket.close(Close.Malformed, 'hello first'), options.helloTimeoutMs ?? 10_000);

    socket.on('message', (data, isBinary) => {
      noteActivity(socket);
      const message = Buffer.isBuffer(data) ? data : Buffer.concat(data as Buffer[]);
      bytesIn += message.length;
      if (!isBinary || message.length === 0) return socket.close(Close.Malformed, 'binary only');
      const kind = message[0];

      if (!device) {
        if (kind !== Kind.Hello) return socket.close(Close.Malformed, 'hello first');
        if (message.length !== 1 + SECRET_LENGTH) return socket.close(Close.BadSecret, 'bad secret');
        clearTimeout(helloTimer);
        const addressBytes = addressOf(message.subarray(1));
        const address = addressKey(addressBytes, 0);
        // A device that reconnects before its old connection is noticed gone takes over. Those
        // that sent to the old one are told first, in this same pass: before anything from the
        // new one can reach them.
        const replaced = devices.get(address);
        if (replaced) {
          leave(replaced, Left.Replaced);
          replaced.socket.close(Close.Replaced, 'replaced');
        }
        device = { socket, address, addressBytes, tokens: rate * 2, refilled: Date.now(), heardFrom: new Set(), sentTo: new Set(), passes: [] };
        devices.set(address, device);
        deliver(socket, Buffer.concat([Buffer.from([Kind.Hello]), addressBytes]));
        return;
      }

      // A connection another took over, closing: what it still sends is from before, and goes
      // nowhere (those it sent to were told it was replaced, and were forgotten).
      if (devices.get(device.address) !== device) return;

      // Messages already read when it was held back still come; one that keeps on regardless
      // is cut off.
      refill(device);
      device.tokens -= 1;
      if (device.tokens < -rate) {
        return turnAway(socket, Close.TooFast, 'too fast');
      }
      if (device.tokens < 1) holdBack(device);
      const from = device;
      switch (kind) {
        case Kind.Send: {
          if (message.length < 1 + ADDRESS_LENGTH) return socket.close(Close.Malformed, 'short');
          const target = devices.get(addressKey(message, 1));
          if (target) {
            // What goes out is what came in with the sender's address in place of the target's, so
            // it's written over it. A message that's a small part of what was read with it is
            // copied first: waiting for a slow device, it would keep all of that in memory, where
            // only its own size counts against the limits.
            const out = message.length * 2 < message.buffer.byteLength ? Buffer.from(message) : message;
            from.addressBytes.copy(out, 1);
            deliver(target.socket, out);
            // Not to itself: a bridge sends itself one now and then to see it's still connected.
            if (target !== from) heard(from, target);
            const waiting = target.socket.bufferedAmount;
            if (waiting > dropBytes) {
              // What's waiting for it goes too: closing politely would keep it until sent.
              target.socket.terminate();
            } else {
              if (waiting > holdBytes / 4) keepWithinBudget(target);
              if (waiting > holdBytes) {
                from.waitingOn = target;
                holdBack(from);
              }
            }
          } else {
            deliver(socket, Buffer.concat([Buffer.from([Kind.Unreachable]), message.subarray(1, 1 + ADDRESS_LENGTH)]));
          }
          return;
        }
        case Kind.Lease:
          if (message.length !== 1 + PASS_LENGTH + 8) return socket.close(Close.Malformed, 'lease');
          // (Copied: it waits, and what was read with it would wait along.)
          void renewLease(from, Buffer.from(message));
          return;
        default:
          if (RETIRED_KINDS.has(kind!)) return;
          return socket.close(Close.Malformed, 'unknown kind');
      }
    });

    socket.on('close', () => {
      clearTimeout(helloTimer);
      clearTimeout(device?.held);
      if (device) backedUp.delete(device);
      uncount();
      // Still its address's connection (one replaced was dealt with as it was): gone.
      if (device && devices.get(device.address) === device) {
        devices.delete(device.address);
        leave(device, Left.Gone);
      }
    });
  });

  return {
    server,
    connections: () => devices.size,
    takeCapacity: () => {
      const totals = { connections: sockets.clients.size, bytes_in: bytesIn, bytes_out: bytesOut };
      bytesIn = bytesOut = 0;
      return totals;
    },
    // Who was turned away or cut off since the last time this was asked.
    refusals: () => {
      const taken = refused;
      refused = noRefusals();
      return taken;
    },
    close: async () => {
      clearInterval(pinger);
      clearInterval(codeSweep);
      clearInterval(custodySweep);
      clearInterval(leaseSweep);
      for (const socket of sockets.clients) socket.terminate();
      await new Promise<void>(resolve => sockets.close(() => resolve()));
      await new Promise<void>(resolve => server.close(() => resolve()));
      await options.leases?.close();
      await options.custody?.close();
    },
  };
}
