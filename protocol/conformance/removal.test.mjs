// The main and departing computer use real residents. The private relay lets
// the test hold the removed computer offline while the main commits.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, createHmac, createPublicKey, generateKeyPairSync, verify } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { boxBinary, boxCommand, holdWindowsFile, isolatedEnv, launch, localRelay, privateHome, readJSON, relayAddress, request, scratch, startBox, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { hasWire, relayDesktop } from "./paired.mjs";
import { savedChanges } from "./queue-store.mjs";

const fromMac = { "x-kuvo-from": "mac" };
const applicant = process.env.KUVO_CONFORMANCE_JOIN_BIN
  ? boxBinary(process.env.KUVO_CONFORMANCE_JOIN_BIN) : boxBinary();
// Daily backups stopped making new points in beta.64. The released computer
// can still start a wipe that way, and its already-held records must survive
// upgrading. Use the actual released writer for those records.
const backupRelease = process.env.KUVO_CONFORMANCE_BETA63_BOX_BIN
  ? boxBinary(process.env.KUVO_CONFORMANCE_BETA63_BOX_BIN) : undefined;
const needsBackupRelease = "Supply released beta.63 in KUVO_CONFORMANCE_BETA63_BOX_BIN.";

test("the computers list shows signed pending wipes and omits resolved removals", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const main = await computer("Studio");
  const operation = Buffer.alloc(16, 90).toString("base64url");
  const error = "This computer’s data layout cannot be wiped from here. Cancel the wipe to leave its data in place.";
  const initial = seedPeerSetup(main.home, relay.url, 1, 3, undefined, {}, roster => {
    const [here, pending, lost] = roster.boxes;
    roster.boxes = [here];
    roster.left = [pending.key, lost.key];
    roster.removals = {
      [pending.key]: { peer: pending, operation, wipe: true, error, unresolved: ["ses_retained"] },
      [lost.key]: { peer: lost, operation: Buffer.alloc(16, 91).toString("base64url"), wipe: true, resolution: "lost" },
    };
  });
  const current = main.connect(await main.start().ready());
  const listed = await current("GET", "kuvo/computers");
  assert.equal(listed.status, 200, listed.text);
  assert.deepEqual(listed.json.wipePending, [{
    key: initial.member.key, name: initial.member.name, operation, error,
    nextAction: "cancel-wipe", unresolved: ["ses_retained"],
  }]);
  assert.deepEqual(listed.json.computers.map(peer => peer.key), [initial.main.key]);
});

