// Changing the main computer (`kuvo/setup/handover`): what the handover sheet reads when it can't.
// Real residents on the in-memory relay, or the two local relay versions for rolling updates.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { Readable } from "node:stream";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { realRelay } from "./real-relay.mjs";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { accountStandIn } from "./account-stand-in.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { recordRelayLease } from "./stand-ins/relay-lease-stand-in.mjs";
import { fromMac, pause, usedInTurn } from "./used-in-turn.mjs";
import { saveItems } from "./queue-store.mjs";
import { hasWire, loadWire, mailBetween } from "./paired.mjs";

const CHANGED = "The main computer changed. Refresh your setup and try again.";
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;

function leaseBytes(calls) {
  const counts = new Map();
  for (const call of calls) {
    const name = call.termFloor ? "floor" : call.raisedTo ? "raised" : call.action;
    const pair = `${name} ${call.bytes}/${call.replyBytes ?? 0}`;
    counts.set(pair, (counts.get(pair) ?? 0) + 1);
  }
  return [...counts].map(([pair, n]) => `${n} × ${pair}`).join(", ");
}

for (const scenario of ["deleted", "temporary", "rollback"]) {
  const temporary = scenario === "temporary";
  test(temporary ? "a temporary refusal of a handover wake leaves the sandbox a chance to return"
      : "when the last handover wake is refused after deletion the returning Mac takes a fresh turn with its own data" +
        (scenario === "rollback" ? ", including after going back to the last release" : ""), {
    timeout: 180_000,
    skip: scenario === "rollback" && !previous && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const rental = { id: "sbx_ended" };
    const service = await accountStandIn(t, rental);
    const { computer, relay, leases } = await bench(t);
    const mac = await computer("Mac", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url, KUVO_TEST_RENTAL_BROKER: "1" }));
    const guest = await computer("Sandbox");
    const seed = (box, n) => seedPeerSetup(box.home, relay.url, n, 5, undefined, {}, ({ boxes }) => {
      boxes[4].name = "Office";
    });
    const { main, member, rows } = seed(mac, 1);
    seed(guest, 2);
    const link = box => readSetup(path.join(box.home, "run/link.json"));
    const { id } = link(mac).setup;
    leases.seed({ id, primary: main.key, sign: main.sign }, Object.fromEntries(rows.map(row => [row.key, row.sign])), 1);
    const before = mac.start();
    const ask = mac.connect(await before.ready());
    const call = async (path, body) => {
      const answer = await ask(body ? "POST" : "GET", "kuvo/account/" + path, body, fromMac);
      assert.ok(answer.status < 300, answer.text);
      return answer.json;
    };
    const { challengeId } = await call("signin/start", { email: "person@example.invalid" });
    await call("signin/verify", { challengeId, code: "ABCD1234" });
    const hold = await call("holds", { plan: "starter", billing: "monthly" });
    service.pay(hold.id);
    service.ready(member.key);
    await call("subscriptions");
    await until(async () => (await ask("GET", "kuvo/computers")).json.computers.some(row => row.key === member.key && row.sandbox), "Mac knows the rental");
    const saved = await ask("PATCH", `kuvo/computers/${main.key}`, { name: "My Mac" }, fromMac);
    assert.equal(saved.status, 200, saved.text);
    await before.stop();
    leases.advance(400_000);
    const run = guest.start();
    await run.ready();
    await until(() => link(guest).setup.primary === member.key, "sandbox took over", 60_000);
    const term = leases.leaseFor(id).term;
    const epoch = link(mac).setup.epoch;
    await run.stop();
    rental.holdEnded = true;
    leases.advance(400_000);
    let checked = false;
    const view = { phase: temporary ? "stopping" : "deleted", setupId: id, computerKey: member.key, joined: true };
    rental.answer = (method, url) => {
      if (method === "GET" && url === "/v1/rentals/" + rental.id) {
        if (rental.refused) checked = true;
        return view;
      }
      if (method === "POST" && url === "/v1/rentals/" + rental.id + "/wake") {
        rental.woke = true;
        return { accepted: true };
      }
    };
    if (temporary) {
      // The service gives the same 409 while billing is pending, during export
      // preparation and after the provider has only accepted an erase request.
      for (const state of [{ phase: "stopping" }, { phase: "export" }, { phase: "deleting", revoke: true },
        { phase: "deleted", setupId: "another" }, { phase: "deleted", computerKey: main.key }]) {
        Object.assign(view, { setupId: id, computerKey: member.key, revoke: false }, state);
        rental.refused = checked = false;
        const checking = mac.start();
        await checking.ready();
        await until(() => checked || leases.leaseFor(id).holder !== member.key, "the refusal was never checked", 30_000);
        await checking.stop();
        assert.equal(leases.leaseFor(id).holder, member.key, "the rental still had its disk");
        assert.equal(link(mac).setup.epoch, epoch);
      }
      rental.holdEnded = false;
      view.computerKey = member.key;
      view.phase = "stopped";
      await mac.start().ready();
      await until(() => rental.woke, "the next wake was never tried", 30_000);
      assert.equal(leases.leaseFor(id).holder, member.key);
      return;
    }
    // A release rollback between receiving proof of deletion and the grant
    // must preserve the proof without giving the old version a new power.
    const since = leases.calls.length;
    if (scenario === "rollback") {
      leases.countPastSavedTerms(false);
      leases.unheard.add("claim");
      const waiting = mac.start();
      await waiting.ready();
      await until(() => link(mac).setup.handoverErased, "the proof was never saved", 30_000);
      await waiting.stop();
      const proof = link(mac).setup.handoverErased;
      leases.unheard.delete("claim");
      const earlier = mac.start(boxBinary(previous));
      await earlier.ready();
      await earlier.stop();
      assert.equal(leases.leaseFor(id).holder, member.key);
      assert.deepEqual(link(mac).setup.handoverErased, proof);
    }
    const back = mac.connect(await mac.start().ready());
    await until(() => rental.refused, "the account never refused the wake", 30_000);
    await until(() => leases.leaseFor(id).holder === main.key && link(mac).setup.epoch > epoch,
      "the Mac never reclaimed the expired lease and signed above the absent main", 30_000);
    assert.ok(leases.leaseFor(id).term > term);
    assert.equal(link(mac).setup.epoch, epoch + 1);
    assert.equal(link(mac).setup.handoverErased, undefined);
    const calls = leases.calls.slice(since);
    assert.equal(calls.filter(c => c.action === "claim" && c.replyBytes).length, 1);
    assert.ok(calls.filter(c => c.action === "claim" || c.action === "read").every(c => c.bytes < 512));
    t.diagnostic(`Five, erased rental: ${leaseBytes(calls)}`);
    const current = (await back("GET", "kuvo/setup")).json;
    assert.equal(current.you.role, "primary");
    assert.equal(current.computers.find(row => row.key === main.key).name, "My Mac");
  });
}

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
  const boxes = readSetup(path.join(studio.home, "run", "link.json")).shared.membershipAndAccess.value.boxes;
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
  const link = box => readSetup(path.join(box.home, "run/link.json"));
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
  const link = box => readSetup(path.join(box.home, "run/link.json"));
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
  const setup = box => readSetup(path.join(box.home, "run/link.json")).setup;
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
  const link = box => readSetup(path.join(box.home, "run/link.json"));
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
  // A late decision must not make Lab follow someone it cannot identify.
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
  // A clock correction can put Attic just before the grant it has already seen.
  // Wait for its lease to cover the wall clock again, then require the first write to work.
  await until(() => {
    const lease = readJSON(path.join(attic.box.home, "run/setup-relay-lease.json"));
    const now = Date.now();
    return lease.holder === attic.key && holder() === attic.key
      && now >= lease.validAfter.wall && now >= lease.since.wall && now < lease.since.wall + lease.duration;
  }, "Attic never had a valid lease again", 3000);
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

