// What the Work Queue costs the relay: a change costs what it changes and a little more, the same
// for any item in any queue, and what changes nothing costs nothing. Real: the computers, their link and the queue. Stand-ins: the relay, which
// counts what each computer sends to which, and the scripted Antigravity. With
// KUVO_CONFORMANCE_PREVIOUS_BOX_BIN, also with a computer on that release.
import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { existsSync, readdirSync, readFileSync, rmSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { asksWhich } from "./acp.mjs";
import { bench } from "./bench.mjs";
import { hasWire, loadWire, mailBetween } from "./paired.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { leaveToEarlier } from "./setup-store.mjs";
import { asBeta104, forgetActs, forgetSteps, forgetDeletion, rememberDeletion, savedFence, savedChanges, savedRows, savedState, savedSteps, saveState, saveItems } from "./queue-store.mjs";

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const root = box => path.join(box.home, "run", "work-queue");
const stamp = { at: 1, by: { user: true } }, session = "ses_LabWorker";
const item = (n, more = {}) => ({ id: "wqi_" + String(n).padStart(20, "0"), owner: "usr_you", title: "Made up " + n, number: n, order: n, status: "todo",
  created: stamp, updated: stamp, events: [], notes: [], sessions: [{ session, since: 1, onIt: true }], ...more });

/** Studio, the main with `items`, Lab with the session that works on them, and `others`. */
async function setUp(t, items, { others = [], away = [], main, member, spare } = {}) {
  const { computer, relay, leases } = await bench(t, { agents: true });
  const names = ["Studio", "Lab", ...others, ...away], boxes = {}, address = {}, keys = {}, sent = [];
  for (const [index, name] of names.entries()) {
    const box = boxes[name] = await computer(name);
    seedPeerSetup(box.home, relay.url, index + 1, names.length, undefined, {}, ({ boxes }) => boxes.forEach((row, n) => {
      row.name = names[n];
      address[names[n]] = Buffer.from(row.address, "base64url");
      keys[names[n]] = row.key;
    }));
  }
  const who = address => names.find(name => address.equals(addresses[name])), addresses = address;
  for (const to of names) relay.intercept(null, address[to], packet => { sent.push({ from: who(packet.from), to, bytes: packet.payload.length }); return false; });
  boxes.Lab.agents.seed(session, { title: "Worker" });
  // (The release before has each item whole.)
  saveItems(root(boxes.Studio), "usr_you", items, "own", main && 1);
  const versions = { Studio: main, Lab: member, Spare: spare };
  const runs = Object.fromEntries(names.filter(name => !away.includes(name)).map(name =>
    [name, boxes[name].start(versions[name] && boxBinary(versions[name]), { KUVO_TEST_RELAY_TRAFFIC: "1" })]));
  const hear = (name, run) => createInterface({ input: run.child.stderr }).on("line", line => {
    // (Requests about the Marketplace, the Library and more go the same way, on their own time.)
    const [, kind, bytes] = line.match(/^relay-frame workQueue\.(?!ownership|computers|marketplace|library)(\S+) (\d+)/) ?? [];
    if (bytes) queueSaid.push({ from: name, kind, bytes: Number(bytes) });
    if (kind === "queue" || kind === "copyGiven") wholes.push(name);
  });
  for (const [name, run] of Object.entries(runs)) hear(name, run);
  const logs = () => Object.entries(runs).map(([name, run]) => `${name}\n${run.log().slice(-3000)}`).join("\n");
  const ask = Object.fromEntries(await Promise.all(Object.entries(runs).map(async ([name, run]) => [name, boxes[name].connect(await run.ready())])));
  const copies = Object.keys(runs).slice(1);
  /** Every copy is what the main has. (One on the release before asks for a change it lost once the main says where it is, each minute.) */
  const level = (names = copies) => {
    let other;
    return until(() => {
      const main = kept(boxes.Studio);
      other = names.map(name => [name, kept(boxes[name], "copy")]).filter(([, rows]) => !isDeepStrictEqual(rows, main)).map(([name, rows]) => {
        const at = main.findIndex((row, at) => !isDeepStrictEqual(row, rows[at]));
        return `${name} has ${rows.length} of ${main.length}: ${JSON.stringify(rows[at])?.slice(0, 900)}\nand not ${JSON.stringify(main[at])?.slice(0, 900)}`;
      });
      // (A release that just started may still be taking its list in.)
      return main.length && !other.length;
    }, () => `A copy isn't what the main has. ${other.join("\n")}\n${logs()}`, member ? 100000 : 60000, 100);
  };
  await level();
  await until(async () => (await ask.Lab("GET", "kuvo/computers")).json.computers.some(row => row.name === "Studio" && row.features?.includes(main ? "work-queue.main" : "work-queue.steps")),
    "Lab never heard what Studio takes.", 45000, 100);
  /** Starts it again, on this version with `null`. */
  const start = async (name, version = versions[name], onLine) => {
    runs[name] = boxes[name].start(version ? boxBinary(version) : undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    const lines = hear(name, runs[name]);
    if (onLine) lines.on("line", onLine);
    ask[name] = boxes[name].connect(await runs[name].ready());
    return lines;
  };
  /** Until nothing much was said for two seconds. */
  const quiet = async () => { for (let from = -1; sent.length - from > 2;) { from = sent.length; await delay(2000); } };
  return { boxes, runs, start, relay, leases, keys, address, ask, sent, level, quiet, logs, rows: () => kept(boxes.Studio).map(row => row.json) };
}

/** What a computer has of its items. */
const kept = (box, place) => savedRows(root(box), place);

/** What `boxes` say of the queue to each other, each message with who said it and what about. */
const queueSaid = [];
/** Who sent all of the queue, or a page of it, one for each time. In ordinary use nobody does. */
const wholes = [];

const letters = "abcdefghijklmnopqrstuvwxyz ";
/** Words that don't pack to nothing, the same for each run. */
const words = (n, size) => { let at = n * 7919 + 13; return Array.from({ length: size }, () => letters[(at = (at * 48271) % 2147483647) % letters.length]).join(""); };
const history = n => ({
  notes: Array.from({ length: n }, (_, at) => ({ id: "note-" + at, number: at + 1, ...stamp, text: words(at, 80) })), noteSequence: n,
  // (An item keeps its last 50.)
  events: Array.from({ length: Math.min(n, 50) }, (_, at) => ({ at: at + 1, by: stamp.by, kind: "edited", fields: ["title"] })),
});

/** What the same few changes cost, by what's said for each: in a queue of `many`, the item with `past` notes and events. */
async function costs(t, many, past) {
  const others = Array.from({ length: many - 1 }, (_, n) => item(n + 2, { sessions: [], ...history(1) }));
  const target = item(1, {
    sessions: [], body: words(17, 4000), ...history(past),
    offlineEdits: { versions: [], choices: [], receipts: [], additions: {} },
  });
  const { boxes, ask, quiet, level, logs } = await setUp(t, [target, ...others], { others: ["Spare"], away: ["Attic"] });
  const app = { "x-kuvo-from": "app" }, cost = {};
  await quiet();
  const measure = async (what, act) => {
    queueSaid.length = 0;
    const before = savedSteps(root(boxes.Studio)).length;
    const answer = await act();
    assert.ok(answer.status < 300, `${what}: ${answer.status} ${answer.text?.slice(0, 300)}\n${logs()}`);
    await level();
    // Equal rows don't end the bill. Count late receipts and retries before testing for quiet.
    await delay(1500);
    await quiet();
    cost[what] = queueSaid.map(row => `${row.from} ${row.kind} ${row.bytes}`);
    cost[what].bytes = queueSaid.reduce((sum, row) => sum + row.bytes, 0);
    cost[what].steps = JSON.stringify(savedSteps(root(boxes.Studio)).slice(before)).slice(0, 700);
  };
  const edit = (name, n, fields) => ask[name]("PATCH", "kuvo/work-queue/items/1", { operation: "op-" + n, ...fields }, app);
  wholes.length = 0;
  // (An item that was changed before has what its mentions are looked up by. A made-up one gets it now.)
  await measure("the first change", () => edit("Studio", 0, { priority: "high" }));
  // The initial snapshots can span several parts. No further request for the queue is due.
  assert.deepEqual(queueSaid.filter(row => !["steps", "part"].includes(row.kind)).map(row => row.kind), ["held"], JSON.stringify(queueSaid));
  delete cost["the first change"];
  // Five seconds with no edit is itself a traffic sample.
  await measure("nothing", async () => { await delay(5000); return { status: 200 }; });
  await measure("a read", () => ask.Lab("GET", "kuvo/work-queue?owner=all&counts=1", undefined, app));
  await measure("a status", () => edit("Studio", 1, { status: "done" }));
  await measure("the same status again", () => edit("Studio", 2, { status: "done" }));
  await measure("the same edit sent again", () => edit("Studio", 1, { status: "done" }));
  await measure("a description of 1,500", () => edit("Studio", 3, { body: words(1, 1500) }));
  await measure("a word in it", () => edit("Studio", 4, { body: words(1, 700) + " changed " + words(1, 1500).slice(700) }));
  await measure("a comment of 600", () => edit("Studio", 5, { comment: { text: words(2, 600) } }));
  await measure("a status asked for on another computer", () => edit("Lab", 6, { status: "todo" }));
  assert.deepEqual(wholes, [], "The whole queue was sent for a change");
  t.diagnostic(`${many} items, ${past} notes: ` + Object.entries(cost).map(([what, said]) => `${what}: ${said.bytes} (${said.join(", ")}) for ${said.steps}`).join("\n"));
  return cost;
}

test("a check before the main announces its features does not start a second copy request", {
  timeout: 90000, skip: !hasWire() && "Supply the stored wire codec in KUVO_CONFORMANCE_BRIDGE.",
}, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio"), lab = await computer("Lab");
  seedPeerSetup(studio.home, relay.url);
  const { member } = seedPeerSetup(lab.home, relay.url, 2);
  const wire = await loadWire(lab.home, lab.env);
  const main = mailBetween(relay, wire, studio, lab);
  const early = relay.device(Buffer.from(readJSON(path.join(studio.home, "run/link.json")).secret, "base64url"));
  const { setup } = readJSON(path.join(lab.home, "run/link.json"));
  const run = lab.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
  await run.ready();
  await until(() => relay.has(Buffer.from(member.address, "base64url")) && run.log().includes("relay-frame agents "), run.log);
  // A reply to the next letter shows that Lab processed the check.
  main.send({ workQueue: { check: "not-here" } });
  main.send({ workQueue: { copyState: { setup: setup.id, term: setup.epoch } } });
  await until(() => run.log().includes("relay-frame workQueue.copyHas "), run.log);
  assert.doesNotMatch(run.log(), /relay-frame workQueue\.ask /);
  early.leave();
  saveItems(root(studio), "usr_you", [item(1)]);
  await studio.start().ready();
  await until(() => kept(lab, "copy").length === 1, run.log, 60000);
});

test("what's said for a change is the change and a little more, whatever the item and the queue have, and nothing where nothing changed", { timeout: 300000 }, async t => {
  const small = await costs(t, 10, 0);
  const large = await costs(t, 3000, 2000);
  for (const cost of [small, large]) {
    for (const what of ["nothing", "a read", "the same status again", "the same edit sent again"]) assert.deepEqual([...cost[what]], [], what);
    // (Each of the two computers there is told, and one says that it holds it. The one that's away is sent nothing.)
    for (const [what, own] of [["a status", 0], ["a description of 1,500", 1500], ["a word in it", 9], ["a comment of 600", 600]]) {
      // One clock covers all changed fields. Each recipient rebuilds the snapshot.
      assert.ok(cost[what].bytes <= 2 * (own + 330) + 130, `${what}: ${cost[what].bytes} bytes, ${cost[what].join(", ")}, for ${cost[what].steps}`);
      assert.equal(cost[what].length, 3, `${what}: ${cost[what].join(", ")}`);
    }
    // (Asked, answered with the change, and the third computer is told. The one that asked holds it: nobody has to say so.)
    const asked = cost["a status asked for on another computer"];
    assert.equal(asked.length, 3, asked.join(", "));
    assert.ok(asked.bytes <= 3 * 330, `${asked.bytes} bytes, ${asked.join(", ")}`);
  }
  // (Places in a long list and the number of notes have a few digits more, and pack a little worse.)
  for (const [what, said] of Object.entries(large))
    assert.ok(Math.abs(said.bytes - small[what].bytes) <= 25 * said.length, `${what}: ${small[what].bytes} bytes in a small queue, ${said.bytes} in a large one`);
});

const waits = box => [...savedChanges(root(box), "to-main"), ...savedChanges(root(box), "forward")];
test("a turn and a question show on every computer, and say and save nothing of the queue", { timeout: 240000 }, async t => {
  const { boxes, ask, quiet, level, logs, rows } = await setUp(t, [item(1), item(2, { status: "in-progress" })], { others: ["Spare"] });
  const app = { "x-kuvo-from": "app" }, before = JSON.stringify(rows());
  boxes.Lab.agents.script("Ask me", [asksWhich("q1", "Which step?", ["Ship"]), { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Shipping." } } }]);
  const show = (first, second) => until(async () => {
    const seen = await Promise.all(Object.values(ask).map(async one => (await one("GET", "kuvo/work-queue?owner=all&glance=1")).json.items.sort((a, b) => a.number - b.number).map(row => row.status).join()));
    return seen.every(one => one === `${first},${second}`);
  }, () => `Not every computer shows ${first} and ${second}.\n${logs()}`, 60000, 50);
  await show("todo", "in-progress");
  await quiet();
  queueSaid.length = wholes.length = 0;
  await boxes.Lab.agents.holdTurn(session);
  await show("in-progress", "in-progress");
  await boxes.Lab.agents.finishTurn(session);
  await show("todo", "in-progress");
  const sent = await ask.Lab("POST", `kuvo/sessions/${session}/send`, { id: "msg_asks", words: "Ask me", delivery: "steer" }, app);
  assert.equal(sent.status, 200, sent.text);
  await show("needs-you", "needs-you");
  const asks = await ask.Lab("GET", `kuvo/sessions/${session}/asks`, undefined, app);
  const answer = await ask.Lab("POST", `kuvo/sessions/${session}/asks/${asks.json.asks[0].id}`, { dismiss: true }, app);
  assert.equal(answer.status, 200, answer.text);
  await show("todo", "in-progress");
  await quiet();
  assert.deepEqual(queueSaid, []);
  assert.equal(JSON.stringify(rows()), before);

  // A status chosen during a turn is a change like any other, and the next turn takes over again:
  // the computer it's on says so, once.
  await boxes.Lab.agents.holdTurn(session);
  await show("in-progress", "in-progress");
  const chosen = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { operation: "op-chosen", status: "waiting" }, app);
  assert.equal(chosen.status, 200, chosen.text);
  await show("waiting", "in-progress");
  await level();
  await boxes.Lab.agents.finishTurn(session);
  await quiet();
  queueSaid.length = 0;
  await boxes.Lab.agents.holdTurn(session);
  await show("in-progress", "in-progress");
  await level();
  await boxes.Lab.agents.finishTurn(session);
  await show("waiting", "in-progress");
  await quiet();
  t.diagnostic("the next turn after a chosen status: " + queueSaid.map(row => `${row.from} ${row.bytes}`).join(", "));
  assert.equal(queueSaid.length, 3, JSON.stringify(queueSaid));
  assert.deepEqual(wholes, []);
  assert.equal(rows()[0].events.length, 1);
});

for (const [name, versions] of [["another computer", {}], ["a computer on the release before", { member: previous }], ["another computer to a main on the release before", { main: previous }]]) {
  test(`changes from ${name} whose answers are lost are sent again and made once`, {
    timeout: 240000, skip: name !== "another computer" && !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { boxes, relay, address, ask, level, rows, logs } = await setUp(t, [item(1)], versions);
    const { Studio, Lab } = boxes;
    wholes.length = 0;
    const app = { "x-kuvo-from": "app" }, first = "kuvo/work-queue/items/1";
    for (const [n, method, to, fields, made] of [
      [1, "PATCH", first, { status: "in-review" }, rows => rows[0]?.status === "in-review"], [2, "PATCH", first, { comment: { text: "Said once" } }, rows => rows[0]?.notes.length],
      [3, "POST", "kuvo/work-queue/items", { title: "Added once" }, rows => rows.find(row => row.title === "Added once")?.number],
    ]) {
      const hears = relay.pause(address.Studio, address.Lab);
      const asked = ask.Lab(method, to, { operation: "op-" + n, ...fields }, app);
      await until(() => made(rows()), () => "Studio never took the change.\n" + logs(), 60000, 50);
      const before = rows();
      // Studio made it, and only what it keeps of changes made says so.
      forgetActs(root(Studio));
      hears();
      const answer = await asked;
      assert.ok(answer.status < 300, `${answer.status} ${answer.text}`);
      await until(() => !waits(Lab).length, () => `Lab still waits: ${JSON.stringify(waits(Lab))}\n${logs()}`, 90000, 100);
      await level();
      assert.deepEqual(rows(), before, "The change was made twice.");
    }
    const mains = await ask.Studio("PATCH", first, { operation: "op-main", comment: { text: "The main's own" } }, app);
    assert.ok(mains.status < 300, `${mains.status} ${mains.text}`);
    await level();
    assert.deepEqual(rows().map(row => [row.title, row.events?.length ?? 0, row.notes.map(note => note.text)]).sort(),
      [["Added once", 0, []], ["Made up 1", 1, ["Said once", "The main's own"]]]);
    assert.deepEqual(wholes, []);
  });
}

test("the whole queue goes only to a computer that has none, or was away longer than changes are kept", { timeout: 240000 }, async t => {
  wholes.length = 0;
  const { boxes, runs, start, ask, level, quiet } = await setUp(t, [item(1, { sessions: [] }), item(2, { sessions: [] })], { others: ["Spare"] });
  const app = { "x-kuvo-from": "app" };
  const edit = async (name, n) => {
    const answer = await ask[name]("PATCH", "kuvo/work-queue/items/1", { operation: "op-" + n, title: "Changed " + n }, app);
    assert.ok(answer.status < 300, answer.text);
  };
  await quiet();
  assert.deepEqual(wholes, ["Studio", "Studio"], "Each of the two that had none gets it once");
  // Away for a few changes, and the main itself started again: only what's lacking goes.
  await runs.Spare.stop();
  await edit("Studio", 1);
  await edit("Lab", 2);
  await start("Spare");
  await level();
  await runs.Studio.stop();
  await start("Studio");
  await edit("Studio", 3);
  await level();
  await quiet();
  assert.equal(wholes.length, 2, "Somebody with a queue got all of it: " + wholes);
  // Away for longer than changes are kept.
  await runs.Spare.stop();
  await edit("Studio", 4);
  await runs.Studio.stop();
  forgetSteps(root(boxes.Studio));
  await start("Studio");
  await level(["Lab"]);
  await start("Spare");
  await level();
  await quiet();
  assert.equal(wholes.length, 3, "Only the one that was away gets it, once: " + wholes);
});

for (const [name, versions] of [["another computer", {}], ["a computer on the release before", { member: previous }]]) {
  test(`a main that lost its list gets it back from ${name}`, { timeout: 240000, skip: name !== "another computer" && !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN." }, async t => {
    const { boxes, runs, start, ask, level, logs } = await setUp(t, [item(1, { sessions: [] }), item(2, { sessions: [] })], versions);
    const app = { "x-kuvo-from": "app" };
    const edit = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { operation: "op-before", title: "Changed before" }, app);
    assert.ok(edit.status < 300, edit.text);
    await level();
    // (The other computer is off as it starts, so it goes on with an empty list.)
    await Promise.all([runs.Studio.stop(), runs.Lab.stop()]);
    rmSync(root(boxes.Studio), { recursive: true });
    await start("Studio");
    await until(() => savedState(root(boxes.Studio), "main")?.ready, () => "Studio never went on.\n" + logs(), 60000, 50);
    assert.deepEqual(savedRows(root(boxes.Studio)), []);
    await start("Lab");
    const titles = (box, place) => savedRows(root(boxes[box]), place).map(row => row.json.title).sort();
    await until(() => [titles("Studio"), titles("Lab", "copy")].every(all => all.join() === "Changed before,Made up 2"),
      () => `The list isn't back: ${JSON.stringify([titles("Studio"), titles("Lab", "copy")])}\n${logs()}`, 90000, 100);
    const next = await ask.Studio("PATCH", "kuvo/work-queue/items/2", { operation: "op-after", title: "Changed after" }, app);
    assert.ok(next.status < 300, next.text);
    await level();
  });
}

test("a change is answered once a computer on the release before holds it", { timeout: 240000, skip: !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN." }, async t => {
  const { boxes, ask } = await setUp(t, [item(1, { sessions: [] })], { member: previous });
  for (let n = 1; n <= 10; n++) {
    const answer = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { operation: "op-" + n, title: "Changed " + n }, { "x-kuvo-from": "app" });
    assert.ok(answer.status < 300, answer.text);
    assert.equal(savedRows(root(boxes.Lab), "copy")[0].json.title, "Changed " + n);
  }
});

// Studio makes a change that Lab asked for, and is killed before Lab hears of it: Spare, the main
// from then on, has it already, or never got it. Lab sends it again either way.
for (const [passedOn, what, spare] of [[true, "a note"], [true, "an agent's new item"], [false, "a note"], [false, "an agent's new item"],
  [true, "a note", previous ?? "none"], [true, "an agent's new item", previous ?? "none"]]) {
  test(`${what} whose main is gone before its answer is made once: ${passedOn ? "the next main has it already" : "nobody else had it"}${spare ? ", and is on the release before" : ""}`, {
    timeout: 240000, skip: spare === "none" && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { boxes, runs, leases, keys, relay, address, ask, logs } = await setUp(t, [item(1, { sessions: [] })], { others: ["Spare"], spare });
    const { Studio, Lab, Spare } = boxes, app = { "x-kuvo-from": "app" };
    // (Which item an agent's new one is mustn't depend on who makes it.)
    const adds = what !== "a note", said = adds ? "Added once" : "Said once";
    const has = (name, place) => savedRows(root(boxes[name]), place).flatMap(row => [row.json.title, ...row.json.notes.map(note => note.text)]).filter(text => text === said).length;
    await until(() => leases.lease?.holder === keys.Studio, "Studio never took its lease.\n" + logs(), 60000, 50);
    const deaf = [relay.pause(address.Studio, address.Lab), ...passedOn ? [] : [relay.pause(address.Studio, address.Spare)]];
    const args = { title: said };
    if (adds) await Lab.agents.holdTurn(session, { name: "queue_add", args });
    const asked = adds ? ask.Lab("POST", "kuvo/work-queue/tools", { name: "queue_add", arguments: args, session, operation: "op-gone" }, undefined, 180000)
      : ask.Lab("PATCH", "kuvo/work-queue/items/1", { operation: "op-gone", comment: { text: said } }, app, 180000);
    await until(() => has("Studio") && (!passedOn || has("Spare", "copy")), () => "The change never got there.\n" + logs(), 60000, 20);
    assert.equal(has("Spare", "copy"), passedOn ? 1 : 0);
    runs.Studio.child.kill("SIGKILL");
    await runs.Studio.exited;
    deaf.forEach(hears => hears());
    queueSaid.length = 0;
    const claims = leases.disconnect(keys.Lab);  // (Only Spare can take over.)
    // Lab must have queued the unanswered change before Spare can take over.
    const answer = await asked;
    assert.ok(answer.status < 300 && !answer.json.isError, `${answer.status} ${answer.text}\n${logs()}`);
    assert.ok(savedChanges(root(Lab), "to-main").length, "Lab didn't keep the unanswered change.");
    leases.advance(125000, Object.values(boxes));
    await until(() => savedState(root(Spare), "main")?.ready, () => "Spare never took over.\n" + logs(), 90000, 50);
    claims();
    if (adds) await Lab.agents.finishTurn(session);
    const settled = copies => until(() => !waits(Lab).length && has("Spare") && copies.every(name => isDeepStrictEqual(kept(boxes[name], "copy"), kept(Spare))),
      () => `The computers don't have the same: ${JSON.stringify([has("Spare"), ...copies.map(name => has(name, "copy")), waits(Lab)])}\n${logs()}`, 90000, 100);
    await settled(["Lab"]);
    const checks = queueSaid.filter(row => row.kind === "copyState");
    if (!spare) {
      t.diagnostic("Asking for the copy on takeover " + JSON.stringify(checks));
      assert.ok(checks.every(row => row.bytes < 250));
    }
    assert.equal(has("Spare"), 1);
    // Studio comes back with what it had.
    const back = await Studio.start().ready();
    await settled(["Lab", "Studio"]);
    assert.deepEqual([has("Spare"), savedRows(root(Studio)).length], [1, 0], "What Studio had is there twice.");
    const next = await Studio.connect(back)("PATCH", "kuvo/work-queue/items/1", { operation: "op-after", status: "done" }, app);
    assert.equal(next.status, 200, next.text);
    await settled(["Lab", "Studio"]);
    assert.equal(savedRows(root(Spare)).find(row => row.json.number === 1).json.status, "done");
  });
}

test("a member's next turn ends a status chosen on a main whose clock runs ahead", { timeout: 60000 }, async t => {
  const { boxes, rows } = await setUp(t, [item(1, { sessions: [{ session, since: 1, onIt: true, held: Date.now() + 3600000 }] })]);
  await boxes.Lab.agents.holdTurn(session);
  await until(() => !rows()[0].sessions[0].held, "The next turn left the chosen status in place.", 12000);
  await boxes.Lab.agents.finishTurn(session);
});

for (const lost of [false, true]) {
  test(lost ? "a lost return checks receipt before sending again" : "a slow return to the main sends each pending item only once", { timeout: 100000 }, async t => {
    const { boxes, runs, start, relay, address, level, logs } = await setUp(t, [item(1)]);
    await runs.Lab.stop();
    const lab = root(boxes.Lab), setup = savedState(lab, "copy").setup;
    saveItems(lab, "usr_you", [item(2, { body: words(2, 30000) })], "merge:" + setup);
    queueSaid.length = 0;
    const held = [];
    const release = relay.intercept(address.Lab, address.Studio, packet => {
      // Delay the entire ordered stream from the first large packet on.
      // Letting newer envelopes overtake it would cause replay rejection.
      if (!held.length && packet.payload.length < 10000) return false;
      held.push(packet);
      return true;
    });
    await start("Lab");
    await until(() => held.length, () => "No merge sent. " + logs(), 30000);
    // Keep the first page in flight long enough to catch a second send before its receipt.
    await delay(12000);
    release();
    assert.equal(held.filter(packet => packet.payload.length >= 10000).length, 1, "The same page was sent twice.");
    for (const packet of held.slice(lost ? 1 : 0)) relay.replay(packet);
    await until(() => savedRows(root(boxes.Studio)).length === 2, () => "The merge was lost. " + logs(), 65000);
    await level();
    const sent = queueSaid.filter(row => row.from === "Lab");
    const pages = sent.flatMap((row, index) => row.kind === "copyMerge" ? [index] : []);
    t.diagnostic("One absent item " + (lost ? "lost " : "in flight ") + JSON.stringify(sent));
    assert.equal(pages.length, lost ? 2 : 1);
    assert.ok(pages.every(index => sent[index].bytes < 20500));
    assert.ok(sent.filter(row => row.kind === "ask").every(row => row.bytes < 250));
    if (lost) assert.ok(sent.slice(pages[0] + 1, pages[1]).some(row => row.kind === "ask"));
  });
}

const beta104 = process.env.KUVO_QUEUE_104;
/** Has what a computer keeps as beta 104 does: that reads neither its setup nor its queue where this version keeps them. */
const goBack = (box, ...others) => {
  leaveToEarlier(box.home);
  asBeta104(root(box));
  // (Beta 104 doesn't number its mail. Who heard numbers from this computer lets nothing of it in until
  // it says what it is, and asks for what it missed then: that isn't what's counted here.)
  for (const other of others) {
    const db = new DatabaseSync(path.join(other.home, "run/messages/messages.db"), { timeout: 10000 });
    try { db.exec("DELETE FROM state WHERE name >= 'mail-heard:' AND name < 'mail-heard;'"); } finally { db.close(); }
  }
};
test("a beta 104 edit on a stamped item survives a restore, merge and rollback", {
  timeout: 180000, skip: !beta104 && "Supply the beta 104 executable in KUVO_QUEUE_104.",
}, async t => {
  const { boxes, ask, runs, level, rows, start, logs } = await setUp(t, [
    item(1, { sessions: [], ...history(2000) }),
    ...Array.from({ length: 2999 }, (_, i) => item(i + 2, { sessions: [] })),
  ]);
  const edit = async (operation, fields) => {
    const answer = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { operation, ...fields }, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 200, answer.text);
  };
  await edit("op-stamp", { title: "First title" });
  await level();
  const backup = rows();
  assert.deepEqual(Object.keys(backup[0].revisions), ["title"]);
  assert.ok(backup.slice(1).every(row => !row.revisions));
  await runs.Studio.stop();
  goBack(boxes.Studio);
  await start("Studio", beta104);
  await edit("op-on-104", { title: "From 104" });
  await level();
  assert.deepEqual(rows()[0].revisions, backup[0].revisions);
  await Promise.all([runs.Lab.stop(), runs.Studio.stop()]);
  saveItems(root(boxes.Studio), "usr_you", backup);
  forgetSteps(root(boxes.Studio));
  await start("Studio");
  await edit("op-after-restore", { priority: "high" });
  queueSaid.length = 0;
  await start("Lab");
  await until(() => rows()[0].title === "From 104", () => "The old stamp won. " + logs(), 30000);
  await level();
  t.diagnostic("Recovering an edit from beta 104 " + JSON.stringify(queueSaid.filter(row => row.kind !== "part")));
  const patches = queueSaid.filter(row => row.kind === "copyMerge");
  assert.equal(patches.length, 1);
  assert.ok(patches[0].bytes < 520, JSON.stringify(patches));
  assert.ok(queueSaid.filter(row => row.kind === "ask" || row.kind === "copyState").every(row => row.bytes < 250));
  await runs.Studio.stop();
  goBack(boxes.Studio);
  await start("Studio", beta104);
  const answer = await ask.Studio("GET", "kuvo/work-queue/items/1");
  assert.equal(answer.json.item.title, "From 104");
  assert.equal(answer.json.item.priority, "high");
});

