// Group chats beside a computer on 0.8.0-beta.104 (KUVO_CONFORMANCE_BETA104_BOX_BIN): they share a chat, and
// a message into a member's turn, or one that stops it, doesn't leave the chat standing still, whichever is newer.
// The relay is a stand-in on this computer, and the agents are the scripted Antigravity.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const beta104 = process.env.KUVO_CONFORMANCE_BETA104_BOX_BIN;

function bot({ home, agents }, id, name) {
  const folder = path.join(home, "bots", id), at = "2026-10-01T09:00:00Z", session = `ses_${name.toLowerCase()}`;
  write(path.join(home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session);
  agents.seed(session, { title: name, directory: folder, metadata: { kuvo: { bot: id } } });
}

/** The scripted agent's own call of one of Kuvo's tools. */
const calls = (name, args = {}) => {
  const through = { name, arguments: args };
  return [
    { update: { sessionUpdate: "tool_call", toolCallId: name, kind: "other", title: "mcp__kuvo__call_tool", status: "in_progress", rawInput: through } },
    { mcp: { name: "call_tool", arguments: through } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: name, status: "completed", rawOutput: "Done." } },
  ];
};

for (const [title, host, reader] of [["today's leader with a member", undefined, beta104], ["a leader with today's member", beta104, undefined]]) test(`on 0.8.0-beta.104, ${title}: what else its member is told doesn't stop the chat`, {
  timeout: 300000, skip: !beta104 && "Supply 0.8.0-beta.104's executable in KUVO_CONFORMANCE_BETA104_BOX_BIN.",
}, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const { main } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  bot(studio, "bot_ivy", "Ivy");
  bot(lab, "bot_mira", "Mira");
  const leads = (turn, steps) => studio.agents.script(`As leader, ${turn}`, steps);
  const asks = stage => calls("group_chat_floor", { point: "p", stage, question: `Can we ship? (${stage})`, member: { bot: "bot_mira" }, needs: [{ point: "p", stage, source: "mira" }] });
  leads("set what is discussed", calls("group_chat_plan", { points: [{ id: "p", question: "Can we ship?", sources: [{ id: "mira", role: "Reader", member: { bot: "bot_mira" } }] }] }));
  leads("advance an eligible need", asks("gather"));
  lab.agents.script("(gather)", lab.agents.waitsOnHelper("told"));
  lab.agents.script("By the way", calls("group_chat_say", { text: "Mira read it." }));
  lab.agents.script("(propose)", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working" } } }, "hang"]);

  const a = studio.start(host && boxBinary(host)), b = lab.start(reader && boxBinary(reader));
  const [onStudio, onLab] = await Promise.all([a.ready(), b.ready()]);
  const ask = studio.connect(onStudio);
  const logs = () => JSON.stringify([studio, lab].map(each => each.agents.heard().filter(line => line.mcp))) + `\n${a.log()}\n${b.log()}`;
  const mira = { bot: "bot_mira" };
  await until(async () => {
    const people = (await ask("GET", "kuvo/group_chats/candidates", undefined, app)).json?.candidates ?? [];
    return ["bot_ivy", mira.bot].every(id => people.some(({ person, canJoin }) => canJoin && person.member.bot === id));
  }, logs, 60000, 500);
  const created = await ask("POST", "kuvo/group_chats", { operation: "create", host: main.key, leader: "bot_ivy", members: [mira] }, app, 60000);
  assert.equal(created.status, 200, created.text);
  const { groupChat } = created.json, route = `kuvo/group_chats/${groupChat.id}`;
  let chat;
  const said = is => until(async () => {
    chat = (await ask("GET", `${route}?host=${groupChat.host}`, undefined, app)).json;
    return is(chat.page?.messages.map(message => message.text) ?? []);
  }, () => `${JSON.stringify(chat)}\n${logs()}`, 90000, 300);
  const sent = await ask("POST", `${route}/send`, { operation: "first", groupChat, text: "Can we ship?", mentions: [], pasted: [] }, app, 60000);
  assert.equal(sent.status, 200, sent.text);
  const writes = async (id, words, delivery) => {
    const answer = await lab.connect(onLab)("POST", "kuvo/sessions/ses_mira/send", { id, words, delivery }, app, 60000);
    assert.equal(answer.status, 200, answer.text);
  };
  const begins = words => until(() => lab.agents.prompts().filter(prompt => prompt.includes(words)).length === 1, logs, 90000, 100);

  // It's told something else in the turn it answers in.
  await begins("(gather)");
  lab.agents.takesSteers("(gather)");
  leads("advance an eligible need", asks("propose"));
  await writes("msg_aside", "By the way, call my sister.", "steer");
  await until(() => lab.agents.heard().some(line => line.mcp), logs, 60000, 50);
  lab.agents.go("told");
  // (There the answer is lost, as it always was, and its leader hears of it.)
  await said(texts => texts.includes(reader ? "Mira stopped." : "Mira read it."));

  // Your Send Now stops the turn it answers in.
  await begins("(propose)");
  leads("advance an eligible need", calls("group_chat_finish", { summary: "We ship.", decided: [{ point: "p", text: "Ship.", why: "It was read.", cites: {} }], open: [] }));
  leads("write the result now", calls("group_chat_finish", { summary: "We ship.", decided: [{ point: "p", text: "Ship.", why: "It was read.", cites: {} }], open: [] }));
  await writes("msg_instead", "This first.", "now");
  await said(texts => texts.at(-1)?.startsWith("We ship."));
  assert.equal(chat.summary.state, "resting", JSON.stringify(chat.summary));
  assert.equal(chat.page.messages.filter(message => message.text === "Mira stopped.").length, reader ? 2 : 1);
  assert.ok(!JSON.stringify(chat).includes("sister"));
});