test("a third computer that takes over keeps what two added to the Work Queue that led by the same number", {
  timeout: 420_000,
}, async t => {
  const { lab, spare, attic, leases } = await usedInTurn(t);
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await lab.adds("Lab's, alone");
  await spare.lists("Lab's, alone");
  await spare.process.stop();
  await lab.process.stop();
  // Attic was off all along, and counts further than Lab did. Lab never comes back.
  await attic.leads(2);
  for (const title of ["Attic's", "Attic's second", "Attic's third"]) await attic.adds(title);
  await attic.process.stop();

  // Spare takes over with Attic there, whose copy it asks for.
  leases.disconnect(attic.key);
  leases.advance(400_000);
  await attic.start();
  await spare.start();
  await until(() => spare.link().setup.primary === spare.key, "Spare never led", 120_000, 250);
  await spare.lists("Lab's, alone", "Attic's", "Attic's second", "Attic's third");
});

test("a computer removed after leading by a higher setup number still leaves on the relay's word", {
  timeout: 240_000,
}, async t => {
  const { id, lab, spare, attic, leases } = await usedInTurn(t);
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await spare.process.stop();
  await lab.process.stop();
  await spare.leads(3);
  await spare.process.stop();
  await attic.leads(2);
  await attic.removes(spare, false);
  await until(() => leases.removals.get(id)?.[spare.key], "the removal never reached the relay", 60_000);
  await spare.start();
  await until(() => spare.link().setup?.id !== id, "Spare never left", 60_000);
  assert.ok(leases.leaseFor(id).removed.includes(spare.key));
  assert.equal(leases.leaseFor(id).holder, attic.key);
});

