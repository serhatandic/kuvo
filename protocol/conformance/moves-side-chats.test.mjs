// A conversation's side chats (`kuvo.sideOf`) move with it to another computer and back, whole and
// in the same order; one that can't go stops the move before it starts, with nothing moved; and a
// computer too old to take them is told so, the side chats staying usable where they are.
// Real: two native boxes joined through a relay, the move worker on each, their session stores and
// routes. Stand-ins: the scripted Antigravity each conversation runs on (no account, no model), and for
// the older computer the released beta.62 box (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, readJSON, request, until } from "./adapter.mjs";
import { bench as conformanceBench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { seedAcpSession } from "./acp.mjs";
import { provider as codex } from "./codex.mjs";
import { headers, transcript } from "./claude.mjs";

const main = "ses_sidesMain";
const sides = ["ses_sidesFirst", "ses_sidesSecond"];
const said = {
  [main]: ["Plan the signup errors.", "A taken email answers 409."],
  [sides[0]]: ["Why 409 and not 400?", "409 says the state conflicts; 400 says the request is malformed."],
  [sides[1]]: ["What does 23505 mean?", "A unique constraint failed in Postgres."],
};

/** Two joined computers, A (Studio) and B (Lab), with a chat on A and its two side chats. */
async function pair(t, { older, sideModel } = {}) {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const a = await computer("sides-a"), b = await computer("sides-b", older ? boxBinary(older) : undefined);
  const { main: studio, member: lab } = seedPeerSetup(a.home, relay.url);
  seedPeerSetup(b.home, relay.url, 2);
  const chats = path.join(a.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  const messages = id => said[id].map((text, at) => at % 2 ? { type: "assistant", content: [{ type: "text", text }] } : { type: "user", text });
  a.agents.seed(main, { directory: chats, title: "Signup errors", metadata: { kuvo: { chat: chats } }, messages: messages(main), created: 10, updated: 10 });
  sides.forEach((id, at) => {
    const options = { directory: chats, title: said[id][0], metadata: { kuvo: { sideOf: main } }, messages: messages(id), created: 20 + at, updated: 20 + at };
    if (at === 1 && sideModel) seedAcpSession(a.home, id, sideModel.provider, { ...options, model: sideModel.id });
    else a.agents.seed(id, options);
  });
  const aProcess = a.start(), bProcess = b.start();
  const [onA, onB] = await Promise.all([aProcess.ready(), bProcess.ready()]);
  const logs = () => aProcess.log() + "\n" + bProcess.log();
  const heard = (home, key) => until(() => {
    try { return readJSON(path.join(home, "run/peer-agents.json"))[key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, logs, 20000);
  await Promise.all([heard(a.home, lab.key), heard(b.home, studio.key)]);
  return { a, b, onA, onB, studio, lab, logs };
}

async function places(from, id, to) {
  let last;
  return until(async () => {
    const reply = await request(from, "GET", "kuvo/moves/places?kind=chat&id=" + id);
    assert.equal(reply.status, 200, reply.text);
    last = reply.json;
    const place = reply.json.places.find(place => place.key === to.key);
    return place && place.note !== "Still starting" && place.note !== "Can’t be reached" && place;
  }, () => `${to.name} was never offered: ${JSON.stringify(last)}`, 20000, 100);
}

/** Moves `id` from `from` to computer `to`, to its outcome: its receipt. */
async function move(from, id, to, logs) {
  const begun = await request(from, "POST", "kuvo/moves", { kind: "chat", id, to: to.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const movement = begun.json.move.id;
  const receipt = await until(async () => {
    const reply = await request(from, "GET", "kuvo/moves/receipt?id=" + movement);
    return ["done", "failed"].includes(reply.json?.state) && reply.json;
  }, logs, 90000);
  return { movement, receipt };
}

/** Its retired original is gone from the computer it left (the move's journal closed). */
async function retired(home, movement, logs) {
  const folder = path.join(home, "run/moves");
  await until(() => fs.existsSync(path.join(folder, movement + ".outcome.json")) && !fs.existsSync(path.join(folder, movement + ".json")), logs, 30000);
}

/** What was said in `id`, as `listener` reads it: each message's words, in order. */
async function words(listener, id) {
  return (await transcript(listener, `kuvo/agents/api/session/${id}`)).flatMap(row => {
    if (row.type === "user") return row.text ? [row.text] : [];
    if (row.type !== "assistant") return [];
    const text = (row.content ?? []).filter(part => part.type === "text").map(part => part.text).join("");
    return text ? [text] : [];
  });
}

const sidesOf = async (listener, id) => (await request(listener, "GET", `kuvo/sessions/${id}/sides`)).json?.sides?.map(side => side.session) ?? [];
const kept = (home, id) => fs.existsSync(path.join(home, "agents/sessions", id, "session.json"));

test("a conversation's two side chats move with it to the other computer and back, whole and in the same order", { timeout: 300000 }, async t => {
  const { a, b, onA, onB, studio, lab, logs } = await pair(t);
  const order = await sidesOf(onA, main);
  assert.deepEqual([...order].sort(), [...sides].sort(), "both side chats are listed beside it here");
  const before = Object.fromEntries(await Promise.all([main, ...sides].map(async id => [id, await words(onA, id)])));
  for (const id of [main, ...sides]) assert.deepEqual(before[id], said[id], `${id} as seeded: ${JSON.stringify(before[id])}`);

  // The move sheet says they come along.
  const offered = await places(onA, main, lab);
  assert.equal(offered.ok, true, JSON.stringify(offered));
  assert.match(offered.confirm.message, /Its 2 side chats move with it too and open beside it there\./);
  // A side chat doesn't move on its own: it goes with its conversation.
  const alone = await request(onA, "GET", "kuvo/moves/places?kind=chat&id=" + sides[0]);
  assert.notEqual(alone.status, 200, alone.text);

  const there = await move(onA, main, lab, logs);
  assert.equal(there.receipt.state, "done", JSON.stringify(there.receipt));
  await retired(a.home, there.movement, logs);
  for (const id of [main, ...sides]) {
    assert.ok(kept(b.home, id), `${id} reached Lab`);
    assert.ok(!kept(a.home, id), `${id} was left on Studio`);
    assert.deepEqual(await words(onB, id), said[id], `${id} came whole`);
  }
  assert.deepEqual(await until(async () => { const listed = await sidesOf(onB, main); return listed.length === 2 && listed; }, logs, 20000), order, "beside it there, in the same order");
  assert.deepEqual(await sidesOf(onA, main), [], "none is listed on Studio any more");

  // And back.
  const back = await move(onB, main, studio, logs);
  assert.equal(back.receipt.state, "done", JSON.stringify(back.receipt));
  await retired(b.home, back.movement, logs);
  for (const id of [main, ...sides]) {
    assert.ok(kept(a.home, id), `${id} came back to Studio`);
    assert.ok(!kept(b.home, id), `${id} was left on Lab`);
    assert.deepEqual(await words(onA, id), said[id], `${id} came back whole`);
  }
  assert.deepEqual(await until(async () => { const listed = await sidesOf(onA, main); return listed.length === 2 && listed; }, logs, 20000), order);
});

test("a side chat whose agent isn't on the other computer stops the move before it starts, nothing moved", { timeout: 180000 }, async t => {
  // (The second side chat talks with Codex, which isn't installed on Lab.)
  const { a, b, onA, lab, logs } = await pair(t, { sideModel: { provider: codex, id: "gpt-test" } });
  const { receipt } = await move(onA, main, lab, logs);
  assert.equal(receipt.state, "failed", JSON.stringify(receipt));
  assert.ok(receipt.message.includes(lab.name));
  for (const id of [main, ...sides]) {
    assert.ok(kept(a.home, id), `${id} stayed on Studio`);
    assert.ok(!kept(b.home, id), `${id} was half moved to Lab`);
  }
  assert.deepEqual((await sidesOf(onA, main)).sort(), [...sides].sort());
  assert.deepEqual(await words(onA, sides[1]), said[sides[1]]);
});

test("an older computer that can't take side chats is told so before the move, and they stay usable here", {
  timeout: 180000, skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && "Give the released beta.62 box: KUVO_CONFORMANCE_PREVIOUS_BOX_BIN",
}, async t => {
  const { a, b, onA, lab, logs } = await pair(t, { older: process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN });
  // (The scenario is about one from before that: with a later release the move is rightly offered.)
  if (readJSON(path.join(a.home, "run/peer-agents.json"))[lab.key].features.includes("moves.side-chats"))
    return t.skip("The box given takes side chats: give the released beta.62 box, or one before it.");
  const why = "Lab needs a newer version of Kuvo to take side chats. It updates by itself: move “Signup errors” once it has.";
  const offered = await places(onA, main, lab);
  assert.equal(offered.ok, false, JSON.stringify(offered));
  assert.equal(offered.why, why);
  assert.equal(offered.note, "Needs a Kuvo update");
  const refused = await request(onA, "POST", "kuvo/moves", { kind: "chat", id: main, to: lab.key });
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, why);
  for (const id of [main, ...sides]) {
    assert.ok(kept(a.home, id), `${id} stayed on Studio`);
    assert.ok(!kept(b.home, id), `${id} reached Lab`);
  }
  // Still usable here: listed beside it, and a side chat takes a message.
  assert.deepEqual((await sidesOf(onA, main)).sort(), [...sides].sort());
  a.agents.script("Still here?", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Still here." } } }]);
  const sent = await request(onA, "POST", `kuvo/agents/api/session/${sides[0]}/prompt`, { id: "msg_stillHere", text: "Still here?" }, headers);
  assert.equal(sent.status, 200, sent.text);
  await until(async () => (await words(onA, sides[0])).includes("Still here."), logs, 20000);
});
