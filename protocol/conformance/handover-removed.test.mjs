// What becomes of a computer that was removed while computers take turns at being the main one: it hears
// it whenever it comes back, whoever leads by then, and never leads itself.
import { seedEarlierSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { until } from "./adapter.mjs";
import { savedState } from "./queue-store.mjs";
import { askedOf, fromMac, pause, removalMail, usedInTurn } from "./used-in-turn.mjs";

test("the main that comes after one hears what a removed computer said to that one, and doesn't wait for it again", {
  skip: process.platform === "win32", timeout: 420_000,
}, async t => {
  const { id, lab, spare, attic, relay, leases } = await usedInTurn(t, { canonical: true });
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await lab.removes(attic, true);
  await until(() => leases.removals.get(id)?.[attic.key], "Lab left nothing for Attic", 60_000, 250);
  await until(() => spare.knowsOf(attic), "Spare never heard that Attic was removed", 60_000, 250);
  await spare.process.stop();
  await lab.process.stop();
  // Attic is back while nobody leads, and never again.
  await attic.start();
  await until(() => !fs.existsSync(attic.work) && leases.removals.get(id)[attic.key].done, "Attic was never erased", 60_000, 250);
  await attic.process.stop();
  await spare.leads(3);
  await until(() => spare.knowsGone(attic), "Spare never heard that Attic is erased", 60_000, 250);
  await until(() => leases.removals.get(id)[attic.key] === undefined, "It's still with the relay", 60_000, 250);

  // Lab lets go of the setup as Spare tells it to, and Spare never hears that from it.
  await lab.start();
  await until(() => lab.follows(spare, 3), "Lab never followed Spare", 60_000, 250);
  relay.intercept(lab.address, spare.address, () => lab.link().setup.id !== id || "localUnlink" in lab.link());
  await spare.removes(lab, false);
  await until(() => lab.link().setup.id !== id, "Lab never let go", 60_000, 250);
  await until(() => lab.link().localUnlink === undefined, "Lab goes on telling Spare", 60_000, 250);
  assert.equal(fs.readFileSync(lab.work, "utf8"), "keep this work");
  await until(async () => (await spare.ask("GET", "kuvo/computers")) && spare.knowsGone(lab), "Spare never heard that Lab let go", 90_000, 1000);

  // One that nobody hears any more ends after a day, also where an earlier Kuvo wrote it.
  await until(() => leases.removals.get(id)[lab.key] === undefined, "It's still with the relay", 60_000, 250);
  const primary = spare.link().shared.membershipAndAccess.value.boxes.find(row => row.key === spare.key);
  const again = async until => {
    await lab.process.stop();
    seedEarlierSetup(path.join(lab.box.home, "run/link.json"), { ...lab.link(), localUnlink: { setup: id, operation: "o".repeat(22), primary, completed: true, until } });
    await lab.start();
  };
  await again();
  await until(() => lab.link().localUnlink?.until > Date.now() + 23 * 3600_000, "Lab would tell Spare for ever", 60_000, 250);
  await again(1);
  await until(() => lab.link().localUnlink === undefined, "Lab goes on after a day", 60_000, 250);
});

// Alone, it says it once and is quiet from then on, whenever the other comes back.
test("a removed computer never leads, though one that took over still had it in its list", { timeout: 420_000 }, async t => {
  const { studio, lab, spare, leases, holder, id } = await usedInTurn(t, { names: ["Studio", "Lab", "Spare"] });
  await studio.start();
  await studio.removes(lab, false);
  await until(() => leases.removals.get(id)?.[lab.key], "Studio left nothing for Lab", 60_000, 250);
  await studio.process.stop();
  await spare.leads(2);
  const from = leases.calls.length;
  await until(() => askedOf(leases, spare, from).some(call => call.action === "renew"), "Spare never renewed", 60_000, 250);
  await spare.process.stop();
  // Lab is back with nobody else there, and Spare's lease ended long ago. It hears what Studio left.
  leases.advance(400_000);
  await lab.start();
  await until(() => lab.link().setup.role === "primary" && lab.link().setup.id !== id && !lab.link().localUnlink, "Lab never let go", 120_000, 250);
  assert.equal(holder(), spare.key, "Lab leads");
  await studio.start();
  await spare.start();
  await until(() => studio.follows(spare, 2) && spare.knowsOf(lab), "Spare never heard that Lab was removed", 120_000, 250);
  await studio.writes("Saved from Studio");
  for (const each of [studio, spare]) await each.has("Saved from Studio");
});

test("a removed computer never leads, though its main slept before it left word of it", { timeout: 420_000 }, async t => {
  const { studio, lab, spare, leases, holder, id } = await usedInTurn(t, { names: ["Studio", "Lab", "Spare"] });
  await studio.start();
  leases.unheard.add("remove");
  await studio.removes(lab, false);
  await until(() => leases.calls.some(call => call.computer === studio.key && call.action === "remove"), "Studio never tried to leave word", 60_000, 250);
  await studio.process.stop();
  leases.unheard.clear();
  assert.equal(leases.removals.get(id), undefined);
  await spare.leads(2);
  const from = leases.calls.length;
  await until(() => askedOf(leases, spare, from).some(call => call.action === "renew"), "Spare never renewed", 60_000, 250);
  await spare.process.stop();
  leases.advance(400_000);
  const asked = leases.calls.length;
  await lab.start();
  await until(() => askedOf(leases, lab, asked).length >= 4, "Lab never asked who leads", 120_000, 250);
  assert.deepEqual([holder(), lab.link().setup.role], [spare.key, "member"], "Lab leads");
  await studio.start();
  await spare.start();
  await until(() => studio.follows(spare, 2) && spare.knowsOf(lab), "Spare never heard that Lab was removed", 120_000, 250);
  await until(() => lab.link().setup.role === "primary" && lab.link().setup.id !== id, "Lab never let go", 120_000, 250);
  // Who was removed is said once, with the list that changed.
  const said = leases.calls.filter(call => call.removed).map(call => [call.computer, call.removed]);
  t.diagnostic(`who was removed was said ${said.length} times`);
  assert.deepEqual(said, [[studio.key, [lab.key]], [spare.key, [lab.key]]]);
});

// Studio can renew before it has opened the Work Queue. Until it knows all
// files are here, removal first answers "handing-over". Cut the relay only
// when the first request can reach the step that saves the removal online.
async function interruptRemoval(studio, leases) {
  const { id, epoch } = studio.link().setup;
  const queue = path.join(studio.box.home, "run", "work-queue");
  await until(() => {
    const main = savedState(queue, "main");
    return main?.ready && main.setup === id && main.term === epoch &&
      askedOf(leases, studio).some(call => call.action === "renew");
  }, "Studio never led with its Work Queue ready", 60_000, 250);
  leases.unheard.add("renew");
}

// After Lab stops leading, a computer that isn't always on must wait out
// both Lab's minute and the relay's extra minute before it can claim. Let
// those pass together, only once the removal has reached Lab.
function afterLabStepsDown(leases, lab, remaining, check) {
  let advanced = false;
  return () => {
    if (!advanced && !lab.follows(lab, 2)) {
      leases.advance(125_000, remaining.map(each => each.box));
      advanced = true;
    }
    return check();
  };
}

test("a removal isn't done before the relay has it, and still wins where the removed one led meanwhile", { timeout: 420_000 }, async t => {
  const { studio, lab, leases, holder, id } = await usedInTurn(t, { names: ["Studio", "Lab"] });
  await studio.start();
  const operation = "r".repeat(21) + "A", route = `kuvo/computers/${lab.key}/unlink`;
  const asks = async () => (await studio.ask("POST", route, { operation }, fromMac, 40_000));
  // The relay can't be reached as Lab is removed: that's said, and asking again says so too.
  await interruptRemoval(studio, leases);
  for (let n = 0; n < 2; n++) {
    const { status, json, text } = await asks();
    assert.deepEqual([status, json.removal?.state], [202, "saving"], text);
    assert.match(json.message, /^Kuvo couldn’t confirm this online yet, so Lab could still come back .* Keep Studio on and connected/);
  }
  // Studio sleeps before it is. Lab knows nothing of it, nor does the relay, so it leads.
  await studio.process.stop();
  leases.unheard.clear();
  await lab.leads(2);
  assert.equal(holder(), lab.key);
  await studio.start();
  await until(afterLabStepsDown(leases, lab, [studio], () =>
    lab.link().setup.role === "primary" && lab.link().setup.id !== id && holder() === studio.key),
    () => `Lab never let go: ${JSON.stringify([studio, lab].map(each => ({ setup: each.link().setup, untold: each.link().removalsUntold })))}`, 120_000, 250);
  await studio.writes("Saved from Studio");
  await studio.has("Saved from Studio");
  assert.equal(fs.readFileSync(lab.work, "utf8"), "keep this work");
  const done = await asks();
  assert.deepEqual([done.status, done.json.removal.state, done.json.message], [200, "unlinked", undefined], done.text);
});

test("one that followed a removed computer goes on from there, and neither loses what was saved since", { timeout: 420_000 }, async t => {
  const { studio, lab, spare, leases, holder, id } = await usedInTurn(t, { names: ["Studio", "Lab", "Spare"] });
  await studio.start();
  await interruptRemoval(studio, leases);
  // It's to be erased, which can't be done where it is.
  const { status, json, text } = await studio.ask("POST", `kuvo/computers/${lab.key}/unlink-and-wipe`, { operation: "e".repeat(21) + "A" }, fromMac, 40_000);
  assert.deepEqual([status, json.removal?.state], [202, "saving"], text);
  await studio.process.stop();
  leases.unheard.clear();
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await lab.writes("Saved while Lab led");
  await spare.has("Saved while Lab led");
  await studio.start();
  await until(afterLabStepsDown(leases, lab, [studio, spare], () =>
    studio.follows(spare, 3) && spare.follows(spare, 3) && holder() === spare.key),
    () => `Spare never led: ${JSON.stringify([studio, lab, spare].map(each => ({ setup: each.link().setup, untold: each.link().removalsUntold })))}`, 240_000, 250);
  for (const each of [studio, spare]) await each.has("Saved while Lab led");
  await until(() => spare.knowsOf(lab), "Spare never heard that Lab was removed", 120_000, 250);
  await until(async () => (await spare.ask("GET", "kuvo/computers")).json.wipePending?.some(row => row.key === lab.key && row.error), "nobody heard why Lab isn't erased", 120_000, 1000);
  assert.equal(fs.readFileSync(lab.work, "utf8"), "keep this work");
  assert.equal(lab.link().setup.role, "member");
  assert.equal(lab.link().setup.id, id);
});

test("a removal is said to the relay once, before it's called done", { timeout: 420_000 }, async t => {
  const { studio, lab, leases } = await usedInTurn(t, { names: ["Studio", "Lab", "Spare"] });
  await studio.start();
  await until(() => askedOf(leases, studio).some(call => call.action === "renew"), "Studio never led", 60_000, 250);
  await pause(3_000);
  const from = leases.calls.length;
  await studio.removes(lab, false);
  assert.deepEqual(askedOf(leases, studio, from).filter(call => call.removed).map(call => call.removed), [[lab.key]]);
  await pause(10_000);
  const said = askedOf(leases, studio, from).map(call => [call.action, call.bytes]);
  t.diagnostic(`what the relay was told of it: ${JSON.stringify(said)}`);
  assert.deepEqual(said.map(([action]) => action), ["renew", "remove"]);
});

test("a computer that was removed while it was off lets go as it comes back, though another leads that never heard", { timeout: 420_000 }, async t => {
  const { studio, lab, spare, leases, holder, id } = await usedInTurn(t, { names: ["Studio", "Lab", "Spare"] });
  await studio.start();
  await studio.removes(lab, false);
  await until(() => leases.removals.get(id)?.[lab.key], "Studio left nothing for Lab", 60_000, 250);
  await studio.process.stop();
  await spare.leads(2);
  const from = leases.calls.length;
  await until(() => askedOf(leases, spare, from).some(call => call.action === "renew"), "Spare never renewed", 60_000, 250);
  await lab.start();
  await until(() => lab.link().setup.role === "primary" && lab.link().setup.id !== id && !lab.link().localUnlink, "Lab never let go", 120_000, 250);
  assert.equal(holder(), spare.key);
  assert.equal(fs.readFileSync(lab.work, "utf8"), "keep this work");
  await studio.start();
  await until(() => studio.follows(spare, 2) && spare.knowsGone(lab), "Spare never heard that Lab was removed", 120_000, 250);
  await studio.writes("Saved from Studio");
  await spare.has("Saved from Studio");
});

test("a lost main computer is erased as it comes back, by the only one that's left, which says nothing more until somebody looks", {
  skip: process.platform === "win32", timeout: 420_000,
}, async t => {
  const { id, studio, lab, relay, leases } = await usedInTurn(t, { canonical: true, names: ["Studio", "Lab"] });
  await lab.leads(2);
  // (What it says as it starts isn't of the removal: on a slow machine that goes on for seconds.)
  let sent;
  await until(() => sent === (sent = relay.carried(lab.address).frames), "Lab never stopped talking", 60_000, 3_000);
  const removed = leases.calls.length, before = relay.carried(lab.address);
  await lab.removes(studio, true);
  await until(() => leases.removals.get(id)?.[studio.key], "Lab left nothing for Studio", 60_000, 250);
  // (Its connection stays for two minutes, as with everyone who's alone from then on.)
  await pause(130_000);
  const said = askedOf(leases, lab, removed), after = relay.carried(lab.address);
  const mail = { frames: after.frames - before.frames, bytes: after.bytes - before.bytes };
  t.diagnostic(`the one that's left, as it removed the other: ${JSON.stringify(said.map(({ action, bytes }) => [action, bytes]))}, and ${JSON.stringify(mail)}`);
  assert.ok(said.filter(call => call.action === "remove").length === 1 && said.length <= 4 && mail.frames <= 8);
  assert.equal(relay.connections().open, 0, "it's still connected");
  const quiet = leases.calls.length, listed = async () => (await lab.ask("GET", "kuvo/computers")).json.wipePending?.length ?? 0;
  assert.equal(await listed(), 1);

  await studio.start();
  await until(() => !fs.existsSync(studio.work), "Studio was never erased", 60_000, 250);
  await until(() => leases.removals.get(id)[studio.key].done, "Studio never said so", 60_000, 250);
  await pause(60_000);
  t.diagnostic(`the removed one: ${JSON.stringify(askedOf(leases, studio, quiet).map(({ action, bytes }) => [action, bytes]))}`);
  const looks = askedOf(leases, lab, quiet).filter(call => call.action !== "removal");
  assert.deepEqual([looks, relay.connections().open], [[], 0], "it says something by itself");
  // Somebody looks at the computers.
  await until(async () => await listed() === 0, "Lab still waits for Studio", 90_000, 1000);
  assert.ok(lab.knowsGone(studio));
  await until(() => leases.removals.get(id)[studio.key] === undefined, "It's still with the relay", 60_000, 250);
  const rest = leases.calls.length;
  for (let n = 0; n < 3; n++) await listed();
  await pause(65_000);
  await listed();
  assert.equal(leases.calls.length, rest);
});

test("a computer that led by a higher number and was removed keeps its work, and can be added again", {
  timeout: 420_000,
}, async t => {
  const { id, lab, spare, attic, relay, leases } = await usedInTurn(t);
  await lab.leads(2);
  await spare.start();
  await until(() => spare.follows(lab, 2), "Spare never followed Lab", 60_000, 250);
  await spare.process.stop();
  await lab.process.stop();
  await spare.leads(3);
  await spare.process.stop();
  await attic.leads(2);
  await attic.removes(spare, false);
  await until(() => leases.removals.get(id)?.[spare.key], "Attic left nothing for Spare", 60_000, 250);

  await spare.start();
  await until(() => spare.link().setup?.id !== id && attic.knowsGone(spare),
    () => `Spare never heard that it was removed: ${JSON.stringify([spare, attic].map(each => ({ setup: each.link().setup, removal: each.link().localUnlink })))}`, 60_000, 250);
  assert.equal(fs.readFileSync(spare.work, "utf8"), "keep this work");
  await until(() => leases.removals.get(id)[spare.key] === undefined, "It's still with the relay", 60_000, 250);
  assert.equal(spare.link().localUnlink, undefined);

  await spare.process.stop();
  const code = await attic.ask("POST", "kuvo/computers/add/code", {}, fromMac);
  assert.equal(code.status, 201, code.text);
  const joined = await spare.box.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  await spare.start();
  await until(() => spare.link().setup?.id === id && attic.link().shared.membershipAndAccess.value.boxes.some(row => row.name === "Spare"), "it was never added again", 60_000, 250);
  const before = removalMail(relay, attic, spare).messages;
  await pause(20_000);
  assert.equal(removalMail(relay, attic, spare).messages, before, "nobody removes it again");
  assert.equal(spare.link().setup.id, id);
  assert.equal(fs.readFileSync(spare.work, "utf8"), "keep this work");
  assert.equal((await attic.ask("GET", "kuvo/computers")).json.wipePending, undefined);
  assert.deepEqual(leases.removals.get(id), {});
});
