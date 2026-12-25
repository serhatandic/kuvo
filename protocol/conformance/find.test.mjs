// Words found in a conversation by the computer that has it: only where they are is sent, and a page
// round one of those places read, here and from another computer.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { readJSON, relayAddress, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { SOME, seedLongConversation } from "./long-conversation.mjs";

const app = { "x-kuvo-from": "app" };
const ROWS = 3000, BYTES = 7e6;

test("words in a long conversation on another computer are found and gone to without reading what's between", { timeout: 240000 }, async t => {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = (await main("GET", "kuvo/setup")).json;
  const code = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  await until(() => leases.leaseFor(setup.setup), "the main never claimed its lease");
  const joined = await lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  const { messageId } = seedLongConversation(lab.home, "ses_long", { rows: ROWS, bytes: BYTES });
  seedLongConversation(lab.home, "ses_longbot", { rows: ROWS, bytes: BYTES, bot: "bot_archivist" });
  const there = lab.connect(await lab.start().ready());
  const key = (await there("GET", "kuvo/setup")).json.you.key;
  for (const id of ["ses_long", "ses_longbot"]) {
    await until(async () => (await main("GET", `kuvo/peer-session/${key}/${id}/location`, undefined, app)).json?.place === "agents", "Studio never heard of Lab's conversation", 30000);
  }
  const address = relayAddress(Buffer.from(readJSON(path.join(lab.home, "run/link.json")).secret, "base64url"));
  const carried = () => relay.carried(address).bytes;
  const page = async (id, query, far = true) => {
    const answer = await (far ? main : there)("GET", `${far ? `kuvo/peer-session/${key}/${id}/messages` : `kuvo/agents/api/session/${id}/message`}?${query}`, undefined, app, 60000);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const find = async (id, words, { from = 0, far } = {}) => (await page(id, `cursor=find&from=${from}&find=${encodeURIComponent(words)}`, far)).found;
  const around = (id, message, limit = 40) => page(id, `limit=${limit}&cursor=${encodeURIComponent("desc:" + message)}&around=${message}`);

  const before = carried();
  const some = await find("ses_long", "activity mon");
  assert.deepEqual([some.matches, some.messages, some.places.length], [SOME, SOME, SOME]);
  assert.ok(some.places.every((place, at) => !at || place.id < some.places[at - 1].id), "newest first");
  const went = await around("ses_long", some.places.at(-1).id);
  const sent = carried() - before;
  assert.ok(sent < 200_000, `${sent} bytes were sent for a find and a jump`);
  assert.deepEqual(await find("ses_long", "activity mon", { far: false }), some);

  // The page goes on both ways from the message, with nothing left out.
  const ids = went.data.map(row => row.id), at = ids.indexOf(some.places.at(-1).id);
  assert.ok(at > 10 && at < 30, `the message is ${at}th of ${ids.length}`);
  const number = id => Number(id.replace("msg_long", ""));
  assert.ok(ids.every((id, n) => !n || number(id) === number(ids[n - 1]) - 1));
  const later = await page("ses_long", `limit=10&cursor=${encodeURIComponent(went.cursor.later)}`), earlier = await page("ses_long", `limit=10&cursor=${encodeURIComponent(went.cursor.next)}`);
  assert.equal(later.data[0].id, messageId(number(ids[0]) + 1));
  assert.equal(earlier.data[0].id, messageId(number(ids.at(-1)) - 1));

  // The very first message, and the very newest: there's nothing past them.
  const first = await find("ses_long", "Zanzibar Lighthouse");
  assert.deepEqual([first.matches, first.places[0].id], [1, messageId(0)]);
  const start = await around("ses_long", messageId(0));
  assert.equal(start.data.at(-1).id, messageId(0));
  assert.ok(!start.cursor.next && start.cursor.later);
  const end = await around("ses_long", messageId(ROWS - 1));
  assert.equal(end.data[0].id, messageId(ROWS - 1));
  assert.ok(!end.cursor.later && end.cursor.next);
  assert.deepEqual((await around("ses_long", "msg_gone")).data, []);

  // More messages than one answer names: the rest from where it ends, the count of all with each.
  const all = await find("ses_long", "e"), rest = await find("ses_long", "e", { from: 500 });
  assert.ok(all.messages > 1000 && all.places.length === 500 && rest.from === 500);
  assert.equal(rest.newer, all.places.reduce((count, place) => count + place.count, 0));
  assert.deepEqual([rest.matches, rest.messages], [all.matches, all.messages]);

  // A bot's chat: not what it did without its person, though it's in there.
  assert.equal((await find("ses_longbot", "quiet pelican")).matches, 0);
  assert.ok((await find("ses_long", "quiet pelican")).matches === 0);
  assert.equal((await find("ses_longbot", "activity monitor")).matches, SOME);
});
