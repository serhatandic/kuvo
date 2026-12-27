// What's chosen in Settings counts on every computer of the setup: on two and three real boxes, a
// change on each, the main computer away, two changes at once, joining with other choices, leaving,
// and a computer that hasn't updated yet (0.8.0-beta.102: KUVO_CONFORMANCE_BETA102_BOX_BIN).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { leaveToEarlier, readSetup } from "./setup-store.mjs";
import { bench } from "./bench.mjs";
import { choose as chooseBeside, chosen, saveSettings } from "./settings-store.mjs";

const app = { "x-kuvo-from": "app" };
const slow = 60000;

async function rowOf(ask, section, id) {
  const page = await ask("GET", "kuvo/settings/" + section, undefined, app);
  assert.equal(page.status, 200, page.text);
  return page.json.groups.flatMap(group => group.rows).find(row => row.id === id);
}

async function choose(ask, section, id, value) {
  const { revision } = await rowOf(ask, section, id);
  const changed = await ask("PATCH", "kuvo/settings/" + section, { row: id, value, was: revision }, app);
  assert.equal(changed.status, 200, changed.text);
  return changed.json.groups.flatMap(group => group.rows).find(row => row.id === id);
}

/** The row on Permissions of the rule for the website `address`. */
const site = address => "rule-" + Buffer.from("webfetch " + address).toString("base64url");

/** Never lets an agent open the website `address`, as the sheet on Permissions sends it. */
async function never(ask, address) {
  const { form } = (await rowOf(ask, "permissions", "add")).actions[0];
  const values = { does: "webfetch", "which-webfetch": address, effect: "deny" };
  const added = await ask("POST", "kuvo/settings/permissions/add/add", { was: form.revision, values }, app);
  assert.equal(added.status, 200, added.text);
}

const has = (ask, section, id, value, words) => until(async () => {
  const row = await rowOf(ask, section, id);
  return row?.value === value && row;
}, words, slow, 200);
/** As `has`, where the row says who changed it too. */
const says = (ask, section, id, value, said, words) => until(async () => {
  const row = await rowOf(ask, section, id);
  return row?.value === value && row.said?.words === said && row;
}, words, slow, 200);

/** Joins `computer` to `main`'s setup and starts it, on `binary`. */
async function joins(leases, main, computer, binary) {
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await computer.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const process = binary ? computer.start(binary) : computer.start();
  const ask = computer.connect(await process.ready());
  return { process, ask, key: (await ask("GET", "kuvo/setup")).json.you.key };
}


