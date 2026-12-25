// Group chats beside a computer on 0.8.0-beta.102 (KUVO_CONFORMANCE_BETA102_BOX_BIN), the last that
// speaks their first version: neither takes the other's, and both say which computer needs its update. Once
// it has it, each lists the other's, and says when they were made to an app that asks. The relay is
// a stand-in on this computer.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const previous = process.env.KUVO_CONFORMANCE_BETA102_BOX_BIN;

function bot({ home, agents }, id, name) {
  const folder = path.join(home, "bots", id), at = "2026-10-01T09:00:00Z", session = `ses_${name.toLowerCase()}`;
  write(path.join(home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session);
  agents.seed(session, { title: name, directory: folder, metadata: { kuvo: { bot: id } } });
}

test("a computer on an earlier Kuvo still lists its own group chats beside an updated one, and both list all once it updates", {
  timeout: 300000, skip: !previous && "Supply 0.8.0-beta.102's executable in KUVO_CONFORMANCE_BETA102_BOX_BIN.",
}, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const { main, member } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  bot(studio, "bot_ivy", "Ivy");
  bot(lab, "bot_mira", "Mira");
  const a = studio.start();
  let b = lab.start(boxBinary(previous));
  const onStudio = await a.ready();
  let onLab = await b.ready();
  const logs = () => `${a.log()}\n${b.log()}`;
  // The list as an app follows it (while it does, the box follows the other computer's), once it's as
  // `is` wants it. An app from before doesn't ask when they were made.
  const listed = async (record, is, asks = "?created=1") => {
    const line = await openLine(record, asks, "kuvo/group_chats/stream", app, 60000);
    let said;
    try {
      for await (said of line.frames()) if (is(said)) return said;
    } catch (error) {
      throw new Error(`${error.message}: ${JSON.stringify(said)}\n${logs()}`);
    } finally { line.close(); }
  };
  const both = ({ computers, groupChats }) => computers.every(each => each.freshness === "fresh") && groupChats.length === 2;
  const when = async record => Object.fromEntries((await listed(record, both)).groupChats.map(each => [each.groupChat.id, each.createdAt]));
  const make = async (record, host, leader) => {
    let made;
    await until(async () => {
      made = await request(record, "POST", "kuvo/group_chats", { operation: leader, host, leader }, app);
      return made.status === 200;
    }, () => `${made?.text}\n${logs()}`, 60000, 500);
    return made.json.groupChat.id;
  };
  const here = await make(onStudio, main.key, "bot_ivy"), there = await make(onLab, member.key, "bot_mira");

  const apart = name => ({ computers }) => computers.some(each => each.freshness === "unsupported" && each.notice === `Update ${name} to join group chats.`);
  const earlier = await listed(onLab, apart("Studio"), "");
  assert.deepEqual(earlier.groupChats.map(each => each.groupChat.id), [there], "the earlier one reads its own list as before");
  const updated = await listed(onStudio, apart("Lab"));
  assert.deepEqual(updated.groupChats.map(each => each.groupChat.id), [here]);
  assert.equal(typeof updated.groupChats[0].createdAt, "number");
  assert.equal((await listed(onStudio, apart("Lab"), "")).groupChats[0].createdAt, undefined, "an app from before doesn't ask, and isn't told");

  await b.stop();
  b = lab.start(boxBinary());
  onLab = await b.ready();
  const made = await when(onStudio);
  assert.deepEqual(Object.values(made).map(at => typeof at), ["number", "number"]);
  assert.deepEqual(await when(onLab), made, "the same on both");
});
