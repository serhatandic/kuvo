// What a group chat costs the relay while another computer has it open. Real: both boxes, their link
// and the chat. Stand-ins: the relay, which counts what each computer sends, and the scripted
// Antigravity. With KUVO_CONFORMANCE_PREVIOUS_BOX_BIN, also read by a computer on that release.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { DatabaseSync } from "node:sqlite";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const SENT = 400;

/** What was sent in all, once nothing was for three seconds: with what a turn's end tells. */
async function settled(bytes) {
  let was;
  do { was = bytes(); await delay(3000); } while (bytes() !== was);
  return was;
}

/** Ivy's group chat on Studio, and Lab beside it. */
async function opened(t, reader) {
  const { computer, relay } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const { main } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  const folder = path.join(studio.home, "bots", "bot_ivy"), at = "2026-10-01T09:00:00Z";
  write(path.join(studio.home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_ivy", name: "Ivy", job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), "ses_ivy");
  studio.agents.seed("ses_ivy", { title: "Ivy", directory: folder, metadata: { kuvo: { bot: "bot_ivy" } } });
  const a = studio.start(), b = lab.start(reader ? boxBinary(reader) : undefined);
  const [onStudio, onLab] = await Promise.all([a.ready(), b.ready()]);
  const logs = () => `${a.log()}\n${b.log()}`;

  let made;
  await until(async () => {
    made = await request(onStudio, "POST", "kuvo/group_chats", { operation: "create", host: main.key, leader: "bot_ivy" }, app);
    return made.status === 200;
  }, () => `${made?.text}\n${logs()}`, 60000, 500);
  const { groupChat } = made.json, route = `kuvo/group_chats/${groupChat.id}`;
  const send = async (record, operation) => {
    const sent = await request(record, "POST", `${route}/send`, { operation, groupChat, text: `Note ${operation}`, mentions: [], pasted: [] }, app, 60000);
    assert.equal(sent.status, 200, sent.text);
    return sent.json;
  };
  return { relay, studio, main, a, onLab, onStudio, groupChat, route, send, logs };
}

for (const [name, reader] of [["another computer", undefined], ["a computer on the release before", previous]]) {
  test(`a message in a chat with ${SENT} sent before it costs ${name} about its own size`, {
    timeout: 300000, skip: name !== "another computer" && !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
    const { relay, main, onLab, onStudio, route, send, logs } = await opened(t, reader);
    for (let i = 0; i < SENT; i++) await send(onStudio, `before-${i}`);
    // (Its leader has read them all, and nothing goes on any more.)
    let last, latest;
    await until(async () => {
      const { json } = await request(onStudio, "GET", `${route}?host=${main.key}&after=${SENT - 1}`, undefined, app);
      latest = json;
      last = json.page.through;
      return json.summary.state === "resting";
    }, () => `${JSON.stringify(latest)}\n${logs()}`, 120000, 500);

    const seen = [], line = await openLine(onLab, `?host=${main.key}&after=${last}`, `${route}/events`, app, 120000);
    assert.equal(line.status, 200, logs());
    t.after(() => line.close());
    (async () => { for await (const frame of line.frames()) seen.push(frame); })().catch(() => {});
    await until(() => seen.length, logs, 30000, 50);
    const bytes = () => relay.carried(Buffer.from(main.address, "base64url")).bytes;
    const before = await settled(bytes);
    const mine = await send(onLab, "from-lab");
    assert.equal(mine.status, "accepted", JSON.stringify(mine));
    await until(() => {
      const { deliveries, page, summary } = seen.at(-1);
      return deliveries.some(each => each.operation === "from-lab" && each.status === "accepted")
        && page.messages.some(({ text }) => text === "Note from-lab") && summary.state === "resting";
    }, () => `${JSON.stringify(seen.at(-1))}\n${logs()}`, 60000, 50);
    const cost = await settled(bytes) - before;
    t.diagnostic(`${cost} bytes`);
    // (One before 0.8.0-beta.104 gets this computer's whole announcement as its bot begins and ends.)
    assert.ok(cost < (reader ? 40_000 : 12_000), `One message cost ${cost} bytes over the relay in ${seen.length} changes.`);
    // A window hears of what it may have just sent, not of all that ever was.
    const own = await request(onStudio, "GET", `${route}?host=${main.key}&after=${last}`, undefined, app);
    assert.ok(own.json.deliveries.some(each => each.operation === "from-lab"), own.text.slice(0, 500));
    assert.ok(own.json.deliveries.length < SENT / 4, `${own.json.deliveries.length} sends`);
  });
}

// Results are the longest a chat keeps. (The first messages say them, as after months of work.)
test("a long chat with 50 results opens and goes on elsewhere for what one without any costs", { timeout: 300000 }, async t => {
  const costs = [];
  for (const results of [0, 50]) {
    const { relay, studio, main, a, onLab, groupChat, route, logs } = await opened(t);
    await a.stop();
    const db = new DatabaseSync(path.join(studio.home, "group_chats/group_chats-1.sqlite"));
    const put = db.prepare("INSERT OR REPLACE INTO rows (chat, list, place, body) VALUES (?, ?, ?, ?)");
    const from = db.prepare("SELECT count(*) AS n FROM rows WHERE chat = ? AND list = 'messages'").get(groupChat.id).n;
    db.exec("BEGIN");
    for (let n = 0; n < 2000; n++) {
      put.run(groupChat.id, "messages", from + n, JSON.stringify({ sequence: from + n + 1, at: n, kind: n < results ? "result" : "user", author: null,
        text: `Note ${n}`, replyTo: null, mentions: [], attachments: [], resultId: n < results ? `result_${n}` : null }));
    }
    for (let n = 0; n < results; n++) {
      put.run(groupChat.id, "results", n, JSON.stringify({
        result: { id: `result_${n}`, end: "decided", fallback: false, summary: "The booking page checks the date first. ".repeat(100), decided: [], open: [], assignments: [] },
        at: n, leader: "bot_ivy", tasks: [], answers: [], aside: false,
      }));
    }
    db.prepare("UPDATE chats SET body = json_set(body, '$.members[0].readThrough', CAST(? AS INTEGER)) WHERE id = ?").run(from + 2000, groupChat.id);
    db.exec("COMMIT");
    db.close();
    const again = studio.start();
    await again.ready();
    const bytes = () => relay.carried(Buffer.from(main.address, "base64url")).bytes;
    const all = () => `${logs()}\n${again.log()}`;
    let before, first;
    await until(async () => {
      before = bytes();
      first = await request(onLab, "GET", `${route}?host=${main.key}&newest=1`, undefined, app, 60000);
      return first.status === 200;
    }, () => `${first?.text}\n${all()}`, 60000, 500);
    assert.equal(first.json.page.through, from + 2000);
    const seen = [], line = await openLine(onLab, `?host=${main.key}&newest=1`, `${route}/events`, app, 120000);
    t.after(() => line.close());
    (async () => { for await (const frame of line.frames()) seen.push(frame); })().catch(() => {});
    await until(() => seen.length, all, 30000, 50);
    const opening = bytes() - before;
    before = await settled(bytes);
    const sent = await request(onLab, "POST", `${route}/send`, { operation: "from-lab", groupChat, text: "Note from-lab", mentions: [], pasted: [] }, app, 60000);
    assert.equal(sent.status, 200, sent.text);
    await until(() => seen.at(-1).page.messages.some(({ text }) => text === "Note from-lab") && seen.at(-1).summary.state === "resting",
      () => `${JSON.stringify(seen.at(-1)).slice(0, 2000)}\n${all()}`, 60000, 50);
    costs.push({ opening, message: await settled(bytes) - before });
  }
  const [none, many] = costs;
  t.diagnostic(JSON.stringify(costs));
  assert.ok(many.opening < 100_000 && many.message < 12_000, JSON.stringify(costs));
  // (One result is 4 KB.)
  assert.ok(many.opening < none.opening + 20_000 && many.message < none.message + 10_000, JSON.stringify(costs));
});