for (const { kuvo, on } of [{ on: "" }, { kuvo: previous && boxBinary(previous), on: ", which is on an earlier Kuvo" }]) {
  test(`what a main computer removed alone stays removed under the one that took over without hearing of it${on}`, {
    timeout: 420_000, skip: on !== "" && !kuvo && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { studio, lab, spare, attic, relay } = await usedInTurn(t);
    const grant = { key: Buffer.alloc(32, 67).toString("base64url") };
    const list = each => each.link().shared.membershipAndAccess.value;
    const inIt = each => [list(each).boxes.some(box => box.key === studio.key), list(each).devices.phones.some(phone => phone.key === grant.key)];
    await lab.leads(2);
    for (const each of [spare, attic]) await each.start(each === attic ? kuvo : undefined);
    for (const each of [spare, attic]) await until(() => each.follows(lab, 2), "it never followed Lab", 60_000, 250);
    const paired = await lab.ask("POST", "kuvo/devices/pair", { key: grant.key, kind: "desktop", name: "Lost laptop" }, { "x-kuvo-from": "app" });
    assert.equal(paired.status, 200, paired.text);
    grant.pairing = paired.json.pairing;
    for (const each of [spare, attic]) await until(() => inIt(each)[1], "it never heard of the paired laptop", 60_000, 250);
    await attic.process.stop();
    // Attic is off as Lab removes both. Spare hears it.
    const revoked = await lab.ask("POST", "kuvo/phones/remove", { phones: [grant] }, fromMac);
    assert.equal(revoked.status, 200, revoked.text);
    await lab.removes(studio, true);
    const { operation } = list(lab).removals[studio.key];
    for (const each of [lab, spare]) await until(() => !inIt(each).includes(true), "it never heard of the removals", 60_000, 250);
    await lab.process.stop();
    await spare.process.stop();

    await attic.leads(3, kuvo);
    assert.deepEqual(inIt(attic), [true, true]);
    // One that heard is there first, and the one that removed them comes later.
    const from = relay.delivered.length;
    await spare.start();
    await until(() => !inIt(attic).includes(true), () => `Attic still lets them in: ${inIt(attic)}`, 60_000, 250);
    const removal = list(attic).removals[studio.key];
    assert.deepEqual([removal.operation, removal.wipe], [operation, true], "it isn't the same removal");
    assert.ok(list(attic).devices.removed.some(row => row.key === grant.key && row.pairing === grant.pairing));
    await until(() => spare.follows(attic, 3) && !inIt(spare).includes(true) && !spare.link().removalsUntold, "Spare has them back", 60_000, 250);
    const asked = relay.delivered.slice(from).filter(mail => mail.from.equals(spare.address) && mail.to.equals(attic.address));
    t.diagnostic(`Spare to Attic: ${asked.length} messages, ${asked.reduce((all, mail) => all + mail.payload.length, 0)} bytes`);
    await lab.start();
    await until(() => lab.follows(attic, 3) && !inIt(lab).includes(true) && !lab.link().removalsUntold, "Lab has them back", 60_000, 250);
    assert.deepEqual(inIt(attic), [false, false]);
  });

  test(`the one that took over takes what was changed alone where it didn't change the same${on}`, {
    timeout: 420_000, skip: on !== "" && !kuvo && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { studio, lab, spare, attic, relay } = await usedInTurn(t);
    const app = { "x-kuvo-from": "app" };
    const asks = async (each, method, route, body) => {
      const answer = await each.ask(method, route, body, app);
      assert.equal(answer.status, 200, `${route}: ${answer.text}`);
      return answer.json;
    };
    const has = each => {
      const shared = each.link().shared;
      const names = shared.setupNames?.value ?? {};
      return {
        studio: names[studio.key], spare: names[spare.key], text: shared.setupInstructions?.value.text,
        labels: (shared.queueLabels?.value.labels ?? []).map(label => `${label.name} ${label.color}`).sort(),
        stars: (shared.setupStarredModels?.value.starred ?? []).map(star => star.id).sort(),
      };
    };
    await lab.leads(2);
    const { label } = await asks(lab, "POST", "kuvo/work-queue/labels", { add: "Both", color: "sky" });
    const { label: support } = await asks(lab, "POST", "kuvo/work-queue/labels", { add: "Support", color: "sky" });
    await attic.start(kuvo);
    await until(() => attic.follows(lab, 2) && has(attic).labels.length, "Attic never followed Lab", 60_000, 250);
    await attic.process.stop();
    await lab.writes("From Lab, alone.");
    await asks(lab, "PATCH", `kuvo/computers/${studio.key}`, { name: "Lab's Studio" });
    await asks(lab, "PATCH", `kuvo/computers/${spare.key}`, { name: "Lab's Spare" });
    await asks(lab, "POST", "kuvo/work-queue/labels", { add: "Lab's", color: "mint" });
    await asks(lab, "POST", "kuvo/work-queue/labels", { change: label.id, color: "coral" });
    await asks(lab, "POST", "kuvo/work-queue/labels", { add: "Review", color: "sky" });
    await asks(lab, "POST", "kuvo/work-queue/labels", { change: support.id, name: "Docs" });
    for (const id of ["lab-one", "lab-two"]) await asks(lab, "POST", "kuvo/models/starred", { providerID: "openai", id, starred: true });
    await lab.process.stop();

    await attic.leads(3, kuvo);
    await asks(attic, "PATCH", `kuvo/computers/${spare.key}`, { name: "Attic's Spare" });
    await asks(attic, "POST", "kuvo/work-queue/labels", { add: "Attic's", color: "pink" });
    await asks(attic, "POST", "kuvo/work-queue/labels", { add: "docs", color: "lime" });
    const { label: again } = await asks(attic, "POST", "kuvo/work-queue/labels", { add: "Review", color: "mint" });
    await asks(attic, "POST", "kuvo/work-queue/labels", { remove: again.id });
    const from = relay.delivered.length;
    await lab.start();
    const all = { studio: "Lab's Studio", spare: "Attic's Spare", text: "From Lab, alone.", labels: ["Attic's pink", "Both coral", "Lab's mint", "Support sky", "docs lime"], stars: ["lab-one", "lab-two"] };
    for (const each of [attic, lab]) {
      await until(() => JSON.stringify(has(each)) === JSON.stringify(all), () => `it has ${JSON.stringify(has(each))}`, 60_000, 250);
    }
    await until(() => !lab.link().changesUntold, "Lab goes on telling it", 60_000, 250);
    const { rows } = JSON.parse(fs.readFileSync(path.join(lab.box.home, "run/settings-not-taken.json"), "utf8"));
    assert.deepEqual(rows.map(row => [row.kind, row.field, row.value?.name ?? row.value]).sort(), [["queueLabels", again.id, "Review"], ["queueLabels", support.id, "Docs"], ["setupNames", spare.key, "Lab's Spare"]]);
    assert.deepEqual(has(attic), all);
    const told = relay.delivered.slice(from).filter(mail => mail.from.equals(lab.address) && mail.to.equals(attic.address));
    t.diagnostic(`Lab to Attic: ${told.length} messages, ${told.reduce((all, mail) => all + mail.payload.length, 0)} bytes`);
  });
}