test("a computer that joins takes the setup's choices, and what it had is kept and said once", { timeout: 240000 }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  const studio = a.connect(await a.start().ready());
  await choose(studio, "new-sessions", "branch-prefix", "sam/");
  await never(studio, "example.com");

  // Lab, by itself so far, with choices of its own.
  const alone = b.start();
  const before = b.connect(await alone.ready());
  await choose(before, "new-sessions", "branch-prefix", "lab/");
  await choose(before, "permissions", "start", "acceptEdits");
  await alone.stop();
  const lab = await joins(leases, studio, b);

  await has(lab.ask, "new-sessions", "branch-prefix", "sam/", "The setup's branch prefix never came.");
  await has(lab.ask, "permissions", site("example.com"), "deny", "The setup's rule never came.");
  // How sessions start stays as it was on Lab, in a row of its own there and on Studio.
  await has(lab.ask, "permissions", "start", "askFirst", "Lab never said how sessions start on the others.");
  await has(lab.ask, "permissions", "start:" + lab.key, "acceptEdits", "How Lab starts sessions didn't stay.");
  await has(studio, "permissions", "start:" + lab.key, "acceptEdits", "Studio doesn't say that Lab is different.");
  assert.equal((await lab.ask("GET", "kuvo/approval")).json.default, "acceptEdits");
  const card = await until(() => rowOf(lab.ask, "computer", "before"), "Nothing says what Lab had.", slow);
  assert.match(card.title, /branch prefix/);
  assert.doesNotMatch(card.title, /permissions/, "it had chosen no rule");
  assert.equal(card.line, "It had “lab/”. Every computer uses the same now.");
  assert.equal(chosen(b.home, "choices-before").branchPrefix, "lab/");
  assert.equal(await rowOf(studio, "computer", "before"), undefined);
  // What it had can count on every computer instead, and Studio says who chose that.
  const used = await lab.ask("POST", "kuvo/settings/computer/before/use", { was: card.revision }, app);
  assert.equal(used.status, 200, used.text);
  assert.equal(await rowOf(lab.ask, "computer", "before"), undefined);
  await says(studio, "new-sessions", "branch-prefix", "lab/", "Lab changed this just now. It was “sam/”.", "What Lab had never came to Studio, or not who chose it.");
  assert.equal((await rowOf(lab.ask, "new-sessions", "branch-prefix")).value, "lab/");

  // Changed twice in a row, the last one counts, on both.
  for (const value of ["first/", "sam/", "last/", "sam/"]) await choose(lab.ask, "new-sessions", "branch-prefix", value);
  await new Promise(done => setTimeout(done, 3000));
  await has(lab.ask, "new-sessions", "branch-prefix", "sam/", "An earlier change came back over the last one.");
  await has(studio, "new-sessions", "branch-prefix", "sam/", "Studio has an earlier change.");

  // From Lab: Studio has it, says who changed it, and Undo there puts it back on both.
  await choose(lab.ask, "new-sessions", "branch-prefix", "new/");
  const changed = await says(studio, "new-sessions", "branch-prefix", "new/", "Lab changed this just now. It was “sam/”.", "Lab's change never came to Studio, or not who made it.");
  assert.equal((await rowOf(lab.ask, "new-sessions", "branch-prefix")).said, undefined, "nothing to say where it was made");
  await choose(studio, "new-sessions", "branch-prefix", changed.said.undo.value);
  await has(lab.ask, "new-sessions", "branch-prefix", "sam/", "Undo never came to Lab.");

  // Changed beside the running Kuvo, it's a choice made there.
  chooseBeside(b.home, "settings", { branch_prefix: "beside/" });
  await has(studio, "new-sessions", "branch-prefix", "beside/", "What a command changed never came to Studio.");
});

test("a model only one computer has says where it is on both, before and after it's picked", { timeout: 240000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  // (What its agent answers, and what the box kept of it.)
  const models = (each, names) => {
    const listed = names.map(name => ({ id: name.toLowerCase().replaceAll(" ", "-"), name }));
    for (const file of ["agy-models.json", "acp-models.json"]) fs.writeFileSync(path.join(each.agents.root, file), JSON.stringify(listed.map(({ id, name }) => ({ modelId: id, name }))));
    const kept = path.join(each.home, "agents/antigravity/profile/kuvo-models.json");
    fs.writeFileSync(kept, JSON.stringify({ ...readJSON(kept), current: listed[0].id, models: listed.map(({ id, name }) => ({ value: id, name })) }));
  };
  models(a, ["Orbit 1", "Orbit 2"]);
  models(b, ["Orbit 1"]);
  const studio = a.connect(await a.start().ready());
  const lab = await joins(leases, studio, b);
  // (Each one's models are told to the other, and both pages say the same of them.)
  const offered = async ask => (await rowOf(ask, "models", "suggestion-model"))?.choices.filter(choice => choice.model) ?? [];
  const named = choice => choice.title.replace(" (Antigravity)", "");
  const [here, there] = [studio, lab.ask].map(ask => ({ ask, places: async () => Object.fromEntries((await offered(ask)).map(choice => [named(choice), choice.place])) }));
  const told = each => fs.globSync(path.join(each.home, "run/peers/*/models-v1.json")).map(file => readJSON(file).catalog.offered);
  let offers;
  const said = await until(async () => {
    const places = await here.places();
    offers = [places, ...await Promise.all([studio, lab.ask].map(async ask => (await ask("GET", "kuvo/models/offered", undefined, app)).json.models?.map(model => model.name)))];
    return places["Orbit 2"] && places;
  }, () => `Studio never says where Orbit 2 is: ${JSON.stringify([offers, told(a), told(b)])}`, slow, 200);
  assert.match(said["Orbit 2"], /^Only on (This \w+|Studio)$/);
  assert.equal(said["Orbit 1"], undefined, "both have it");
  assert.equal((await there.places())["Orbit 1"], undefined);
  const { id } = (await offered(studio)).find(choice => named(choice) === "Orbit 2");
  await choose(studio, "models", "suggestion-model", id);
  assert.match((await rowOf(studio, "models", "suggestion-model")).line, /^Lab doesn’t have Orbit 2( \(Antigravity\))?, so Kuvo picks the model there\.$/);
  const row = await has(lab.ask, "models", "suggestion-model", id, "The pick never came to Lab.");
  assert.match(JSON.stringify([row.line, row.notice]), /doesn’t have Orbit 2( \(Antigravity\))?, so Kuvo picks the model here\./);
  // Lab gets it too: nothing is left to say, on either.
  models(b, ["Orbit 1", "Orbit 2"]);
  const looked = await lab.ask("POST", "kuvo/models/look", { provider: "antigravity" }, app, 45000);
  assert.equal(looked.status, 200, looked.text);
  for (const { ask, places } of [here, there]) await until(async () => {
    const row = await rowOf(ask, "models", "suggestion-model");
    return !row.notice && !/Orbit 2/.test(row.line ?? "") && !(await places())["Orbit 2"];
  }, "It still says that a computer lacks Orbit 2.", slow, 200);
});

