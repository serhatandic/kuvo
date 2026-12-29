import fs from "node:fs";
import os from "node:os";
import path from "node:path";

// The bridge bench controls relay time and connectivity without touching a deployed relay.
// Mirrors the relay's `/setup-lease` (`relay/src/leases.ts`): claim, renew, read and transfer, for the
// setup's computers alone, and what a main leaves for one it removed (`relay/src/removals.ts`).
// `transferStartsNow`: a hand-over's new grant starts at once, where the relay starts it when the
// old one ends (a bench that isn't about that minute skips it). `lasts`: how long a grant does.
export function relayLeaseStandIn({ transferStartsNow = false, lasts = 60_000 } = {}) {
  const leases = new Map();
  let offset = 0;
  const now = () => Date.now() + offset;
  let graceUntil = now() + 120_000;
  const offline = new Set();
  // Actions nobody gets an answer to.
  const unheard = new Set();
  const calls = [];
  let wakes = 0, acceptWakes = false;
  const wakeTimes = [], held = new Map();
  let holds = 0;
  const removals = new Map();
  let keepsRemovals = true, losesDone = false;
  return {
    calls, unheard,
    get wakes() { return wakes; },
    wakeTimes,
    get holds() { return holds; },
    set acceptWakes(value) { acceptWakes = value; },
    /** What's left for removed computers, by setup and computer: `{ sign, operation, note, done, completed }`. */
    removals,
    /** From here on as a relay from before it kept any. */
    keepNoRemovals() { keepsRemovals = false; },
    /** What a removed computer says can't be saved from here on. */
    loseDone() { losesDone = true; },
    get lease() { return leases.values().next().value; },
    leaseFor(setup) { return leases.get(setup); },
    seed(setup, roster, high) {
      const at = now();
      const lease = { holder: setup.primary, sign: setup.sign, term: 1, starts: at, expires: at + lasts, high, roster };
      leases.set(setup.id, lease);
      return lease;
    },
    advance(ms) { offset += ms; },
    restart() { graceUntil = now() + 120_000; },
    disconnect(computer) {
      offline.add(computer);
      return () => offline.delete(computer);
    },
    async request(request, response) {
      if (request.url === "/custody") {
        const chunks = [];
        for await (const chunk of request) chunks.push(chunk);
        const { data, json } = JSON.parse(Buffer.concat(chunks));
        const call = JSON.parse(json ?? Buffer.from(data, "base64url"));
        const answer = value => response.writeHead(200).end(JSON.stringify(value));
        if (call.action === "hold" && acceptWakes) {
          holds++;
          // The first ciphertext wins. A retry of the operation cannot
          // extend the rental's cutoff or count as a second start.
          if (!held.has(call.id)) {
            held.set(call.id, { ...call, sender: call.computer, expires: now() + 300000 });
            wakes++;
            wakeTimes.push(Date.now());
          }
          return answer({ held: true, expires: held.get(call.id).expires });
        }
        if (call.action === "take" && acceptWakes) {
          const messages = [...held.values()].filter(m => m.recipient === call.computer && m.payload && m.expires > now())
            .map(({ sender, id, payload, expires }) => ({ sender, id, payload, expires }));
          return answer({ messages });
        }
        if (call.action === "ack" && acceptWakes) {
          const row = held.get(call.id);
          if (row?.recipient === call.computer && row.sender === call.sender) delete row.payload;
          return answer({ acknowledged: true });
        }
        if (call.action === "wake") {
          wakes++;
          wakeTimes.push(Date.now());
          if (acceptWakes) return response.writeHead(200).end(JSON.stringify({ accepted: true }));
          return response.writeHead(503).end();
        }
        return response.writeHead(404).end();
      }
      if (request.url !== "/setup-lease") return response.writeHead(404).end();
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = Buffer.concat(chunks), { data, done } = JSON.parse(body.toString());
      const answer = (status, value) => response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
      if (done) {
        const { setup, operation, source, removal } = JSON.parse(Buffer.from(done.d, "base64url")).body;
        calls.push({ action: "done", computer: source, bytes: body.length });
        if (losesDone) return answer(503, {});
        const row = keepsRemovals && removals.get(setup)?.[source];
        if (!row) return answer(keepsRemovals ? 404 : 400, {});
        if (row.operation !== operation) return answer(404, {});
        if (!row.completed) row.done = done;
        if (removal === "completed") {
          delete row.note;
          row.completed = true;
        }
        return answer(200, { kept: true });
      }
      const { setup, action, computer, sign, term, high, roster: listed, removed, alwaysOn, bootstrap, target, targetSign, operation, note } = JSON.parse(Buffer.from(data, "base64url"));
      calls.push({ action, computer, term, bytes: body.length, ...(removed && { removed }) });
      if (offline.has(computer) || unheard.has(action)) return response.writeHead(503).end();
      const at = now();
      let lease = leases.get(setup);
      const member = lease?.roster?.[computer] === sign, left = removals.get(setup) ?? {};
      // (One a main removed stays out with the key it had, whoever still lists it.)
      const gone = keepsRemovals ? [...new Set([...lease?.removed ?? [], ...member || !lease ? removed ?? [] : []])] : [];
      const roster = listed && Object.fromEntries(Object.entries(listed).filter(([key]) => !gone.includes(key)));
      if (["remove", "removal"].includes(action)) {
        if (!keepsRemovals) return answer(400, {});
        if (!lease || action === "remove" && (!member || lease.holder !== computer)) return answer(403, {});
        if (action === "remove") {
          if (note && lease.roster[target]) return answer(404, {});
          const { [target]: before, ...rest } = left;
          if (note && before?.completed && before.operation === operation) return answer(200, { kept: true, done: true });
          removals.set(setup, note ? { ...rest, [target]: { sign: targetSign, operation, note, by: { holder: computer, sign, term: lease.term } } } : rest);
          return answer(200, note ? { kept: true } : { gone: true });
        }
        if (member) return lease.holder === computer
          ? answer(200, { done: Object.fromEntries(Object.entries(left).filter(([, row]) => row.done).map(([key, row]) => [key, row.done])) }) : answer(403, {});
        const row = left[computer];
        return row?.sign === sign && row.note ? answer(200, { ...row.by, removal: row.note }) : answer(403, {});
      }
      if (lease?.roster && !member) return answer(403, {});
      const takeoverAt = () => Math.max(graceUntil, (lease?.expires ?? 0) + (alwaysOn ? 0 : lasts));
      if (!lease && action === "claim" && bootstrap ||
          lease && action === "claim" && term === lease.term && at >= takeoverAt()) {
        lease = { holder: computer, sign, term: (lease?.term ?? 0) + 1, starts: at, expires: at + lasts, high: Math.max(high, lease?.high ?? 0), roster, removed: gone };
      } else if (action === "renew" && lease?.holder === computer && term === lease.term && roster?.[computer] === sign &&
          (at < lease.expires || at < graceUntil)) {
        lease = { ...lease, expires: Math.max(at, lease.starts) + lasts, high: Math.max(high, lease.high), roster, removed: gone };
      } else if (action === "transfer" && lease?.holder === computer && term === lease.term && target !== computer && roster?.[target] &&
          at >= lease.starts && at < lease.expires) {
        // The departing holder may still have a cached grant, so the new one starts when it ends.
        const starts = transferStartsNow ? at : lease.expires;
        lease = { holder: target, sign: roster[target], term: lease.term + 1, starts, expires: starts + lasts, high: Math.max(high, lease.high), roster, removed: gone };
      }
      if (lease) leases.set(setup, lease);
      response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(lease
        ? { lease: { holder: lease.holder, sign: lease.sign, term: lease.term, expires: lease.expires, high: lease.high },
          remaining: Math.max(0, lease.expires - at), startsIn: Math.max(0, lease.starts - at), takeoverIn: Math.max(0, takeoverAt() - at), relayHost: true,
          ...(lease.holder === computer && Object.values(left).some(row => row.done) ? { done: true } : {}) }
        : { lease: null }));
    },
  };
}


// A fixture which starts after enrollment already has the relay's reserved number range.
export function recordRelayLease(run, setup, { high = 500, floor = 0, relay } = {}) {
  const now = { wall: Date.now(), uptime: os.uptime() * 1000 };
  fs.writeFileSync(path.join(run, "setup-relay-lease.json"), JSON.stringify({
    setup: setup.id, holder: setup.primary, sign: setup.sign, term: relay?.term ?? 1,
    expires: relay?.expires ?? now.wall + 60_000, high, numberFloor: floor, relayHost: false,
    since: now, validAfter: now, duration: 60_000,
  }));
}
