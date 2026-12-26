// A bot and a chat stay in every computer's lists for the whole of a move: each frame a client is
// told, on the computer they leave, the one they go to and a third, has them once and in one place.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { claudeEnvironment, seedSession } from "./claude.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const MOVES = "bot_moves", CHAT = "ses_movingChat";
const ORDER = ["bot_oldest", MOVES, "bot_third", "bot_last"].join();

function seedBot({ home }, id, name, day) {
  const folder = path.join(home, "bots", id), workspace = path.join(folder, "workspace"), session = `ses_${id.replace("_", "")}`;
  const at = `2026-10-${day}T09:00:00Z`;
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Waters the plants.", model: { providerID: "claude-code", id: "default" }, look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "via"), "bridge");
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), workspace);
  write(path.join(workspace, "note.txt"), "A note.");
  seedSession(home, session, { directory: workspace, model: "default" });
  const file = path.join(home, "agents/sessions", session, "session.json");
  write(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file)), metadata: { kuvo: { bot: id } } }));
}

/** Follows `route` on `record`, handing `look` every frame until the test ends. */
async function watch(t, record, route, look) {
  const line = await openLine(record, "", route, {}, 170000);
  t.after(() => line.close());
  (async () => { for await (const frame of line.frames()) look(frame); })().catch(() => {});
}

/** What a computer's list said of the bot, frame by frame: where it was, and what went wrong. */
function bots(name) {
  const seen = { name, places: [], wrong: [], order: undefined };
  seen.look = frame => {
    const rows = [...(frame.bots ?? []).map(row => ({ ...row, computer: name })), ...frame.elsewhere ?? []].filter(row => row.id === MOVES);
    if (!seen.places.length && (!rows.length || frame.order.length < 4)) return;
    if (rows.length !== 1) seen.wrong.push(`listed ${rows.length} times after ${seen.places.at(-1)}`);
    const said = rows[0] && `${rows[0].name}, ${rows[0].job}, ${rows[0].look?.color}`;
    seen.said ??= said;
    if (said !== seen.said) seen.wrong.push(`it became ${said}`);
    seen.order ??= frame.order.join();
    if (frame.order.join() !== seen.order) seen.wrong.push(`the order became ${frame.order}`);
    if (frame.pins && !frame.pins.order.includes(MOVES)) seen.wrong.push("its pin went");
    if (rows[0] && seen.places.at(-1) !== rows[0].computer) seen.places.push(rows[0].computer);
  };
  return seen;
}

/** The same of the chat in Chats. */
function chats() {
  const seen = { listed: false, wrong: [], places: [] };
  const rows = new Map();
  seen.look = frame => {
    if (frame.full) rows.clear();
    for (const [id, row] of Object.entries(frame.sessions ?? {})) rows.set(id, row);
    for (const id of frame.gone ?? []) rows.delete(id);
    const there = rows.has(CHAT) && frame.chats.shown.includes(CHAT);
    if (!there && seen.listed) seen.wrong.push(`gone after ${seen.places.at(-1)}`);
    seen.listed ||= there;
    const place = rows.get(CHAT)?.computer?.name;
    if (there && seen.places.at(-1) !== place) seen.places.push(place);
  };
  return seen;
}

