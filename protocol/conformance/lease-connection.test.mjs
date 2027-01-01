// Who is the main computer while its lease rides on its connection: with the relay's own code, through a
// crash of the relay, a computer cut off and one that sleeps. Never two at once, and none for no longer
// than the lease's rules say. Real minutes, as the relay's are: about seven each. `npm ci` in `relay/` first.
// With an earlier relay (`KUVO_CONFORMANCE_EARLIER_RELAY`: its `relay/`, with `npm ci` done) or an earlier
// box (`KUVO_CONFORMANCE_EARLIER_BOX`: its kuvo-box), the same again with those.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { boxBinary, readJSON, relayAddress, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";

const now = fileURLToPath(new URL("../../relay", import.meta.url));
const { KUVO_CONFORMANCE_EARLIER_RELAY: earlierRelay, KUVO_CONFORMANCE_EARLIER_BOX: earlierBox } = process.env;
const skip = !fs.existsSync(path.join(now, "node_modules")) && "npm ci in relay/ first";
// Whether that relay's code renews a lease on the connection: the ones before hear a signed request for it.
const carries = source => fs.readFileSync(path.join(source, "src/relay.ts"), "utf8").includes("renewed");
const options = { timeout: 900000, skip };

/** `earlier`: the computers on the earlier box. */
async function setUp(t, { source = now, earlier = [] } = {}) {
  const { computer, relay } = await bench(t, { relay: data => realRelay({ data, source }) });
  const boxes = {};
  for (const name of ["Studio", "Lab"]) {
    const box = await computer(name, earlier.includes(name) ? boxBinary(earlierBox) : undefined);
    write(path.join(box.home, "setup-takeover.json"), JSON.stringify({ alwaysOn: true }));
    if (name === "Lab") {
      const code = await boxes.Studio.ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
      assert.equal(code.status, 201, code.text);
      const joined = await box.join(code.json.code);
      assert.equal(joined.code, 0, joined.log);
    }
    const run = box.start(), ask = box.connect(await run.ready());
    boxes[name] = { box, run, ask, key: (await ask("GET", "kuvo/setup")).json.you.key, rides: !earlier.includes(name) };
    boxes[name].address = relayAddress(Buffer.from(readJSON(path.join(box.home, "run/link.json")).secret, "base64url"));
  }
  const { Studio, Lab } = boxes, setup = (await Studio.ask("GET", "kuvo/setup")).json.setup;
  const place = one => readJSON(path.join(one.box.home, "run/link.json")).setup;
  // What a computer itself goes by: who holds the lease, since when and for how long.
  const believes = one => { const lease = readJSON(path.join(one.box.home, "run/setup-relay-lease.json")); return { ...lease, ends: lease.since.wall + lease.duration }; };
  const leads = one => place(one).role === "primary" && believes(one).holder === one.key;
  const heard = (one, from) => relay.heard.filter(row => row.up && row.at >= from
    && (row.who === one.address.toString("base64url") && row.what === "lease" || row.who === one.key && row.what.startsWith("/setup-lease")));
  const said = (one, from) => heard(one, from).map(row => row.what);
  const again = {
    relay, setup, Studio, Lab, place, believes, leads, said, source,
    /** It renews its lease and hears so, as it does with this relay: on its connection, or with a signed request
     * and nothing else. */
    async renews(one) {
      const from = Date.now(), rides = one.rides && carries(again.source), how = rides ? "lease" : "/setup-lease renew";
      await until(() => said(one, from).includes(how), `Never renewed with ${how}: ${said(one, from)}`, 100000, 250);
      if (!rides) assert.ok(!said(one, from).includes("lease"));
      // (One stopped before the answer has a lease that goes on for a renewal longer than it knows.)
      const { at } = heard(one, from).find(row => row.what === how);
      await until(() => believes(one).since.wall > at - 2000, "It never heard that it renewed.", 5000, 20);
    },
    async restart(ms, signal, version = again.source) { again.source = version; await relay.restart(ms, signal, version); again.restarted = Date.now(); },
    /** (Nobody may take over for two minutes after the relay's start.) */
    grace: () => delay(Math.max(0, again.restarted + 125000 - Date.now())),
    // The app's own word: it may save for the whole setup.
    saves: async (one, name = `Night Owl ${Date.now()}`) => (await one.ask("POST", "kuvo/personalities", { name, description: "Quiet." }, {}, 30000)).status,
    /** `next` leads in `term`, once `last` no longer counts itself as main, and soon after. */
    async takesOver(next, last, term) {
      await until(() => leads(next), "Nobody took over.", 100000, 250);
      const before = believes(last), after = believes(next);
      assert.equal(before.holder, last.key);
      assert.equal(after.term, term);
      const gap = after.since.wall - before.ends;
      t.diagnostic(`term ${term}: ${gap} ms after the one before ended`);
      assert.ok(gap >= 0, `two were main for ${-gap} ms`);
      assert.ok(gap < 10000, `nobody was main for ${gap} ms`);
    },
    follows: (one, main) => until(() => place(one).primary === main.key && !leads(one) && leads(main), "It never followed the new main.", 120000, 250),
  };
  again.restarted = Date.now();
  await again.renews(Studio);
  assert.equal(relay.lease(setup).term, 1);
  assert.equal(await again.saves(Studio), 200);
  return again;
}

