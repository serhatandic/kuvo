// Edits held for another computer (PROTOCOL.md, `kuvo/bots`, "Held for another computer"): a bot
// that lives on a computer that's away is changed or deleted on another, which holds the edit (202),
// lists it (`held`, the bot `waiting` with the name you gave it), and hands it on once that computer
// is back; what that computer refuses is let go and said (`refused`). The box under test
// (KUVO_BOX_BIN) is Lab; Studio runs KUVO_LEAD_BIN, the current box by default: each holds for
// the other, and each keeps what the other held.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, readJSON, relayAddress, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { sessionOf } from "./engine.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { carriedIn, setWakes, wakesOf } from "./wakes.mjs";

const otherFile = process.env.KUVO_LEAD_BIN || process.env.KUVO_BOX_BIN;
const other = fs.existsSync(otherFile) ? boxBinary(otherFile) : null;
const skip = !other ? "no other box (KUVO_LEAD_BIN)" : other.typescript && process.platform === "win32" ? "the TypeScript box doesn't run on native Windows" : false;
// Studio can run beta.64, which requires a templates array before it will edit
// any bot. Its own release carries that field. This fixture creates no bots from templates.
const words = JSON.stringify({ templates: [], ...JSON.parse(fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url))) });

const session = (id) => `ses_${id.replace(/_/g, "")}`;

function bot({ home, engine, agents }, id, name) {
  const folder = path.join(home, "bots", id);
  const at = "2026-10-01T09:00:00Z";
  write(path.join(home, "bin", "bot-words.json"), words);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session(id));
  write(path.join(folder, "MEMORY.md"), `# ${name}'s memory\n`);
  // (Its conversation where that computer keeps conversations: the Rust box's coding agents, an
  // older release's engine.)
  if (agents) agents.seed(session(id), { title: name, directory: folder });
  else engine.sessions.push(sessionOf({ id: session(id), title: name, directory: folder }));
}

const listed = async (ask) => {
  const answer = await ask("GET", "kuvo/bots");
  assert.equal(answer.status, 200, answer.text);
  return answer.json;
};
// (As the app asks: what only reaches the box's port can't hold an edit as you.)
const asApp = (connect) => (method, route, body) => connect(method, route, body, { "x-kuvo-from": "app" });
const nameOf = (home, id) => readJSON(path.join(home, "bots", id, "bot.json")).name;