test("with more rules than every computer can have, one that never allows something counts on all of them", { timeout: 240000 }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  const tool = n => "rule-" + Buffer.from(`shell tool-${n} *`).toString("base64url");
  saveSettings(a.home, { permissions: [
    ...Array.from({ length: 502 }, (_, n) => ({ action: "shell", resource: `tool-${n} *`, effect: "allow" })),
    { action: "webfetch", resource: "old.example.com", effect: "deny" },
  ] });
  const studio = a.connect(await a.start().ready());
  const lab = await joins(leases, studio, b);
  await has(lab.ask, "permissions", site("old.example.com"), "deny", "What Studio never allows didn't come to Lab.");

  await never(lab.ask, "lab.example.com");
  await has(studio, "permissions", site("lab.example.com"), "deny", "What Lab never allows didn't come to Studio.");
  await never(studio, "studio.example.com");
  await has(lab.ask, "permissions", site("studio.example.com"), "deny", "What Studio never allows since didn't come to Lab.");

  // What there's no room for goes on holding on its own computer, and says so.
  const only = await has(studio, "permissions", tool(501), "allow", "A rule there's no room for elsewhere went from Studio too.");
  assert.match(only.said?.words ?? "", /^Only on this (Mac|PC|computer): your other computers have no room for more rules\.$/);
  assert.equal((await rowOf(studio, "permissions", tool(1))).said, undefined);
  assert.equal(await rowOf(lab.ask, "permissions", tool(501)), undefined);
  const { form } = (await rowOf(studio, "permissions", "add")).actions[0];
  const more = await studio("POST", "kuvo/settings/permissions/add/add", { was: form.revision, values: { does: "webfetch", "which-webfetch": "docs.rs", effect: "allow" } }, app);
  assert.deepEqual([more.status, more.json.message], [409, "There’s no room for another rule that allows something, so it wasn’t added. Remove one first."]);

  // Making one stricter works however many there are, and so does removing one.
  await choose(studio, "permissions", tool(2), "deny");
  await has(lab.ask, "permissions", tool(2), "deny", "A rule made stricter on Studio didn't come to Lab.");
  await choose(studio, "permissions", tool(3), "remove");
  await until(async () => !await rowOf(lab.ask, "permissions", tool(3)), "A rule removed on Studio stayed on Lab.", slow, 200);
});

