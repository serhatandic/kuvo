// Why a bot works by itself, in its row (PROTOCOL.md, "What's at work"): in its last
// message's place while the turn runs, on its own computer and on another, which is told it with
// what a turn's start sends anyway. What waits for you goes first, and a computer that goes away
// mid-turn takes its words with it.
// Real: two joined computers and their link. Stand-ins: the relay and the scripted agent.
// KUVO_LEAD_BIN: another box for Studio, where the bot lives, and KUVO_OTHER_BIN for Lab (a
// release's: each goes on with the other).
import assert from "node:assert/strict";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { setWakes } from "./wakes.mjs";

const app = { "x-kuvo-from": "app" };
const BOT = "bot_scout1", CHAT = "ses_botscout1", MESSAGE = "The backup finished.";
const { KUVO_LEAD_BIN: lead, KUVO_OTHER_BIN: other } = process.env;
const says = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
const step = (id, command) => [
  { update: { sessionUpdate: "tool_call", toolCallId: id, kind: "execute", status: "in_progress", title: command, rawInput: { command } } }, { wait: 700 },
  { update: { sessionUpdate: "tool_call_update", toolCallId: id, status: "completed", rawOutput: "ok" } }, { wait: 700 },
];

test("a bot's row says why it works by itself, here and on another computer, with nothing more sent", { timeout: 240000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const frames = [], runs = [], asks = [];
  for (const [i, name, file] of [[0, "Studio", lead], [1, "Lab", other]]) {
    // (A release sends its anonymous use nowhere from here.)
    const box = await computer(name, file ? boxBinary(file) : undefined, () => ({ DO_NOT_TRACK: "1" }));
    seedPeerSetup(box.home, relay.url, i + 1, 2);
    if (!i) {
      const folder = path.join(box.home, "bots", BOT), at = "2026-10-01T09:00:00Z";
      write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: BOT, name: "Scout", job: "Keeps watch", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
      write(path.join(folder, "session"), CHAT);
      box.agents.seed(CHAT, { title: "Scout", directory: folder, metadata: { kuvo: { bot: BOT } } });
    }
    const run = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const [, kind, bytes] = line.match(/^relay-frame (setupLists(?!Ack)\S*) (\d+)$/) ?? [];
      if (kind) frames.push({ name, kind, bytes: Number(bytes) });
    });
    runs.push({ box, run });
    asks.push(box.connect(await run.ready(60000)));
  }
  const [{ box: studio, run }] = runs, [main, lab] = asks;
  const row = async (ask, list) => (await ask("GET", "kuvo/bots")).json?.[list]?.find(each => each.id === BOT);
  const both = async () => [await row(main, "bots"), await row(lab, "elsewhere")];
  const show = async (words, why) => {
    let last;
    await until(async () => (last = await both()).every(each => each?.lastReply === words), () => `${why}: ${JSON.stringify(last)}`, 30000, 100);
  };
  const rests = why => until(async () => (await both()).every(each => each && !["working", "thinking"].includes(each.now?.state)), why, 30000, 100);
  const seen = async () => assert.equal((await main("POST", `kuvo/bots/${BOT}/seen`, {}, app)).status, 200);
  await until(async () => (await both()).every(Boolean), "Lab never listed the bot", 60000, 200);

  /** What Studio's lists send Lab until `done`, once nothing of before is on its way any more. */
  const sends = async done => {
    let was = -1;
    // (Quiet for longer than Studio gathers a change before it sends it.)
    while (was !== frames.length) { was = frames.length; await delay(1500); }
    frames.length = 0;
    await done();
    was = -1;
    // (Quiet for longer than Studio gathers a change before it sends it.)
    while (was !== frames.length) { was = frames.length; await delay(1500); }
    return frames.filter(each => each.name === "Studio").map(each => each.bytes);
  };
  const total = sizes => sizes.reduce((sum, size) => sum + size, 0);
  let n = 0;
  const wake = (note, steps) => {
    studio.agents.script("[Wake-up] " + note, steps);
    setWakes(studio.home, BOT, { wakes: { [`${Math.floor(Date.now() / 1000) - 1}-Wake${++n}`]: note } });
  };

  // You ask it something: its row keeps its message while it's at it, and says the new one after.
  studio.agents.script("How is it going?", [...step("a1", "npm test"), { until: "asked" }, says(MESSAGE)]);
  const asked = await sends(async () => {
    assert.equal((await main("POST", `kuvo/sessions/${CHAT}/send`, { id: "msg_asked", words: "How is it going?" }, app)).status, 200);
    await until(async () => (await both()).every(each => ["working", "thinking"].includes(each?.now?.state)), "It never worked", 30000, 100);
    // Longer than the two seconds after which a reason would take its message's place.
    await delay(3000);
    assert.deepEqual((await both()).map(each => each.lastReply), [undefined, undefined], "a turn of yours says nothing in its row");
    studio.agents.go("asked");
    await show(MESSAGE, "Its answer never showed");
    await rests("It never ended");
  });

  // Unread, that stays while it works by itself, and its row goes as it did before rows said why.
  const works = async () => {
    await until(async () => (await both()).every(each => ["working", "thinking"].includes(each?.now?.state)), "It never woke", 60000, 100);
  };
  const steps = id => [...step(id + "1", "npm test"), ...step(id + "2", "npm run lint"), ...step(id + "3", "npm test"), { until: id }];
  const plain = await sends(async () => {
    wake("Check the numbers", steps("b"));
    await works();
    // Through its three steps of 1.4 s each and the two seconds a reason waits: none may show.
    await delay(6000);
    assert.deepEqual((await both()).map(each => each.lastReply), [MESSAGE, MESSAGE], "what you haven't read goes first");
    studio.agents.go("b");
    await rests("It never ended");
  });

  // Once seen, why it works takes its place in the same turn: with as many messages, and none for its steps.
  const why = lead ? MESSAGE : "Woken by its schedule";
  await seen();
  const woken = await sends(async () => {
    wake("Count the parcels", steps("c"));
    await works();
    await show(why, "It never said why it works");
    const start = frames.length;
    // Through all three of its steps, 1.4 s each: a line sent for one would be counted.
    await delay(6000);
    assert.equal(frames.length, start, "its steps sent something");
    studio.agents.go("c");
    await rests("It never ended");
    await show(MESSAGE, "Its message never came back");
  });
  t.diagnostic(JSON.stringify({ asked: { sizes: asked, total: total(asked) }, plain: { sizes: plain, total: total(plain) }, woken: { sizes: woken, total: total(woken) } }));
  // (Measured December 2026: two messages of 1,080 bytes together. Said apart, it would take four.)
  assert.ok(woken.length <= 3 && total(woken) < 1500, `why it works costs more: ${woken}`);

  // Its computer goes away while it works: what it was at isn't said any more.
  wake("Look at the logs", [{ until: "never" }]);
  await show(why, "It never said why it works again");
  await until(async () => ["working", "thinking"].includes((await row(lab, "elsewhere"))?.now?.state), "Lab never saw it work", 60000, 100);
  await run.stop();
  let last;
  await until(async () => (last = await row(lab, "elsewhere"))?.away === true, () => `Studio never went away: ${JSON.stringify(last)}`, 120000, 200);
  assert.equal(last.lastReply, undefined, JSON.stringify(last));
});
