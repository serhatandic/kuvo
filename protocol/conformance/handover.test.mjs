// Changing the main computer (`kuvo/setup/handover`): what the handover sheet reads when it can't.
// Real residents on the in-memory relay; one member stays stopped so a handover to it waits.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, readJSON, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const fromMac = { "x-kuvo-from": "mac" };
const CHANGED = "The main computer changed. Refresh your setup and try again.";

test("the handover sheet reads plain words, never a raw error, when the main computer can't change", {
  timeout: 120000, skip: boxBinary().typescript && "The reference words these through its forwarding; these are the Rust box's own.",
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
  assert.equal(first.json.message, "The chosen computer hasn't caught up with the main computer yet.");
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