test("an offline wipe stays pending across a restart until a lost disk is recorded", { timeout: 100000 }, async t => {
  const fromApp = { "x-kuvo-from": "app" };
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const workshop = await computer("Workshop");
  const running = studio.start();
  const primary = studio.connect(await running.ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  for (const member of [lab, workshop]) {
    const offer = await primary("POST", "kuvo/computers/add/code", {}, fromApp);
    assert.equal(offer.status, 201, offer.text);
    await until(() => leases.leaseFor(setup), "Studio did not obtain the relay lease.");
    const joined = await member.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  const copy = workshop.connect(await workshop.start().ready());
  const state = () => readSetup(path.join(studio.home, "run", "link.json"));
  const roster = () => state().shared.membershipAndAccess.value;
  const source = roster().boxes.find(peer => peer.name === "Lab");
  const key = source.key;
  await until(async () => (await copy("GET", "kuvo/setup")).json.computers.some(peer => peer.key === key),
    "Workshop did not see Lab as a member before removal.");
  const work = path.join(lab.home, "agents", "sessions", "ses_retained", "messages.json");
  write(work, "Lab remains offline");
  const operation = Buffer.alloc(16, 77).toString("base64url");
  const route = `kuvo/computers/${key}/unlink-and-wipe`;
  const queued = await copy("POST", route, { operation }, fromApp);
  assert.equal(queued.status, 200, queued.text);
  assert.deepEqual(queued.json.removal, { operation, state: "wipe-pending", accessRemoved: true });
  const row = { key, name: "Lab", operation };
  const pending = async from => (await from("GET", "kuvo/computers")).json.wipePending;
  await until(async () => (await pending(copy))?.some(each => each.operation === operation), "Workshop did not see the signed pending wipe.");
  assert.deepEqual(await pending(copy), [row]);
  await running.stop();
  const next = studio.connect(await studio.start().ready());
  assert.deepEqual(await pending(next), [row]);
  assert.equal(roster().boxes.some(peer => peer.key === key), false);
  await until(async () => !(await next("GET", "kuvo/setup")).json.leadershipWarning?.includes("resume when it reconnects"), "The primary did not regain the write lease.");
  const lost = await next("POST", route, { operation, resolve: "lost" }, fromApp);
  assert.equal(lost.status, 200, lost.text);
  assert.deepEqual(lost.json.removal, { operation, state: "lost", accessRemoved: true });
  assert.deepEqual((await next("POST", route, { operation }, fromApp)).json, lost.json);
  assert.equal(await pending(next), undefined);
  await until(async () => (await pending(copy)) === undefined, "Workshop did not receive the resolution.");
  assert.deepEqual(roster().left, [key]);
  assert.equal(roster().removals[key].peer.sign, source.sign);
  assert.equal(fs.readFileSync(work, "utf8"), "Lab remains offline");
});

test("a removed Unix member wipes on reconnect and retries the sealed completion from a fresh reply identity", {
  skip: process.platform === "win32", timeout: 60000,
}, t => unixMemberWipe(t));

test("an offline member on the released backup writer keeps its data until its configured pre-wipe backup can be verified", {
  skip: process.platform === "win32" || (!backupRelease && needsBackupRelease), timeout: 110000,
}, t => unixMemberWipe(t, { makesBackup: true }));

test("a removed Unix member completes a pending wipe after the main computer hands over", {
  skip: process.platform === "win32", timeout: 90000,
}, t => unixMemberWipe(t, { handover: true }));

test("a removed member's wipe is done for its main computer where a file can't be deleted, and names it", {
  // (A Mac's access rule refuses a deletion to its own user; elsewhere that takes an administrator.)
  skip: process.platform !== "darwin", timeout: 90000,
}, t => unixMemberWipe(t, { stays: true }));

async function unixMemberWipe(t, { makesBackup = false, handover = false, stays = false } = {}) {
  // (Before the bench's own cleanup, which couldn't delete it either.)
  let unlock;
  t.after(() => unlock?.());
  const { computer, relay, leases } = await bench(t, { handover });
  const studio = await computer("Studio");
  let leader = studio;
  const lab = await computer("Lab", undefined, undefined, { canonical: true });
  let primary = studio.connect(await studio.start().ready());
  const accepted = (await primary("GET", "kuvo/setup")).json;
  const offer = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(accepted.setup), "Studio did not obtain the relay lease.");
  const joined = await lab.join(offer.json.code);
  assert.equal(joined.code, 0, joined.log);
  let observer, workshop;
  if (makesBackup || handover) {
    workshop = await computer("Workshop");
    const invite = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
    assert.equal(invite.status, 201, invite.text);
    const admitted = await workshop.join(invite.json.code);
    assert.equal(admitted.code, 0, admitted.log);
    observer = workshop.connect(await workshop.start().ready());
  }
  fs.rmSync(path.join(lab.home, "run", "engine.json"), { force: true });
  const savedWork = path.join(lab.home, "bots", "bot_retained", "notes.md");
  write(savedWork, "retire only this work");
  const outside = path.join(path.dirname(lab.home), "keep-outside.txt");
  write(outside, "keep this");
  const locked = path.join(lab.home, "bots", "bot_locked");
  if (stays) {
    write(path.join(locked, "kept.md"), "can't be deleted");
    execFileSync("/bin/chmod", ["+a", "everyone deny delete_child", locked]);
    unlock = () => execFileSync("/bin/chmod", ["-R", "-N", path.dirname(lab.home)]);
  }
  const disk = path.join(path.dirname(lab.home), "backup-disk");
  const configuration = path.join(lab.home, "backup", "configuration.json");
  const source = "b_" + Buffer.alloc(16, 67).toString("base64url");
  if (makesBackup) {
    write(configuration, JSON.stringify({ version: 1, enabled: true, source,
      key: Buffer.alloc(32, 69).toString("base64url"), dest: { kind: "disk", path: disk },
      disk: fs.statSync(path.dirname(disk)).dev, projects: [],
    }), { mode: 0o600 });
  }
  const state = () => readSetup(path.join(leader.home, "run", "link.json"));
  const roster = () => state().shared.membershipAndAccess.value;
  const target = roster().boxes.find(peer => peer.name === "Lab");
  const original = readSetup(path.join(lab.home, "run", "link.json"));
  const oldAddress = Buffer.from(target.address, "base64url");
  const operation = Buffer.alloc(16, 78).toString("base64url");
  const route = `kuvo/computers/${target.key}/unlink-and-wipe`;
  const result = await primary("POST", route, { operation }, fromMac);
  assert.equal(result.status, 200, result.text);
  assert.equal(result.json.removal.state, "wipe-pending");
  const pending = async from => (await from("GET", "kuvo/computers")).json.wipePending;
  if (observer) {
    await until(async () => (await pending(observer))?.some(each => each.operation === operation),
      "The observing member did not receive the pending wipe.");
  }
  if (handover) {
    // (Its main hears it directly.)
    leases.loseDone();
    const next = (await observer("GET", "kuvo/setup")).json.you.key;
    const sent = await primary("POST", "kuvo/setup/handover", { primary: next, epoch: accepted.epoch }, fromMac, 30000);
    assert.equal(sent.status, 202, sent.text);
    for (const ask of [primary, observer]) {
      await until(async () => (await ask("GET", "kuvo/setup")).json.epoch === accepted.epoch + 1,
        "The new main did not take over.", 15000);
    }
    [primary, observer] = [observer, primary];
    leader = workshop;
    assert.deepEqual(await pending(primary), [{ key: target.key, name: "Lab", operation }]);
    assert.notEqual(roster().removals[target.key].delivered, true);
  }
  const mainAddress = Buffer.from(roster().boxes.find(peer => peer.key === state().setup.primary).address, "base64url");
  assert.ok(fs.existsSync(lab.home));
  const receipts = path.join(path.dirname(lab.home), ".kuvo-code-removal-receipts");
  const file = path.join(receipts, `${operation}.json`);
  const proof = path.join(receipts, `${operation}.ack`);
  const packets = [];
  const stopIntercepting = relay.intercept(null, mainAddress, packet => {
    if (packet.from.equals(oldAddress) || packet.payload[0] !== 5 || fs.existsSync(lab.home)) return false;
    if (!packet.payload.subarray(5).subarray(0, 16).equals(Buffer.from("kuvo-removal-v1\0"))) return false;
    packets.push(packet);
    return true;
  });
  t.after(stopIntercepting);
  // The source removed at the primary still starts from its prior, signed roster.
  // The beta.63 source still has automatic backup preparation. Its current main
  // must keep the pending operation until that released source can verify its backup.
  const leaving = lab.start(makesBackup ? backupRelease : undefined);
  if (makesBackup) {
    const diagnostic = path.join(lab.home, "run", "uninstall.log");
    await until(() => fs.existsSync(diagnostic) && fs.readFileSync(diagnostic, "utf8").includes(disk),
      "The source did not record the unavailable backup disk.", 18000);
    const sourceLink = readSetup(path.join(lab.home, "run", "link.json"));
    assert.equal(sourceLink.localWipe.operation, operation);
    assert.equal(sourceLink.localWipe.prepared, undefined);
    assert.equal(fs.readFileSync(savedWork, "utf8"), "retire only this work");
    assert.equal(fs.existsSync(file), false);
    assert.equal((await primary("GET", "kuvo/computers")).json.wipePending[0].key, target.key);
    fs.mkdirSync(disk);
  }
  await until(() => packets.length >= 2, "The erased source did not retry its completion from a fresh relay address.", makesBackup ? 55000 : 30000);
  assert.equal(fs.existsSync(lab.home), false);
  assert.equal(fs.readFileSync(outside, "utf8"), "keep this");
  if (stays) {
    const aside = path.join(fs.realpathSync(receipts), `erase-removal-${operation}`), there = path.join(aside, "bots", "bot_locked");
    assert.deepEqual(fs.readdirSync(aside, { recursive: true }).sort(), ["bots", "bots/bot_locked", "bots/bot_locked/kept.md"], "only what can't be deleted is left");
    assert.match(leaving.log(), new RegExp(`Wiping this computer: ${there}\\S* stays: `));
  }
  const kept = readJSON(file);
  assert.equal(kept.deleted, true);
  assert.equal(JSON.stringify(kept).includes(original.key), false);
  assert.equal(JSON.stringify(kept).includes(original.sign), false);
  const signed = readJSON(proof);
  const document = Buffer.from(signed.d, "base64url");
  const body = JSON.parse(document).body;
  assert.equal(body.removal, "completed");
  assert.equal(body.source, target.key);
  const signer = createPublicKey({ format: "der", type: "spki", key: Buffer.concat([
    Buffer.from("302a300506032b6570032100", "hex"), Buffer.from(target.sign, "base64url"),
  ]) });
  assert.equal(verify(null, Buffer.concat([Buffer.from("kuvo-link doc v1\0"), document]), signer,
    Buffer.from(signed.s, "base64url")), true);
  assert.ok(!packets[0].from.equals(oldAddress));
  assert.deepEqual(packets[0].from, relayAddress(Buffer.from(kept.secret, "base64url")));
  assert.deepEqual(packets[1].payload, packets[0].payload);
  assert.deepEqual(Buffer.concat([Buffer.from([2]), mainAddress, packets[0].payload]), Buffer.from(kept.done, "base64url"));
  assert.deepEqual(packets[0].payload.subarray(0, 5), Buffer.from([5, 0, 0, 0, 0]));
  assert.deepEqual(packets[0].payload.subarray(21, 53), Buffer.from(target.key, "base64url"));
  const reconnect = relay.disconnect(packets[0].from);
  t.after(reconnect);
  assert.notEqual(roster().removals[target.key].delivered, true);
  stopIntercepting();
  reconnect();
  await until(() => roster().removals[target.key]?.delivered, "The main did not take the authenticated completion.");
  await until(() => !fs.existsSync(file) && !fs.existsSync(proof), "The fresh identity did not receive the matching acknowledgment.", 12000);
  const finished = await primary("POST", route, { operation }, fromMac);
  assert.equal(finished.json.removal.state, "wiped", finished.text);
  assert.equal(await pending(primary), undefined);
  if (observer) {
    await until(async () => (await pending(observer)) === undefined, "The observing member did not receive the completion.");
  }
  if (makesBackup) {
    const archived = path.join(disk, "kuvo-backups", source);
    const points = fs.readdirSync(archived);
    assert.equal(points.length, 1);
    assert.match(points[0], /-wipe-.*\.kuvo$/);
    assert.ok(fs.statSync(path.join(archived, points[0])).size > 0);
  }
}

test("an unsupported wipe can be cancelled after the source holds its work for review", { timeout: 80000 },
  t => cancelHeldWipe(t));

test("a revoked released member with Relay backups holds its work for a separate export across update", {
  skip: process.platform === "win32" || (!backupRelease && needsBackupRelease), timeout: 80000,
}, t => cancelHeldWipe(t, { relayBackup: true }));

async function cancelHeldWipe(t, { relayBackup = false } = {}) {
  const fromApp = { "x-kuvo-from": "app" };
  const { computer, relay, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab", undefined, undefined, { canonical: relayBackup });
  const ask = studio.connect(await studio.start().ready());
  const accepted = (await ask("GET", "kuvo/setup")).json;
  const setup = accepted.setup;
  const offer = await ask("POST", "kuvo/computers/add/code", {}, fromApp);
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(setup), "Studio did not obtain the relay lease.");
  const joined = await lab.join(offer.json.code);
  assert.equal(joined.code, 0, joined.log);
  const read = box => readSetup(path.join(box.home, "run", "link.json"));
  const session = path.join(lab.home, "agents/sessions/ses_retained/messages.json");
  write(session, "saved work");
  const config = path.join(lab.home, "backup", "configuration.json");
  if (relayBackup) {
    write(config, JSON.stringify({ version: 1, enabled: true,
      source: "b_" + Buffer.alloc(16, 42).toString("base64url"), key: Buffer.alloc(32, 41).toString("base64url"),
      dest: { kind: "computer", computer: accepted.you.key }, projects: [],
    }), { mode: 0o600 });
  }
  const source = lab.start(relayBackup ? backupRelease : undefined);
  let there = lab.connect(await source.ready());
  const key = (await there("GET", "kuvo/setup")).json.you.key;
  const route = `kuvo/computers/${key}/unlink-and-wipe`;
  const operation = Buffer.alloc(16, 43).toString("base64url");
  const take = body => ask("POST", route, { operation, ...body }, fromApp);
  const begun = await take({});
  assert.equal(begun.status, 200, begun.text);
  assert.equal(begun.json.removal.state, "wipe-pending");
  const error = relayBackup
    ? "Relay backups require setup access. Choose a separate disk or SSH export to finish wiping this computer."
    : "This computer’s data layout cannot be wiped from here. Cancel the wipe to leave its data in place.";
  const nextAction = relayBackup ? "choose-export" : "cancel-wipe";
  const roster = () => read(studio).shared.membershipAndAccess.value;
  await until(() => roster().removals[key]?.error === error, "The main did not record the source review.", 15000);
  assert.equal(read(lab).removalSource.operation, operation);
  assert.equal(read(lab).removalSource.review, relayBackup ? "choose-export" : "unsupported-layout");
  assert.equal(fs.readFileSync(session, "utf8"), "saved work");
  const held = await take({});
  assert.deepEqual(held.json.removal, { operation, state: "review", accessRemoved: true, nextAction });
  assert.equal(held.json.message, error);
  if (relayBackup) {
    await source.stop();
    fs.rmSync(config);
    const address = Buffer.from(roster().removals[key].peer.address, "base64url");
    const primaryAddress = Buffer.from(roster().boxes[0].address, "base64url");
    let replies = 0;
    const stop = relay.intercept(address, primaryAddress, packet => {
      if (packet.payload[0] === 5) replies++;
      return false;
    });
    t.after(stop);
    // The saved review survives both the retired schedule and a newer executable.
    there = lab.connect(await lab.start().ready());
    await until(() => replies >= 2, "The returning source did not answer a new signed wipe instruction.");
    stop();
    assert.equal(read(lab).removalSource.review, "choose-export");
    assert.equal(read(lab).localWipe, undefined);
    assert.equal(fs.readFileSync(session, "utf8"), "saved work");
    assert.equal((await ask("GET", "kuvo/computers")).json.wipePending[0].nextAction, "choose-export");
  }
  const cancelled = await take({ resolve: "cancel" });
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.deepEqual(cancelled.json.removal, { operation, state: "cancelled", accessRemoved: true });
  await until(async () => {
    const view = (await there("GET", "kuvo/setup")).json;
    return view.setup !== setup && view.you.role === "primary" && roster().removals[key]?.delivered;
  }, "The source did not keep its standalone setup after cancellation.");
  assert.equal(fs.readFileSync(session, "utf8"), "saved work");
  assert.equal((await ask("GET", "kuvo/computers")).json.wipePending, undefined);
  assert.equal(roster().boxes.some(peer => peer.key === key), false);
}

test("a member set aside by its main computer cannot pair a desktop", { timeout: 20000 }, async t => {
  const { computer, relay } = await bench(t);
  const lab = await computer("Lab");
  seedPeerSetup(lab.home, relay.url, 2);
  const link = path.join(lab.home, "run", "link.json");
  const before = readJSON(link);
  before.setup.aside = true;
  before.macNames = { [before.setup.primary]: "Studio" };
  write(link, JSON.stringify(before));
  const ask = lab.connect(await lab.start().ready());
  const pair = await ask("POST", "kuvo/devices/pair", {
    key: Buffer.alloc(32, 91).toString("base64url"), name: "Laptop", kind: "desktop",
  }, { "x-kuvo-from": "app" });
  assert.equal(pair.status, 409, pair.text);
  assert.deepEqual(pair.json, {
    message: "Studio doesn't list this computer in its setup now. Re-add this computer from Studio to pair this app.",
  });
  assert.deepEqual(readJSON(link).phones, []);
  assert.deepEqual((await ask("GET", "kuvo/phones")).json.phones, []);
  const queue = path.join(lab.home, "run", "work-queue"), forwards = path.join(queue, "forward");
  assert.deepEqual([savedChanges(queue, "forward"), fs.existsSync(forwards) ? fs.readdirSync(forwards) : []], [[], []]);
});

// The relay says who holds the lease. Here it names a computer nobody in the setup ever let in, and
// that one sends a removal of its own.
for (const [who, own] of [["a member", 2], ["the main it had", 1]]) test(`a computer the relay names as main, unknown to the setup, neither leads ${who} nor erases it`, {
  skip: process.platform === "win32", timeout: 120000,
}, async t => {
  const { computer, relay, leases } = await bench(t);
  const lab = await computer("Lab", undefined, undefined, { canonical: true });
  const stranger = await computer("Spare");
  const { main, member } = seedPeerSetup(lab.home, relay.url, own, 2);
  const target = own === 2 ? member : main;
  const { spare, rows } = seedPeerSetup(stranger.home, relay.url, 3, 3);
  const link = box => readSetup(path.join(box.home, "run", "link.json"));
  const { id } = link(lab).setup;
  leases.seed({ id, primary: spare.key, sign: spare.sign }, Object.fromEntries(rows.map(row => [row.key, row.sign])), 1);
  fs.rmSync(path.join(lab.home, "run", "engine.json"), { force: true });
  const work = path.join(lab.home, "bots", "bot_retained", "notes.md");
  write(work, "keep this work");

  const ask = stranger.connect(await stranger.start().ready());
  await until(() => link(stranger).setup.primary === spare.key, "The stranger never led its own copy.", 60000);
  const operation = Buffer.alloc(16, 79).toString("base64url");
  let sent;
  // (It has just begun to lead: one sent in that moment is told to try again.)
  await until(async () => (sent = await ask("POST", `kuvo/computers/${target.key}/unlink-and-wipe`, { operation }, fromMac)).status !== 409, () => sent.text, 20000);
  assert.equal(sent.status, 200, sent.text);
  const from = Buffer.from(spare.address, "base64url"), to = Buffer.from(target.address, "base64url");
  await lab.start().ready();
  // Directly, or left with the relay.
  const read = () => leases.removals.get(id)?.[target.key] && leases.calls.filter(call => call.action === "removal" && call.computer === target.key).length >= 2;
  const offers = () => relay.delivered.filter(mail => mail.from.equals(from) && mail.to.equals(to)
    && mail.payload.subarray(5, 21).equals(Buffer.from("kuvo-removal-v1\0"))).length;
  await until(() => offers() >= 4 || read() || !fs.existsSync(work),
    () => `The removals never reached Lab: ${JSON.stringify([offers(), leases.calls.slice(-20)])}`, 60000, 250);
  // (Time to follow it and be erased, which takes a few seconds.)
  const ends = Date.now() + 25000;
  while (fs.existsSync(work) && Date.now() < ends) await new Promise(resolve => setTimeout(resolve, 250));
  assert.ok(fs.existsSync(work), "it was erased by a computer it never knew");
  assert.deepEqual([link(lab).setup.primary, link(lab).setup.epoch], [main.key, 1], "it follows a computer it never knew");
  assert.equal(link(lab).localWipe, undefined);
});

test("a live Unix member uninstalls after its main revokes the local desktop", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { computer, leases } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = (await main("GET", "kuvo/setup")).json;
  const offer = await main("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(setup.setup), "Studio did not acquire the relay lease.");
  const joined = await lab.join(offer.json.code);
  assert.equal(joined.code, 0, joined.log);
  const live = lab.start();
  const member = lab.connect(await live.ready());
  const desktop = generateKeyPairSync("x25519");
  const key = desktop.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("base64url");
  const privateKey = desktop.privateKey.export({ format: "der", type: "pkcs8" }).subarray(-32).toString("base64url");
  const paired = await member("POST", "kuvo/devices/pair", { key, name: "Local desktop", kind: "desktop" }, { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  // The receipt for pairing can arrive before the list that grants
  // access. Exercise uninstall with a desktop the member actually knows.
  await until(() => readSetup(path.join(lab.home, "run/link.json")).shared.membershipAndAccess.value.devices.phones
    .some(row => row.key === key), "Lab never learned of the desktop it paired.");
  const identity = path.join(lab.home, "desktop", "identity");
  write(identity, `${privateKey}.${Buffer.alloc(32, 123).toString("base64url")}`, { mode: 0o600 });
  // The selected area uses an idle engine stand-in. Its process belongs to the
  // harness and is outside the resident's stop request.
  fs.rmSync(path.join(lab.home, "run", "engine.json"), { force: true });
  const work = path.join(lab.home, "bots", "bot_retained", "notes.md");
  write(work, "keep this work");
  const outcome = await lab.command(["uninstall"]);
  assert.equal(outcome.code, 0, outcome.text + outcome.log);
  assert.equal(JSON.parse(outcome.text).result, "uninstalled");
  assert.equal((await live.exited).code, 0);
  const saved = readSetup(path.join(studio.home, "run", "link.json")).shared.membershipAndAccess.value;
  assert.ok(saved.devices.removed.some(revoked => revoked.key === key));
  assert.ok(!saved.devices.phones.some(device => device.key === key));
  assert.equal(fs.existsSync(identity), false);
  assert.equal(fs.existsSync(path.join(lab.home, "run", "off")), true);
  assert.equal(fs.readFileSync(work, "utf8"), "keep this work");
});

test("a live Unix computer whose uninstall is refused can start again", {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const { computer } = await bench(t);
  const lab = await computer("Lab");
  const live = lab.start();
  await live.ready();
  // Something of Kuvo's that the resident's stop doesn't end: an engine, here this very process.
  const engine = path.join(lab.home, "run", "engine.json");
  write(engine, JSON.stringify({ pid: process.pid, port: 1 }));
  const refused = await lab.command(["uninstall"]);
  assert.equal(refused.code, 1, refused.text + refused.log);
  assert.equal(JSON.parse(refused.text).message, "Kuvo is still running. Stop it before uninstalling.");
  assert.equal((await live.exited).code, 0, "it stopped the resident first");
  for (const mark of ["off", "uninstall-stop"]) assert.equal(fs.existsSync(path.join(lab.home, "run", mark)), false, `run/${mark} stayed`);
  fs.rmSync(engine, { force: true });
  const again = lab.start();
  await again.ready();
  fs.rmSync(engine, { force: true });
  const outcome = await lab.command(["uninstall"]);
  assert.equal(outcome.code, 0, outcome.text + outcome.log);
  assert.equal((await again.exited).code, 0);
  assert.equal(fs.existsSync(path.join(lab.home, "run", "off")), true);
});

test("uninstalling a stopped machine clears its desktop identity and sign-ins but retains work", async t => {
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const home = path.join(root, "box");
  const env = isolatedEnv(root);
  privateHome(home);
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "desktop", "identity"), "fixture identity");
  write(path.join(home, "box", "keys", "KUVO_KEY_SAMPLE"), "fixture key");
  write(path.join(home, "run", "launch.notes"), "fixture launch notes");
  write(path.join(home, "data", "retained.txt"), "saved work");
  write(path.join(home, "bots", "bot_test", "bot.json"), '{"kuvo":1,"id":"bot_test","name":"Test"}');
  write(path.join(home, "bots", "bot_test", "session"), "ses_bot");
  write(path.join(home, "bots", "bot_old", "session"), "ses_old");
  for (const [part, value] of [["every", "1h"], ["check", "a check"], ["note", "a watch"], ["next", "4102444800"]]) write(path.join(home, "bots/bot_test/watches/Watch1", part), value);
  for (const [session, wake] of [["ses_local", "a wake"], ["ses_away", "a moved wake"]]) {
    write(path.join(home, "wakes", session, "session"), session);
    write(path.join(home, "wakes", session, "wakes", "4102444800-Wake1"), wake);
  }
  write(path.join(home, "wakes", "ses_local", "wakes", "unrecognized"), "ignore");
  write(path.join(home, "run", "moves", "mov_test.json"),
    '{"formatVersion":1,"id":"mov_test","thing":"ses_away","peer":"peer","role":"from","stage":"switching","sessions":["ses_away"]}');
  const run = async (...argv) => {
    const proc = boxCommand(boxBinary(), home, env, { url: "ws://127.0.0.1:1" }, ["uninstall", ...argv], {}, "pipe");
    t.after(() => proc.stop());
    let stdout = "";
    proc.child.stdout.setEncoding("utf8").on("data", text => { stdout += text; });
    proc.child.stdin.end();
    assert.equal((await proc.exited).code, 0, proc.log());
    return JSON.parse(stdout.trim());
  };
  const before = await run("--check");
  assert.equal(before.folder, home);
  assert.deepEqual(before.running, []);
  assert.equal(before.bots, 1);
  assert.equal(before.wakes, 2);
  assert.equal(fs.existsSync(path.join(home, "desktop", "identity")), true);
  await run();
  assert.ok(fs.existsSync(path.join(home, "run", "off")));
  for (const file of ["desktop", "box/keys", "run/launch.notes"]) {
    assert.equal(fs.existsSync(path.join(home, file)), false, file);
  }
  assert.equal(fs.readFileSync(path.join(home, "data", "retained.txt"), "utf8"), "saved work");
  assert.equal((await run()).result, "uninstalled");
  assert.equal(fs.existsSync(path.join(home, "run", "link.json")), false);
});

test("uninstall reports the desktop identity failure first and can be retried", {
  skip: process.getuid?.() === 0,
}, async t => {
  const { computer } = await bench(t);
  const local = await computer("Studio");
  fs.unlinkSync(path.join(local.home, "run", "engine.json"));
  const desktop = path.join(local.home, "desktop");
  const identity = path.join(desktop, "identity");
  const launch = path.join(local.home, "run", "launch.env");
  const work = path.join(local.home, "data", "retained.txt");
  write(identity, "local desktop identity");
  write(work, "saved work");
  fs.mkdirSync(launch);
  let release;
  if (process.platform === "win32") {
    release = await holdWindowsFile(t, identity, path.join(local.home, "run", "identity-lock-ready"), local.env);
  } else {
    fs.chmodSync(desktop, 0o500);
    release = () => fs.chmodSync(desktop, 0o700);
  }
  try {
    const result = await local.command(["uninstall"]);
    assert.equal(result.code, 1, result.log);
    assert.deepEqual(JSON.parse(result.text), {
      result: "unfinished", stopped: true, launchAgent: false, crontab: false,
      startsAgain: [], left: [local.home],
      message: "Kuvo is stopped on this computer and won't start again. Its folder stays, with your sessions and settings. Kuvo couldn’t delete this desktop’s local identity.",
    });
    assert.equal(fs.readFileSync(identity, "utf8"), "local desktop identity");
    assert.equal(fs.existsSync(path.join(local.home, "run", "off")), true);
  } finally {
    await release();
    fs.rmdirSync(launch);
  }
  const retried = await local.command(["uninstall"]);
  assert.equal(retried.code, 0, retried.log);
  assert.equal(JSON.parse(retried.text).result, "uninstalled");
  assert.equal(fs.existsSync(identity), false);
  assert.equal(fs.readFileSync(work, "utf8"), "saved work");
});

test("local uninstall refuses a running main computer before clearing its identity", { timeout: 45000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Lab");
  const active = main.start();
  const ask = main.connect(await active.ready());
  const original = (await ask("GET", "kuvo/setup")).json;
  const invitation = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(invitation.status, 201, invitation.text);
  await until(() => leases.leaseFor(original.setup), "The main computer did not claim its lease.");
  const enrolled = await member.join(invitation.json.code);
  assert.equal(enrolled.code, 0, enrolled.log);
  const other = member.connect(await member.start().ready());
  const followed = await other("GET", "kuvo/setup");
  assert.equal(followed.json.you.role, "member", followed.text);
  assert.equal(followed.json.setup, original.setup);
  const device = Buffer.alloc(32, 47).toString("base64url");
  const paired = await ask("POST", "kuvo/devices/pair", { key: device, kind: "desktop", name: "Studio desktop" },
    { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  const listed = async at => (await at("GET", "kuvo/phones")).json.phones
    .find(phone => phone.key === device);
  const onMember = await until(() => listed(other), "Lab did not see the paired desktop.");
  assert.equal(onMember.pairing, paired.json.pairing);
  const before = (await ask("GET", "kuvo/setup")).json;
  const identity = path.join(main.home, "desktop", "identity");
  write(identity, "keep this identity");

  const refused = await main.command(["uninstall"]);
  assert.equal(refused.code, 1, refused.log);
  assert.deepEqual(JSON.parse(refused.text), {
    result: "refused", message: "Choose another main computer first.",
  });
  assert.equal(fs.readFileSync(identity, "utf8"), "keep this identity");
  assert.equal(fs.existsSync(path.join(main.home, "run", "off")), false);
  assert.equal(active.child.exitCode, null);
  assert.deepEqual((await ask("GET", "kuvo/setup")).json, before);
  assert.equal((await other("GET", "kuvo/setup")).json.setup, followed.json.setup);
  assert.equal((await listed(ask)).pairing, paired.json.pairing);
  assert.deepEqual(await listed(other), onMember);
});

test("the only computer commits a wipe and erases only its old installation", {
  timeout: 35000, skip: process.platform === "win32" && "Native startup and shutdown belong to the Windows keeper.",
}, async t => {
  const root = fs.realpathSync(scratch());
  const binary = boxBinary();
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const relay = await localRelay();
  const local = path.join(home, "data", "fixture.txt");
  const outside = path.join(env.HOME, "untouched.txt");
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "run", "link.json"), '{"name":"Last computer","phones":[]}');
  write(local, "erase this work");
  write(outside, "outside the installation");
  fs.symlinkSync(outside, path.join(home, "data", "outside-link"));
  const resident = startBox({ binary, home, env, relay });
  const children = [resident];
  t.after(async () => {
    for (const child of children.reverse()) await child.stop();
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true });
  });
  const record = await resident.ready();
  const before = await request(record, "GET", "kuvo/setup");
  assert.equal(before.status, 200, before.text);
  const setup = before.json.setup;
  const key = before.json.you.key;
  const operation = Buffer.alloc(16, 90).toString("base64url");
  const answer = await request(record, "POST", `kuvo/computers/${key}/unlink`, { operation }, fromMac);
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json.removal, { operation, state: "wipe-pending", accessRemoved: true });
  assert.equal(answer.json.offer, "reinstall-local");
  assert.equal(answer.json.status, "committed");
  const marker = path.join(env.HOME, ".kuvo-code-removal-receipts", "last-setup-wipe");
  await until(() => fs.existsSync(marker) && !readJSON(marker).phase,
    () => `The old installation was not erased. ${resident.log()}`);
  assert.deepEqual(readJSON(marker), { setup, operation, formatVersion: 1 });
  assert.equal(fs.existsSync(home), false);
  assert.equal(fs.readFileSync(outside, "utf8"), "outside the installation");

  const { computer, leases, relay: newRelay } = await bench(t);
  const main = await computer("New setup");
  const ask = main.connect(await main.start().ready());
  const nextSetup = (await ask("GET", "kuvo/setup")).json.setup;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(nextSetup), "The replacement setup did not claim a relay lease.");
  fs.mkdirSync(home);
  const installer = boxCommand(binary, home, env, newRelay, ["install", "--join"]);
  children.push(installer);
  installer.child.stdin.end(invite.json.code + "\n");
  assert.equal((await installer.exited).code, 0, installer.log());
  assert.equal(fs.existsSync(marker), false, "successful reinstall consumes the former setup's offer");
  const next = startBox({ binary, home, env, relay: newRelay });
  children.push(next);
  const adopted = await request(await next.ready(), "GET", "kuvo/setup");
  assert.equal(adopted.json.setup, nextSetup);
  assert.equal(adopted.json.you.role, "member");
  assert.notEqual(adopted.json.you.key, key);
  assert.equal(fs.existsSync(local), false);
});