const five = ["Studio", "Lab", "Spare", "Attic", "Office"];

for (const [old, late] of [
  ["members"], ["main"], ["all"], ["none"],
  ["none", "absent"], ["main", "wakes first"], ["none", "wakes second"],
]) {
  test("everyone saw the later main before restoring the relay, 0.8.0 on " + old + (late ? ", Lab " + late : ""), {
    timeout: 120_000, skip: old !== "none" && !previous && "Supply the last release's executable.",
  }, async t => {
    const { SetupLeases } = await import("../../relay/src/leases.ts");
    const { id, lab, studio, computers, leases, relay } = await usedInTurn(t, { names: five });
    const members = computers.filter(who => who !== lab);
    const binary = who => old === "all" || old === (who === lab ? "main" : "members") ? boxBinary(previous) : undefined;
    const backup = leases.leaseFor(id);
    const saved = who => readJSON(path.join(who.box.home, "run/setup-relay-lease.json"));
    await lab.leads(2, binary(lab));
    await Promise.all(members.map(who => who.start(binary(who))));
    await until(() => computers.every(who => who.follows(lab, 2) && saved(who)?.term === 2),
      "not everyone saved Lab's grant", 30_000);
    await lab.writes("After the backup");
    await Promise.all(members.map(who => who.has("After the backup")));
    await Promise.all(computers.map(who => who.process.stop()));

    // The old lease and the relay restart grace have both elapsed.
    const root = path.join(studio.box.home, "restored-relay");
    const file = path.join(root, "setup-leases", id + ".json");
    const then = Date.now() - 86_400_000;
    write(file, JSON.stringify({ holder: studio.key, term: 1, roster: backup.roster, high: backup.high,
      starts: then, expires: then + 60_000, lastWrite: then, relayHost: false }));
    let started = false;
    const server = new SetupLeases(root, () => started ? Date.now() : then);
    started = true;
    const traffic = [], reads = new Set(), contenders = new Set();
    const memberArrived = Promise.withResolvers(), labArrived = Promise.withResolvers();
    const decided = Promise.withResolvers();
    t.after(() => decided.resolve());
    leases.restore(async (request, response) => {
      // Keep the signed bytes intact. For the race, let both requests
      // arrive before delivering them to the real relay in either order.
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const bytes = Buffer.concat(chunks);
      const call = JSON.parse(Buffer.from(JSON.parse(bytes).data, "base64url"));
      const competing = late && call.action === "renew" && call.term === 2;
      if (competing) {
        contenders.add(call.computer);
        if (late !== "absent") {
          const main = call.computer === lab.key;
          (main ? labArrived : memberArrived).resolve();
          if (main === (late === "wakes first")) await (main ? memberArrived : labArrived).promise;
          else await decided.promise;
        }
      }
      const end = response.end;
      response.end = function(body) {
        if (call.action === "read") reads.add(call.computer);
        traffic.push([bytes.length, Buffer.byteLength(body)]);
        return end.call(this, body);
      };
      await server.handle(Object.assign(Readable.from([bytes]), { method: request.method }), response, false);
      if (competing) decided.resolve();
    });
    t.after(() => server.close());
    const since = relay.delivered.length;
    await Promise.all(members.map(who => who.start(binary(who))));
    if (late) {
      await until(() => members.every(who => reads.has(who.key)), "not all members checked the relay", 15_000);
      assert.equal(contenders.size, 0, "a member didn't give Lab a head start");
      assert.ok(members.every(who => saved(who).term === 2));
      leases.advance(61_000, members.map(who => who.box));
      if (late !== "absent") {
        await until(() => contenders.size > 0, "no member offered its saved turn", 12_000);
      }
    }
    if (late !== "absent") await lab.start(binary(lab));
    const online = late === "absent" ? members : computers;
    await until(() => readJSON(file).term === 3,
      () => "the whole setup was ahead of the restored relay, which stayed at " + readJSON(file).term, 18_000);
    const winner = online.find(who => who.key === readJSON(file).holder);
    assert.ok(winner);
    assert.equal(winner === lab, !late || late === "wakes first");
    if (late) {
      assert.ok(members.some(who => contenders.has(who.key)));
      assert.equal(contenders.has(lab.key), late !== "absent");
    }
    await until(() => online.every(who => saved(who)?.term === 3 && saved(who)?.holder === winner.key
        && who.follows(winner, winner === lab ? 2 : 3)), "the computers disagreed about who leads", 30_000);
    const bytes = traffic.reduce((sum, [up, down]) => sum + up + down, 0);
    t.diagnostic(`Five, restore HTTP ${bytes} bytes: ` + traffic.map(pair => pair.join("/")).join(", "));
    assert.ok(traffic.every(([sent, received]) => sent < 1200 && received < 300));
    assert.ok(bytes < 24_000, "too many requests before all five saved the grant");
    if (hasWire()) {
      const wire = await loadWire(winner.box.home, winner.box.env);
      const sent = relay.delivered.slice(since);
      const notices = computers.filter(who => who !== winner).flatMap(who => {
        const mail = mailBetween(relay, wire, winner.box, who.box);
        return sent.filter(packet => mail.read(packet)?.setupAuthority?.kind === "lease-changed");
      }).map(packet => packet.payload.length + 17);
      t.diagnostic("Five, restore grant notices: " + notices.join(", "));
      assert.ok(notices.length <= 8 && notices.every(n => n < 320));
    }
    await studio.writes("After recovery");
    await Promise.all(online.map(who => who.has("After recovery")));
    assert.equal(readJSON(file).term, 3);
    assert.equal(readJSON(file).holder, winner.key);
  });
}