test("a restored main gets a permanent deletion back even after it forgot the steps", { timeout: 120000 }, async t => {
  const old = item(2, { sessions: [], ...history(200) });
  const { boxes, ask, start, runs, rows, level, logs } = await setUp(t, [
    item(1, { sessions: [] }), { ...old, removed: stamp },
    ...Array.from({ length: 2000 }, (_, i) => item(i + 3, { sessions: [] })),
  ]);
  const main = root(boxes.Studio), copy = root(boxes.Lab);
  const edit = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { priority: "high" }, { "x-kuvo-from": "app" });
  assert.equal(edit.status, 200, edit.text);
  await until(() => savedFence(copy, "deleted", old.id), () => "No deletion on the copy. " + logs(), 30000, 100);
  await level();
  await Promise.all([runs.Studio.stop(), runs.Lab.stop()]);
  forgetSteps(main);
  forgetDeletion(main, old.id);
  saveItems(main, "usr_you", [...rows(), old]);
  queueSaid.length = 0;
  await start("Studio");
  await start("Lab");
  await until(() => savedFence(main, "deleted", old.id), () => "The item came back. " + logs(), 40000, 100);
  await level();
  assert.ok(!rows().some(row => row.id === old.id));
  const returns = queueSaid.filter(row => row.kind === "copyDeletes");
  t.diagnostic("Recovering one permanent deletion " + JSON.stringify(queueSaid));
  assert.equal(returns.length, 2);
  assert.ok(returns.every(row => row.bytes < 300));
  assert.equal(savedFence(main, "deleted", old.id).title, undefined);
});