test("an edit to a bot whose computer is away is held, listed, and taken there once it's back; what it refuses is said", { timeout: 300000, skip }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio", other);
  const lab = await computer("Lab");
  bot(studio, "bot_far1", "Far");
  let studioBox = studio.start();
  const studioAsk = studio.connect(await studioBox.ready());
  let main = asApp(studioAsk);
  const setup = await main("GET", "kuvo/setup");
  const invite = await studioAsk("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  bot(lab, "bot_near1", "Near");
  let labBox = lab.start();
  let ask = asApp(lab.connect(await labBox.ready()));
  await until(async () => (await listed(ask)).elsewhere?.some(each => each.id === "bot_far1"), "Lab never listed Studio's bot.", 90000, 500);
  await until(async () => (await listed(main)).elsewhere?.some(each => each.id === "bot_near1"), "Studio never listed Lab's bot.", 90000, 500);

  // Studio away: Lab holds a change for its bot, and lists it waiting, with the name you gave it.
  await studioBox.stop();
  const held = await ask("PATCH", "kuvo/bots/bot_far1", { name: "Far Two" });
  assert.equal(held.status, 202, held.text);
  assert.equal(held.json.held.bot, "bot_far1");
  assert.equal(held.json.held.computer, "Studio");
  assert.deepEqual(held.json.held.change, { name: "Far Two" });
  assert.equal((await ask("PATCH", "kuvo/bots/bot_far1", { work: { limits: {} } })).status, 409, "work settings change only where it lives");
  assert.equal((await ask("PATCH", "kuvo/bots/bot_far1", { name: "" })).status, 400);
  let now = await listed(ask);
  assert.deepEqual(now.held.map(each => [each.bot, each.change]), [["bot_far1", { name: "Far Two" }]]);
  const far = now.elsewhere.find(each => each.id === "bot_far1");
  assert.equal(far.name, "Far Two");
  assert.equal(far.waiting, true);
  assert.ok(fs.existsSync(path.join(lab.home, "run", "bots-held", "bot_far1.json")));

  const file = path.join(lab.home, "run", "bots-held", "bot_far1.json");
  const original = fs.readFileSync(file);
  write(file, "{ broken");
  const refused = await ask("PATCH", "kuvo/bots/bot_far1", { name: "Lost pending edit" });
  assert.equal(refused.status, 503, refused.text);
  assert.equal(fs.readFileSync(file, "utf8"), "{ broken");
  write(file, original);

  // Back: Studio takes it, and Lab lets it go.
  studioBox = studio.start();
  main = asApp(studio.connect(await studioBox.ready()));
  await until(() => nameOf(studio.home, "bot_far1") === "Far Two", "Studio never took the held change.", 120000, 500);
  await until(async () => (await listed(ask)).held?.length === 0, "Lab still held the change.", 60000, 500);

  // One Studio refuses (a personality there isn't): let go, and said.
  const refusedNow = await ask("PATCH", "kuvo/bots/bot_far1", { personality: "preset.nothing-like-it" });
  assert.equal(refusedNow.status, 202, refusedNow.text);
  now = await until(async () => {
    const said = await listed(ask);
    return said.refused?.some(each => each.bot === "bot_far1") && said;
  }, "Studio's refusal was never said.", 120000, 500);
  assert.deepEqual(now.held, []);
  const refusal = now.refused.find(each => each.bot === "bot_far1");
  assert.equal(refusal.computer, "Studio");
  assert.match(refusal.message, /^Studio didn’t take the changes you made while it was away\./);
  assert.equal(now.elsewhere.find(each => each.id === "bot_far1").refused, true);

  // The other way: Lab away, Studio holds a delete for Lab's bot; Lab, back, deletes it.
  await labBox.stop();
  const deleting = await main("DELETE", "kuvo/bots/bot_near1");
  assert.equal(deleting.status, 202, deleting.text);
  assert.equal(deleting.json.held.delete, true);
  labBox = lab.start();
  ask = asApp(lab.connect(await labBox.ready()));
  await until(() => !fs.existsSync(path.join(lab.home, "bots", "bot_near1")), "Lab never deleted its bot as Studio held.", 120000, 500);
  await until(async () => (await listed(main)).held?.length === 0, "Studio still held the delete.", 60000, 500);
});