// All eight combinations of the relay and two computers, on the same
// saved setup across upgrades and rollback. The published box can run
// as a pre-paired peer in the Mac test sandbox.
const earlierRelay = process.env.KUVO_CONFORMANCE_EARLIER_RELAY;
const currentRelay = fileURLToPath(new URL("../../relay", import.meta.url));
for (const turn of ["first", "second", "last"]) for (const mainFirst of [true, false]) {
  test(`rolling updates with the relay ${turn} and the ${mainFirst ? "main" : "member"} before the other computer`, {
    skip: !(previous && earlierRelay) && "Supply KUVO_CONFORMANCE_PREVIOUS_BOX_BIN and KUVO_CONFORMANCE_EARLIER_RELAY.",
    timeout: 240_000,
  }, async t => {
    const { studio, lab, relay, holder, id } = await usedInTurn(t, {
      names: ["Studio", "Lab"], startRelay: data => realRelay({ data, source: earlierRelay }),
    });
    const earlier = boxBinary(previous);
    await studio.start(earlier);
    await until(() => holder() === studio.key, "no initial grant");
    await lab.start(earlier);
    const both = async words => {
      await lab.writes(words);
      await studio.has(words);
      await lab.has(words);
      assert.equal(holder(), studio.key);
      assert.equal(relay.lease(id).term, 1);
    };
    await both("Before the update");
    const changeRelay = async source => {
      const since = Date.now();
      await relay.restart(250, "SIGTERM", source);
      await until(() => readJSON(path.join(studio.box.home, "run/setup-relay-lease.json")).since.wall >= since,
        "the main never renewed after the relay restarted", 60_000);
    };
    const order = mainFirst ? [studio, lab] : [lab, studio];
    order.splice(["first", "second", "last"].indexOf(turn), 0, relay);
    let last = "Before the update";
    for (const back of [false, true]) {
      for (const [index, next] of (back ? order.toReversed() : order).entries()) {
        if (next === relay) await changeRelay(back ? earlierRelay : currentRelay);
        else {
          await next.process.stop();
          await next.start(back ? earlier : undefined);
          await next.has(last);
        }
        last = (back ? "Going back " : "Updated ") + (index + 1);
        await both(last);
      }
    }
  });
}