test("a removed computer on beta 104 gives its files whole, and one too large for it is said", {
  timeout: 180000, skip: !beta104 && "Supply the beta 104 executable in KUVO_QUEUE_104.",
}, async t => {
  const files = [3_000_000, 5_000_000].map(size => randomBytes(size));
  const items = files.map((bytes, n) => item(n + 1, { status: "done", sessions: [], files: [{ name: "film.bin", size: bytes.length,
    sha256: createHash("sha256").update(bytes).digest("base64url"), type: "application/octet-stream", at: 1 }] }));
  const { boxes, ask, keys, logs } = await setUp(t, items, { member: beta104 });
  const file = (box, n) => path.join(root(box), "files", items[n].id, "film.bin");
  for (const [n, bytes] of files.entries()) write(file(boxes.Lab, n), bytes);
  const row = async () => (await ask.Studio("GET", "kuvo/computers")).json.computers.find(row => row.key === keys.Lab);
  await until(async () => (await row())?.reach === "connected", logs, 30000, 100);
  const remove = () => ask.Studio("POST", `kuvo/computers/${keys.Lab}/unlink`, {}, { "x-kuvo-from": "mac" }, 60000);
  const first = await remove();
  assert.equal(first.json?.removal?.state, "handing-over", first.text);
  await until(async () => (await row()).detail, logs, 60000, 100);
  assert.equal((await row()).detail, "Lab wasn’t removed. A file of a Work Queue item (#2) may be only on Lab. Remove Lab again to decide.");
  assert.ok(readFileSync(file(boxes.Studio, 0)).equals(files[0]));
  // (Nobody was there to hear it: the next one who asks does, and only then decides.)
  const told = await remove();
  assert.equal(told.status, 409, told.text);
  assert.match(told.json.message, /^A file of a Work Queue item \(#2\) may be only on Lab\. It couldn’t be copied from there/);
  assert.ok((await row()), "Lab was removed without a word");
  const again = await remove();
  assert.equal(again.json?.removal?.state, "unlinked", again.text);
});

test("a beta 104 member keeps permanent removals when it opens on the next version", {
  timeout: 100000, skip: !beta104 && "Supply the beta 104 executable in KUVO_QUEUE_104.",
}, async t => {
  const expired = [item(2, { removed: stamp }), item(3, { removed: stamp })];
  const { boxes, ask, runs, level, start, logs } = await setUp(t, [item(1), ...expired]);
  await runs.Lab.stop();
  goBack(boxes.Lab);
  await start("Lab", beta104);
  const copy = root(boxes.Lab);
  await until(async () => (await ask.Lab("GET", "kuvo/computers")).json.computers.some(row =>
    row.name === "Studio" && row.features?.includes("work-queue.steps")), logs, 30000, 100);
  const edit = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { priority: "high" }, { "x-kuvo-from": "app" });
  assert.equal(edit.status, 200, edit.text);
  await level();
  assert.equal(savedRows(copy, "copy").length, 1);
  await runs.Studio.stop();
  await runs.Lab.stop();
  await start("Lab");
  await until(() => expired.every(row => savedFence(copy, "deleted", row.id)), logs, 15000, 100);
});

test("a lost deletion answer is requested again after the whole copy arrives", { timeout: 100000 }, async t => {
  const old = item(2, { sessions: [], removed: stamp });
  const { boxes, ask, start, runs, rows, level, logs, address, relay } =
    await setUp(t, [item(1, { sessions: [] }), old]);
  const main = root(boxes.Studio), copy = root(boxes.Lab);
  const edit = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { priority: "high" }, { "x-kuvo-from": "app" });
  assert.equal(edit.status, 200, edit.text);
  await until(() => savedFence(copy, "deleted", old.id), logs, 30000);
  await level();
  await Promise.all([runs.Studio.stop(), runs.Lab.stop()]);
  forgetSteps(main);
  forgetDeletion(main, old.id);
  const { removed, ...live } = old;
  saveItems(main, "usr_you", [...rows(), live]);
  const before = savedState(copy, "copy").check;
  await start("Studio");
  await until(() => savedState(main, "main")?.ready, logs, 30000);
  queueSaid.length = 0;
  // Lab has just one peer. Its frame log and the relay see the same packets in order, but
  // either can arrive first. Pair them from startup and drop only the first deletion answer.
  const held = [], frames = [];
  const release = relay.intercept(address.Lab, address.Studio, packet => { held.push(packet); return true; });
  const record = line => {
    const frame = line.match(/^relay-frame (\S+) (\d+)$/);
    if (frame) frames.push(frame);
  };
  const lines = await start("Lab", null, record);
  const answers = () => queueSaid.filter(row => row.from === "Lab" && row.kind === "copyDeletes");
  await until(() => {
    while (frames.length && held.length) {
      const [, kind, bytes] = frames.shift(), packet = held.shift();
      assert.equal(packet.payload.length + 17, Number(bytes), `Out of order at ${kind}`);
      if (kind === "workQueue.copyDeletes") return true;
      relay.replay(packet);
    }
  }, () => JSON.stringify(queueSaid) + logs(), 30000);
  lines.off("line", record);
  release();
  for (const packet of held) relay.replay(packet);
  await until(() => savedState(copy, "copy")?.check !== before, logs, 20000);
  assert.ok(queueSaid.some(row => row.kind === "queue"));
  assert.ok(!savedRows(copy, "copy").some(row => row.json.id === old.id), "a permanent deletion returned in the whole copy");
  await until(() => savedFence(main, "deleted", old.id), () => JSON.stringify(queueSaid) + logs(), 40000);
  await level();
  t.diagnostic("Lost deletion answer " + JSON.stringify(queueSaid));
  assert.equal(answers().length, 2);
  const retry = queueSaid.lastIndexOf(answers()[1]);
  assert.equal(queueSaid.slice(0, retry).filter(row => row.kind === "queue").length, 1,
    "Retrying a deletion repeated the same whole queue");
  assert.ok(!rows().some(row => row.id === old.id));
});