test("another computer sees what a bot is made of and changes it, now or once an older one is updated", { timeout: 240000, skip }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio", other);
  const lab = await computer("Lab");
  bot(studio, "bot_far1", "Far");
  // (Studio's own words are from before this material: it keeps and tells it all the same.)
  const before = JSON.parse(words);
  before.looks.materials = before.looks.materials.filter(each => each !== "yarn");
  write(path.join(studio.home, "bin", "bot-words.json"), JSON.stringify(before));
  const file = path.join(studio.home, "bots", "bot_far1", "bot.json");
  const plain = { color: "sky", shape: "gem", face: "wink" };
  const studioBox = studio.start();
  const studioAsk = studio.connect(await studioBox.ready());
  const setup = await studioAsk("GET", "kuvo/setup");
  const invite = await studioAsk("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const labBox = lab.start();
  const ask = asApp(lab.connect(await labBox.ready()));
  const far = async () => (await listed(ask)).elsewhere?.find(each => each.id === "bot_far1");
  await until(async () => (await far())?.look, "Lab never listed Studio's bot.", 90000, 500);
  assert.deepEqual((await far()).look, plain);
  const takes = (await studioAsk("GET", "kuvo/info")).json.features.includes("bots.material");
  const made = await ask("PATCH", "kuvo/bots/bot_far1", { look: { ...plain, material: "yarn" } });
  assert.ok([200, 202].includes(made.status), made.text);
  assert.deepEqual((await until(async () => { const now = await far(); return now.look.material && now; }, "The material never showed.", 60000, 250)).look, { ...plain, material: "yarn" });
  if (takes) {
    await until(() => readJSON(file).material === "yarn", "Studio never kept the material.", 60000, 250);
    await until(async () => (await listed(ask)).held.length === 0, "Lab still held the change.", 60000, 250);
  } else {
    // (An older one would drop it without a word: the change waits for its update, and says so.)
    const [held] = (await listed(ask)).held;
    assert.match(held.waits, /Studio needs an update before it takes a material/);
    assert.deepEqual(readJSON(file).look, plain);
  }
  // Written as an older Kuvo edits a bot: `look` anew, the rest as it stands.
  if (takes) {
    const old = await studioAsk("PATCH", "kuvo/bots/bot_far1", { look: { ...plain, color: "coral" } }, { "x-kuvo-from": "app" });
    assert.equal(old.status, 200, old.text);
    await until(async () => (await far()).look.color === "coral", "Lab never heard the new colour.", 60000, 250);
    assert.equal((await far()).look.material, "yarn");
  }
});

for (const color of ["black", "white"]) test(`${color} picked for a bot on another computer arrives there, now or once an older one is updated`, { timeout: 240000, skip }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio", other);
  const lab = await computer("Lab");
  bot(studio, "bot_far1", "Far");
  const file = path.join(studio.home, "bots", "bot_far1", "bot.json");
  const plain = { color: "graphite", shape: "gem", face: "wink" };
  const studioAsk = studio.connect(await studio.start().ready());
  const setup = await studioAsk("GET", "kuvo/setup");
  const invite = await studioAsk("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const ask = asApp(lab.connect(await lab.start().ready()));
  const far = async () => (await listed(ask)).elsewhere?.find(each => each.id === "bot_far1");
  await until(async () => (await far())?.look, "Lab never listed Studio's bot.", 90000, 500);
  const made = await ask("PATCH", "kuvo/bots/bot_far1", { look: { ...plain, paint: color } });
  assert.ok([200, 202].includes(made.status), made.text);
  assert.deepEqual((await until(async () => { const now = await far(); return now.look.paint && now; }, `${color} never showed.`, 60000, 250)).look, { ...plain, paint: color });
  if ((await studioAsk("GET", "kuvo/info")).json.features.includes("bots.paint")) {
    await until(() => readJSON(file).paint === color, `Studio never kept ${color}.`, 60000, 250);
    await until(async () => (await listed(ask)).held.length === 0, "Lab still held the change.", 60000, 250);
    assert.deepEqual(readJSON(file).look, plain);
  } else {
    const [held] = (await listed(ask)).held;
    assert.match(held.waits, new RegExp(`Studio needs an update before it takes the color ${color}`));
    assert.equal(readJSON(file).look.color, "sky");
  }
});