test("alone, a computer neither asks for a grant nor sends a setup document", async t => {
  const { studio, leases, relay } = await usedInTurn(t, { names: ["Studio"] });
  await studio.start();
  await studio.writes("Just here");
  await studio.process.stop();
  await studio.start();
  await studio.has("Just here");
  assert.deepEqual(leases.calls, []);
  assert.equal(relay.connections().dialed, 0);
  assert.deepEqual(relay.carried(studio.address), { frames: 0, bytes: 0 });
});

// Count each delivered message once, including its 17-byte relay header.
// Exclude WebSocket framing and TLS.
async function countHandover(t, relay, since, online, holder, former) {
  const wire = await loadWire(former.box.home, former.box.env);
  const formerSign = former.link().shared.membershipAndAccess.value.boxes.find(row => row.key === former.key).sign;
  const sizes = new Map();
  const limits = { leadership: 800, "setup-checkpoint": 8192, "lease-changed": 320, "relay-leadership": 320,
    have: 512, ask: 192, reply: 512, available: 320 };
  const delivered = relay.delivered.slice(since);
  for (const from of online) for (const to of online) {
    if (from === to) continue;
    const mail = mailBetween(relay, wire, from.box, to.box);
    const checkpoints = new Map();
    for (const packet of delivered) {
      const msg = mail.read(packet);
      if (!msg?.docs && !msg?.setupAuthority) continue;
      const doc = msg.docs?.give?.[0];
      const signed = doc && JSON.parse(Buffer.from(doc.d, "base64url"));
      const kind = msg.setupAuthority?.kind ?? signed?.kind ?? (msg.docs.reply ? "reply" : Object.keys(msg.docs)[0]);
      const bytes = packet.payload.length + 17;
      const limit = limits[kind];
      if (limit) assert.ok(bytes <= limit, `${kind} took ${bytes} bytes`);
      if (from === former && kind === "setup-checkpoint" && signed.origin === formerSign) {
        assert.equal(to.key, holder.key, "a former main sent its checkpoint to a member");
      }
      const who = from === holder ? "holder" : from === former ? "former" : "members";
      const key = who + " " + kind;
      if (!sizes.has(key)) sizes.set(key, []);
      sizes.get(key).push(bytes);
      if (from === holder && kind === "setup-checkpoint") {
        const times = checkpoints.get(doc.s) ?? [];
        // An offer may arrive before the receiver has heard of the grant.
        // One explicit request can get the same packet again straight away.
        assert.ok(times.length < 2 || msg.at - times.at(-2) >= 9000, `Repeated a checkpoint at ${times},${msg.at}`);
        times.push(msg.at);
        checkpoints.set(doc.s, times);
      }
    }
  }
  assert.ok(sizes.has("holder setup-checkpoint"));
  for (const who of ["former", "holder", "members"]) {
    const report = [...sizes].filter(([key]) => key.startsWith(who + " ")).map(([key, bytes]) =>
      `${key.split(" ")[1]} ${bytes.length} × ${Math.min(...bytes)}–${Math.max(...bytes)}`);
    if (report.length) t.diagnostic(`Five, ${who}: ${report.join(", ")}`);
  }
}