// A restored main on beta 104 can't be told of the permanent deletion Lab knows. What it has is the
// queue: Lab holds it as it is, and doesn't ask for all of it again and again.
// (Also where Lab still goes by what Studio announced before it went back.)
for (const late of [false, true]) test("the whole queue comes once from a beta 104 main that has an item permanently deleted elsewhere" + (late ? ", before it says which version it's on" : ""), {
  timeout: 300000, skip: !beta104 && "Supply the beta 104 executable in KUVO_QUEUE_104.",
}, async t => {
  const old = item(2, { sessions: [], removed: stamp });
  const { boxes, ask, start, runs, rows, level, logs, relay, address } = await setUp(t, [item(1, { sessions: [] }), old, item(3, { sessions: [] })]);
  const main = root(boxes.Studio), copy = root(boxes.Lab), app = { "x-kuvo-from": "app" };
  const again = () => `The whole queue came again: ${queueSaid.map(row => `${row.from} ${row.kind} ${row.bytes}`).join(", ")}\n${logs()}`;
  const edit = async fields => {
    const answer = await ask.Studio("PATCH", "kuvo/work-queue/items/1", fields, app);
    assert.equal(answer.status, 200, answer.text);
  };
  await edit({ priority: "high" });
  await until(() => savedFence(copy, "deleted", old.id), logs, 30000);
  await level();
  await Promise.all([runs.Studio.stop(), runs.Lab.stop()]);
  forgetSteps(main);
  forgetDeletion(main, old.id);
  const { removed, ...live } = old;
  saveItems(main, "usr_you", [...rows(), live]);
  wholes.length = queueSaid.length = 0;
  goBack(boxes.Studio, boxes.Lab);
  await start("Studio", beta104);
  // (The first that Lab hears is the whole queue, 1,272 bytes on the relay.)
  let first;
  const hears = late && relay.intercept(address.Studio, address.Lab, packet => {
    const size = packet.payload.length + 17;
    if (size > 1255 && size < 1290) first ??= size;
    return !first;
  });
  await start("Lab");
  await level();
  if (late) {
    assert.ok(first && queueSaid.find(row => row.from === "Lab" && row.kind === "ask").bytes > 180, "Lab knew that Studio can't compare what was deleted. " + again());
    hears();
  }
  for (let n = 0; n < 6; n++) {
    await edit({ title: "Changed " + n });
    await level();
    // Leave a full exchange between edits to catch a repeated copy while deletion is pending.
    await delay(15000);
  }
  assert.ok(wholes.length <= 1, again());
  // Once the main can be told, the item goes there too.
  await runs.Studio.stop();
  await start("Studio");
  await until(() => !rows().some(row => row.id === old.id), () => "The deletion never got there. " + logs(), 60000);
  await level();
  // A later exchange must also stay within the two-copy budget after recovery.
  await delay(20000);
  assert.ok(wholes.length <= 2, again());
});

