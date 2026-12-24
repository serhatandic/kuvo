// What's attached in a group chat is opened by its members on another of your computers: a session
// on OpenCode and a bot on Antigravity. Real: the boxes, their relay link, the chat, its tools and
// OpenCode (KUVO_CONFORMANCE_OPENCODE). Stand-ins: OpenCode's model and the scripted Antigravity.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { test } from "node:test";
import { readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { installOpenCode, openCodeConfig, openCodeEnv, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const app = { "x-kuvo-from": "app" };
const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";
const PICTURE = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
const said = messages => messages.map(({ content }) => typeof content === "string" ? content : (content ?? []).map(part => part.text ?? "").join("\n")).join("\n");
/** The paths of `name` an agent was told, in its own folder of what came to it. */
const paths = (text, session, name) => [...new Set(text.match(new RegExp(`/[^"\\\\\\n<>]*/attachments/${session}/[^"\\\\\\n<>/]+/${name}`, "g")) ?? [])];
/** The scripted agent's own call of one of Kuvo's tools. */
const calls = (name, args = {}) => {
  const through = { name, arguments: args };
  return [
    { update: { sessionUpdate: "tool_call", toolCallId: name, kind: "other", title: "mcp__kuvo__call_tool", status: "in_progress", rawInput: through } },
    { mcp: { name: "call_tool", arguments: through } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: name, status: "completed", rawOutput: "Done." } },
  ];
};


function bot({ home, agents }, id, name) {
  const folder = path.join(home, "bots", id), at = "2026-10-01T09:00:00Z";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Reads", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), `ses_${name.toLowerCase()}`);
  agents.seed(`ses_${name.toLowerCase()}`, { title: name, directory: folder, metadata: { kuvo: { bot: id } } });
}

test("a session on OpenCode and a bot on Antigravity open a file and a picture attached on another computer, also after it was off", { timeout: 300000, skip }, async t => {
  const script = [];
  const model = await standInModel(script);
  t.after(() => model.close());
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab", undefined, folder => {
    installOpenCode(folder, path.join(folder, "box"), pinned);
    write(openCodeConfig(folder), JSON.stringify(standInSettings(model.url)));
    return { PATH: openCodeEnv(folder, {}).PATH, OPENCODE_DISABLE_AUTOUPDATE: "1", OPENCODE_DISABLE_MODELS_FETCH: "1" };
  });
  const { main, member } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  bot(studio, "bot_ivy", "Ivy");
  bot(lab, "bot_mira", "Mira");
  lab.agents.can({ promptCapabilities: { image: true } });
  lab.agents.script("Public context:", calls("group_chat_say", { text: "Mira read it." }));
  studio.agents.script("Public context:", [
    ...calls("group_chat_plan", { points: [{ id: "p", question: "Can we ship?", sources: [{ id: "s", role: "You", member: { bot: "bot_ivy" } }] }] }),
    ...calls("group_chat_pass"),
  ]);

  const a = studio.start();
  let b = lab.start();
  const [onStudio, onLab] = await Promise.all([a.ready(), b.ready()]);
  lab.record = onLab;
  const ask = studio.connect(onStudio);
  const logs = () => JSON.stringify([studio, lab].map(each => each.agents.heard().filter(line => line.mcp))) + "\n" + a.log() + "\n" + b.log();
  const hears = (box, key) => until(() => {
    try { return readJSON(path.join(box.home, "run/peer-agents.json"))[key]?.features?.includes("group_chats.files"); } catch { return false; }
  }, logs, 30000);
  await Promise.all([hears(studio, member.key), hears(lab, main.key)]);

  const work = path.join(lab.home, "..", "work");
  fs.mkdirSync(work);
  const made = await lab.connect(onLab)("POST", "kuvo/sessions", { folder: work, model: STAND_IN }, app, 60000);
  assert.equal(made.status, 200, made.text);
  const reader = made.json.info?.id ?? made.json.session;
  const both = [{ session: reader }, { bot: "bot_mira" }];
  await until(async () => {
    const people = (await ask("GET", "kuvo/group_chats/candidates", undefined, app)).json?.candidates ?? [];
    return both.every(each => people.some(({ person, canJoin }) => canJoin && JSON.stringify(person.member) === JSON.stringify(each)));
  }, logs, 60000, 500);
  const created = await ask("POST", "kuvo/group_chats", { operation: "create", host: main.key, leader: "bot_ivy", members: both }, app, 60000);
  assert.equal(created.status, 200, created.text);
  const { groupChat } = created.json;
  const chat = async () => {
    const answer = await ask("GET", `kuvo/group_chats/${groupChat.id}?host=${groupChat.host}`, undefined, app);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };

  /** You attach files on Studio, and each of the two opens its own copy of them. */
  const goesTo = async (text, files, { while: meanwhile = () => {} } = {}) => {
    const heard = lab.agents.prompts().length, asked = model.requests.length;
    // OpenCode's model opens what it's told of with OpenCode's own tool, then answers in the chat.
    const mine = messages => said(messages).includes(text);
    script.push(
      { when: mine, tools: files.map(({ name }) => ({ name: "read", args: { path: "" }, file: name })) },
      { when: mine, tools: [{ name: "kuvo_call_tool", args: { name: "group_chat_say", arguments: { text: `Reader read ${text}` } } }] },
    );
    const first = script.at(-2), { tools } = first;
    Object.defineProperty(first, "tools", { get: () => tools.map(({ file, ...each }) =>
      ({ ...each, args: { path: paths(said(model.requests.at(-1).messages), reader, file).at(-1) ?? "/nowhere" } })) });
    const sources = files.map(({ name, bytes }) => {
      const source = path.join(studio.home, "..", name);
      fs.writeFileSync(source, bytes);
      return source;
    });
    const sent = await ask("POST", `kuvo/group_chats/${groupChat.id}/send`, { operation: text, groupChat, text, mentions: both, pasted: [],
      files: sources.map(source => ({ uri: pathToFileURL(source).href })) }, app, 60000);
    assert.equal(sent.status, 200, sent.text);
    // (It's what you sent, whatever becomes of yours.)
    for (const source of sources) fs.rmSync(source);
    await meanwhile();
    let waits;
    await until(async () => {
      waits = (await lab.connect(lab.record)("GET", `kuvo/sessions/${reader}/asks`, undefined, app)).json?.asks;
      const { page } = await chat();
      const after = page.messages.filter(message => message.sequence > page.messages.find(message => message.text === text)?.sequence);
      return ["Mira read it.", `Reader read ${text}`].every(words => after.some(message => message.text === words));
    }, () => JSON.stringify([waits, model.requests.slice(asked).map(each => each.messages.at(-1))]) + logs(), 90000, 500);
    const turn = lab.agents.sent("session/prompt").slice(heard).map(message => message.params.prompt)
      .find(prompt => prompt.some(part => part.text?.includes(text)));
    const read = model.requests.slice(asked).find(each => each.tools?.length && mine(each.messages));
    for (const [session, told] of [["ses_mira", turn.map(part => part.text ?? "").join("\n")], [reader, said(read.messages)]]) {
      for (const { name, bytes } of files) {
        const [mine, ...more] = paths(told, session, name);
        assert.ok(mine && !more.length, `${session} was told ${[mine, ...more]} for ${name}: ${told}`);
        assert.deepEqual(fs.readFileSync(mine), bytes);
        assert.deepEqual(fs.readdirSync(path.dirname(mine)), [name]);
      }
    }
    return { turn, read, opened: model.requests.slice(asked).at(-1) };
  };

  const booking = { name: "Booking.txt", bytes: Buffer.from("Table for nine at Vera.\n") };
  const map = { name: "map.png", bytes: PICTURE };
  const { turn, read, opened } = await goesTo("Check this booking.", [booking, map]);
  // OpenCode's own tool opened the file, and both agents have the picture with the message.
  assert.ok(JSON.stringify(opened.messages).includes("Table for nine at Vera."), JSON.stringify(opened.messages));
  assert.equal(turn.find(part => part.type === "image")?.data, PICTURE.toString("base64"));
  assert.ok(JSON.stringify(read.messages).includes(`data:image/png;base64,${PICTURE.toString("base64")}`));

  // Lab is off as you send the next one, and comes back.
  await b.stop();
  const later = { name: "Later.txt", bytes: Buffer.alloc(3_000_000, "Bring an umbrella.\n") };
  await goesTo("And this one.", [later], { while: async () => {
    b = lab.start();
    lab.record = await b.ready();
  } });
  const { page } = await chat();
  assert.deepEqual(page.messages.filter(message => message.kind === "notice"), []);
  assert.deepEqual(page.messages.flatMap(message => message.files ?? []).map(file => [file.name, file.computer]),
    [["Booking.txt", "Studio"], ["map.png", "Studio"], ["Later.txt", "Studio"]]);
});
