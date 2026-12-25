// What the Work Queue costs the relay: a change costs what it changes and a little more, the same
// for any item in any queue, and what changes nothing costs nothing. Real: the computers, their link and the queue. Stand-ins: the relay, which
// counts what each computer sends to which, and the scripted Antigravity. With
// KUVO_CONFORMANCE_PREVIOUS_BOX_BIN, also with a computer on that release.
import assert from "node:assert/strict";
import { existsSync, readdirSync } from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import { boxBinary, until } from "./adapter.mjs";
import { asksWhich } from "./acp.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { forgetActs, savedChanges, savedRows, savedState, savedSteps, saveItems, saveOlderItems } from "./queue-store.mjs";

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const root = box => path.join(box.home, "run", "work-queue");
const stamp = { at: 1, by: { user: true } }, session = "ses_LabWorker";
const item = (n, more = {}) => ({ id: "wqi_" + String(n).padStart(20, "0"), owner: "usr_you", title: "Made up " + n, number: n, order: n, status: "todo",
  created: stamp, updated: stamp, events: [], notes: [], sessions: [{ session, since: 1, onIt: true }], ...more });

/** Studio, the main with `items`, Lab with the session that works on them, and `others`. */
async function setUp(t, items, { others = [], away = [], main, member } = {}) {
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
  (main ? saveOlderItems : saveItems)(root(boxes.Studio), "usr_you", items);
  const versions = { Studio: main, Lab: member };
  const runs = Object.fromEntries(names.filter(name => !away.includes(name)).map(name =>
    [name, boxes[name].start(versions[name] && boxBinary(versions[name]), { KUVO_TEST_RELAY_TRAFFIC: "1" })]));
  for (const [name, run] of Object.entries(runs)) createInterface({ input: run.child.stderr }).on("line", line => {
    // (Requests about the Marketplace, the Library and more go the same way, on their own time.)
    const [, bytes] = line.match(/^relay-frame workQueue\.(?!ownership|computers|marketplace|library)\S+ (\d+)/) ?? [];
    if (bytes) queueSaid.push({ from: name, bytes: Number(bytes) });
  });
  const logs = () => Object.entries(runs).map(([name, run]) => `${name}\n${run.log().slice(-3000)}`).join("\n");
  const ask = Object.fromEntries(await Promise.all(Object.entries(runs).map(async ([name, run]) => [name, boxes[name].connect(await run.ready())])));
  const copies = Object.keys(runs).slice(1);
  /** Every copy is what the main has. (One on the release before asks for a change it lost once the main says where it is, each minute.) */
  const level = () => {
    let other;
    return until(() => {
      const main = kept(boxes.Studio);
      other = copies.map(name => [name, kept(boxes[name], "copy")]).filter(([, rows]) => !isDeepStrictEqual(rows, main)).map(([name, rows]) => {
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
  /** Until nothing much was said for two seconds. */
  const quiet = async () => { for (let from = -1; sent.length - from > 2;) { from = sent.length; await delay(2000); } };
  return { boxes, runs, relay, leases, keys, address, ask, sent, level, quiet, logs, rows: () => kept(boxes.Studio).map(row => row.json) };
}

/** COMPAT(0.8.0-beta.103): what a computer has of its items. That release keeps what others asked for in them. */
const kept = (box, place) => savedRows(root(box), place).map(({ owner, json: { toolReplies, routeWrites, creationReceipt, ...json } }) => ({ owner, json }));

/** What `boxes` say of the queue to each other, each message with who said it. */
const queueSaid = [];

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
  const { boxes, ask, quiet, level, logs } = await setUp(t, [item(1, { sessions: [], ...history(past) }), ...others], { others: ["Spare"], away: ["Attic"] });
  const app = { "x-kuvo-from": "app" }, cost = {};
  const measure = async (what, act) => {
    await quiet();
    queueSaid.length = 0;
    const before = savedSteps(root(boxes.Studio)).length;
    const answer = await act();
    assert.ok(answer.status < 300, `${what}: ${answer.status} ${answer.text?.slice(0, 300)}\n${logs()}`);
    await level();
    await delay(1500);
    cost[what] = queueSaid.map(row => `${row.from} ${row.bytes}`);
    cost[what].bytes = queueSaid.reduce((sum, row) => sum + row.bytes, 0);
    cost[what].steps = JSON.stringify(savedSteps(root(boxes.Studio)).slice(before)).slice(0, 700);
  };
  const edit = (name, n, fields) => ask[name]("PATCH", "kuvo/work-queue/items/1", { operation: "op-" + n, ...fields }, app);
  // (An item that was changed before has what its mentions are looked up by. A made-up one gets it now.)
  await measure("the first change", () => edit("Studio", 0, { priority: "high" }));
  delete cost["the first change"];
  await measure("nothing", async () => { await delay(5000); return { status: 200 }; });
  await measure("a read", () => ask.Lab("GET", "kuvo/work-queue?owner=all&counts=1", undefined, app));
  await measure("a status", () => edit("Studio", 1, { status: "done" }));
  await measure("the same status again", () => edit("Studio", 2, { status: "done" }));
  await measure("the same edit sent again", () => edit("Studio", 1, { status: "done" }));
  await measure("a description of 1,500", () => edit("Studio", 3, { body: words(1, 1500) }));
  await measure("a word in it", () => edit("Studio", 4, { body: words(1, 700) + " changed " + words(1, 1500).slice(700) }));
  await measure("a comment of 600", () => edit("Studio", 5, { comment: { text: words(2, 600) } }));
  await measure("a status asked for on another computer", () => edit("Lab", 6, { status: "todo" }));
  t.diagnostic(`${many} items, ${past} notes: ` + Object.entries(cost).map(([what, said]) => `${what}: ${said.bytes} (${said.join(", ")}) for ${said.steps}`).join("\n"));
  return cost;
}

test("what's said for a change is the change and a little more, whatever the item and the queue have, and nothing where nothing changed", { timeout: 300000 }, async t => {
  const small = await costs(t, 10, 0);
  const large = await costs(t, 3000, 2000);
  for (const cost of [small, large]) {
    for (const what of ["nothing", "a read", "the same status again", "the same edit sent again"]) assert.deepEqual([...cost[what]], [], what);
    // (Each of the two computers there is told, and one says that it holds it. The one that's away is sent nothing.)
    for (const [what, own] of [["a status", 0], ["a description of 1,500", 1500], ["a word in it", 9], ["a comment of 600", 600]]) {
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

const waits = box => {
  const folder = name => { const at = path.join(root(box), name); return existsSync(at) ? readdirSync(at).filter(name => name.endsWith(".json")) : []; };
  return existsSync(path.join(root(box), "queue.db")) ? [...savedChanges(root(box), "to-main"), ...savedChanges(root(box), "forward")] : [...folder("to-main"), ...folder("forward")];
};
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
  queueSaid.length = 0;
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
  assert.equal(rows()[0].events.length, 1);
});

for (const [name, versions] of [["another computer", {}], ["a computer on the release before", { member: previous }], ["another computer to a main on the release before", { main: previous }]]) {
  test(`changes from ${name} whose answers are lost are sent again and made once`, {
    timeout: 240000, skip: name !== "another computer" && !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { boxes, relay, address, ask, level, rows, logs } = await setUp(t, [item(1)], versions);
    const { Studio, Lab } = boxes;
    const app = { "x-kuvo-from": "app" }, first = "kuvo/work-queue/items/1";
    for (const [n, method, to, fields, made] of [
      [1, "PATCH", first, { status: "in-review" }, rows => rows[0]?.status === "in-review"], [2, "PATCH", first, { comment: { text: "Said once" } }, rows => rows[0]?.notes.length],
      [3, "POST", "kuvo/work-queue/items", { title: "Added once" }, rows => rows.find(row => row.title === "Added once")?.number],
    ]) {
      const hears = relay.pause(address.Studio, address.Lab);
      const asked = ask.Lab(method, to, { operation: "op-" + n, ...fields }, app);
      await until(() => made(rows()), () => "Studio never took the change.\n" + logs(), 60000, 50);
      const before = rows();
      // Studio made it, and only what it keeps of changes made says so. (That release keeps that in the item.)
      if (!versions.main) forgetActs(root(Studio));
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
  });
}

// Studio makes a change that Lab asked for, and is killed before Lab hears of it: Spare, the main
// from then on, has it already, or never got it. Lab sends it again either way.
for (const [passedOn, what] of [[true, "a note"], [true, "an agent's new item"], [false, "a note"], [false, "an agent's new item"]]) {
  test(`${what} whose main is gone before its answer is made once: ${passedOn ? "the next main has it already" : "nobody else had it"}`, { timeout: 240000 }, async t => {
    const { boxes, runs, leases, keys, relay, address, ask, logs } = await setUp(t, [item(1, { sessions: [] })], { others: ["Spare"] });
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
    const claims = leases.disconnect(keys.Lab);  // (Only Spare can take over.)
    leases.advance(125000);
    await until(() => savedState(root(Spare), "main")?.ready, () => "Spare never took over.\n" + logs(), 90000, 50);
    claims();
    const answer = await asked;
    assert.ok(answer.status < 300 && !answer.json.isError, `${answer.status} ${answer.text}\n${logs()}`);
    if (adds) await Lab.agents.finishTurn(session);
    const settled = copies => until(() => !waits(Lab).length && has("Spare") && copies.every(name => isDeepStrictEqual(savedRows(root(boxes[name]), "copy"), savedRows(root(Spare)))),
      () => `The computers don't have the same: ${JSON.stringify([has("Spare"), ...copies.map(name => has(name, "copy")), waits(Lab)])}\n${logs()}`, 90000, 100);
    await settled(["Lab"]);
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