test("a permanent deletion from another setup hides nothing here, and the whole queue comes once", { timeout: 200000 }, async t => {
  const { boxes, ask, start, runs, rows, level } = await setUp(t, [item(1, { sessions: [] }), item(2, { sessions: [] })]);
  await runs.Lab.stop();
  rememberDeletion(root(boxes.Lab), item(2).id, { id: item(2).id, setup: "another", at: 2 });
  wholes.length = 0;
  // (A new copy, as after leaving the other setup.)
  saveItems(root(boxes.Lab), "usr_you", [], "copy");
  saveState(root(boxes.Lab), "copy");
  await start("Lab");
  await level();
  for (let n = 0; n < 3; n++) {
    const answer = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { title: "Changed " + n }, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 200, answer.text);
    await level();
    // Catch a full copy on the next exchange even if this edit arrived promptly.
    await delay(15000);
  }
  assert.equal(rows().length, 2);
  assert.equal(wholes.length, 1, "The whole queue came again: " + wholes);
});

// Studio, the main, changes an item and goes away before anyone hears it. Spare takes over and
// changes the same item. Studio comes back.
for (const [spare, name] of [[undefined, ""], [beta104 ?? "none", ", the second on beta 104"]]) {
  test("what two main computers each changed in the same item is kept from both" + name, {
    timeout: 240000, skip: spare === "none" && "Supply the beta 104 executable in KUVO_QUEUE_104.",
  }, async t => {
    const note = (id, number) => ({ id, number, ...stamp, text: "Note " + id });
    const { boxes, runs, leases, keys, relay, address, ask, logs } = await setUp(t, [
      item(1, { sessions: [], body: "As it was", notes: [note("gone", 1), note("stays", 2)], noteSequence: 2 }),
    ], { others: ["Spare"], spare });
    const { Studio, Spare } = boxes;
    const change = async (computer, fields) => {
      const answer = await ask[computer]("PATCH", "kuvo/work-queue/items/1", fields, { "x-kuvo-from": "app" }, 60000);
      assert.ok(answer.status < 300, answer.text + logs());
    };
    await until(() => leases.lease?.holder === keys.Studio, logs, 60000, 50);
    const deaf = [relay.pause(address.Studio, address.Lab), relay.pause(address.Studio, address.Spare)];
    await change("Studio", { comment: { text: "Said on the first" } });
    await change("Studio", { noteDelete: { id: "gone" } });
    await change("Studio", { due: "2027-01-01" });
    await change("Studio", { body: "As the first has it" });
    runs.Studio.child.kill("SIGKILL");
    await runs.Studio.exited;
    deaf.forEach(hears => hears());
    const claims = leases.disconnect(keys.Lab);
    leases.advance(125000, Object.values(boxes));
    await until(() => savedState(root(Spare), "main")?.ready, logs, 90000, 50);
    claims();
    const now = () => kept(Spare)[0].json, texts = () => now().notes.map(note => note.text);
    assert.deepEqual([now().body, texts()], ["As it was", ["Note gone", "Note stays"]], "It had heard the first one.");
    await change("Spare", { comment: { text: "Said on the second" } });
    await change("Spare", { title: "Titled on the second" });
    await change("Spare", { body: "As the second has it" });
    if (spare) {
      // (Beta 104 keeps the item whole as it changed last. Studio's part comes in once it's updated.)
      await runs.Spare.stop();
      await start(Spare);
    }
    async function start(box) { runs.Spare = box.start(); await runs.Spare.ready(); }
    const back = Studio.start();
    await back.ready();
    await until(() => texts().includes("Said on the first") && ["Lab", "Studio"].every(name => isDeepStrictEqual(kept(boxes[name], "copy"), kept(Spare))),
      () => `${JSON.stringify(now())}\n${back.log().slice(-1500)}\n${logs()}`, 90000, 100);
    const said = texts();
    for (const text of ["Note stays", "Said on the first", "Said on the second"]) assert.equal(said.filter(each => each === text).length, 1, said.join());
    assert.ok(!said.includes("Note gone"), "The deleted note came back.");
    assert.equal(said.filter(text => text.includes("As the first has it")).length, 1, said.join());
    assert.equal(said.length, spare ? 5 : 4, said.join());
    assert.deepEqual([now().title, now().due, now().body], ["Titled on the second", "2027-01-01", "As the second has it"]);
    assert.equal(savedRows(root(Studio)).length, 0);
  });
}