test("the last app-owned Mac stops its keeper and clears its identity before erasing its directory", {
  skip: process.platform !== "darwin", timeout: 45000,
}, t => appOwnedWipe(t, false));

test("an app-owned Mac member clears its identity after detach and acknowledges the wipe", {
  skip: process.platform !== "darwin", timeout: 55000,
}, t => appOwnedWipe(t, true));

test("the installer finishes an authorized stopped Mac wipe without its helper", {
  skip: process.platform !== "darwin", timeout: 55_000,
}, t => appOwnedWipe(t, false, { resumeWithoutHelper: true }));

test("an app-owned Mac keeps its data across update when the verified backup disappears during keeper stop", {
  skip: process.platform !== "darwin" || (!backupRelease && needsBackupRelease), timeout: 70_000,
}, t => appOwnedWipe(t, false, { diskDisconnects: true }));

async function appOwnedWipe(t, member, { resumeWithoutHelper = false, diskDisconnects = false } = {}) {
  const root = fs.realpathSync(scratch());
  const env = isolatedEnv(root);
  const binary = boxBinary();
  const { computer, relay, leases } = await bench(t);
  const id = "run.kuvo.code.t";
  const support = path.join(env.HOME, "Library", "Application Support");
  const app = path.join(support, id);
  const home = path.join(app, "box");
  const operation = Buffer.alloc(16, 71).toString("base64url");
  const receipts = path.join(support, `.${id}-removal-receipts`);
  const marker = path.join(receipts, member ? "app-member-wipe" : "last-setup-wipe");
  const work = path.join(app, "Chats", "chat");
  const outside = path.join(env.HOME, "unrelated.txt");
  const steps = path.join(root, "steps");
  const disk = path.join(env.HOME, "backup-disk");
  const unplugged = path.join(root, "unplugged-disk");
  const backupSource = "b_" + Buffer.alloc(16, 72).toString("base64url");
  write(work, "old app data");
  write(outside, "keep this");
  write(path.join(home, "folder-version.json"), '{"version":23}');
  write(path.join(home, "box", "kind"), "mac");
  if (diskDisconnects) {
    fs.mkdirSync(disk);
    write(path.join(home, "backup", "configuration.json"), JSON.stringify({ version: 1, enabled: true,
      source: backupSource, key: Buffer.alloc(32, 73).toString("base64url"),
      dest: { kind: "disk", path: disk }, disk: fs.statSync(disk).dev, projects: [],
    }), { mode: 0o600 });
  }
  const password = "fixture-helper";
  const keys = new Set(["KUVO_KEY_SAMPLE"]);
  const seed = Buffer.alloc(32, 94).toString("base64url");
  let identity = { key: seed, sign: seed, secret: seed };
  let studio;
  let sawCompletion = false;
  if (member) {
    const setMac = roster => { roster.boxes[1].kind = "mac"; };
    studio = await computer("Studio");
    const { main } = seedPeerSetup(studio.home, relay.url, 1, 2, undefined, {}, setMac);
    seedPeerSetup(home, relay.url, 2, 2, undefined, {}, setMac);
    const file = path.join(home, "run", "link.json");
    const { key, secret, sign, ...link } = readJSON(file);
    identity = { key, secret, sign };
    write(file, JSON.stringify(link), { mode: 0o600 });
    const completionFile = path.join(receipts, `${operation}.json`);
    // The first completion arrives. Lose any repeat, as when the return path
    // survives briefly after the path to the main computer goes away.
    relay.intercept(null, Buffer.from(main.address, "base64url"), ({ from, payload }) => {
      if (!fs.existsSync(completionFile)) return false;
      const completion = readJSON(completionFile);
      if (!from.equals(relayAddress(Buffer.from(completion.secret, "base64url")))
        || !payload.equals(Buffer.from(completion.done, "base64url").subarray(17))) return false;
      if (sawCompletion) return true;
      sawCompletion = true;
      return false;
    });
  }
  const helper = http.createServer(async (req, res) => {
    const bytes = [];
    for await (const chunk of req) bytes.push(chunk);
    const input = JSON.parse(Buffer.concat(bytes).toString() || "{}");
    const send = (status, value) => res.writeHead(status, { "content-type": "application/json", "x-kuvo-host-version": "1" }).end(JSON.stringify(value));
    if (req.url === "/hello") {
      const proof = createHmac("sha256", password).update(`kuvo-host-hello\0${input.nonce}\0${req.headers.host}`).digest("hex");
      return send(200, { proof });
    }
    if (req.headers.authorization !== `Bearer ${password}`) return send(401, {});
    if (req.url === "/link/identity") return send(200, identity);
    if (req.url === "/keys/names") return send(200, { names: [...keys] });
    if (req.url === "/keys/delete") {
      if (!keys.delete(input.name) || fs.existsSync(marker)) return send(409, {});
      fs.appendFileSync(steps, "helper\n");
      return send(200, {});
    }
    send(404, {});
  });
  await new Promise(resolve => helper.listen(0, "127.0.0.1", resolve));
  const keeperFile = path.join(home, "run", "keeper.json");
  const keeperScript = path.join(root, "keeper.mjs");
  write(keeperScript, `import fs from "node:fs";
import http from "node:http";
const [record, marker, work, steps, disk, unplugged] = process.argv.slice(3);
const keeper = http.createServer((req, res) => {
  if (req.method !== "POST" || req.url !== "/stop" || req.headers.authorization !== "Bearer fixture-keeper") {
    return res.writeHead(403).end();
  }
  if (JSON.parse(fs.readFileSync(marker)).phase !== "stopping" || !fs.existsSync(work)) {
    return res.writeHead(409).end();
  }
  if (${resumeWithoutHelper}) {
    if (!fs.readFileSync(steps, "utf8").includes("keeper-blocked")) fs.appendFileSync(steps, "keeper-blocked\\n");
    return res.writeHead(409).end();
  }
  if (disk) fs.renameSync(disk, unplugged);
  fs.appendFileSync(steps, "keeper\\n");
  res.writeHead(204, { Connection: "close" }).end(() => keeper.close());
});
keeper.listen(0, "127.0.0.1", () => fs.writeFileSync(record,
  JSON.stringify({ pid: process.pid, url: "http://127.0.0.1:" + keeper.address().port, password: "fixture-keeper" }), { mode: 0o600 }));
`);
  const keeper = launch(process.execPath, [keeperScript, "--box", keeperFile, marker, work, steps,
    ...(diskDisconnects ? [disk, unplugged] : [])], env, root);
  const tools = path.join(env.HOME, "tools");
  // Use a fixture tool on this test account. It cannot reach the account Keychain.
  const checkIdentityTiming = member
    ? `[ ! -e '${app}' ] && [ -f '${path.join(receipts, `erase-${operation}`, "Chats", "chat")}' ] && /usr/bin/grep -q '"phase":"detached"' '${marker}'`
    : `[ -f '${work}' ] && /usr/bin/grep -q '"phase":"stopping"' '${marker}'`;
  write(path.join(tools, "security"), `#!/bin/sh
set -eu
[ "$1" = delete-generic-password ] && [ "$3" = '${id}.phone-link' ]
${checkIdentityTiming}
printf 'keychain %s\\n' "$5" >> '${steps}'
`, { mode: 0o700 });
  write(path.join(home, "run", "host.json"), JSON.stringify({
    formatVersion: 1, password, url: `http://127.0.0.1:${helper.address().port}`,
  }), { mode: 0o600 });
  write(path.join(home, "run", "mac-link.json"), JSON.stringify({ phones: true, own: true, relay: relay.url }));
  const residentEnv = {
    ...env, KUVO_BOX: "mac", KUVO_KEYS_ON_HOST: "1", KUVO_ENGINE_CONFIG: path.join(app, "engine-config"),
    KUVO_TEST_UNINSTALL_TOOLS: tools, OPENCODE_PASSWORD: "fixture-serve",
  };
  const resident = startBox({ binary: diskDisconnects ? backupRelease : binary, home, relay, env: residentEnv });
  t.after(async () => {
    await Promise.all([resident.stop(), keeper.stop()]);
    helper.closeAllConnections();
    await new Promise(resolve => helper.close(resolve));
    fs.rmSync(root, { recursive: true, force: true });
  });
  await until(() => fs.existsSync(keeperFile), "The test app's keeper did not start.");
  const record = await resident.ready();
  const role = member ? "member" : "primary";
  const before = await until(async () => {
    const reply = await request(record, "GET", "kuvo/setup");
    return reply.json?.you?.role === role && reply;
  }, () => `The app did not load its setup. ${resident.log()}`, 15000);
  const { setup, you } = before.json;
  let ask = (...args) => request(record, ...args);
  if (member) {
    ask = studio.connect(await studio.start().ready());
    await until(() => leases.leaseFor(setup), "The main did not acquire the relay lease.");
  }
  const route = `kuvo/computers/${you.key}/${member ? "unlink-and-wipe" : "unlink"}`;
  const requested = await ask("POST", route, { operation }, fromMac);
  assert.equal(requested.status, 200, requested.text);
  assert.equal(requested.json.removal?.state, "wipe-pending", requested.text);
  assert.equal(requested.json.offer, undefined, requested.text);
  const bundle = path.join(root, "Fixture.app");
  write(path.join(bundle, "Contents", "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>${id}</string></dict></plist>`);
  const install = async () => {
    const process = boxCommand(binary, root, env, relay, ["install", "--status", "--root", ".kuvo-code", "--app", bundle],
      { KUVO_HOME: path.join(env.HOME, ".kuvo-code"), KUVO_TEST_UNINSTALL_TOOLS: tools }, "pipe");
    let stdout = "";
    process.child.stdout.setEncoding("utf8").on("data", text => { stdout += text; });
    process.child.stdin.end();
    assert.equal((await process.exited).code, 0, stdout + process.log());
    return JSON.parse(stdout);
  };
  let status;
  if (resumeWithoutHelper) {
    await until(() => fs.existsSync(steps) && fs.readFileSync(steps, "utf8").includes("keeper-blocked"),
      () => `The app did not save its stopping receipt. ${resident.log()}`);
    assert.equal(readJSON(marker).phase, "stopping");
    assert.equal(keys.size, 0);
    assert.equal(fs.readFileSync(work, "utf8"), "old app data");
    await Promise.all([resident.stop(), keeper.stop()]);
    fs.rmSync(keeperFile, { force: true });
    helper.closeAllConnections();
    await new Promise(resolve => helper.close(resolve));
    status = await install();
  }
  const identityCleared = "keychain key\nkeychain secret\nkeychain sign\n";
  if (diskDisconnects) {
    const diagnostic = path.join(home, "run", "uninstall.log");
    await until(() => fs.existsSync(diagnostic) && fs.readFileSync(diagnostic, "utf8").includes(disk),
      () => `The stopped wipe did not report the unavailable backup. ${resident.log()}`, 20_000);
    assert.equal(fs.readFileSync(steps, "utf8"), "helper\nkeeper\n" + identityCleared);
    assert.equal(readJSON(marker).phase, "stopping");
    assert.equal(fs.readFileSync(work, "utf8"), "old app data");
    const point = readSetup(path.join(home, "run", "link.json")).localWipe.backup;
    const archive = path.join("kuvo-backups", backupSource, `${point.id}.kuvo`);
    const saved = fs.readFileSync(path.join(unplugged, archive));
    await resident.exited;
    await until(() => !fs.existsSync(app + "-wipe.lock"), "The released wipe worker still holds the operation.");
    fs.rmSync(keeperFile, { force: true });
    // The new installer, not the old backup writer, must refuse to cross the
    // erase commit while the journaled point is still unavailable.
    const unavailable = await install();
    assert.deepEqual([unavailable.verdict, unavailable.verb, unavailable.offer], ["waits", null, undefined]);
    assert.equal(readJSON(marker).phase, "stopping");
    assert.equal(fs.readFileSync(work, "utf8"), "old app data");
    assert.equal(fs.readFileSync(steps, "utf8"), "helper\nkeeper\n" + identityCleared);
    fs.renameSync(unplugged, disk);
    status = await install();
    assert.deepEqual(fs.readFileSync(path.join(disk, archive)), saved);
  }
  await until(() => fs.existsSync(marker) && !readJSON(marker).phase,
    () => `The app-owned wipe did not finish. ${resident.log()}`, 20000);
  if (!resumeWithoutHelper) assert.equal((await keeper.exited).code, 0, keeper.log());
  assert.deepEqual(readJSON(marker), { setup, operation, formatVersion: 1 });
  assert.equal(fs.existsSync(app), false);
  assert.equal(fs.readFileSync(outside, "utf8"), "keep this");
  assert.equal(fs.readFileSync(steps, "utf8"),
    `helper\n${resumeWithoutHelper ? "keeper-blocked" : "keeper"}\n${identityCleared.repeat(diskDisconnects ? 2 : 1)}`);
  if (member) {
    const primaryLink = path.join(studio.home, "run", "link.json");
    await until(() => readSetup(primaryLink).shared.membershipAndAccess.value.removals[you.key]?.delivered,
      "The main did not accept the app member's completion.");
    await until(() => !fs.existsSync(path.join(receipts, `${operation}.json`)), "The app member did not retire its acknowledgment.", 25000);
    assert.equal(sawCompletion, true);
  }
  status ??= await install();
  assert.deepEqual([status.verdict, status.verb, status.offer, status.wipeReceipt], member
    ? ["fresh", "new", undefined, undefined]
    : ["fresh", null, "reinstall-local", { setup, operation }]);
}

test("the installer waits for an authorized wipe before offering reinstall", {
  skip: process.platform === "win32" && "Windows wipe startup still belongs to 8.1.",
  timeout: 45000,
}, async t => {
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const receipts = path.join(env.HOME, ".kuvo-code-removal-receipts");
  const marker = path.join(receipts, "last-setup-wipe");
  const setup = "set_" + Buffer.alloc(16, 38).toString("base64url");
  const operation = Buffer.alloc(16, 39).toString("base64url");
  const args = ["install", "--status", "--root", ".kuvo-code"];
  if (process.platform === "darwin") {
    const bundle = path.join(root, "Fixture.app");
    write(path.join(bundle, "Contents", "Info.plist"),
      '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>run.kuvo.code.wipe-test</string></dict></plist>');
    args.push("--app", bundle);
  }
  const status = async () => {
    const child = boxCommand(boxBinary(), root, env, { url: "ws://127.0.0.1:1" }, args, { KUVO_HOME: home }, "pipe");
    let stdout = "";
    child.child.stdout.setEncoding("utf8").on("data", text => { stdout += text; });
    child.child.stdin.end();
    assert.equal((await child.exited).code, 0, stdout + child.log());
    return JSON.parse(stdout);
  };
  const link = path.join(home, "run", "link.json");
  const pending = JSON.stringify({ setup: { id: setup, role: "primary" }, localWipe: { setup, operation } });
  write(link, pending);
  write(path.join(home, "run", "off"), "");
  write(path.join(home, "data", "old-session"), "old work");
  const before = await status();
  assert.deepEqual([before.verdict, before.verb, before.offer], ["waits", null, undefined]);
  assert.equal(fs.readFileSync(link, "utf8"), pending);
  assert.equal(fs.existsSync(marker), false);

  const { dev, ino } = fs.lstatSync(home, { bigint: true });
  write(marker, JSON.stringify({ setup, operation, source: `${dev}:${ino}`, phase: "erasing" }), { mode: 0o600 });
  fs.chmodSync(receipts, 0o700);
  const old = path.join(receipts, `erase-${operation}`);
  fs.renameSync(home, old);
  const replacement = path.join(home, "desktop", "fixture");
  write(replacement, "new work");
  const lock = home + "-wipe.lock";
  write(path.join(lock, `owner-${process.pid}-${"a".repeat(16)}`), "");
  try {
    const held = await status();
    assert.deepEqual([held.verdict, held.verb, held.offer], ["waits", null, undefined]);
    assert.equal(fs.readFileSync(path.join(old, "data", "old-session"), "utf8"), "old work");
  } finally {
    fs.rmSync(lock, { recursive: true });
  }
  const replacementStamp = fs.lstatSync(home, { bigint: true });
  write(marker, JSON.stringify({ setup, operation, source: `${replacementStamp.dev}:${replacementStamp.ino}`, phase: "erasing" }));
  const mismatched = await status();
  assert.deepEqual([mismatched.verdict, mismatched.verb, mismatched.offer], ["waits", null, undefined]);
  assert.equal(fs.readFileSync(path.join(old, "data", "old-session"), "utf8"), "old work");
  write(marker, JSON.stringify({ setup, operation, source: `${dev}:${ino}`, phase: "erasing" }));
  for (let attempt = 0; attempt < 2; attempt++) {
    const after = await status();
    assert.deepEqual([after.verdict, after.verb, after.offer, after.wipeReceipt],
      ["fresh", null, "reinstall-local", { setup, operation }]);
    assert.equal(fs.existsSync(old), false);
    assert.equal(fs.readFileSync(replacement, "utf8"), "new work");
    assert.equal(fs.existsSync(link), false);
    assert.deepEqual(readJSON(marker), { setup, operation, formatVersion: 1 });
  }
});

test("a Rust wipe resumes against its detached directory and leaves a replacement alone", {
  skip: process.platform === "win32" && "The Rust stopped-machine recovery command.",
}, async t => {
  const root = fs.realpathSync(scratch());
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const receipts = path.join(env.HOME, ".kuvo-code-removal-receipts");
  const operation = Buffer.alloc(16, 91).toString("base64url");
  const setup = "set_" + Buffer.alloc(16, 15).toString("base64url");
  const marker = path.join(receipts, "last-setup-wipe");
  const detached = path.join(receipts, `erase-${operation}`);
  write(path.join(detached, "old.txt"), "old installation");
  write(path.join(home, "new.txt"), "new installation");
  fs.chmodSync(receipts, 0o700);
  const journal = source => {
    write(marker, JSON.stringify({ setup, operation, source, phase: "erasing", formatVersion: 1 }));
    fs.chmodSync(marker, 0o600);
  };
  const run = async () => {
    const child = boxCommand(boxBinary(), home, env, { url: "ws://127.0.0.1:1" }, ["wipe-member"]);
    t.after(() => child.stop());
    child.child.stdin.end();
    return { ...await child.exited, log: child.log() };
  };
  const identity = p => { const { dev, ino } = fs.lstatSync(p, { bigint: true }); return `${dev}:${ino}`; };
  journal(identity(home));
  const refused = await run();
  assert.equal(refused.code, 1, refused.log);
  assert.match(refused.log, /The folder to erase has changed\./);
  assert.equal(fs.existsSync(detached), true);
  journal(identity(detached));
  const finished = await run();
  assert.equal(finished.code, 0, finished.log);
  assert.equal(fs.existsSync(detached), false);
  assert.equal(fs.readFileSync(path.join(home, "new.txt"), "utf8"), "new installation");
  assert.deepEqual(readJSON(marker), { setup, operation, formatVersion: 1 });
});

test("the main revokes an offline computer once and keeps the unlink receipt after restart", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const other = await computer("Lab", applicant);
  const mainProcess = main.start();
  const ask = main.connect(await mainProcess.ready());
  const original = await ask("GET", "kuvo/setup");
  assert.equal(original.status, 200, original.text);
  const { setup, you } = original.json;
  const code = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(code.status, 201, code.text);
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  // The resident on Lab has never started, so it cannot acknowledge the operation yet.
  const link = () => readSetup(path.join(main.home, "run", "link.json"));
  const view = await ask("GET", "kuvo/setup");
  const key = view.json.computers.find(computer => computer.name === "Lab").key;
  const operation = Buffer.alloc(16, 55).toString("base64url");
  const method = "POST";
  const route = `kuvo/computers/${key}/unlink`;
  const removed = await ask(method, route, { operation }, fromMac);
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual(removed.json.removal, { operation, state: "unlinked", accessRemoved: true });
  assert.equal(removed.json.setup, setup);
  assert.equal(removed.json.status, "committed");
  assert.equal(typeof removed.json.proof.d, "string");
  assert.equal(typeof removed.json.proof.s, "string");
  const accepted = link().shared.membershipAndAccess;
  assert.deepEqual(accepted.value.boxes.map(peer => peer.key), [you.key]);
  assert.deepEqual(accepted.value.left, [key]);
  assert.equal(accepted.value.removalRevisions[key], 1);
  assert.equal(accepted.value.removals[key].wipe, false);
  assert.equal(accepted.value.removals[key].delivered, undefined);

  await mainProcess.stop();
  const after = main.connect(await main.start().ready());
  const replay = await after(method, route, { operation }, fromMac);
  assert.equal(replay.status, 200, replay.text);
  assert.deepEqual(replay.json, removed.json);
  assert.equal(link().shared.membershipAndAccess.sequence, accepted.sequence);
  const conflict = await after(method, route, { operation: Buffer.alloc(16, 99).toString("base64url") }, fromMac);
  assert.equal(conflict.status, 409, conflict.text);
});

test("a member forwards an unlink and receives the main’s saved decision", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Workshop");
  const other = await computer("Lab");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  for (const computer of [member, other]) {
    const offer = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
    assert.equal(offer.status, 201, offer.text);
    await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
    const joined = await computer.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  const ask = member.connect(await member.start().ready());
  const work = ["bots/bot_retained/notes.md", "agents/sessions/ses_retained/messages.json"]
    .map(relative => path.join(other.home, relative));
  for (const file of work) write(file, "local work");
  const target = other.connect(await other.start().ready());
  const load = home => readSetup(path.join(home, "run", "link.json"));
  const mainState = () => load(main.home).shared.membershipAndAccess;
  const [studio, workshop, lab] = mainState().value.boxes;
  assert.deepEqual([studio.name, workshop.name, lab.name], ["Studio", "Workshop", "Lab"]);
  await until(() => load(member.home).shared?.membershipAndAccess?.value.boxes.some(peer => peer.key === lab.key),
    "The member did not see Lab before unlinking it.");
  const route = `kuvo/computers/${lab.key}/unlink`;
  const operation = Buffer.alloc(16, 151).toString("base64url");
  let dropped = false;
  const resume = relay.intercept(Buffer.from(studio.address, "base64url"), Buffer.from(workshop.address, "base64url"), () => {
    dropped ||= mainState().value.removals?.[lab.key]?.operation === operation;
    return true;
  });
  const pending = ask("POST", route, { operation }, fromMac);
  let early;
  pending.then(answer => { early = answer; });
  try {
    await until(() => {
      assert.ok(!early, early?.text);
      return dropped;
    }, "The main did not publish the forwarded unlink.");
  } finally {
    resume();
  }
  const answered = await pending;
  assert.equal(answered.status, 200, answered.text);
  assert.deepEqual(answered.json.removal, { operation, state: "unlinked", accessRemoved: true });
  await until(() => mainState().value.removals[lab.key].delivered
    && load(member.home).shared?.membershipAndAccess?.value.removals?.[lab.key]?.delivered,
    "Lab's acknowledgment did not reach both remaining computers.");
  const released = (await target("GET", "kuvo/setup")).json;
  assert.notEqual(released.setup, setup);
  assert.equal(released.you.role, "primary");
  assert.deepEqual(released.computers.map(peer => peer.key), [released.you.key]);
  assert.deepEqual(load(other.home).phones, []);
  assert.deepEqual(work.map(file => fs.readFileSync(file, "utf8")), ["local work", "local work"]);
  assert.deepEqual((await ask("GET", "kuvo/setup")).json.computers.map(peer => peer.key), [studio.key, workshop.key]);
  const accepted = mainState();
  const replay = await primary("POST", route, { operation }, fromMac);
  assert.equal(replay.status, 200, replay.text);
  assert.deepEqual(replay.json, answered.json);
  assert.equal(mainState().sequence, accepted.sequence);
  assert.deepEqual(accepted.value.left, [lab.key]);
});

test("unlinking the main of two computers hands its role to the other, which unlinks it", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t, { handover: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const primary = studio.connect(await studio.start().ready());
  const accepted = (await primary("GET", "kuvo/setup")).json;
  const offer = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(offer.status, 201, offer.text);
  await until(() => leases.leaseFor(accepted.setup), "Studio did not obtain the relay lease.");
  const joined = await lab.join(offer.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  const listed = async () => (await primary("GET", "kuvo/computers")).json.computers.find(row => row.key === accepted.you.key);
  await until(async () => (await listed())?.actions.find(action => action.id === "remove")?.removal?.handOver?.startsWith("Lab becomes the main computer first"),
    "Studio did not offer handing over to Lab.", 30000);
  const unlinked = await primary("POST", `kuvo/computers/${accepted.you.key}/unlink`, {}, fromMac, 30000);
  assert.equal(unlinked.status, 202, unlinked.text);
  assert.deepEqual(unlinked.json, { primary: labKey, epoch: accepted.epoch + 1, unlinking: true,
    removal: { state: "handing-over", accessRemoved: false }, message: "Lab is becoming the main computer. Then Studio is unlinked." });
  const labLink = () => readSetup(path.join(lab.home, "run", "link.json"));
  await until(() => {
    const roster = labLink().shared?.membershipAndAccess?.value;
    return roster && !roster.boxes.some(peer => peer.key === accepted.you.key) && roster.left?.includes(accepted.you.key);
  }, "Lab did not unlink the old main once it led.", 45000);
  await until(() => labLink().unlinkAfterHandover === undefined, "Lab did not forget the finished unlink.");
  await until(async () => (await primary("GET", "kuvo/setup")).json.setup !== accepted.setup,
    "Studio did not let the setup go.", 30000);
});

test("a paired device unlinks a computer through a member, decided once on the main", {
  timeout: 150000, skip: !hasWire() && "Provide the stored release Noise fixture",
}, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Workshop");
  const others = [await computer("Lab"), await computer("Shed")];
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  for (const computer of [member, ...others]) {
    const offer = await primary("POST", "kuvo/computers/add/code", {}, fromMac);
    assert.equal(offer.status, 201, offer.text);
    await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
    const joined = await computer.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  const ask = member.connect(await member.start().ready());
  const keyOf = name => primary("GET", "kuvo/setup").then(reply => reply.json.computers.find(peer => peer.name === name).key);
  const [lab, shed] = [await keyOf("Lab"), await keyOf("Shed")];
  await until(async () => (await ask("GET", "kuvo/setup")).json.computers?.some(peer => peer.key === shed),
    "Workshop did not see every computer.");
  // The app on another computer, paired with the setup, reaches Workshop.
  const connect = session => relayDesktop(t, relay, member, ask, Buffer.alloc(32, 95), session, "Laptop", { pairOn: primary });
  let phone = await connect(418);
  const decisionOf = operation => path.join(main.home, "run", "owned-data", "mutations",
    createHash("sha256").update(JSON.stringify(["scoped-forward", setup, operation])).digest("base64url") + ".json");
  const operation = Buffer.alloc(16, 152).toString("base64url");
  const removed = await phone.ask("POST", `kuvo/computers/${lab}/unlink`, { operation }).catch(error => error);
  const decision = await until(() => fs.existsSync(decisionOf(operation)) && readJSON(decisionOf(operation)).answer && readJSON(decisionOf(operation)),
    "The main did not keep its decision.");
  assert.equal(decision.forward.kind, "forwardedPrimaryDecisions");
  assert.deepEqual(decision.forward.ref, { kind: "membershipAndAccess", id: lab });
  assert.deepEqual(decision.forward.submitter, { kind: "paired", key: phone.key, pairing: phone.pairing });
  assert.equal(decision.answer.status, 200);
  // The same operation again is answered as it was decided. (The TypeScript member ends a
  // device's session when the roster changes; the app connects again.)
  if (removed.status === undefined) phone = await connect(419);
  else assert.deepEqual(removed.json, decision.answer.value);
  const again = await phone.ask("POST", `kuvo/computers/${lab}/unlink`, { operation });
  assert.equal(again.status, 200, JSON.stringify(again.json));
  assert.deepEqual(again.json, decision.answer.value);
  // The main hears first that the device lost access, before Workshop does: it decides the
  // device's next unlink once, as refused, and Shed stays.
  const secretOf = home => Buffer.from(readSetup(path.join(home, "run", "link.json")).secret, "base64url");
  const resume = relay.intercept(relayAddress(secretOf(main.home)), relayAddress(secretOf(member.home)), () => true);
  const late = Buffer.alloc(16, 153).toString("base64url");
  try {
    const revoked = await primary("POST", "kuvo/phones/remove", { phones: [{ key: phone.key, pairing: phone.pairing }] }, fromMac);
    assert.equal(revoked.status, 200, revoked.text);
    phone.ask("POST", `kuvo/computers/${shed}/unlink`, { operation: late }).catch(() => {});
    await until(() => fs.existsSync(decisionOf(late)) && readJSON(decisionOf(late)).answer,
      "The main did not decide the revoked device's unlink.", 30000);
  } finally {
    resume();
  }
  const refusal = readJSON(decisionOf(late));
  assert.equal(refusal.answer.status, 409);
  assert.equal(refusal.answer.value.message, "The submitting device no longer has access. Check the record before sending again.");
  assert.ok((await primary("GET", "kuvo/setup")).json.computers.some(peer => peer.key === shed));
});

test("an app's access ends on every computer with the computer that let it in", {
  timeout: 150000, skip: !hasWire() && "Provide the stored release Noise fixture",
}, async t => {
  const { computer, leases, relay } = await bench(t);
  const [studio, workshop, lab] = [await computer("Studio"), await computer("Workshop"), await computer("Lab")];
  const main = studio.connect(await studio.start().ready());
  const setup = (await main("GET", "kuvo/setup")).json.setup;
  for (const each of [workshop, lab]) {
    const offer = await main("POST", "kuvo/computers/add/code", {}, fromMac);
    assert.equal(offer.status, 201, offer.text);
    await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
    const joined = await each.join(offer.json.code);
    assert.equal(joined.code, 0, joined.log);
  }
  const member = workshop.connect(await workshop.start().ready());
  const running = lab.start();
  const gone = lab.connect(await running.ready());
  const key = (await gone("GET", "kuvo/setup")).json.you.key;
  const app = (box, ask, seed, session, name, pairOn) => relayDesktop(t, relay, box, ask, Buffer.alloc(32, seed), session, name, { pairOn });
  // Lab's app reaches both of the others, and Studio's own reaches Workshop.
  const onStudio = await app(studio, main, 95, 431, "Lab app", gone);
  const onWorkshop = await app(workshop, member, 95, 432, "Lab app", gone);
  const own = await app(workshop, member, 96, 433, "Studio app", main);
  for (const each of [onStudio, onWorkshop, own]) assert.equal((await each.ask("GET", "kuvo/phones")).status, 200);

  // Lab is off, so it can't say anything itself.
  await running.stop();
  const removed = await main("POST", `kuvo/computers/${key}/unlink`, { operation: Buffer.alloc(16, 154).toString("base64url") }, fromMac);
  assert.equal(removed.status, 200, removed.text);
  const devices = box => readSetup(path.join(box.home, "run", "link.json")).shared.membershipAndAccess.value.devices;
  assert.deepEqual([devices(studio).phones.map(each => each.key), devices(studio).removed], [[own.key], []]);
  for (const ask of [main, member]) {
    await until(async () => {
      const phones = (await ask("GET", "kuvo/phones")).json.phones.map(each => each.key);
      return phones.length === 1 && phones[0] === own.key;
    }, "The app of the computer that was removed still has access.", 30000);
  }
  // Neither what was open nor a new code: it can't bring a computer in.
  for (const each of [onStudio, onWorkshop]) {
    const answer = await each.ask("POST", "kuvo/computers/add/code", {}).catch(error => error);
    assert.notEqual(answer.status, 201, "it made a code to add a computer");
  }
});

test("an app whose computer left is refused by every computer, and one from before the record is let in again by its own", { timeout: 90000 }, async t => {
  const { computer, relay } = await bench(t);
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const keyed = (n, by) => ({ key: Buffer.alloc(32, n).toString("base64url"), name: `App ${n}`, pairing: `pairing${n}`, kind: "desktop", ...by && { by } });
  // Studio's own, one saved before its computer was recorded, and one whose computer an older main removed.
  const seeded = value => { value.devices.phones = [keyed(31, value.boxes[0].key), keyed(32), keyed(33, Buffer.alloc(32, 99).toString("base64url"))]; };
  for (const [index, box] of [studio, lab].entries()) seedPeerSetup(box.home, relay.url, index + 1, 2, undefined, {}, seeded);
  const listed = async ask => (await ask("GET", "kuvo/phones")).json.phones.map(each => each.name);
  const saved = box => readSetup(path.join(box.home, "run", "link.json")).shared.membershipAndAccess;

  // While the main is away, Lab refuses the one whose computer left by itself. The other keeps its access
  // until the main ends it, as its main may be of a release that doesn't record an app's computer.
  const there = lab.connect(await lab.start().ready());
  assert.deepEqual(await listed(there), ["App 31", "App 32"]);
  assert.equal(saved(lab).sequence, 1);
  const running = studio.start();
  let here = studio.connect(await running.ready());
  await until(() => saved(studio).sequence === 2 && saved(lab).sequence === 2, "They stayed in the setup's list.", 45000);
  for (const box of [studio, lab]) assert.deepEqual(saved(box).value.devices, { phones: [keyed(31, saved(box).value.boxes[0].key)], removed: [] });

  // The app of one of them asks its own computer, as it does by itself once it's turned away.
  const again = await there("POST", "kuvo/devices/pair", { key: keyed(32).key, kind: "desktop", name: "App 32" }, { "x-kuvo-from": "app" });
  assert.equal(again.status, 200, again.text);
  assert.notEqual(again.json.pairing, keyed(32).pairing);
  assert.equal(saved(studio).value.devices.phones[1].by, saved(studio).value.boxes[1].key);
  await until(async () => (await listed(there)).length === 2, "Lab did not hear of its app.", 30000);
  // Nothing more to save or send after a restart.
  await running.stop();
  here = studio.connect(await studio.start().ready());
  assert.deepEqual(await listed(here), ["App 31", "App 32"]);
  assert.equal(saved(studio).sequence, 3);
});

// An app asks its own computer once when a computer turns it away, and not again while it's told it's paired
// (`Boxes::settle`): each turning away has to be one that asking once ends.
for (const [first, words] of [["Lab", "a member"], ["Studio", "the main computer"]]) {
  test(`apps keep their access through an update that ${words} has first`, {
    timeout: 200000, skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const old = boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN);
    const { computer, relay } = await bench(t);
    const boxes = { Studio: await computer("Studio", old), Lab: await computer("Lab", old) };
    const [asks, running] = [{}, {}];
    for (const [index, box] of Object.values(boxes).entries()) seedPeerSetup(box.home, relay.url, index + 1, 2);
    const saved = name => readSetup(path.join(boxes[name].home, "run", "link.json")).shared.membershipAndAccess;
    const start = async (name, program) => {
      await running[name]?.stop();
      running[name] = boxes[name].start(program);
      asks[name] = boxes[name].connect(await running[name].ready());
    };
    const takes = async (name, app) => (await asks[name]("GET", "kuvo/phones")).json.phones.some(each => each.key === app.key);
    const pair = app => asks[app.on]("POST", "kuvo/devices/pair", { key: app.key, kind: "desktop", name: app.name }, { "x-kuvo-from": "app" });
    const apps = Object.keys(boxes).map((on, index) => ({ on, name: `${on} app`, key: Buffer.alloc(32, 61 + index).toString("base64url"), again: 0 }));
    // What each app does by itself: turned away anywhere, it asks its own computer, once.
    const settled = async () => {
      for (const app of apps) {
        if (!await takes("Studio", app) || !await takes("Lab", app)) {
          app.again += 1;
          let answer;
          await until(async () => (answer = await pair(app)).status !== 503, () => `${app.name} can't ask: ${answer?.text}`, 60000, 1000);
          assert.equal(answer.status, 200, answer.text);
        }
      }
      for (const app of apps) for (const name of Object.keys(boxes)) await until(() => takes(name, app), () => `${app.name} stays locked out of ${name}: ${JSON.stringify([saved("Studio"), saved("Lab")].map(each => [each.sequence, each.value.devices]))}\n${running[name].log()}`, 30000);
      await until(() => saved("Lab").sequence === saved("Studio").sequence, "Lab did not hear of the last change.", 30000);
    };
    for (const name of Object.keys(boxes)) await start(name, old);
    for (const app of apps) {
      let answer;
      await until(async () => (answer = await pair(app)).status === 200, () => `${app.name} was not paired: ${answer?.text}`, 60000, 1000);
    }
    await settled();
    // (Beta.104 was the last that doesn't record who let an app in: after a later one, none has to ask again.)
    if (saved("Studio").value.devices.phones.some(each => "by" in each)) return t.skip("This release records it: supply beta.104 or earlier.");

    for (const name of [first, ...Object.keys(boxes).filter(each => each !== first)]) {
      const before = apps.map(app => app.again);
      await start(name, boxBinary());
      if (name === "Lab") {
        // Nothing changes with a member: the same access, and an app that asks is told the same.
        const list = saved("Studio");
        for (const app of apps) assert.ok(await takes("Lab", app), `Lab turned ${app.name} away.`);
        await until(async () => (await pair(apps[1])).status === 200, "Lab can't ask the main computer.", 60000, 1000);
        await settled();
        assert.deepEqual(apps.map(app => app.again), before);
        assert.deepEqual(saved("Studio"), list);
      } else {
        // The main one ends those it has no computer for, once, and each is back after asking once.
        await until(() => saved("Studio").value.devices.phones.length === 0, "The main computer kept them.", 60000);
        for (const app of apps) for (const name of Object.keys(boxes)) await until(async () => !await takes(name, app), `${name} still takes ${app.name}.`, 30000);
        await settled();
        assert.deepEqual(apps.map((app, index) => app.again - before[index]), [1, 1]);
      }
    }
    const { devices, boxes: members } = saved("Lab").value;
    assert.deepEqual(devices.phones.map(each => each.by).sort(), members.map(each => each.key).sort());
    assert.deepEqual(devices.removed, []);
  });
}

test("a released computer enrolls again, keeping work done after unlink", {
  timeout: 120000,
}, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const other = await computer("Lab", applicant);
  const ask = main.connect(await main.start().ready());
  const initial = await ask("GET", "kuvo/setup");
  const setup = initial.json.setup;
  const invite = () => ask("POST", "kuvo/computers/add/code", {}, fromMac);
  const firstCode = await invite();
  assert.equal(firstCode.status, 201, firstCode.text);
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  const first = await other.join(firstCode.json.code);
  assert.equal(first.code, 0, first.log);
  const readLink = home => readSetup(path.join(home, "run", "link.json"));
  const database = path.join(other.home, "data", "opencode", "opencode.db");
  fs.mkdirSync(path.dirname(database), { recursive: true });
  const initialize = new DatabaseSync(database);
  initialize.exec("PRAGMA journal_mode=WAL; CREATE TABLE session (id TEXT PRIMARY KEY, title TEXT); INSERT INTO session VALUES ('kept', 'Before unlink');");
  initialize.close();
  const resident = other.start();
  const local = other.connect(await resident.ready());
  // Opening the storage page is the first actual artifact use in the Rust box.
  // This case deliberately rewrites an existing disposable index after unlink.
  const storage = await local("GET", "kuvo/artifacts/storage");
  assert.equal(storage.status, 200, storage.text);
  const usageFile = path.join(other.home, "agents", "usage", "settings.json");
  const usageScope = () => fs.existsSync(usageFile) && readJSON(usageFile).setup;
  if (applicant.typescript) {
    await until(() => usageScope() === setup, "Usage settings did not follow the initial setup.");
  }
  const old = await local("GET", "kuvo/setup");
  const key = old.json.you.key;
  const priorSign = readLink(main.home).shared.membershipAndAccess.value.boxes
    .find(peer => peer.key === key).sign;
  const desktop = Buffer.alloc(32, 67).toString("base64url");
  const paired = await ask("POST", "kuvo/devices/pair", { key: desktop, kind: "desktop", name: "Retired desktop" },
    { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  const revoked = { key: desktop, pairing: paired.json.pairing };
  const revoke = await ask("POST", "kuvo/phones/remove", { phones: [revoked] }, fromMac);
  assert.equal(revoke.status, 200, revoke.text);
  await until(() => readLink(other.home).shared?.membershipAndAccess?.value.devices?.removed
    ?.some(grant => grant.key === desktop && grant.pairing === revoked.pairing),
    "The departing computer did not receive the device revocation.");
  const operation = Buffer.alloc(16, 21).toString("base64url");
  const removed = await ask("POST", `kuvo/computers/${key}/unlink`, { operation }, fromMac);
  assert.equal(removed.status, 200, removed.text);
  await until(() => {
    const state = readLink(other.home);
    return state.setup?.role === "primary" && state.setup.id !== setup
      && state.departedKey === key && !state.localUnlink
      && readLink(main.home).shared.membershipAndAccess.value.removals[key].delivered;
  }, () => `The unlink handshake did not complete.\n${resident.log()}`, 30000);

  const kept = await local("GET", "kuvo/setup");
  assert.equal(kept.status, 200, kept.text);
  assert.notEqual(kept.json.setup, setup);
  assert.deepEqual(kept.json.computers.map(row => [row.key, row.role]), [[key, "primary"]]);
  if (applicant.typescript) {
    await until(() => usageScope() === kept.json.setup, "Usage settings did not follow the standalone setup.");
  }
  const next = await invite();
  assert.equal(next.status, 201, next.text);
  const joinWith = process.env.KUVO_CONFORMANCE_REJOIN_BIN
    ? boxBinary(process.env.KUVO_CONFORMANCE_REJOIN_BIN) : applicant;
  const standalone = readLink(other.home);
  assert.deepEqual(standalone.formerDeviceRevocations[setup], [revoked]);
  assert.match(standalone.releasedScopedWork?.logical ?? "", /^[A-Za-z0-9_-]{43}$/,
    "unlink records the logical snapshot of a closed WAL database");
  if (!joinWith.typescript) {
    await resident.stop();
    const db = new DatabaseSync(database);
    db.exec("UPDATE session SET title = 'After unlink'");
    db.close();
    const payload = path.join(other.home, "artifacts", "retained-work.json");
    fs.mkdirSync(path.dirname(payload), { recursive: true });
    fs.writeFileSync(payload, '{"title":"Written after unlink"}', { flag: "wx" });
  }
  // The artifacts' store rewriting its database, as SQLite does on Windows, is not new work.
  const artifacts = path.join(other.home, "artifacts", "artifacts.db");
  assert.ok(fs.existsSync(artifacts), "the artifact storage route opened its database");
  fs.copyFileSync(artifacts, artifacts + ".rewrite");
  fs.renameSync(artifacts + ".rewrite", artifacts);
  const rejoined = await other.join(next.json.code, { resident: joinWith.typescript, joinWith });
  assert.equal(rejoined.code, 0, rejoined.log);
  if (!joinWith.typescript) {
    const reopened = new DatabaseSync(database, { readOnly: true });
    try { assert.equal(reopened.prepare("SELECT title FROM session WHERE id='kept'").get().title, "After unlink"); }
    finally { reopened.close(); }
    assert.equal(fs.readFileSync(path.join(other.home, "artifacts/retained-work.json"), "utf8"), '{"title":"Written after unlink"}');
  }
  const member = readLink(other.home);
  assert.equal(member.setup.id, setup);
  assert.equal(member.setup.role, "member");
  for (const field of ["key", "sign", "secret"]) {
    assert.notEqual(member[field], standalone[field], field);
  }
  const accepted = readLink(main.home).shared.membershipAndAccess.value;
  assert.deepEqual(accepted.left, [key]);
  assert.deepEqual(accepted.devices.removed, [revoked]);
  assert.ok(accepted.computerHistory.retiredSigns.includes(priorSign));
  assert.deepEqual(accepted.boxes.map(peer => peer.name), ["Studio", "Lab"]);
  assert.notEqual(accepted.boxes[1].key, key);
  const repeated = await other.join(next.json.code, { resident: joinWith.typescript, joinWith });
  assert.equal(repeated.code, 0, repeated.log);
  assert.equal(readLink(other.home).key, member.key);
  if (!joinWith.typescript) {
    const connect = other.connect(await other.start(joinWith).ready());
    const view = await connect("GET", "kuvo/setup");
    assert.equal(view.status, 200, view.text);
    assert.equal(view.json.setup, setup);
    assert.equal(view.json.you.role, "member");
    assert.equal(view.json.you.key, accepted.boxes[1].key);
  }
});

test("a Mac that left while its main computer was away tells it once it's back, its removal given up since", {
  skip: process.platform !== "darwin", timeout: 90000,
}, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Desk");
  const leading = main.start();
  const ask = main.connect(await leading.ready());
  const initial = (await ask("GET", "kuvo/setup")).json;
  const offered = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(offered.status, 201, offered.text);
  await until(() => leases.leaseFor(initial.setup), "The main computer did not claim a relay lease.");
  const joined = await member.join(offered.json.code);
  assert.equal(joined.code, 0, joined.log);
  let resident = member.start();
  const key = (await member.connect(await resident.ready())("GET", "kuvo/setup")).json.you.key;
  const state = () => readSetup(path.join(member.home, "run", "link.json"));
  // (A journal that can't be cleaned up holds its leaving until the main computer has gone.)
  const journal = path.join(member.home, "data", "opencode", "opencode.db-journal");
  write(path.join(member.home, "data", "opencode", "opencode.db"), "");
  fs.mkdirSync(journal);
  const removed = await ask("POST", `kuvo/computers/${key}/unlink`, {}, fromMac);
  assert.equal(removed.status, 200, removed.text);
  await until(() => state().localUnlink, () => `The member did not save the unlink fence.\n${resident.log()}`);
  await leading.stop();
  fs.rmdirSync(journal);
  await until(() => state().localUnlink?.completed, () => `The member did not leave.\n${resident.log()}`, 30000);
  await resident.stop();
  write(path.join(member.home, "box", "kind"), "mac");
  assert.equal(fs.existsSync(path.join(member.home, "run", "removal-asked.json")), false);
  resident = member.start();
  await resident.ready();
  await main.start().ready();
  await until(() => !state().localUnlink
    && readSetup(path.join(main.home, "run", "link.json")).shared.membershipAndAccess.value.removals[key].delivered,
  () => `The main computer was not told.\n${resident.log()}`, 45000);
});

test("a departing member clears credentials and keeps its work before acknowledging unlink", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const member = await computer("Desk", applicant);
  const ask = main.connect(await main.start().ready());
  const initial = (await ask("GET", "kuvo/setup")).json;
  const offered = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(offered.status, 201, offered.text);
  await until(() => leases.leaseFor(initial.setup), "The main computer did not claim a relay lease.");
  const joined = await member.join(offered.json.code);
  assert.equal(joined.code, 0, joined.log);

  const data = path.join(member.home, "data", "opencode");
  const database = path.join(data, "opencode.db");
  fs.mkdirSync(data, { recursive: true });
  const db = new DatabaseSync(database);
  db.exec("PRAGMA journal_mode=WAL; CREATE TABLE credential (secret TEXT); INSERT INTO credential VALUES ('test-secret'); CREATE TABLE session (title TEXT); INSERT INTO session VALUES ('Keep this session');");
  db.close();
  fs.writeFileSync(path.join(data, "auth.json"), "{}");
  const keys = path.join(member.home, "box", "keys");
  fs.mkdirSync(keys, { recursive: true });
  fs.writeFileSync(path.join(keys, "TEST_KEY"), "test-key");

  let resident = member.start();
  const local = member.connect(await resident.ready());
  const key = (await local("GET", "kuvo/setup")).json.you.key;
  // An invalid journal blocks cleanup. The departing Rust computer must keep
  // its removal fence across a resident restart and resume once it can scrub.
  const journal = database + "-journal";
  if (!applicant.typescript) fs.mkdirSync(journal);
  const removed = await ask("POST", `kuvo/computers/${key}/unlink`, {}, fromMac);
  assert.equal(removed.status, 200, removed.text);
  if (!applicant.typescript) {
    await until(() => readSetup(path.join(member.home, "run", "link.json")).localUnlink,
      () => `The member did not save the unlink fence.\n${resident.log()}`);
    assert.equal(readSetup(path.join(main.home, "run", "link.json"))
      .shared.membershipAndAccess.value.removals[key].delivered, undefined);
    await resident.stop();
    fs.rmdirSync(journal);
    resident = member.start();
    await resident.ready();
  }
  await until(() => {
    const mainState = readSetup(path.join(main.home, "run", "link.json"));
    const state = readSetup(path.join(member.home, "run", "link.json"));
    return state.setup.role === "primary" && state.setup.id !== initial.setup
      && !state.localUnlink && mainState.shared.membershipAndAccess.value.removals[key].delivered;
  }, () => `Unlink did not finish.\n${resident.log()}`, 30000);
  assert.equal(fs.existsSync(keys), false);
  assert.equal(fs.existsSync(path.join(data, "auth.json")), false);
  const kept = new DatabaseSync(database, { readOnly: true });
  try {
    assert.deepEqual(kept.prepare("SELECT secret FROM credential").all(), []);
    assert.equal(kept.prepare("SELECT title FROM session").get().title, "Keep this session");
  } finally {
    kept.close();
  }
  // A departed computer that starts again must leave its released work untouched,
  // or it could no longer rejoin without a merge.
  await resident.stop();
  resident = member.start();
  const restarted = member.connect(await resident.ready());
  const outputs = await restarted("GET", "kuvo/artifacts/storage");
  assert.equal(outputs.status, 200, outputs.text);
  const next = await ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(next.status, 201, next.text);
  const joinWith = process.env.KUVO_CONFORMANCE_REJOIN_BIN
    ? boxBinary(process.env.KUVO_CONFORMANCE_REJOIN_BIN) : applicant;
  if (!joinWith.typescript) await resident.stop();
  // Empty artifact infrastructure is not retained work, but actual writes in
  // that store after unlink also travel with a Rust computer.
  const lateArtifact = path.join(member.home, "artifacts", "late-output.json");
  fs.writeFileSync(lateArtifact, '{"title":"Written after unlink"}', { flag: "wx" });
  if (joinWith.typescript) {
    try {
      const changed = await member.join(next.json.code, { resident: true, joinWith });
      assert.equal(changed.code, 1, changed.log);
      assert.match(changed.log, /This computer has setup data/);
    } finally { fs.unlinkSync(lateArtifact); }
  }
  const rejoined = await member.join(next.json.code, { resident: joinWith.typescript, joinWith });
  assert.equal(rejoined.code, 0, rejoined.log);
  if (!joinWith.typescript) assert.equal(fs.readFileSync(lateArtifact, "utf8"), '{"title":"Written after unlink"}');
  const returned = readSetup(path.join(member.home, "run", "link.json"));
  assert.equal(returned.setup.id, initial.setup);
  assert.equal(returned.setup.role, "member");
  assert.notEqual(returned.key, key);
});