test("three computers keep every choice while the main one is away, and agree once it's back", { timeout: 300000 }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b, c] = [await computer("Studio"), await computer("Lab"), await computer("Attic")];
  let main = a.start();
  let studio = a.connect(await main.ready());
  await choose(studio, "new-sessions", "branch-prefix", "sam/");
  const lab = await joins(leases, studio, b);
  const attic = await joins(leases, studio, c);
  for (const each of [lab, attic]) await has(each.ask, "new-sessions", "branch-prefix", "sam/", "The branch prefix never came.");

  await main.stop();
  await choose(lab.ask, "browser", "search-engine", "duckDuckGo");
  await never(attic.ask, "example.com");
  // (Both change the same one too: one of them counts, on all three.)
  const local = await choose(lab.ask, "new-sessions", "branch-prefix", "lab/");
  assert.equal(local.value, "lab/");
  assert.equal(local.said?.undo, undefined, "Lab's own edit cannot undo Studio's earlier change");
  await choose(attic.ask, "new-sessions", "branch-prefix", "attic/");
  const waits = await until(async () => {
    const row = await rowOf(lab.ask, "new-sessions", "branch-prefix");
    return row.said && row;
  }, "Lab never says that its choice waits.", slow);
  assert.equal(waits.value, "lab/", "it counts here at once");
  assert.equal(waits.said.words, "Your other computers use it once Studio is back.");

  main = a.start();
  studio = a.connect(await main.ready());
  for (const ask of [studio, lab.ask, attic.ask]) {
    await has(ask, "browser", "search-engine", "duckDuckGo", "Lab's search engine isn't everywhere.");
    await has(ask, "permissions", site("example.com"), "deny", "Attic's rule isn't everywhere.");
  }
  const agreed = await until(async () => {
    const all = await Promise.all([studio, lab.ask, attic.ask].map(async ask => (await rowOf(ask, "new-sessions", "branch-prefix")).value));
    return ["lab/", "attic/"].includes(all[0]) && all.every(value => value === all[0]) && all[0];
  }, "They never agreed on one.", slow, 200);
  const [lost, was] = agreed === "lab/" ? [attic.ask, "attic/"] : [lab.ask, "lab/"];
  const { said } = await until(async () => {
    const row = await rowOf(lost, "new-sessions", "branch-prefix");
    return row.said && row;
  }, "The one whose choice gave way isn't told.", slow, 200);
  assert.match(said.words, /^(Lab|Attic) changed this /);
  assert.equal(said.undo.value, was, "the other one is a press away");

  // What's Attic's own, changed on Lab while Attic is away, counts there once it's back.
  const own = "other-computers:" + attic.key;
  await until(() => rowOf(lab.ask, "away", own), "Lab doesn't have what's Attic's own.", slow);
  await attic.process.stop();
  const saved = await choose(lab.ask, "away", own, false);
  assert.equal(saved.value, false);
  assert.equal(saved.said.words, "Saved. It counts once Attic is back.");
  await until(async () => (await rowOf(studio, "away", own))?.value === false, "The main computer never had it.", slow);
  const again = c.start();
  const back = c.connect(await again.ready());
  await has(back, "computer", "other-computers", false, "It never counted on Attic.");
  assert.equal((await rowOf(studio, "computer", "other-computers")).value, true, "it's Attic's alone");

  // Attic leaves: it keeps what it has, and nothing goes between them any more.
  const removed = await studio("POST", `kuvo/computers/${attic.key}/unlink`, { operation: Buffer.alloc(16, 61).toString("base64url") }, app);
  assert.ok([200, 202].includes(removed.status), removed.text);
  await until(async () => (await back("GET", "kuvo/setup")).json?.setup !== (await studio("GET", "kuvo/setup")).json?.setup, "Attic never left.", slow);
  await choose(studio, "new-sessions", "branch-prefix", "after/");
  await has(lab.ask, "new-sessions", "branch-prefix", "after/", "The change never came to Lab.");
  assert.equal((await rowOf(back, "new-sessions", "branch-prefix")).value, agreed);
  assert.equal(await rowOf(lab.ask, "away", own), undefined);
});

const previous = process.env.KUVO_CONFORMANCE_BETA102_BOX_BIN;
const skip = !previous && "Supply 0.8.0-beta.102's executable in KUVO_CONFORMANCE_BETA102_BOX_BIN.";