async function three(t) {
  const { computer, relay } = await bench(t, { agents: true });
  const binary = boxBinary();
  const configure = folder => claudeEnvironment(binary, path.join(folder, "box"), isolatedEnv(folder), { turns: true, stands: "sonnet" });
  const computers = [];
  for (const [at, name] of ["Studio", "Lab", "Spare"].entries()) {
    const each = await computer(`place-${name.toLowerCase()}`, binary, configure);
    computers.push({ each, name, peers: seedPeerSetup(each.home, relay.url, at + 1, 3) });
  }
  const [studio, lab, spare] = computers;
  seedBot(spare.each, "bot_oldest", "Oldest", "01");
  seedBot(studio.each, MOVES, "Mover", "02");
  seedBot(lab.each, "bot_third", "Third", "03");
  seedBot(studio.each, "bot_last", "Last", "04");
  seedSession(studio.each.home, CHAT, { directory: path.join(studio.each.home, "chats"), model: "default" });
  const processes = computers.map(({ each }) => each.start());
  const records = await Promise.all(processes.map(process => process.ready()));
  const log = () => processes.map(process => process.log()).join("\n");
  const seen = [];
  for (const [at, { name }] of computers.entries()) {
    const listed = { bots: bots(name), chats: chats(), name };
    seen.push(listed);
    await watch(t, records[at], "kuvo/bots/events", listed.bots.look);
    await watch(t, records[at], "kuvo/setup/sessions/list/events", listed.chats.look);
  }
  await until(() => seen.every(each => each.bots.places.length && each.chats.listed), () => "Not every computer listed them.\n" + log(), 40000);
  const pinned = await request(records[0], "PUT", `kuvo/pins/${MOVES}`, {}, { "x-kuvo-from": "app" });
  assert.equal(pinned.status, 200, pinned.text);
  await until(async () => (await Promise.all(records.map(record => request(record, "GET", "kuvo/bots")))).every(answer => answer.json.pins.order.includes(MOVES)), "Its pin didn't come to every computer.", 40000);
  // (A computer that just joined hasn't said when its bots were made: they're in order once it has.)
  await until(async () => (await Promise.all(records.map(record => request(record, "GET", "kuvo/bots")))).every(answer => answer.json.order.join() === ORDER), "The bots didn't come in one order.", 40000);
  for (const each of seen) Object.assign(each.bots, { order: ORDER, wrong: [] });
  const move = async (kind, id, from = 0, to = studio.peers.member.key) => {
    await until(async () => (await request(records[from], "GET", `kuvo/moves/places?kind=${kind}&id=${id}`)).json.places?.some(place => place.key === to && place.ok), "It couldn't be moved.", 30000);
    const begun = await request(records[from], "POST", "kuvo/moves", { kind, id, to, receipt: true });
    assert.equal(begun.status, 202, begun.text);
    return until(async () => {
      const said = (await request(records[from], "GET", "kuvo/moves/receipt?id=" + begun.json.move.id)).json;
      return ["done", "failed"].includes(said?.state) && said;
    }, log, 60000);
  };
  return { computers, records, seen, move, log };
}

const settles = () => new Promise(done => setTimeout(done, 6000));

test("a bot and a chat that move are never missing from a list, nor in another place", { timeout: 180000 }, async t => {
  const { computers, records, seen, move } = await three(t);
  assert.equal((await move("bot", MOVES)).state, "done");
  await until(() => seen.every(each => each.bots.places.at(-1) === "Lab"), () => JSON.stringify(seen), 40000);
  assert.equal((await move("chat", CHAT)).state, "done");
  await until(() => seen.every(each => each.chats.places.at(-1) === "Lab"), () => JSON.stringify(seen), 40000);
  await settles();
  for (const { name, bots, chats } of seen) {
    assert.deepEqual(bots.wrong, [], `${name}: the bot`);
    assert.deepEqual(bots.places, ["Studio", "Lab"], name);
    assert.deepEqual(chats.wrong, [], `${name}: the chat`);
    assert.deepEqual(chats.places, ["Studio", "Lab"], name);
  }

  // On to the third, then deleted there: the first computer goes along, though it never took part.
  assert.equal((await move("bot", MOVES, 1, computers[0].peers.spare.key)).state, "done");
  await until(() => seen.every(each => each.bots.places.at(-1) === "Spare"), () => JSON.stringify(seen), 40000);
  await settles();
  for (const { name, bots } of seen) {
    assert.deepEqual(bots.wrong, [], `${name}: the bot moved on`);
    assert.deepEqual(bots.places, ["Studio", "Lab", "Spare"], name);
  }
  assert.equal((await request(records[2], "DELETE", `kuvo/bots/${MOVES}`, undefined, { "x-kuvo-from": "app" })).status, 200);
  const listing = async record => (await request(record, "GET", "kuvo/bots")).json.order;
  await until(async () => (await Promise.all(records.map(listing))).every(order => !order.includes(MOVES)), "It was deleted and is still listed.", 60000);
});

test("a bot whose move fails stays where it was on every computer", { timeout: 180000 }, async t => {
  const { computers, records, seen, move } = await three(t);
  // Something else is in its place there.
  write(path.join(computers[1].each.home, "bots", MOVES), "in the way");
  assert.equal((await move("bot", MOVES)).state, "failed");
  await settles();
  for (const [at, { name, bots }] of seen.entries()) {
    assert.deepEqual(bots.wrong, [], name);
    assert.deepEqual(bots.places, ["Studio"], name);
    const said = (await request(records[at], "GET", "kuvo/moves")).json;
    assert.deepEqual([said.moves, said.elsewhere ?? []], [[], []], `${name} still says that it moves`);
  }
});
