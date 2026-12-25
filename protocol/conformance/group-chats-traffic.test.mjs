// What a group chat costs the relay while another computer has it open. Real: both boxes, their link
// and the chat. Stand-ins: the relay, which counts what each computer sends, and the scripted
// Antigravity. With KUVO_CONFORMANCE_PREVIOUS_BOX_BIN, also read by a computer on that release.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const SENT = 400;

for (const [name, reader] of [["another computer", undefined], ["a computer on the release before", previous]]) {
  test(`a message in a chat with ${SENT} sent before it costs ${name} about its own size`, {
    timeout: 300000, skip: name !== "another computer" && !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  }, async t => {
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
    const before = bytes();
    const mine = await send(onLab, "from-lab");
    assert.equal(mine.status, "accepted", JSON.stringify(mine));
    await until(() => {
      const { deliveries, page, summary } = seen.at(-1);
      return deliveries.some(each => each.operation === "from-lab" && each.status === "accepted")
        && page.messages.some(({ text }) => text === "Note from-lab") && summary.state === "resting";
    }, () => `${JSON.stringify(seen.at(-1))}\n${logs()}`, 60000, 50);
    const cost = bytes() - before;
    assert.ok(cost < 40_000, `One message cost ${cost} bytes over the relay in ${seen.length} changes.`);
    // A window hears of what it may have just sent, not of all that ever was.
    const own = await request(onStudio, "GET", `${route}?host=${main.key}&after=${last}`, undefined, app);
    assert.ok(own.json.deliveries.some(each => each.operation === "from-lab"), own.text.slice(0, 500));
    assert.ok(own.json.deliveries.length < SENT / 4, `${own.json.deliveries.length} sends`);
  });
}