test("a computer on an earlier Kuvo keeps its own choices until it updates, and the page says so", { timeout: 300000, skip }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  const studio = a.connect(await a.start().ready());
  await choose(studio, "new-sessions", "branch-prefix", "sam/");
  const lab = await joins(leases, studio, b, boxBinary(previous));
  await until(async () => {
    const page = (await studio("GET", "kuvo/settings/new-sessions", undefined, app)).json;
    return page.notes?.some(note => note.words === "Lab keeps its own choices until it updates.");
  }, "Nothing says that Lab keeps its own.", slow);
  // (Before they were for the whole setup, the branch prefix was on the page for Git.)
  const its = await rowOf(lab.ask, "new-sessions", "branch-prefix") ?? await rowOf(lab.ask, "git", "branch-prefix");
  assert.notEqual(its.value, "sam/");
  // Updated, it takes them.
  await lab.process.stop();
  const updated = b.connect(await b.start(boxBinary()).ready());
  await has(updated, "new-sessions", "branch-prefix", "sam/", "The updated computer never took them.");
  await until(async () => !(await studio("GET", "kuvo/settings/new-sessions", undefined, app)).json.notes?.length, "The page still says so.", slow);
});

test("a choice made while the main computer is on an earlier Kuvo counts here, and everywhere once it updates", { timeout: 300000, skip }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  let main = a.start();
  const lab = await joins(leases, a.connect(await main.ready()), b);
  await main.stop();
  // Only the join needed the newer debug installer. Give the simulated
  // earlier main the complete version it would have saved itself.
  leaveToEarlier(a.home);
  main = a.start(boxBinary(previous));
  await main.ready();
  await choose(lab.ask, "new-sessions", "branch-prefix", "lab/");
  const waits = await until(async () => {
    const row = await rowOf(lab.ask, "new-sessions", "branch-prefix");
    // (Away for a moment, until it's heard running an earlier one.)
    return row.said && !row.said.words.endsWith("is back.") && row;
  }, "Lab never says what its choice waits for.", slow);
  assert.equal(waits.value, "lab/");
  assert.equal(waits.said.words, "Your other computers use it once Studio updates.");
  await main.stop();
  const updated = a.connect(await a.start(boxBinary()).ready());
  await has(updated, "new-sessions", "branch-prefix", "lab/", "The updated main computer never had it.");
});

test("a computer whose update can still be taken back exchanges no choices until it's kept", { timeout: 240000 }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  const studio = a.connect(await a.start().ready());
  // Lab as a beta left it, trying its update.
  const old = "true", kept = name => path.join(b.home, name);
  write(kept("box/agents-update-themselves.json"), old);
  write(kept("run/test-storage-trial"), "versions/older/bin");
  const lab = await joins(leases, studio, b);
  await choose(studio, "updates", "agent-versions", "early");
  await choose(studio, "instructions", "instructions", "Said after it.");
  await has(lab.ask, "instructions", "instructions", "Said after it.", "Lab never had what Studio said last.");
  await delay(3000);
  // Going back now, the beta would find nothing agreed on that it doesn't have itself.
  assert.deepEqual(chosen(b.home, "setup-choices"), {});
  assert.equal(chosen(b.home, "agent-updates").themselves, true);
  fs.rmSync(kept("run/test-storage-trial"));
  await has(lab.ask, "updates", "agent-versions", "early", "The setup's choice never came once the update was kept.");
  assert.equal(fs.readFileSync(kept("box/agents-update-themselves.json"), "utf8"), old);
  assert.equal((await rowOf(studio, "updates", "agent-versions")).value, "early");
});

