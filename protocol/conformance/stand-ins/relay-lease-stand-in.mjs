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
  const remembered = new Map();
  let counts = true;
  let restored;
  let offset = 0;
  const now = () => Date.now() + offset;
  let graceUntil = now() + 120_000;
  const offline = new Set();
  // Actions nobody gets an answer to.
  const unheard = new Set();
  const calls = [];
  let wakes = 0, acceptWakes = false;
  const wakeTimes = [], held = new Map(), holdReceipts = [];
  let holds = 0, starts = 0, wakeRequests = 0, receiptRequests = 0, dropAck = false;
  let receipts = true;
  const acks = [];
  const waking = new Map();
  function broker({ setup, recipient }) {
    const key = setup + ":" + recipient;
    const prior = waking.get(key);
    if (prior?.until > now()) return prior.wake;
    wakes++;
    if (acceptWakes) starts++;
    wakeTimes.push(Date.now());
    const wake = acceptWakes ? "accepted" : "refused";
    waking.set(key, { until: now() + 10000, wake });
    return wake;
  }
  const removals = new Map();
  let keepsRemovals = true, losesDone = false;
  return {
    calls, unheard,
    // Switch just the lease endpoint to the real relay reading a backup.
    restore(handler) { restored = handler; },
    // 0.8.0 renews the grant but ignores a higher term in the request.
    countPastSavedTerms(enabled) { counts = enabled; remembered.clear(); },
    get wakes() { return wakes; },
    wakeTimes, holdReceipts,
    get starts() { return starts; },
    get wakeRequests() { return wakeRequests; },
    // Jump past the ten-second broker coalescing window without changing the lease clock.
    nextWakeWindow() { waking.clear(); },
    get receiptRequests() { return receiptRequests; },
    expireHolds() { for (const row of held.values()) row.expires = now(); },
    withoutReceipts() { receipts = false; },
    loseFirstAck() { dropAck = true; },
    acks,
    get taken() { return [...held.values()].filter(row => !row.payload).length; },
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
      remembered.delete(setup.id);
      const at = now();
      const lease = { holder: setup.primary, sign: setup.sign, term: 1, starts: at, expires: at + lasts, high, roster };
      leases.set(setup.id, lease);
      return lease;
    },
    // A running member waits for the grant it saw locally. When the same time
    // passes there, its setup clock wakes it to check the relay again.
    advance(ms, computers = []) {
      offset += ms;
      for (const { home } of computers) {
        fs.writeFileSync(path.join(home, "run/test-setup-clock.json"), JSON.stringify({ offset }));
      }
    },
    restart() { waking.clear(); graceUntil = now() + 120_000; },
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
        for (const [key, row] of held) if (row.expires <= now()) held.delete(key);
        const key = sender => [call.setup, sender, call.id].join(":");
        if (call.action === "hold") {
          holds++;
          const prior = held.get(key(call.computer));
          if (prior && prior.recipient !== call.recipient) return response.writeHead(409).end();
          // A refusal still leaves the payload in custody. Duplicate holds never ask again.
          if (!prior) {
            const batch = [...held.values()].filter(row => row.setup === call.setup && row.sender === call.computer
              && row.recipient === call.recipient && row.payload);
            const expires = Math.min(now() + 300000, ...batch.map(row => row.expires));
            const wake = call.wake === false ? "unavailable" : broker(call);
            held.set(key(call.computer), { ...call, sender: call.computer, expires, wake });
          }
          const { expires, wake } = held.get(key(call.computer));
          holdReceipts.push({ key: key(call.computer), expires, duplicate: !!prior });
          return response.writeHead(prior ? 200 : 201).end(JSON.stringify({ held: true, expires, ...(receipts && { wake }) }));
        }
        if (call.action === "take") {
          const messages = [...held.values()].filter(m => m.setup === call.setup && m.recipient === call.computer && m.payload)
            .map(({ sender, id, payload, expires }) => ({ sender, id, payload, expires }));
          if ("head" in call) {
            messages.splice(1);
            const m = messages[0];
            if (m && m.sender === call.head?.sender && m.id === call.head.id && m.expires === call.head.expires) delete m.payload;
          }
          return answer({ messages });
        }
        if (call.action === "receipt") {
          receiptRequests++;
          if (!receipts) return response.writeHead(400).end("{}");
          const row = held.get(key(call.computer));
          if (row?.recipient !== call.recipient) return answer({ state: "missing" });
          if (row.payload) return answer({ state: "held", expires: row.expires });
          return answer({ state: "taken", receipt: row.receipt });
        }
        if (call.action === "ack") {
          acks.push(call.receipt);
          if (dropAck) {
            dropAck = false;
            return response.destroy();
          }
          const row = held.get(key(call.sender));
          if (row?.recipient === call.computer && row.payload) {
            if (receipts && call.receipt) {
              const bytes = Buffer.from(call.receipt, "base64url");
              if (bytes.length < 53 || bytes.length > 4096 || bytes[0] !== 5 || bytes.readUInt32BE(1) !== 0)
                return response.writeHead(400).end();
              row.receipt = call.receipt;
              row.expires = now() + 86400000;
            }
            delete row.payload;
          }
          return answer({ acknowledged: true });
        }
        if (call.action === "wake") {
          wakeRequests++;
          if (broker(call) === "accepted") return response.writeHead(202).end(JSON.stringify({ accepted: true }));
          return response.writeHead(503).end();
        }
        return response.writeHead(404).end();
      }
      if (request.url !== "/setup-lease") return response.writeHead(404).end();
      if (restored) return restored(request, response);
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
      const { setup, action, computer, sign, term, termFloor, high, roster: listed, removed, alwaysOn, bootstrap, target, targetSign, operation, note } = JSON.parse(Buffer.from(data, "base64url"));
      const call = { action, computer, term, bytes: body.length, ...(termFloor && { termFloor }), ...(removed && { removed }) };
      calls.push(call);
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
      const past = remembered.get(setup);
      if (counts && action === "renew" && member && lease.holder !== computer && term > lease.term && term > (past?.term ?? 0)) {
        remembered.set(setup, { computer, sign, term });
      }
      const takeoverAt = () => Math.max(graceUntil, (lease?.expires ?? 0) + (alwaysOn ? 0 : lasts));
      if (!lease && action === "claim" && bootstrap ||
          lease && action === "claim" && term === lease.term && at >= takeoverAt()) {
        // A non-bootstrap claim carries no roster. Like the relay it inherits
        // the previous grant's membership, including permanent removals.
        lease = { holder: computer, sign, term: (lease?.term ?? 0) + 1, starts: at, expires: at + lasts, high: Math.max(high, lease?.high ?? 0), roster: lease?.roster ?? roster, removed: gone };
      } else if (action === "renew" && lease?.holder === computer && term === lease.term && roster?.[computer] === sign &&
          (at < lease.expires || at < graceUntil)) {
        const floor = counts && Number.isSafeInteger(termFloor) && termFloor < Number.MAX_SAFE_INTEGER ? termFloor : 0;
        const next = Math.max(term, floor, past && lease.roster[past.computer] === past.sign &&
          roster[past.computer] === past.sign ? past.term + 1 : 0);
        remembered.delete(setup);
        if (next > term) call.raisedTo = next;
        lease = { ...lease, term: next, expires: Math.max(at, lease.starts) + lasts, high: Math.max(high, lease.high), roster, removed: gone };
      } else if (action === "transfer" && lease?.holder === computer && term === lease.term && target !== computer && roster?.[target] &&
          at >= lease.starts && at < lease.expires) {
        // The departing holder may still have a cached grant, so the new one starts when it ends.
        const starts = transferStartsNow ? at : lease.expires;
        lease = { holder: target, sign: roster[target], term: lease.term + 1, starts, expires: starts + lasts, high: Math.max(high, lease.high), roster, removed: gone };
      }
      if (lease) leases.set(setup, lease);
      const reply = JSON.stringify(lease
        ? { lease: { holder: lease.holder, sign: lease.sign, term: lease.term, expires: lease.expires, high: lease.high },
          remaining: Math.max(0, lease.expires - at), startsIn: Math.max(0, lease.starts - at), takeoverIn: Math.max(0, takeoverAt() - at), relayHost: true,
          ...(call.raisedTo ? { raised: true } : {}),
          ...(lease.holder === computer && Object.values(left).some(row => row.done) ? { done: true } : {}) }
        : { lease: null });
      call.replyBytes = Buffer.byteLength(reply);
      response.writeHead(200, { "content-type": "application/json" }).end(reply);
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