async function heldPair(t, second = false) {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  bot(studio, "bot_far1", "Far");
  if (second) bot(studio, "bot_far2", "Second");
  let studioBox = studio.start();
  const studioAsk = studio.connect(await studioBox.ready());
  const setup = await studioAsk("GET", "kuvo/setup");
  const invite = await studioAsk("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const labBox = lab.start();
  const ask = asApp(lab.connect(await labBox.ready()));
  await until(async () => (await listed(ask)).elsewhere?.some(each => each.id === "bot_far1"), "Lab never listed Studio's bot.", 30000);
  await studioBox.stop();
  return { studio, lab, labBox, ask, relay };
}

test("a held bot edit waits when its recipient can't read its edit receipts", { timeout: 180000 }, async t => {
  const { studio, ask } = await heldPair(t);

  const edit = await ask("PATCH", "kuvo/bots/bot_far1", { name: "Far Two" });
  assert.equal(edit.status, 202, edit.text);
  const receipt = path.join(studio.home, "run", "bots-held-taken.json");
  fs.mkdirSync(receipt);
  let studioBox = studio.start();
  await studioBox.ready();
  // The peer must not act while it can't read/keep the receipts that prevent repeating an edit.
  await until(() => studioBox.log().includes("could not read the bot edit receipts") || nameOf(studio.home, "bot_far1") !== "Far",
    "The held edit never reached Studio.", 30000);
  assert.equal(nameOf(studio.home, "bot_far1"), "Far");
  assert.equal((await listed(ask)).held[0].bot, "bot_far1");
  fs.rmdirSync(receipt);

  // Lab sends it again once Studio reconnects.
  await studioBox.stop();
  studioBox = studio.start();
  await studioBox.ready();
  await until(() => nameOf(studio.home, "bot_far1") === "Far Two", "Studio never took the held change.", 90000);
  await until(async () => (await listed(ask)).held?.length === 0, "Lab still held the change.", 30000);
});

test("a refused held bot edit isn't discarded before its refusal can be kept", { timeout: 120000 }, async t => {
  const { studio, lab, labBox, ask } = await heldPair(t);
  assert.equal((await ask("PATCH", "kuvo/bots/bot_far1", { personality: "preset.nothing-like-it" })).status, 202);
  const held = path.join(lab.home, "run", "bots-held", "bot_far1.json");
  const refused = path.join(lab.home, "run", "bots-held", "refused.json");
  fs.mkdirSync(refused);
  const studioBox = studio.start();
  await studioBox.ready();
  await until(() => labBox.log().includes("could not keep a refused bot edit") || !fs.existsSync(held), "Lab never received the refusal.", 30000);
  assert.ok(fs.existsSync(held), "Lab discarded the held change before it could keep the refusal.");
  assert.equal((await listed(ask)).held[0].bot, "bot_far1");
});

test("a held delete survives an unreadable bot on the other computer", { timeout: 150000 }, async t => {
  const { studio, ask } = await heldPair(t, true);
  const folder = path.join(studio.home, "bots", "bot_far1");
  const description = path.join(folder, "bot.json");
  const original = fs.readFileSync(description);
  write(description, "{");
  for (const id of ["bot_far1", "bot_far2"]) {
    const deleting = await ask("DELETE", "kuvo/bots/" + id);
    assert.equal(deleting.status, 202);
    assert.equal(deleting.json.held.bot, id);
  }
  const first = studio.start();
  await first.ready();
  // The second delete, sent after the first, can complete on this start.
  await until(async () => !(await listed(ask)).held.some(row => row.bot === "bot_far2"),
    "The second request never completed", 30000);
  await first.stop();
  assert.deepEqual((await listed(ask)).held.map(row => row.bot), ["bot_far1"]);

  write(description, original);
  await studio.start().ready();
  await until(async () => !(await listed(ask)).held.length, "Delete did not finish", 90000);
  assert.equal(fs.existsSync(folder), false);
});

for (const unreadable of [false, true])
test(`a bot with a held delete does not run overdue work on reconnect${unreadable ? " while unreadable without a peer reply" : ""}`, { timeout: 150000 }, async t => {
  const { studio, lab, relay, ask } = await heldPair(t, true);
  const id = "bot_far1";
  const folder = path.join(studio.home, "bots", id);
  const scheduled = "1700000000-Wake1", watches = { Watch1: { check: "echo 1", note: "Notify" } };
  setWakes(studio.home, id, { wakes: { [scheduled]: "Due" }, watches });
  setWakes(studio.home, "bot_far2", { wakes: { [scheduled]: "Due" } });
  const deleting = await ask("DELETE", "kuvo/bots/" + id);
  assert.equal(deleting.status, 202);
  assert.equal(deleting.json.held.bot, id);

  if (unreadable) {
    // The owner must decide from its own records before any outbox answer or delete arrives.
    const description = path.join(folder, "bot.json");
    const original = fs.readFileSync(description);
    write(description, "{");
    setWakes(studio.home, "bot_far2", { watches });
    const address = computer => relayAddress(Buffer.from(readJSON(path.join(computer.home, "run/link.json")).secret, "base64url"));
    const resume = relay.pause(address(lab), address(studio));
    const first = studio.start();
    try {
      await first.ready();
      await until(() => wakesOf(studio.home, "bot_far2").watches[0].reading.last, "The other watch did not run", 20000);
      await first.stop();
      assert.deepEqual((await listed(ask)).held.map(row => row.bot), [id]);
      const { wakes: [wake], watches: [watch] } = wakesOf(studio.home, id);
      assert.deepEqual([wake.name, watch.reading.last], [scheduled, undefined]);
    } finally {
      resume();
      write(description, original);
    }
  }
  const owner = studio.start();
  await owner.ready();
  await until(async () => !(await listed(ask)).held.length, "Delete not delivered", 90000);
  const [woke] = await until(() => { const { sent } = wakesOf(studio.home, "bot_far2"); return sent.length && sent; }, "The other bot did not wake", 20000);
  assert.equal(woke.session, session("bot_far2"));
  const trash = path.join(studio.home, "trash");
  const moved = fs.readdirSync(trash).map(name => path.join(trash, name, id)).find(file => fs.existsSync(file));
  assert.equal(readJSON(path.join(moved, "bot.json")).id, id);
  const { wakes, watches: [watch], sent } = carriedIn(moved);
  assert.deepEqual([wakes.map(wake => wake.name), watch.reading.last, sent], [[scheduled], undefined, []]);
});

// A computer that starts or wakes has work due at once, and its connection a moment later: it asks
// the others first. Here the relay lets it in a second after it could have started that work.
for (const slept of [false, true])
test(`a bot deleted while its computer ${slept ? "slept" : "was off"} doesn't do what came due there as the connection comes back`,
  { timeout: 90000, skip: slept && process.platform === "win32" && "no SIGSTOP on Windows" }, async t => {
    const { studio, lab, relay, ask } = await heldPair(t, true);
    const address = relayAddress(Buffer.from(readJSON(path.join(studio.home, "run/link.json")).secret, "base64url"));
    let running;
    if (slept) {
      running = studio.start();
      await running.ready();
      await until(() => relay.has(address), "Studio never came", 20000);
      process.kill(running.child.pid, "SIGSTOP");
    }
    const letIn = relay.disconnect(address);
    try {
      for (const id of ["bot_far1", "bot_far2"]) setWakes(studio.home, id, { wakes: { "1700000000-Wake1": "Due" } });
      const deleting = await until(async () => {
        const answer = await ask("DELETE", "kuvo/bots/bot_far1");
        return answer.status === 202 && answer;
      }, "The delete was never held", 20000, 200);
      assert.equal(deleting.json.held.bot, "bot_far1");
      if (slept) process.kill(running.child.pid, "SIGCONT");
      else await studio.start().ready();
      await delay(1000);
    } finally {
      letIn();
      if (slept) process.kill(running.child.pid, "SIGCONT");
    }
    await until(() => wakesOf(studio.home, "bot_far2").sent.length, "The other bot did not wake", 10000);
    await until(async () => !(await listed(ask)).held.length, "Delete not delivered", 60000);
    const trash = path.join(studio.home, "trash");
    const moved = fs.readdirSync(trash).map(name => path.join(trash, name, "bot_far1")).find(file => fs.existsSync(file));
    assert.deepEqual(carriedIn(moved).sent, [], "the deleted bot did what was due");
  });

for (const offline of [true, false])
test(`a live bot wakes and checks its watch on the first round with ${offline ? "the relay down" : "a silent peer"}`, { timeout: 60000 }, async t => {
  const { studio, lab, relay } = await heldPair(t);
  const address = computer => relayAddress(Buffer.from(readJSON(path.join(computer.home, "run/link.json")).secret, "base64url"));
  const resume = offline ? relay.disconnect(address(studio)) : relay.pause(address(lab), address(studio));
  const id = "bot_far1";
  setWakes(studio.home, id, { wakes: { "1700000000-Wake1": "Due" }, watches: { Watch1: { check: "echo 1", note: "Notify" } } });
  try {
    await studio.start().ready();
    await until(() => { const { sent, watches: [watch] } = wakesOf(studio.home, id); return sent.length && watch.reading.last; },
      "The first round missed the live bot", 8000, 50);
    assert.equal(relay.has(address(studio)), !offline);
    assert.equal(wakesOf(studio.home, id).sent[0].session, session(id));
  } finally {
    resume();
  }
});

// While a bot moves, Delete waits for the move to end, on the computer it's leaving and on any
// other: a delete never goes to the computer it's leaving, nor is it let go as done there.
test("a moving bot can't be deleted, there or from another computer, until its move ends", { timeout: 150000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const { main, spare } = seedPeerSetup(studio.home, relay.url, 1, 3);
  seedPeerSetup(lab.home, relay.url, 2, 3);
  bot(studio, "bot_far1", "Far");
  // Studio is moving it to Spare (not on): it's switching over.
  const move = "mov_deleteWaits";
  const folder = path.join(studio.home, "bots", "bot_far1");
  const journal = path.join(studio.home, "run", "moves", move + ".json");
  write(journal, JSON.stringify({
    formatVersion: 1, id: move, kind: "bot", thing: "bot_far1", name: "Far", from: main.key, to: spare.key,
    role: "from", stage: "switching", step: "switch", sessions: [session("bot_far1")], peer: spare.key,
    started: Date.now(), switchSince: Date.now(),
  }));
  write(path.join(folder, "paused"), "moving:" + move);
  const studioBox = studio.start(), labBox = lab.start();
  const there = asApp(studio.connect(await studioBox.ready()));
  const ask = asApp(lab.connect(await labBox.ready()));
  const words = "This bot is moving to Spare. You can delete it once the move finishes.";
  const refused = async (on) => {
    const answer = await on("DELETE", "kuvo/bots/bot_far1");
    assert.equal(answer.status, 409, answer.text);
    assert.deepEqual(answer.json, { message: words, reason: "explained" });
  };
  await refused(there);
  await until(async () => (await ask("GET", "kuvo/moves")).json?.elsewhere?.length, "Lab never heard of the move.", 30000, 200);
  await refused(ask);
  assert.deepEqual((await listed(ask)).held ?? [], [], "nothing is held for the computer it's leaving");
  assert.ok(fs.existsSync(path.join(folder, "bot.json")));

  // The move is given up: the bot stays on Studio, and Delete works again, from Lab too.
  setWakes(studio.home, "bot_far1", { hold: null });
  fs.unlinkSync(journal);
  await until(async () => !(await ask("GET", "kuvo/moves")).json?.elsewhere, "Lab still saw the move.", 30000, 200);
  await until(async () => (await listed(ask)).elsewhere?.some(each => each.id === "bot_far1"), "Lab never listed Studio's bot.", 60000, 500);
  const deleting = await ask("DELETE", "kuvo/bots/bot_far1");
  assert.equal(deleting.status, 202, deleting.text);
  assert.equal(deleting.json.held.delete, true);
  await until(() => !fs.existsSync(folder), "Studio never deleted the bot as Lab held.", 90000, 500);
});

// What another computer says of a move this one takes part in doesn't count here: once the move
// is over or given up, its two computers delete their own bots at once.
test("a computer deletes its own bot whatever another says of a move to or from it", { timeout: 120000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const { main, member, spare } = seedPeerSetup(studio.home, relay.url, 1, 3);
  seedPeerSetup(lab.home, relay.url, 2, 3);
  bot(studio, "bot_stays1", "Stays");
  bot(lab, "bot_arrived1", "Arrived");
  // Each still tells the other of a move that's over for the other: Lab of Stays coming to it (its
  // copy never placed), Studio of Arrived going to Lab (Lab has it now).
  const journal = (home, id, thing, more) => write(path.join(home, "run", "moves", id + ".json"), JSON.stringify({
    formatVersion: 1, id, kind: "bot", thing, name: "Moving", from: main.key, to: member.key,
    sessions: [session(thing)], peer: spare.key, started: Date.now(), ...more,
  }));
  journal(lab.home, "mov_toLab", "bot_stays1", { role: "to", stage: "copying", complete: true, setUpAt: Date.now() });
  journal(studio.home, "mov_fromStudio", "bot_arrived1", { role: "from", stage: "switching", step: "switch", switchSince: Date.now() });
  // (What a computer keeps of another's answer: no move it takes part in itself, only that it answered.)
  const heard = (home, from) => JSON.parse(fs.readFileSync(path.join(home, "run", "moves", "elsewhere.json"), "utf8"))[from.key];
  const studioBox = studio.start(), labBox = lab.start();
  const there = asApp(studio.connect(await studioBox.ready()));
  const ask = asApp(lab.connect(await labBox.ready()));
  const moving = async (on, id) => JSON.stringify((await on("GET", "kuvo/moves")).json.moves).includes(id);
  assert.ok(await moving(ask, "mov_toLab") && await moving(there, "mov_fromStudio"), "each still has its move to tell of");
  await until(() => { try { return heard(studio.home, member) && heard(lab.home, main); } catch { return false; } },
    "The two never told each other of their moves.", 30000, 200);
  assert.deepEqual([heard(studio.home, member).moves, heard(lab.home, main).moves], [[], []], "a move of its own isn't kept from another's word");
  const deleted = async (on, id, home) => {
    const answer = await on("DELETE", "kuvo/bots/" + id);
    assert.equal(answer.status, 200, answer.text);
    assert.ok(!fs.existsSync(path.join(home, "bots", id)));
  };
  await deleted(there, "bot_stays1", studio.home);
  await deleted(ask, "bot_arrived1", lab.home);
});

// A delete held for a bot's computer, when the bot moves to the computer holding it: kept while
// it's on its way (its old computer, with it gone, says it isn't there), then done where it is.
test("a delete held for a bot is done where it is once its move there is over", { timeout: 180000 }, async t => {
  const { studio, lab, labBox, ask } = await heldPair(t);
  const deleting = await ask("DELETE", "kuvo/bots/bot_far1");
  assert.equal(deleting.status, 202, deleting.text);
  await labBox.stop();
  // Its move to Lab placed it in Lab's bots, still held by the move, and it's gone from Studio's.
  const placed = path.join(lab.home, "bots", "bot_far1");
  fs.cpSync(path.join(studio.home, "bots", "bot_far1"), placed, { recursive: true });
  setWakes(lab.home, "bot_far1", { hold: "moving:mov_toLab" });
  fs.rmSync(path.join(studio.home, "bots", "bot_far1"), { recursive: true });
  const again = asApp(lab.connect(await lab.start().ready()));
  await studio.start().ready();
  // (Studio would answer that it isn't there, once asked.)
  const asked = path.join(studio.home, "run", "bots-held-taken.json");
  await until(() => fs.existsSync(asked), "", 12000, 200).catch(() => {});
  assert.deepEqual((await listed(again)).held.map(each => each.bot), ["bot_far1"], "the delete is kept while the bot is on its way here");
  assert.ok(fs.existsSync(path.join(placed, "bot.json")));
  // The move over here, the delete is done here.
  setWakes(lab.home, "bot_far1", { hold: null });
  await until(() => !fs.existsSync(placed), "Lab never deleted the bot it held a delete for.", 60000, 500);
  await until(async () => !(await listed(again)).held?.length, "Lab still held the delete.", 30000, 500);
});