test("a computer that stops while it takes a choice has it whole or not at all, and never sends the old one", { timeout: 240000 }, async t => {
  const { computer, leases } = await bench(t);
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  const studio = a.connect(await a.start().ready());
  const lab = await joins(leases, studio, b);
  await choose(studio, "new-sessions", "branch-prefix", "first/");
  await has(lab.ask, "new-sessions", "branch-prefix", "first/", "Lab never had the first.");
  await lab.process.stop();
  const here = () => [chosen(b.home, "settings").branch_prefix, chosen(b.home, "setup-choices").agreed.branchPrefix];
  let before = "first/";
  for (const [point, value, later] of [["before-commit", "second/", "third/"], ["after-commit", "fourth/", "fifth/"]]) {
    await choose(studio, "new-sessions", "branch-prefix", value);
    await b.start(undefined, { KUVO_TEST_SETTINGS_STOP: point + ":together" }).exited;
    const kept = point === "after-commit" ? value : before;
    assert.deepEqual(here(), [kept, kept]);
    await choose(studio, "new-sessions", "branch-prefix", later);
    const process = b.start();
    const ask = b.connect(await process.ready());
    await has(ask, "new-sessions", "branch-prefix", later, "Lab never had what was chosen while it was away.");
    await until(() => here()[1] === later, "Lab never agreed on it.", slow);
    assert.equal((await rowOf(studio, "new-sessions", "branch-prefix")).value, later);
    await process.stop();
    before = later;
  }
});

test("two settings saved before the first receipt travel as changes and both arrive", { timeout: 150000 }, async t => {
  const { computer, relay } = await bench(t, { presenceEvents: true });
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  // A large list from a newer Kuvo must survive every edit without travelling again.
  const list = { sequence: 1, value: Array.from({ length: 2000 }, (_, i) => ({ id: "choice-" + i, name: "Unchanged project " + i })) };
  const { main, member } = seedPeerSetup(a.home, relay.url, 1, 2, undefined, { anotherList: list });
  seedPeerSetup(b.home, relay.url, 2, 2, undefined, { anotherList: list });
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  const [studio, lab] = await Promise.all([a, b].map(async box => box.connect(await box.start().ready())));
  const link = box => readSetup(path.join(box.home, "run/link.json"));
  const replica = () => JSON.parse(Buffer.from(link(b).setupReplica.d, "base64url")).body.replica;
  const prefix = value => choose(studio, "new-sessions", "branch-prefix", value);
  const seen = value => has(lab, "new-sessions", "branch-prefix", value, "Lab never got the prefix.");
  const bytes = () => relay.carried(from).bytes;
  const settled = () => until(async () => {
    const before = bytes();
    await delay(500);
    return before === bytes() && before;
  }, "Studio kept publishing.", slow);

  await prefix("before/");
  await seen("before/");
  const ready = await settled();
  await prefix("first/");
  await seen("first/");
  const start = await settled();

  // Keep the return path in order. Lab has the first edit on disk, but
  // Studio can't know that yet when it saves the second edit.
  const held = [];
  const release = relay.intercept(to, from, packet => { held.push(packet); return true; });
  await choose(studio, "instructions", "instructions", "Run the tests.");
  await has(lab, "instructions", "instructions", "Run the tests.", "Lab never got the instructions.");
  await until(() => held.length, "Lab never reported its copy.");
  await prefix("second/");
  release();
  for (const packet of held) relay.replay(packet);
  await seen("second/");
  const cost = await settled() - start;
  const saved = replica();
  assert.deepEqual(saved.setupChoices, link(a).shared.setupChoices);
  assert.deepEqual(saved.anotherList, list);
  await has(lab, "instructions", "instructions", "Run the tests.", "The prefix displaced the instructions.");
  t.diagnostic(`With 2,000 unchanged rows, one change took ${start - ready} B and the pair took ${cost} B.`);
  assert.ok(cost < 4 * (start - ready), "The pair sent the setup again.");

  // This time the first change itself goes missing. On reconnect Lab
  // reports its old copy. Studio must still have both edits for it.
  const resume = relay.pause(from, to);
  const before = bytes();
  await choose(studio, "instructions", "instructions", "Run the checks.");
  await until(() => bytes() > before, "Studio never sent the update.");
  await prefix("third/");
  assert.deepEqual(replica(), saved);
  const reconnect = relay.disconnect(to);
  resume();
  reconnect();
  await seen("third/");
  await has(lab, "instructions", "instructions", "Run the checks.", "Lab lost the first change.");
  assert.deepEqual(replica().setupChoices, link(a).shared.setupChoices);
});
