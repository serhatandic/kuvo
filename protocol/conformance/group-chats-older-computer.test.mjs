// Group chats between today's Kuvo and a released one (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN), which
// refuses a list that says something it doesn't know: each lists the other's chats, and when one was
// made is said only where both read it. The relay is a stand-in on this computer.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;

function bot({ home, agents }, id, name) {
  const folder = path.join(home, "bots", id), at = "2026-10-01T09:00:00Z", session = `ses_${name.toLowerCase()}`;
  write(path.join(home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session);
  agents.seed(session, { title: name, directory: folder, metadata: { kuvo: { bot: id } } });
}

test("a computer on an earlier Kuvo lists the group chats of an updated one, and says when its own were made once it updates", {
  timeout: 300000, skip: !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
}, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const { main, member } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  bot(studio, "bot_ivy", "Ivy");
  bot(lab, "bot_mira", "Mira");
  const a = studio.start();
  let b = lab.start(boxBinary(previous));
  const onStudio = studio.connect(await a.ready());
  let onLab = lab.connect(await b.ready());
  const logs = () => `${a.log()}\n${b.log()}`;
  const list = async ask => (await ask("GET", "kuvo/group_chats", undefined, app)).json ?? {};
  const row = (ask, id) => until(async () => {
    const { computers, groupChats } = await list(ask);
    return computers?.every(each => each.freshness === "fresh") && groupChats.find(each => each.groupChat.id === id);
  }, logs, 60000, 200);
  const make = async (ask, host, leader) => {
    let made;
    await until(async () => {
      made = await ask("POST", "kuvo/group_chats", { operation: leader, host, leader }, app);
      return made.status === 200;
    }, () => `${made?.text}\n${logs()}`, 60000, 500);
    return made.json.groupChat.id;
  };
  const here = await make(onStudio, main.key, "bot_ivy"), there = await make(onLab, member.key, "bot_mira");

  assert.ok(await row(onLab, here), "the earlier one lists the updated one's chat");
  assert.equal(typeof (await row(onStudio, here)).createdAt, "number");
  assert.equal((await row(onStudio, there)).createdAt, undefined, "an earlier one doesn't say");

  await b.stop();
  b = lab.start(boxBinary());
  onLab = lab.connect(await b.ready());
  const made = await until(async () => (await row(onStudio, there))?.createdAt, logs, 60000, 200);
  assert.equal((await row(onLab, there)).createdAt, made, "the same on both");
  assert.equal((await row(onLab, here)).createdAt, (await row(onStudio, here)).createdAt);
});