/** The relay crashes and is back: Studio asks once, stays the main computer and goes on as before. */
async function crash({ Studio, Lab, said, leads, place, renews, restart }) {
  const from = Date.now();
  await restart(3000, "SIGKILL");
  await renews(Studio);
  assert.equal(said(Studio, from)[0], "/setup-lease renew");
  if (Studio.rides) assert.ok(said(Studio, from).filter(what => what === "/setup-lease renew").length <= 2, `${said(Studio, from)}`);
  assert.equal(place(Studio).epoch, 1);
  assert.ok(leads(Studio) && !leads(Lab));
}

/** Studio is cut off, Lab leads, and Studio is back with what it had. */
async function cutOff({ relay, setup, Studio, Lab, renews, grace, saves, takesOver, follows }) {
  await grace();
  await renews(Studio);
  const pass = relay.heard.findLast(row => row.pass && row.who === Studio.address.toString("base64url"))?.pass;
  const back = relay.disconnect(Studio.address, Buffer.from(Studio.key, "base64url"));
  await takesOver(Lab, Studio, 2);
  assert.notEqual(await saves(Studio), 200, "Studio saved for the setup without being its main computer");
  await renews(Lab);
  back();
  if (pass) {
    // On its new connection, the pass it had while it was the main computer.
    const old = Buffer.alloc(25), from = Date.now();
    old[0] = 8; pass.copy(old, 1); old.writeBigUInt64BE(BigInt(from), 17);
    // (After this long, its next try is up to 78 seconds away.)
    await until(() => relay.say(Studio.address, old), "Studio never came back.", 90000, 20);
    await until(() => relay.heard.some(row => !row.up && row.at >= from && row.who === Studio.address.toString("base64url") && row.renewed === false), "The old pass wasn't refused.", 5000, 20);
    assert.ok(!relay.heard.some(row => row.at >= from && row.who === Studio.address.toString("base64url") && row.renewed));
    assert.equal(relay.lease(setup).holder, Lab.key);
  }
  await follows(Studio, Lab);
}

/** Lab sleeps through its lease with a save under way: Studio leads. Awake again, Lab does nothing as the main computer. */
async function sleeps({ relay, setup, Studio, Lab, renews, saves, takesOver, follows }) {
  await renews(Lab);
  Lab.run.child.kill("SIGSTOP");
  const name = `Early Bird ${Date.now()}`;
  let asked;
  try {
    asked = saves(Lab, name).catch(() => 0);
    await takesOver(Studio, Lab, 3);
  } finally { Lab.run.child.kill("SIGCONT"); }
  const saved = await asked === 200;
  await follows(Lab, Studio);
  // Saved only if Studio did it.
  const has = async one => (await one.ask("GET", "kuvo/personalities")).json.personalities.some(row => row.name === name);
  assert.equal(await has(Studio), saved);
  await until(async () => await has(Lab) === saved, "Lab kept something the main computer doesn't have.", 20000, 250);
  await renews(Studio);
  assert.equal(relay.lease(setup).holder, Studio.key);
  assert.equal(relay.lease(setup).term, 3);
  assert.equal(await saves(Studio), 200);
}

test("one main computer at a time, while its lease rides on its connection", options, async t => {
  const its = await setUp(t);
  await crash(its);
  await cutOff(its);
  await sleeps(its);
});

test("the same with an earlier relay, and through its update and back", { ...options, skip: skip || !earlierRelay && "KUVO_CONFORMANCE_EARLIER_RELAY isn't set" }, async t => {
  const its = await setUp(t, { source: earlierRelay });
  await crash(its);
  await cutOff(its);
  const { Lab, relay, renews, restart } = its;
  // Updated, then the earlier one again: Lab goes on either way, by requests where it must.
  const updated = Date.now();
  for (const version of [now, earlierRelay]) {
    await restart(2000, "SIGTERM", version);
    await renews(Lab);
    await renews(Lab);
    assert.equal(relay.lease(its.setup).term, 2);
    assert.ok(its.leads(Lab) && !its.leads(its.Studio));
  }
  // One that doesn't know it closes on it: it never heard a renewal on a connection.
  if (!carries(earlierRelay)) assert.deepEqual(relay.heard.filter(row => row.pass && !(row.at >= updated && row.at < its.restarted)), []);
});

for (const [who, earlier] of [["both computers", ["Studio", "Lab"]], ["the main computer", ["Studio"]], ["the other computer", ["Lab"]]])
  test(`the same with an earlier version on ${who}`, { ...options, skip: skip || !earlierBox && "KUVO_CONFORMANCE_EARLIER_BOX isn't set" }, async t => {
    const its = await setUp(t, { earlier });
    await crash(its);
    await cutOff(its);
    await sleeps(its);
  });