test("a main whose list went missing says so while nobody is online, and gets it back from another computer", { timeout: 200000 }, async t => {
  const { boxes, runs, start, ask, level, logs, rows, relay, address } = await setUp(t, [item(1, { sessions: [] }), item(2, { sessions: [] })]);
  const main = root(boxes.Studio), before = rows(), app = { "x-kuvo-from": "app" };
  assert.equal(before.length, 2);
  await Promise.all([runs.Studio.stop(), runs.Lab.stop()]);
  for (const name of readdirSync(main).filter(name => name.startsWith("queue.db"))) rmSync(path.join(main, name));
  // Also after another start: the new database is there by then.
  for (let n = 0; n < 2; n++) {
    await start("Studio");
    // Give Studio a chance to take over incorrectly while no peer can restore the list.
    await delay(12000);
    for (const answer of [await ask.Studio("GET", "kuvo/work-queue?owner=all", undefined, app), await ask.Studio("POST", "kuvo/work-queue/items", { operation: "op-" + n, title: "New" }, app)]) {
      assert.equal(answer.status, 500, answer.text);
      assert.match(answer.json.message, /The saved Work Queue is missing on this computer/);
    }
    const reset = await ask.Studio("POST", "kuvo/work-queue/start-empty", { confirm: true }, app);
    assert.equal(reset.status, 409, "An offline computer still has a copy.");
    assert.ok(!savedState(main, "main"), "It took over with an empty list.\n" + logs());
    if (!n) await runs.Studio.stop();
  }
  // Lab doesn't hear the first question, as where it's still starting: it's asked again. (A mail that
  // asks what it holds is 187 bytes on the relay.)
  const lost = [];
  queueSaid.length = 0;
  const hears = relay.intercept(address.Studio, address.Lab, packet => {
    const size = packet.payload.length + 17;
    if (size < 184 || size > 190) return false;
    lost.push(size);
    return true;
  });
  const asked = () => queueSaid.filter(row => row.from === "Studio" && row.kind === "copyState");
  await start("Lab");
  await until(() => asked().length, logs, 30000, 10);
  hears();
  t.diagnostic(JSON.stringify({ asked: asked(), lost }));
  await until(() => rows().length === 2, () => "The list isn't back.\n" + logs(), 60000);
  await level();
  assert.deepEqual(rows().map(row => row.title), before.map(row => row.title));
  const next = await ask.Studio("PATCH", "kuvo/work-queue/items/1", { title: "Changed after" }, app);
  assert.equal(next.status, 200, next.text);
  await level();
  await runs.Studio.stop();
  await start("Studio");
  await until(async () => (await ask.Studio("GET", "kuvo/work-queue?owner=all", undefined, app)).status === 200, logs, 15000);
});

