// Changing the main computer (`kuvo/setup/handover`): what the handover sheet reads when it can't.
// Real residents on the in-memory relay; one member stays stopped so a handover to it waits.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import path from "node:path";
import { test } from "node:test";
import { readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { recordRelayLease } from "./stand-ins/relay-lease-stand-in.mjs";

const fromMac = { "x-kuvo-from": "mac" };
const CHANGED = "The main computer changed. Refresh your setup and try again.";

test("the handover sheet reads plain words, never a raw error, when the main computer can't change", {
  timeout: 120000,
}, async t => {
  const { computer, leases, relay } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const workshop = await computer("Workshop");
  const primary = studio.connect(await studio.start().ready());
  const accepted = (await primary("GET", "kuvo/setup")).json;
  for (const member of [lab, workshop]) {
    const offer = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
    assert.equal(offer.status, 201, offer.text);
    await until(() => leases.leaseFor(accepted.setup), "Studio did not obtain the relay lease.");
    const joined = await member.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  const boxes = readJSON(path.join(studio.home, "run", "link.json")).shared.membershipAndAccess.value.boxes;
  const key = name => boxes.find(peer => peer.name === name).key;
  const other = workshop.connect(await workshop.start().ready());
  const { epoch } = (await primary("GET", "kuvo/setup")).json;
  await until(async () => (await other("GET", "kuvo/setup")).json?.epoch === epoch,
    "Workshop did not follow the setup.", 20000);

  // Who can be made main, the same from the main and from a member: one that's reached, never the
  // main itself.
  for (const [name, ask] of [["Studio", primary], ["Workshop", other]]) {
    let rows;
    await until(async () => (rows = (await ask("GET", "kuvo/computers")).json?.computers)
      ?.find(row => row.key === key("Workshop"))?.makeMain, () => `${name} never offered Workshop: ${JSON.stringify(rows)}`, 20000);
    assert.equal(rows.find(row => row.key === key("Workshop")).makeMain.label, "Make Main");
    assert.equal(rows.find(row => row.key === key("Studio")).makeMain, undefined);
  }

  // A sheet opened before the main changed, asked of the main and of a member.
  for (const [ask, next] of [[primary, key("Workshop")], [other, key("Lab")]]) {
    const stale = await ask("POST", "kuvo/setup/handover", { primary: next, epoch: epoch + 7 }, fromMac);
    assert.equal(stale.status, 409, stale.text);
    assert.equal(stale.json.message, CHANGED);
  }

  // Lab is stopped, so the main waits for it; a second handover asked through Workshop meanwhile
  // is refused by the main in words, not as its raw error.
  // (Under way once the main has written to Lab.)
  const labAddress = Buffer.from(boxes.find(peer => peer.name === "Lab").address, "base64url");
  let written = false;
  const stopWatching = relay.intercept(null, labAddress, () => { written = true; return false; });
  const waiting = primary("POST", "kuvo/setup/handover", { primary: key("Lab"), epoch }, fromMac, 40000);
  await until(() => written, "The main never wrote to Lab to hand over.");
  stopWatching();
  const second = await other("POST", "kuvo/setup/handover", { primary: key("Lab"), epoch }, fromMac, 40000);
  assert.equal(second.status, 409, second.text);
  assert.equal(second.json.message, "Your main computer is already changing. Try again in a moment.");
  const first = await waiting;
  assert.equal(first.status, 503, first.text);
  assert.equal(first.json.message, "Lab didn't answer in time. Look again in a moment.");
});

test("a handover or welcome with a body that doesn't say what it needs is refused in its own words", {
  timeout: 30000,
}, async t => {
  const { computer } = await bench(t);
  const studio = await computer("Studio");
  const ask = studio.connect(await studio.start().ready());
  for (const body of ["not json", {}, { primary: 5 }]) {
    const handover = await ask("POST", "kuvo/setup/handover", body, fromMac);
    assert.equal(handover.status, 400, handover.text);
    assert.equal(handover.json.message, "Choose a computer by its key as the main computer.");
  }
  for (const body of ["not json", {}, { welcomed: "yes" }]) {
    const welcomed = await ask("POST", "kuvo/setup/welcomed", body, fromMac);
    assert.equal(welcomed.status, 400, welcomed.text);
    assert.equal(welcomed.json.message, "Say whether the first run is done, as welcomed (true or false).");
  }
});

test("a member cannot ask to change the main computer without the relay", {
  timeout: 30000,
}, async t => {
  const { computer, relay } = await bench(t);
  const lab = await computer("Lab");
  const { member } = seedPeerSetup(lab.home, relay.url, 2);
  await relay.close();
  const ask = lab.connect(await lab.start().ready());
  const refused = await ask("POST", "kuvo/setup/handover", { primary: member.key, epoch: 1 }, fromMac);
  assert.equal(refused.status, 503, refused.text);
  assert.equal(refused.json.message, "This computer isn't connected to your other computers now. Try again in a moment.");
});

test("a chosen computer confirming with a changed signing key is refused at once", {
  timeout: 30000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  // The main knows Lab's replacement signing key, while Lab still follows its old membership.
  const { member } = seedPeerSetup(studio.home, relay.url, 1, 2, undefined, {}, membership => {
    membership.boxes[1].sign = Buffer.alloc(32, 7).toString("base64url");
  });
  seedPeerSetup(lab.home, relay.url, 2);
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  await until(() => leases.leaseFor(setup), "Studio did not obtain the relay lease.");
  await lab.start().ready();
  await until(async () => (await primary("GET", "kuvo/computers")).json.computers
    .find(row => row.key === member.key)?.reach === "connected", "Studio did not hear from Lab.");
  const refused = await primary("POST", "kuvo/setup/handover", { primary: member.key, epoch: 1 }, fromMac, 10000);
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, "The chosen computer's signing key changed. Refresh your setup and try again.");
  assert.equal(leases.leaseFor(setup).holder, (await primary("GET", "kuvo/setup")).json.you.key);
});

// Lab's signed epoch 2 comes from a future release. Studio was away at epoch 1.
// Both real residents run the reader under test, including on restart.
test("an unfamiliar setup operation survives catching up, restarting and becoming main", {
  timeout: 180000,
}, async t => {
  const { computer, relay, leases } = await bench(t, { handover: true, presenceEvents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  seedPeerSetup(studio.home, relay.url);
  const { main, member, save, signHere } = seedPeerSetup(lab.home, relay.url, 2);
  const link = box => readJSON(path.join(box.home, "run/link.json"));
  const future = link(lab);
  const id = future.setup.id;
  const setup = { id, epoch: 2, primary: member.key };
  Object.assign(future.setup, setup, { sign: member.sign, role: "primary" });
  const operation = "A".repeat(22), later = "B".repeat(22);
  const entry = { sequence: 1, value: { data: ["one", null, 3] }, extra: { future: true }, offlineEdits: null };
  const result = { kind: "setupFuture", epoch: 1, sequence: 1, baseRevision: 0, proposal: "p",
    status: "committed", extra: [false, 4], offlineEdit: null };
  future.shared.setupFuture = entry;
  const pending = "C".repeat(22);
  const futureStatus = { ...result, kind: "membershipAndAccess", status: "pendingReview" };
  const page = { archive: true, id, outcomes: { [operation]: result, [pending]: futureStatus } };
  const archive = signHere("setup-checkpoint", page);
  const reference = createHash("sha256").update("outcomes\0").update(JSON.stringify(page)).digest("base64url");
  const manifest = signHere("setup-checkpoint", { id, shared: future.shared, archives: [reference] }, 2);
  const checkpoint = createHash("sha256").update(manifest.d).digest("base64url");
  const file = hash => "run/setup-checkpoints/" + hash + ".json";
  save(file(reference), archive);
  save(file(checkpoint), manifest);
  future.leadership[2] = signHere("leadership", { setup, previous: main.key, relayTerm: 2, checkpoint }, 2);
  // A second kind added after the checkpoint can arrive only by ordinary replication.
  const newer = { ...result, kind: "setupLater", epoch: 2 };
  future.shared.setupLater = entry;
  future.sharedOutcomes = { ...page.outcomes, [later]: newer };
  save("run/link.json", future);
  const lease = leases.seed(future.setup, { [main.key]: main.sign, [member.key]: member.sign }, 500);
  lease.term = 2;
  recordRelayLease(path.join(lab.home, "run"), future.setup, { relay: lease });

  const clock = (box, offset) => write(path.join(box.home, "run/test-setup-clock.json"), JSON.stringify({ offset }));
  for (const box of [lab, studio]) clock(box, 0);
  save("setup-takeover.json", { alwaysOn: true });
  const onLab = lab.connect(await lab.start().ready());
  let resident = studio.start();
  await resident.ready();
  const follows = (box, key, epoch) => {
    const state = link(box).setup;
    return state.primary === key && state.epoch === epoch;
  };
  await until(() => follows(studio, member.key, 2), "Studio missed Lab's checkpoint.", 30000);
  const saved = hash => readJSON(path.join(studio.home, file(hash)));
  assert.deepEqual(saved(reference), archive);
  assert.deepEqual(saved(checkpoint), manifest);
  await until(() => link(studio).sharedOutcomes[later], "Studio missed the later replica.", 30000);
  const route = "kuvo/settings/instructions";
  const at = (await onLab("GET", route)).json.groups[0].rows[0];
  const change = await onLab("PATCH", route, { row: at.id, was: at.revision, value: "Keep the tests." });
  assert.equal(change.status, 200, change.text);
  await until(() => link(studio).shared.setupInstructions?.value.text === "Keep the tests.",
    "Studio missed the instructions after the handover.", 30000);
  await resident.stop();
  resident = studio.start();
  const onStudio = studio.connect(await resident.ready());
  assert.equal((await onStudio("GET", route)).json.groups[0].rows[0].value, "Keep the tests.");
  assert.deepEqual(link(studio).shared.setupFuture, entry);
  assert.deepEqual(link(studio).shared.setupLater, entry);
  assert.deepEqual(link(studio).sharedOutcomes[operation], result);
  assert.deepEqual(link(studio).sharedOutcomes[later], newer);

  const moved = await onLab("POST", "kuvo/setup/handover", { primary: main.key, epoch: 2 }, fromMac, 30000);
  assert.equal(moved.status, 202, moved.text);
  await until(() => follows(studio, main.key, 3) && follows(lab, main.key, 3), "The computers disagree on epoch 3.", 30000);
  assert.equal(leases.leaseFor(id).holder, main.key);
  assert.deepEqual([link(studio).setup.role, link(lab).setup.role], ["primary", "member"]);
  // Inspect the new signed documents accepted by Lab, independently of its own saved history.
  const body = envelope => JSON.parse(Buffer.from(envelope.d, "base64url")).body;
  const accepted = hash => body(readJSON(path.join(lab.home, file(hash))));
  const next = accepted(body(link(lab).leadership[3]).checkpoint);
  assert.deepEqual(next.shared.setupFuture, entry);
  assert.deepEqual(next.shared.setupLater, entry);
  const outcomes = Object.assign({}, ...next.archives.map(hash => accepted(hash).outcomes));
  assert.deepEqual(outcomes[operation], result);
  assert.deepEqual(outcomes[pending], futureStatus);
  assert.deepEqual(outcomes[later], newer);

  // An unplanned takeover must advance from the same epoch on both sides.
  await resident.stop();
  leases.advance(125000);
  for (const box of [lab, studio]) clock(box, 125000);
  await until(() => follows(lab, member.key, 4), "Lab did not take over after expiry.", 40000);
  await studio.start().ready();
  await until(() => follows(studio, member.key, 4), "Studio missed the takeover.", 30000);
  assert.equal(leases.leaseFor(id).holder, member.key);
  assert.deepEqual([link(studio).setup.role, link(lab).setup.role], ["member", "primary"]);
  assert.deepEqual(link(studio).sharedOutcomes[later], newer);
  assert.deepEqual(link(studio).shared.setupLater, entry);
});

test("a member forwards an unfamiliar setup value with Chief and notices while the main is away", {
  timeout: 45000,
}, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio"), lab = await computer("Lab"), desk = await computer("Desk");
  const { signHere } = seedPeerSetup(studio.home, relay.url, 1, 3);
  const { main, save } = seedPeerSetup(lab.home, relay.url, 2, 3);
  seedPeerSetup(desk.home, relay.url, 3, 3);
  const link = box => readJSON(path.join(box.home, "run/link.json"));
  const cached = link(lab);
  Object.assign(cached.shared, {
    setupPrimaryBotReports: { sequence: 1, value: { [main.key]: { welcomed: false } } },
    setupUsageNotices: { sequence: 1, value: { units: {} } },
    setupFuture: { value: { text: "Kept" }, data: [null, 1] },
    setupInstructions: { sequence: 1, value: { text: "From Studio" } },
  });
  cached.setupReplica = signHere("setup-shared", { id: cached.setup.id, epoch: 1, replica: cached.shared });
  save("run/link.json", cached);
  await lab.start().ready();
  await desk.start().ready();
  await until(() => link(desk).shared.setupInstructions?.value.text === "From Studio",
    "Desk never received Studio's instructions from Lab.", 30000);
  assert.deepEqual(link(desk).setupReplica, cached.setupReplica);
  assert.deepEqual(link(desk).shared.setupFuture, cached.shared.setupFuture);
});

// Lab was off as two computers were added and led in turn. It has only ever heard of Studio.
test("a computer that was off follows a main added since, by what the mains it knew signed", {
  timeout: 240_000,
}, async t => {
  const { computer, leases } = await bench(t, { handover: true });
  const [studio, lab, attic, spare] = [await computer("Studio"), await computer("Lab"), await computer("Attic"), await computer("Spare")];
  const setup = box => readJSON(path.join(box.home, "run/link.json")).setup;
  const running = { studio: studio.start() };
  let main = studio.connect(await running.studio.ready());
  const id = (await main("GET", "kuvo/setup")).json.setup;
  const adds = async (box, start = true) => {
    let offer;
    await until(async () => (offer = await main("POST", "kuvo/computers/add/code", {}, fromMac)).status === 201, () => offer.text, 60_000, 500);
    await until(() => leases.leaseFor(id), "Studio never held the lease");
    const joined = await box.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
    return start ? box.start() : undefined;
  };
  await adds(lab, false);
  const leads = async (box, process, epoch) => {
    const ask = box.connect(await process.ready());
    const { key } = (await ask("GET", "kuvo/setup")).json.you;
    let sent;
    await until(async () => (sent = await main("POST", "kuvo/setup/handover", { primary: key, epoch: epoch - 1 }, fromMac, 30_000)).status === 202, () => sent.text, 90_000, 1000);
    await until(() => setup(box).primary === key && setup(box).epoch === epoch, "it never led", 60_000, 250);
    main = ask;
    return key;
  };
  running.attic = await adds(attic);
  await leads(attic, running.attic, 2);
  running.spare = await adds(spare);
  const last = await leads(spare, running.spare, 3);
  await until(() => setup(studio).epoch === 3, "Studio never heard of the last main", 60_000, 250);
  const before = setup(lab);
  assert.equal(before.epoch, 1);
  const back = lab.start();
  await back.ready();
  await until(() => setup(lab).primary === last && setup(lab).epoch === 3, () => `it stayed with ${JSON.stringify(setup(lab))}`, 60_000, 250);
  assert.equal(setup(lab).role, "member");
});

// Spare was added and led on an older version while Lab was off, so nothing says how it came in.
test("a computer follows no main it can't place, doesn't take over with its older values, and goes on with the next main it knows", {
  timeout: 300_000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const [studio, lab, spare] = [await computer("Studio"), await computer("Lab"), await computer("Spare")];
  const link = box => readJSON(path.join(box.home, "run/link.json"));
  const { main, spare: later, rows, save } = seedPeerSetup(studio.home, relay.url, 1, 3);
  const { signHere } = seedPeerSetup(spare.home, relay.url, 3, 3);
  const { member } = seedPeerSetup(lab.home, relay.url, 2, 2);
  const now = link(studio), { id } = now.setup;
  const setup = { id, epoch: 2, primary: later.key };
  const manifest = signHere("setup-checkpoint", { id, shared: now.shared, archives: [] }, 2);
  const checkpoint = createHash("sha256").update(manifest.d).digest("base64url");
  save(`run/setup-checkpoints/${checkpoint}.json`, manifest);
  Object.assign(now.setup, setup, { sign: later.sign, role: "member" });
  now.leadership[2] = signHere("leadership", { setup, previous: main.key, relayTerm: 2, checkpoint }, 2);
  save("run/link.json", now);
  leases.seed({ id, primary: later.key, sign: later.sign }, Object.fromEntries(rows.map(row => [row.key, row.sign])), 1).term = 2;

  const at = box => { const { primary, epoch } = link(box).setup; return [primary, epoch]; };
  let first = studio.start();
  await first.ready();
  const second = lab.start();
  await second.ready();
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  const told = () => relay.delivered.filter(mail => mail.from.equals(from) && mail.to.equals(to) && mail.payload.length > manifest.d.length / 2);
  await until(() => told().length >= 2, "Studio never told it of the later main", 60_000, 250);
  await new Promise(resolve => setTimeout(resolve, 10_000));
  assert.deepEqual(at(lab), [main.key, 1], "it follows a main it can't place");
  await first.stop();
  await second.stop();
  // Everyone else is gone, the lease has long lapsed, and this one starts again.
  leases.advance(400_000);
  await lab.start().ready();
  const asked = leases.calls.length;
  await until(() => leases.calls.slice(asked).filter(call => call.computer === member.key).length >= 3, "it never asked who leads", 150_000, 250);
  assert.deepEqual([at(lab), leases.leaseFor(id).holder], [[main.key, 1], later.key], "it took over with what's older");
  first = studio.start();
  await first.ready();
  for (const box of [studio, lab]) await until(() => at(box)[0] === main.key && at(box)[1] === 3, () => `${at(box)}`, 120_000, 250);
  assert.deepEqual(link(lab).setup.role, "member");
});

/** Four computers of one setup, none started yet: Studio, its main, stays off. */
async function usedInTurn(t) {
  const { computer, relay, leases } = await bench(t);
  const all = [], names = ["Studio", "Lab", "Spare", "Attic"];
  let seeded;
  for (const [n, name] of names.entries()) {
    all.push(await computer(name));
    const row = seedPeerSetup(all[n].home, relay.url, n + 1, names.length);
    seeded ??= row;
  }
  const link = box => readJSON(path.join(box.home, "run/link.json"));
  const { id } = link(all[0]).setup;
  leases.seed({ id, primary: seeded.main.key, sign: seeded.main.sign },
    Object.fromEntries(seeded.rows.map(row => [row.key, row.sign])), 1);
  const [, lab, spare, attic] = all.map((box, n) => ({
    box, key: seeded.rows[n].key,
    link: () => link(box),
    async start() {
      this.process = box.start();
      this.ask = box.connect(await this.process.ready());
    },
    follows(main, epoch) {
      const { setup } = link(box);
      return setup?.primary === main.key && setup.epoch === epoch;
    },
    /** The main has been gone for long: this one takes over from what it knows. */
    async leads(epoch) {
      leases.advance(400_000);
      await this.start();
      await until(() => this.follows(this, epoch), `it never led as ${epoch}`, 120_000, 250);
    },
    async writes(value) {
      const route = "kuvo/settings/instructions";
      const at = (await this.ask("GET", route)).json.groups[0].rows[0];
      const change = await this.ask("PATCH", route, { row: at.id, was: at.revision, value });
      assert.equal(change.status, 200, change.text);
    },
    has(value) {
      return until(() => link(box).shared.setupInstructions?.value.text === value, `“${value}” never came`, 60_000, 250);
    },
    async adds(title) {
      let answer;
      await until(async () => (answer = await this.ask("POST", "kuvo/work-queue/items", { operation: title.replace(/[^a-z]+/gi, "-"), title }, { "x-kuvo-from": "app" })).status === 200,
        () => answer.text, 60_000, 500);
    },
    async lists(...titles) {
      let now;
      await until(async () => {
        now = (await this.ask("GET", "kuvo/work-queue?owner=all")).json?.items?.map(item => item.title).sort();
        return JSON.stringify(now) === JSON.stringify(titles.sort());
      }, () => `it lists ${now}, not ${titles}`, 60_000, 500);
    },
  }));
  return { lab, spare, attic, holder: () => leases.leaseFor(id).holder };
}

// Three laptops used in turn: each takes over from the last one it heard of, so two lead by the
// same number. The relay's later turn counts for everyone.
test("a computer that led alone follows the one that took over by the same number, with what it added, and so does one that followed it", {
  timeout: 420_000,
}, async t => {
  const { lab, spare, attic, holder } = await usedInTurn(t);
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await lab.writes("From Lab, alone.");
  await spare.has("From Lab, alone.");
  await lab.adds("Lab's, alone");
  await spare.lists("Lab's, alone");
  await spare.process.stop();
  await lab.process.stop();

  // Attic was off all along.
  await attic.leads(2);
  await attic.writes("From Attic.");
  await attic.adds("Attic's");

  await lab.start();
  await until(() => lab.follows(attic, 2), "Lab went on leading by itself", 60_000, 250);
  assert.equal(lab.link().setup.role, "member");
  await lab.has("From Attic.");
  await lab.writes("From Lab, with Attic.");
  await attic.has("From Lab, with Attic.");
  // What Lab added while it led is on both.
  for (const each of [attic, lab]) await each.lists("Lab's, alone", "Attic's");
  await lab.adds("Lab's, with Attic");
  for (const each of [attic, lab]) await each.lists("Lab's, alone", "Attic's", "Lab's, with Attic");
  await lab.process.stop();
  await lab.start();
  assert.ok(lab.follows(attic, 2), "it's kept over a restart");

  await spare.start();
  await until(() => spare.follows(attic, 2), "Spare went on following Lab", 60_000, 250);
  await spare.has("From Lab, with Attic.");
  await spare.lists("Lab's, alone", "Attic's", "Lab's, with Attic");
  assert.ok(attic.follows(attic, 2) && holder() === attic.key);
});

// One more turn, and the last to lead has the lower number: it leads on above the ones it missed.
test("the last to take over is followed by one that led by a higher number, and by one that led before it", {
  timeout: 420_000,
}, async t => {
  const { lab, spare, attic, holder } = await usedInTurn(t);
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await spare.process.stop();
  await lab.process.stop();
  await spare.leads(3);
  await spare.adds("Spare's, alone");
  await spare.process.stop();

  await attic.leads(2);
  await attic.adds("Attic's");
  await spare.start();
  await until(() => attic.follows(attic, 4) && spare.follows(attic, 4), "Spare went on leading by itself", 60_000, 250);
  await spare.writes("From Spare, with Attic.");
  await attic.has("From Spare, with Attic.");
  for (const each of [attic, spare]) await each.lists("Spare's, alone", "Attic's");

  await lab.start();
  await until(() => lab.follows(attic, 4), "Lab went on leading by itself", 60_000, 250);
  await lab.lists("Spare's, alone", "Attic's");
  assert.ok(attic.follows(attic, 4) && holder() === attic.key);
});
