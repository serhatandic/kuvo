// INTERIM: one relay process. Before running multiple replicas, share atomic
// create/claim/decide/take and the rate buckets in a TTL store. Restart fails closed.
import type { IncomingMessage, ServerResponse } from 'node:http';
import { isIP } from 'node:net';
import { readBody } from './body.ts';
import { PerHour } from './limits.ts';

const lifetime = 900_000;
const token = (s: unknown): s is string => typeof s === 'string' && /^[\w-]{43}$/.test(s);
const wrong = { state: 'wrong' }, used = { state: 'used' }, limited = { state: 'limited' };
interface Applicant { key: string; proof: string; name: string; system: string; source: string; v?: 2 }
interface Entry {
  expires: number;
  tries: number;
  owner?: string;
  reader?: string;
  request?: Applicant;
  result?: { state: 'denied' } | { state: 'approved'; sealed: string };
}

export class SetupCodes {
  private readonly codes = new Map<string, Entry>();
  private readonly create = new PerHour(30);
  private readonly guesses = new PerHour(8);
  private readonly requests = new PerHour(7200);
  private readonly now: () => number;
  private active = 0;

  constructor(now = Date.now) { this.now = now; }

  expire() {
    const now = this.now();
    for (const [id, code] of this.codes) if (code.expires <= now) this.codes.delete(id);
  }

  // No awaits between checking and spending. The index is a digest, the invite
  // arrives only on approval, sealed to the one applicant. Never log bodies.
  private step(source: string, body: Record<string, unknown>) {
    const { action, id, expires, owner, reader, key, proof, name, system, sealed } = body;
    if (!token(id)) return wrong;
    const now = this.now();
    const entry = this.codes.get(id);
    if (action === 'register') {
      if (!this.create.take(source) || this.codes.size >= 10_000) return limited;
      if (entry) return used;
      if (!token(owner) || typeof expires !== 'number' || !Number.isSafeInteger(expires) || expires <= now) return wrong;
      this.codes.set(id, {expires: Math.min(expires, now + lifetime), owner, tries: 0});
      return {state:'waiting'};
    }
    // Polling with either private token isn't a guess. Charge probes of the
    // other actions too, before disclosing whether a digest is registered.
    const authenticated = action === 'collect' || action === 'cancel'
      ? token(reader) && reader === entry?.reader
      : action !== 'claim' && token(owner) && owner === entry?.owner;
    if (!authenticated && !this.guesses.take(source)) return limited;
    if (!entry || entry.expires <= now) return {state:'expired'};
    if (action === 'claim') {
      if (++entry.tries > 3) return limited;
      if (!entry.owner || entry.request) return used;
      if (!token(reader) || !token(key) || !token(proof) || typeof name !== 'string' || !/^[\w.-]{1,100}$/.test(name)
        || typeof system !== 'string' || !/^[a-zA-Z]{1,20}$/.test(system)) return wrong;
      entry.request = { key, proof, name, system, source };
      entry.reader = reader;
      // A desktop that supports withdrawal also accepts an empty success
      // reply. This pays for the version on the claim and both owner reads.
      if (body.v === 2) {
        entry.request.v = 2;
        return;
      }
      return {state:'waiting'};
    }
    if (action === 'collect' || action === 'cancel') {
      if (!entry.reader) return used;
      if (reader !== entry.reader) return wrong;
      if (action === 'cancel') {
        // Leave a spent marker. A late approval cannot revive this claim.
        delete entry.owner;
        delete entry.request;
        delete entry.reader;
        delete entry.result;
        return {state:'denied'};
      }
      if (!entry.result) return {state:'waiting'};
      const result = entry.result;
      delete entry.reader;
      delete entry.result;
      return result;
    }
    if (!entry.owner) return used;
    if (owner !== entry.owner) return wrong;
    if (action === 'check' && entry.request) return {state:'waiting'};
    if (action === 'poll') return entry.request ? {state:'request', ...entry.request} : {state:'waiting'};
    if (!entry.request || key !== entry.request.key) return wrong;
    if (action === 'deny') entry.result = {state:'denied'};
    else if (action === 'approve' && typeof sealed === 'string' && /^[\w-]{100,6000}$/.test(sealed)) {
      entry.result = {state:'approved', sealed};
    } else return wrong;
    delete entry.request;
    delete entry.owner;
    return {state: entry.result.state};
  }

  async handle(request: IncomingMessage, response: ServerResponse, source: string) {
    if (request.method !== 'POST' || request.headers['content-type'] !== 'application/json' || !isIP(source)) {
      response.writeHead(400).end(); return;
    }
    if (this.active >= 64 || !this.requests.take(source)) { response.writeHead(429).end(); return; }
    this.active++;
    try {
      const sent = await readBody(request, 8192);
      if (!sent) { response.writeHead(413).end(); return; }
      const body = JSON.parse(sent.toString());
      const result = this.step(source, body);
      if (!result) {
        response.writeHead(204, {'cache-control':'no-store'}).end();
        return;
      }
      response.writeHead(200, {'content-type':'application/json','cache-control':'no-store'}).end(JSON.stringify(result));
    } catch {
      if (!response.headersSent) response.writeHead(400).end();
    } finally { this.active--; }
  }
}