test("a member whose copy went missing gets it from the main", { timeout: 120000 }, async t => {
  const { boxes, runs, start, ask, level } = await setUp(t, [item(1, { sessions: [] })]);
  const copy = root(boxes.Lab);
  await runs.Lab.stop();
  for (const name of readdirSync(copy).filter(name => name.startsWith("queue.db"))) rmSync(path.join(copy, name));
  await start("Lab");
  await level();
  await until(async () => (await ask.Lab("GET", "kuvo/work-queue?owner=all", undefined, { "x-kuvo-from": "app" })).status === 200, "Lab still says it's missing.", 15000);
});

test("two chat chips in a conversation with three thousand items", async t => {
  const rows = Array.from({ length: 3000 }, (_, i) => item(i + 1, { status: i % 5 ? "done" : "todo" }));
  rows[2].sessions = [];
  const { ask } = await setUp(t, rows);
  const read = async query => {
    const reply = await ask.Lab("GET", "kuvo/work-queue?" + query, undefined, { "x-kuvo-from": "app" });
    assert.equal(reply.status, 200, reply.text?.slice(0, 200));
    return reply;
  };
  const owner = "owner=" + session + "&glance=1";
  const whole = await read(owner);
  const two = await read(owner + "&items=1,3000");
  const bytes = reply => Buffer.byteLength(reply.text);
  console.log("chip bytes", bytes(whole), bytes(two));
  assert.ok(bytes(whole) > 1_000_000 && bytes(two) < 12_000);
  assert.deepEqual(two.json.items, whole.json.items.filter(row => [1, 3000].includes(row.number)));
  assert.equal(two.json.items.length, 2);
  assert.deepEqual((await read(owner + "&items=3")).json.items, []);
});
