// The bots and group chats pinned on top of the sidebar are the same on every computer: pinned and
// moved on each, two at once while the main computer is away, at most nine, Chief from the start and
// never again once unpinned, and with a main computer from before pins (0.8.0-beta.102: KUVO_CONFORMANCE_BETA102_BOX_BIN).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { readSetup, seedEarlierSetup } from "./setup-store.mjs";

const words = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const slow = 60000;

function bot({ home, agents }, id, name, day = "05") {
  const folder = path.join(home, "bots", id), session = `ses_${id.replace(/_/g, "")}`;
  const at = `2026-10-${day}T09:00:00Z`;
  write(path.join(home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session);
  agents.seed(session, { title: name, directory: folder });
}

const asApp = connect => (method, route, body) => connect(method, route, body, { "x-kuvo-from": "app" });

async function pins(ask) {
  const answer = await ask("GET", "kuvo/bots");
  assert.equal(answer.status, 200, answer.text);
  return answer.json.pins;
}

async function pin(ask, id, before) {
  const answer = await ask("PUT", `kuvo/pins/${id}`, before ? { before } : {});
  assert.equal(answer.status, 200, answer.text);
  return answer.json.order;
}

async function unpin(ask, id) {
  const answer = await ask("DELETE", `kuvo/pins/${id}`);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.order;
}

const shows = (ask, order, words) => until(async () => JSON.stringify((await pins(ask))?.order) === JSON.stringify(order), words, slow, 200);

/** Joins `computer` to `main`'s setup and starts it. */
async function joins(leases, main, computer) {
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await computer.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const process = computer.start();
  return { process, ask: asApp(computer.connect(await process.ready())) };
}

test("what's pinned is the same on every computer, and nothing is lost while the main one is away", { timeout: 300000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b, c] = [await computer("Studio"), await computer("Lab"), await computer("Attic")];
  for (const [id, name, day] of [["bot_mira", "Mira", "02"], ["bot_otto", "Otto", "01"], ["bot_juno", "Juno", "03"]]) bot(a, id, name, day);
  let main = a.start();
  let connect = a.connect(await main.ready());
  let studio = asApp(connect);
  assert.deepEqual(await pins(studio), { order: [], most: 9 });
  assert.deepEqual(await pin(studio, "bot_mira"), ["bot_mira"]);
  assert.deepEqual(await pin(studio, "bot_otto"), ["bot_mira", "bot_otto"]);
  assert.deepEqual(await pin(studio, "bot_otto", "bot_mira"), ["bot_otto", "bot_mira"]);

  const lab = await joins(leases, connect, b);
  const attic = await joins(leases, connect, c);
  for (const each of [lab, attic]) await shows(each.ask, ["bot_otto", "bot_mira"], "The pins never came.");

  // Pinned on Lab, it's pinned on the others, and Lab says nothing of waiting.
  bot(b, "bot_near", "Near");
  await until(async () => (await studio("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === "bot_near"), "Studio never listed Lab's bot.", slow, 200);
  // Every computer lists the bots in one order: the first made first, wherever it lives.
  for (const ask of [studio, lab.ask, attic.ask]) {
    await until(async () => JSON.stringify((await ask("GET", "kuvo/bots")).json.order) === JSON.stringify(["bot_otto", "bot_mira", "bot_juno", "bot_near"]), "The bots aren't in the same order.", slow, 200);
  }
  await pin(lab.ask, "bot_near", "bot_mira");
  for (const ask of [studio, attic.ask]) await shows(ask, ["bot_otto", "bot_near", "bot_mira"], "Lab's pin never came.");
  assert.equal((await pins(lab.ask)).waiting, undefined);

  // The main computer away: each change counts where it's made, and says what it waits for.
  await main.stop();
  assert.deepEqual(await unpin(lab.ask, "bot_mira"), ["bot_otto", "bot_near"]);
  assert.deepEqual(await pin(attic.ask, "bot_juno"), ["bot_otto", "bot_near", "bot_mira", "bot_juno"]);
  const waits = await until(async () => (await pins(lab.ask)).waiting, "Lab never says that its change waits.", slow, 200);
  assert.deepEqual(waits, { computer: "Studio", updates: false });
  main = a.start();
  connect = a.connect(await main.ready());
  studio = asApp(connect);
  for (const ask of [studio, lab.ask, attic.ask]) await shows(ask, ["bot_otto", "bot_near", "bot_juno"], "They never agreed on the pins.");
  for (const ask of [lab.ask, attic.ask]) await until(async () => !(await pins(ask)).waiting, "It still says that a pin waits.", slow, 200);

  // A deleted bot takes no place.
  assert.equal((await studio("DELETE", "kuvo/bots/bot_otto")).status, 200);
  for (const ask of [studio, lab.ask, attic.ask]) await shows(ask, ["bot_near", "bot_juno"], "The deleted bot is still pinned.");
});

test("nine can be pinned, one more is refused in words, and one of them still moves", { timeout: 120000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  const ids = Array.from({ length: 10 }, (_, nth) => `bot_n${nth}`);
  for (const id of ids) bot(a, id, id);
  const connect = a.connect(await a.start().ready());
  const studio = asApp(connect);
  for (const id of ids.slice(0, 9)) await pin(studio, id);
  const full = await studio("PUT", "kuvo/pins/bot_n9", {});
  assert.deepEqual([full.status, full.json.message], [409, "Nine are pinned. Unpin one first."]);
  assert.deepEqual(await pin(studio, "bot_n8", "bot_n0"), ["bot_n8", ...ids.slice(0, 8)]);
  assert.equal((await studio("PUT", "kuvo/pins/ses_mine", {})).status, 404);
  await unpin(studio, "bot_n0");
  assert.equal((await pin(studio, "bot_n9")).at(-1), "bot_n9");
});

test("Chief is pinned from the start, beside what's pinned first, and stays unpinned", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  bot(a, "bot_mira", "Mira");
  write(path.join(a.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  let process = a.start();
  let ask = asApp(a.connect(await process.ready()));
  const chief = await until(async () => (await ask("GET", "kuvo/bots")).json.primaryBot, "Chief was never made.", 30000, 150);
  assert.deepEqual((await pins(ask)).order, [chief]);
  assert.deepEqual(await pin(ask, "bot_mira", chief), ["bot_mira", chief]);
  assert.deepEqual(await unpin(ask, chief), ["bot_mira"]);
  assert.deepEqual(await unpin(ask, "bot_mira"), []);
  await process.stop();
  process = a.start();
  ask = asApp(a.connect(await process.ready()));
  await until(async () => (await ask("GET", "kuvo/bots")).json.primaryBot === chief, "Chief is gone.", 30000, 150);
  assert.deepEqual((await pins(ask)).order, []);
});

test("Chief stays unpinned where another computer pins its first meanwhile, and a computer that's off keeps its pins", { timeout: 300000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b, c] = [await computer("Studio"), await computer("Lab"), await computer("Attic")];
  bot(a, "bot_mira", "Mira");
  write(path.join(a.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  let main = a.start();
  let connect = a.connect(await main.ready());
  let studio = asApp(connect);
  const chief = await until(async () => (await studio("GET", "kuvo/bots")).json.primaryBot, "Chief was never made.", 30000, 150);
  const lab = await joins(leases, connect, b);
  await shows(lab.ask, [chief], "Lab doesn't know that Chief is pinned.");

  // Unpinned on Lab while the main computer is off, which pins its first before it hears of that.
  await main.stop();
  assert.deepEqual(await unpin(lab.ask, chief), []);
  await lab.process.stop();
  main = a.start();
  connect = a.connect(await main.ready());
  studio = asApp(connect);
  await until(async () => (await studio("GET", "kuvo/bots")).json.primaryBot === chief, "Chief is gone.", 30000, 150);
  assert.deepEqual(await pin(studio, "bot_mira"), [chief, "bot_mira"]);
  const again = asApp(b.connect(await b.start().ready()));
  for (const ask of [studio, again]) await shows(ask, ["bot_mira"], "Chief is pinned again.");

  // Attic pins its own and goes off; Loft, which joins then, has never heard of that bot: it's still pinned.
  const attic = await joins(leases, connect, c);
  bot(c, "bot_far", "Far");
  await until(async () => (await studio("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === "bot_far"), "Studio never listed Attic's bot.", slow, 200);
  await shows(attic.ask, ["bot_mira"], "The pins never came to Attic.");
  assert.deepEqual(await pin(attic.ask, "bot_far"), ["bot_mira", "bot_far"]);
  await shows(studio, ["bot_mira", "bot_far"], "Attic's pin never came.");
  await attic.process.stop();
  const loft = await joins(leases, connect, await computer("Loft"));
  await shows(loft.ask, ["bot_mira", "bot_far"], "A pinned bot is missing while its computer is off.");
});

const previous = process.env.KUVO_CONFORMANCE_BETA102_BOX_BIN;

test("a pin made while the main computer is on an earlier Kuvo counts here, and everywhere once it updates", { timeout: 300000, skip: !previous && "Supply 0.8.0-beta.102's executable in KUVO_CONFORMANCE_BETA102_BOX_BIN." }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const [a, b] = [await computer("Studio"), await computer("Lab")];
  bot(a, "bot_mira", "Mira");
  let main = a.start();
  const lab = await joins(leases, a.connect(await main.ready()), b);
  await main.stop();
  // (As the earlier main would have saved it itself.)
  const file = path.join(a.home, "run/link.json");
  seedEarlierSetup(file, readSetup(file));
  main = a.start(boxBinary(previous));
  await main.ready();
  await until(async () => (await lab.ask("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === "bot_mira"), "Lab never listed Mira.", slow, 200);
  assert.deepEqual(await pin(lab.ask, "bot_mira"), ["bot_mira"]);
  const waits = await until(async () => (await pins(lab.ask)).waiting?.updates && (await pins(lab.ask)).waiting, "Lab never says what its pin waits for.", slow, 200);
  assert.deepEqual(waits, { computer: "Studio", updates: true });
  await main.stop();
  const updated = asApp(a.connect(await a.start(boxBinary()).ready()));
  await shows(updated, ["bot_mira"], "The updated main computer never had the pin.");
  await until(async () => !(await pins(lab.ask)).waiting, "It still says that the pin waits.", slow, 200);
});
