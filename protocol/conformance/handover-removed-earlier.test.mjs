// What becomes of a removed computer (`handover-removed`) where the relay or another computer is of an
// earlier release.
import { seedEarlierSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until } from "./adapter.mjs";
import { askedOf, pause, removalMail, usedInTurn } from "./used-in-turn.mjs";

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;

// An earlier relay keeps nothing for it, and says no more than that this computer isn't in the setup.
test("a computer the relay refuses asks it less and less, and is neither removed nor erased by what another says", {
  skip: process.platform === "win32", timeout: 300_000,
}, async t => {
  const { lab, attic, relay, leases } = await usedInTurn(t, { canonical: true });
  leases.keepNoRemovals();
  await lab.leads(2);
  await lab.process.stop();
  await attic.leads(2);
  await attic.removes(lab, true);
  // A 200 can still mean "handing-over". If Lab comes back while listed,
  // it can follow Attic and receive the approved wipe from its own main.
  // Here the relay must refuse Lab from its very first request.
  await until(() => leases.lease.roster?.[attic.key] && !leases.lease.roster[lab.key],
    "The relay never received Attic's roster without Lab", 60_000, 250);
  const from = leases.calls.length;
  await lab.start();
  await until(() => removalMail(relay, attic, lab).messages >= 3, "Attic never told Lab", 60_000, 250);
  const asked = () => askedOf(leases, lab, from).length;
  await pause(60_000);
  const first = asked();
  assert.ok(first > 0, "Lab never asked the relay");
  await pause(60_000);
  t.diagnostic(`asked ${first} times in the first minute, ${asked() - first} in the second`);
  assert.ok(first <= 16 && asked() - first <= 4, "it goes on asking");
  assert.equal(fs.readFileSync(lab.work, "utf8"), "keep this work");
  assert.ok(lab.follows(lab, 2) && lab.link().localWipe === undefined && attic.knowsGone(lab) === false);
});

test("computers on the last release remove and are removed, and one that was off erases once without waking the main", {
  skip: !previous && "Supply the last release's executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.", timeout: 600_000,
}, async t => {
  const earlier = boxBinary(previous);
  const { id, studio, lab, spare, attic, relay, leases } = await usedInTurn(t, { canonical: true });
  const erased = async (other, by) => {
    await until(() => !fs.existsSync(other.work), "it was never erased", 60_000, 250);
    await until(() => by.knowsGone(other), "its main never heard that", 60_000, 250);
  };
  // Both there: an earlier one by an updated main, and the other way round.
  await lab.leads(2);
  for (const each of [attic, spare]) {
    await each.start(earlier);
    await until(() => each.follows(lab, 2), "it never followed Lab", 60_000, 250);
  }
  await lab.removes(attic, true);
  await erased(attic, lab);
  await until(() => spare.knowsGone(attic), "Spare never heard that Attic is gone", 60_000, 250);
  await lab.process.stop();
  await spare.process.stop();
  await spare.leads(3, earlier);
  await lab.start();
  await until(() => lab.follows(spare, 3), "Lab never followed Spare", 60_000, 250);
  await spare.removes(lab, true);
  await erased(lab, spare);

  // Studio is off as the last one, updated by now, removes it, and is on an earlier Kuvo as it's back.
  await spare.process.stop();
  // The erased computer can ask again for ten minutes. Start after that window.
  const { removalsUnheard = {}, ...later } = spare.link();
  assert.ok(Object.entries(removalsUnheard).every(([key, until]) => key === lab.key && until < Date.now() + 10 * 60_000), JSON.stringify(removalsUnheard));
  seedEarlierSetup(path.join(spare.box.home, "run/link.json"), later);
  // Use the same short relay linger as the other tests of a computer left alone.
  spare.box.env.KUVO_TEST_RELAY_LINGER_MS = "2000";
  await spare.start();
  await until(() => spare.removes(studio, true).then(() => true, () => false), "Spare couldn't remove Studio", 90_000, 2000);
  await until(() => leases.removals.get(id)?.[studio.key], "Spare left nothing for Studio", 60_000, 250);
  // A release build uses its normal two-minute linger.
  await until(() => relay.connections().open === 0, "Spare stayed connected", 130_000, 250);
  const quiet = leases.calls.length, sent = relay.carried(spare.address);
  assert.equal(fs.readFileSync(studio.work, "utf8"), "keep this work");
  await studio.start(earlier);
  // Since beta.105, Studio picks up its own removal and leaves the receipt with the relay.
  await until(() => !fs.existsSync(studio.work) && leases.removals.get(id)?.[studio.key]?.completed,
    "Studio never erased its files and reported completion", 60_000, 250);
  // Keep watching for unsolicited traffic for thirty seconds after the receipt.
  await pause(30_000);
  assert.equal(askedOf(leases, studio, quiet).filter(call => call.action === "done").length, 1);
  assert.equal(leases.removals.get(id)[studio.key].note, undefined, "the removal is still offered");
  assert.deepEqual(askedOf(leases, spare, quiet), [], "Spare says something by itself");
  assert.deepEqual(relay.carried(spare.address), sent, "Spare sent mail");
  assert.equal(relay.connections().open, 0);
});