for (const [higher, old] of [[false], [true], [true, "former main"], [true, "holder"]]) {
  test("two mains with the same setup number and " + (higher ? "a higher saved count" : "relay term") + " follow the fresh holder" +
      (old ? ", earlier Kuvo on the " + old : ""), {
    timeout: 180_000,
    skip: old && !previous && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { id, studio, lab, spare, attic, holder, leases, relay, computers } = await usedInTurn(t, { names: five });
    const earlier = old === "former main" ? boxBinary(previous) : undefined;
    const online = higher ? [lab, spare] : computers;
    if (higher) {
      await attic.leads(2);
      await attic.process.stop();
    }
    {
      // The evidence needed to pass a competing turn stays small even
      // when both computers have a long queue and a long discussion.
      const stamp = { at: 1, by: { user: true } };
      const items = Array.from({ length: 3000 }, (_, i) => ({
        id: "wqi_" + String(i + 1).padStart(20, "0"), owner: "usr_you", number: i + 1, order: i + 1,
        title: `Task ${i + 1}`, status: "todo", created: stamp, updated: stamp, events: [], notes: [],
      }));
      items[0].notes = Array.from({ length: 2000 }, (_, i) => ({
        ...stamp, id: `note-${i}`, number: i + 1, text: createHash("sha256").update(String(i)).digest("hex"),
      }));
      items[0].noteSequence = items[0].notes.length;
      for (const computer of online) saveItems(path.join(computer.box.home, "run/work-queue"), "usr_you", items);
    }
    await lab.leads(2, earlier);
    await lab.process.stop();
    const saved = readJSON(path.join(lab.box.home, "run/setup-relay-lease.json"));
    assert.equal(saved.term, higher ? 3 : 2);
    const { roster, high } = leases.leaseFor(id);
    leases.seed({ id, primary: studio.key, sign: roster[studio.key] }, roster, high);
    await spare.leads(2, old === "holder" ? boxBinary(previous) : undefined);
    assert.equal(leases.leaseFor(id).term, 2);
    const others = online.filter(box => box !== lab && box !== spare);
    await Promise.all(others.map(box => box.start()));
    await until(() => others.every(box => box.follows(spare, 2)), "the members never followed Spare", 45_000);
    // Keep startup traffic separate. Count late deliveries after everyone
    // has taken the new checkpoint, up to a quiet half-second.
    const settled = () => until(async () => {
      const before = relay.carried(spare.address).bytes;
      await pause(500);
      return before === relay.carried(spare.address).bytes;
    }, "Spare kept publishing after everyone caught up", 30_000);
    if (others.length) {
      await spare.writes("Before Lab returns");
      await Promise.all(others.map(box => box.has("Before Lab returns")));
      await settled();
    }
    const since = relay.delivered.length, firstCall = leases.calls.length;
    await lab.start(earlier, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    if (old === "holder") {
      await until(() => leases.calls.slice(firstCall).some(call => call.computer === lab.key && call.term === saved.term),
        "the returning computer never reported its saved term", 30_000);
      await spare.process.stop();
      assert.equal(holder(), spare.key);
      await spare.start();
    }
    await until(() => online.every(box => box.follows(spare, 3)),
      "the computers never agreed on a single main", 70_000, 250);
    if (others.length) await settled();
    assert.equal(holder(), spare.key);
    assert.ok(leases.leaseFor(id).term > saved.term);
    const frames = Array.from(lab.process.log().matchAll(/^relay-frame docs (\d+)/gm), match => Number(match[1]));
    const bytes = frames.reduce((a, b) => a + b, 0);
    if (!old) {
      assert.ok(bytes > 0 && bytes < 16_384, `Lab sent setup documents in ${frames.join(", ")} bytes`);
      t.diagnostic(`Lab sent setup documents in ${bytes} bytes (${frames.join(", ")})`);
    }
    const requests = leases.calls.slice(firstCall);
    for (const who of [lab, spare, ...others]) {
      const calls = requests.filter(c => c.computer === who.key);
      if (calls.length) t.diagnostic(`Five, lease requests by ${five[computers.indexOf(who)]}: ${leaseBytes(calls)}`);
    }
    if (hasWire()) await countHandover(t, relay, since, online, spare, lab);
    await lab.writes("The two turns");
    await spare.has("The two turns");
  });
}

for (const [saved, older, reclaimed, relayLast] of [
  [false, false], [true, false], [true, true], [true, false, true], [true, true, true], [false, false, false, true],
]) {
  test(relayLast ? "updating the relay last unblocks a waiting certificate without changing the holder" :
    "after the relay starts over a rightful main passes a higher setup number" +
      (reclaimed ? ", after two further claims" : "") +
      (older ? ", with an earlier Kuvo returning" : saved && !reclaimed ? ", even with the previous lease saved" : ""), {
    timeout: 240_000, skip: older && !previous && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { id, studio, lab, spare, attic, holder, leases, relay } = await usedInTurn(t, { names: five });
    leases.countPastSavedTerms(!relayLast);
    const earlier = older ? boxBinary(previous) : undefined;
    await lab.leads(2);
    await spare.start(earlier);
    await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000);
    await spare.process.stop();
    await lab.process.stop();
    await spare.leads(3, earlier);
    await spare.process.stop();
    if (reclaimed) {
      for (const term of [4, 5]) {
        leases.advance(400_000);
        await spare.start(earlier);
        await until(() => leases.leaseFor(id).term === term &&
          readJSON(path.join(spare.box.home, "run/setup-relay-lease.json")).term === term, "Spare didn't reclaim its lease", 30_000);
        await spare.process.stop();
        assert.equal(spare.link().setup.epoch, 3);
      }
    }
    // Restore a previous relay record that still names Studio and all five computers.
    const { roster, high } = leases.leaseFor(id);
    leases.seed({ id, primary: studio.key, sign: roster[studio.key] }, roster, high);
    if (!saved) fs.unlinkSync(path.join(spare.box.home, "run/setup-relay-lease.json"));
    await attic.leads(2);
    assert.equal(leases.leaseFor(id).term, 2);
    await spare.start(earlier);
    if (relayLast) {
      await until(() => leases.calls.some(call => call.termFloor), "the holder never asked to raise the count", 30_000);
      assert.equal(holder(), attic.key);
      const back = relay.disconnect(attic.address);
      leases.countPastSavedTerms(true);
      back();
    }
    await until(() => attic.follows(attic, 4) && spare.follows(attic, 4),
      () => `setup numbers stayed at ${attic.link().setup.epoch} and ${spare.link().setup.epoch}`, 45_000, 250);
    assert.equal(holder(), attic.key);
    await spare.writes("After a fresh grant");
    await attic.has("After a fresh grant");
    // The former main's renewal can reach the relay before the certificate
    // reaches Attic. A regular signed renewal then passes the count already.
    const raised = leases.calls.filter(call => call.raisedTo);
    assert.deepEqual(raised.map(call => [call.computer, call.action, call.term, call.raisedTo]),
      [[attic.key, "renew", 2, reclaimed ? 6 : 4]]);
    assert.deepEqual(leases.calls.filter(call => call.termFloor).map(call => call.termFloor),
      relayLast ? [4, 4] : raised[0].termFloor || !saved ? [4] : []);
    const requests = leases.calls.filter(call => call.termFloor || call.raisedTo);
    assert.ok(requests.every(call => call.bytes < 1200 && call.replyBytes < 300));
    t.diagnostic(`Five, signed renewals to pass the earlier turn: ${leaseBytes(requests)}`);
    if (older) {
      await attic.process.stop();
      await attic.start(earlier);
      await spare.process.stop();
      await spare.start();
      await spare.writes("After going back");
      await attic.has("After going back");
      assert.equal(holder(), attic.key);
    }
  });
}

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

test("a computer that led before is erased by the one that leads now, also with another in between, and one that was only off keeps everything", {
  skip: process.platform === "win32", timeout: 420_000,
}, async t => {
  const { id, studio, lab, spare, attic, leases, holder } = await usedInTurn(t, { canonical: true });
  await lab.leads(2);
  await lab.process.stop();
  // Attic never heard of that. It leads as many, and removes the lost one.
  await attic.leads(2);
  await attic.removes(lab, true);
  await until(() => leases.removals.get(id)?.[lab.key], "Attic left nothing for Lab", 60_000, 250);
  const attics = leases.removals.get(id)[lab.key].note;
  await spare.start();
  await until(() => spare.follows(attic, 2) && spare.knowsOf(lab), "Spare never followed Attic", 60_000, 250);
  await attic.process.stop();
  await spare.process.stop();
  await spare.leads(3);
  await until(() => leases.removals.get(id)[lab.key].note !== attics, () => `Spare never said it anew: ${JSON.stringify([leases.leaseFor(id), leases.calls.slice(-20), spare.link().removalsLeft])}`, 60_000, 250);

  // Both led once. Only one was removed.
  await studio.start();
  await until(() => studio.follows(spare, 3), "Studio never followed the one that leads now", 60_000, 250);
  await lab.start();
  await until(() => !fs.existsSync(lab.work), "Lab was never erased", 60_000, 250);
  await until(() => spare.knowsGone(lab), "Spare never heard that Lab is erased", 60_000, 250);
  await until(() => leases.removals.get(id)[lab.key] === undefined, "It's still with the relay", 60_000, 250);
  assert.equal(fs.readFileSync(studio.work, "utf8"), "keep this work");
  assert.equal(studio.link().localWipe, undefined);
  assert.ok(studio.follows(spare, 3) && holder() === spare.key);
});
