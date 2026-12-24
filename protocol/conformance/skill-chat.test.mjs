// New Skill and Change… (PROTOCOL.md, `marketplace.skills.chat`): a skill's changes are made in a chat,
// on the card agents propose on, whoever wrote it and whichever computer it's on.
// Real: the boxes. Stand-ins: the agent (nobody wakes it here) and the relay.
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const app = { "x-kuvo-from": "app" };
const CHAT = "kuvo/marketplace/skill-chat";
const folder = (box, name) => path.join(box.home, "config/opencode/skills", name);
const text = (box, name, file = "SKILL.md") => fs.readFileSync(path.join(folder(box, name), file), "utf8");
const by = (card, key) => card.proposal.changes.find(change => change.key === key);

/** What the app does with one computer: ask, and expect a yes. */
function hands(call) {
  const ok = async (method, route, body) => {
    const said = await call(method, route, body, app);
    assert.ok(said.status < 300, `${method} ${route}: ${said.status} ${said.text}`);
    return said.json;
  };
  const hand = {
    ok,
    change: skill => ok("POST", CHAT, { skill }),
    cards: async session => (await ok("GET", `kuvo/sessions/${session}/asks`)).asks,
    card: async session => {
      const cards = await hand.cards(session);
      assert.equal(cards.length, 1, JSON.stringify(cards));
      return cards[0];
    },
    save: (session, card, edited) => call("POST", `kuvo/sessions/${session}/asks/${card.id}`, { answer: "once", version: card.proposal.version, edited }, app),
    sessions: async () => Object.keys((await ok("GET", "kuvo/sessions/list")).sessions),
  };
  return hand;
}

async function desk(t) {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  write(path.join(box.home, "box/opencode.json"), "{}");
  const record = await box.start().ready();
  const call = box.connect(record);
  return { box, record, call, ...hands(call) };
}

test("a skill is changed by hand in a chat of its own, and no agent hears of it", { timeout: 150000 }, async t => {
  const d = await desk(t);
  assert.deepEqual(await d.ok("POST", CHAT, {}), { draft: "Write a skill for " });
  assert.deepEqual(await d.sessions(), [], "a new one's chat is the app's to open");
  assert.equal((await d.call("POST", CHAT, { skill: "release" }, app)).status, 409, "there's none to change yet");
  assert.equal((await d.call("POST", CHAT, {}, { "x-kuvo-from": "agent" })).status, 403);

  await d.ok("POST", "kuvo/marketplace/skills/create", { name: "release", description: "Release notes", instructions: "Write the notes." });
  const page = await d.ok("GET", "kuvo/marketplace/skills/release");
  assert.deepEqual([page.changes, page.enabled], [true, true]);
  const chat = await d.change("release");
  assert.deepEqual([chat.draft, chat.title], ["Change the skill release so that ", "Release"]);
  const card = await d.card(chat.session);
  assert.deepEqual([by(card, "instructions").now, card.proposal.byHand, card.proposal.accept, card.proposal.reject ?? null], ["Write the notes.", "Changed by you", "Save", null]);
  assert.equal((await d.change("release")).session, chat.session, "pressed again, it's the same chat");
  assert.equal((await d.sessions()).length, 1);
  const list = await d.ok("GET", "kuvo/sessions/list");
  assert.deepEqual([list.needsYou, list.sessions[chat.session].title], [[], "Change Release"]);

  assert.equal((await d.save(chat.session, card, {})).status, 400, "nothing was changed");
  const saved = await d.save(chat.session, card, { instructions: "Write short notes." });
  assert.equal(saved.status, 200, saved.text);
  assert.match(text(d.box, "release"), /\n\nWrite short notes\.\n$/);
  await until(async () => (await d.cards(chat.session)).length === 0, "The card stayed.");
  await until(async () => JSON.stringify(await d.box.agents.rows(d.record, chat.session)).includes("You saved the changes to the skill release."), "The chat never kept the line.", 30000);
  assert.deepEqual(d.box.agents.prompts(), [], "an agent was woken");
  assert.notEqual((await d.change("release")).session, chat.session, "that one is done with");
});

test("what the page before this kept unsaved comes along once", { timeout: 150000 }, async t => {
  const d = await desk(t);
  await d.ok("POST", "kuvo/marketplace/skills/create", { name: "release", description: "Release notes", instructions: "Write the notes." });
  const drafts = path.join(d.box.home, "box/marketplace/skill-drafts-v1");
  const held = content => JSON.stringify({ content: { name: "", description: "", instructions: "", files: [], ...content }, state: "none", version: "v1" });
  write(path.join(drafts, "new.json"), held({ name: "tidy", description: "Tidying up", instructions: "Look first.", files: [{ path: "steps.txt", data: Buffer.from("One").toString("base64"), sha256: crypto.createHash("sha256").update("One").digest("hex") }] }));
  write(path.join(drafts, "skill-release.json"), held({ name: "release", description: "Release notes", instructions: "Write short notes." }));

  const { draft } = await d.ok("POST", CHAT, {});
  assert.equal(draft, "Write a skill from what I began:\n\nName: tidy\nUsed when: Tidying up\n\nLook first.\n\nsteps.txt:\n\nOne\n");
  assert.equal((await d.ok("POST", CHAT, {})).draft, "Write a skill for ");
  const chat = await d.change("release");
  const card = await d.card(chat.session);
  assert.match(by(card, "instructions").patch, /-Write the notes\.\n\+Write short notes\./);
  assert.match(text(d.box, "release"), /Write the notes\./, "nothing is saved by it");
  assert.deepEqual(fs.readdirSync(drafts).sort(), ["new.json.handed", "skill-release.json.handed"]);
});

test("a skill changed by hand reaches the other computer, whose own ones keep their names and files", { timeout: 200000 }, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true, agents: true });
  const a = await computer("Studio"), b = await computer("Desk");
  for (const box of [a, b]) write(path.join(box.home, "box/opencode.json"), "{}");
  // A large one from another agent, to import; and one that only Desk has, as an older version left it.
  const source = path.join(a.env.HOME, ".cursor/skills/notes");
  const data = Buffer.alloc(5 * 1024 * 1024, 255);
  write(path.join(source, "SKILL.md"), '---\nname: "notes"\ndescription: "Take notes"\n---\n\nWrite.\n');
  write(path.join(source, "guide.md"), "Before");
  fs.writeFileSync(path.join(source, "sample.bin"), data);
  const call = a.connect(await a.start().ready());
  const studio = hands(call);
  const setup = await studio.ok("GET", "kuvo/setup");
  const invite = await studio.ok("POST", "kuvo/computers/add/code", {});
  await until(() => leases.leaseFor(setup.setup), "Main never got a lease");
  const joined = await b.join(invite.code);
  assert.equal(joined.code, 0, joined.log);
  for (const [box, words] of [[a, "First"], [b, "Second"]]) {
    write(path.join(folder(box, "conflicting"), "SKILL.md"), `---\nname: conflicting\ndescription: Conflict\n---\n${words}\n`);
  }
  const desk = hands(b.connect(await b.start().ready()));
  await until(async () => {
    const page = await studio.ok("GET", "kuvo/marketplace");
    return page.computers?.length === 2 && page.computers.every(each => each.available);
  }, "Computers did not hear each other");

  const copied = await studio.ok("POST", "kuvo/marketplace/skill-import", { picks: [{ agent: "cursor", skill: "notes" }] });
  assert.equal(copied.copied[0]?.name, "notes", JSON.stringify(copied));
  await until(() => fs.existsSync(path.join(folder(b, "notes"), "sample.bin")), "Skill did not arrive", 45000);
  const chat = await studio.change("notes");
  const card = await studio.card(chat.session);
  // A name another computer has for a skill of its own is refused, at the name.
  const taken = await studio.save(chat.session, card, { name: "Conflicting" });
  assert.deepEqual([taken.status, taken.json.field], [409, "name"], taken.text);
  const saved = await studio.save(chat.session, card, { "file:guide.md": "After" });
  assert.equal(saved.status, 200, saved.text);
  // (Its folder is swapped for the new one: for a moment there may be neither.)
  await until(() => fs.existsSync(path.join(folder(b, "notes"), "guide.md")) && text(b, "notes", "guide.md") === "After", "Edit did not arrive", 25000);
  assert.ok(fs.readFileSync(path.join(folder(b, "notes"), "sample.bin")).equals(data));
  assert.equal(fs.readFileSync(path.join(source, "guide.md"), "utf8"), "Before", "the other agent's own is left alone");

  // Different ones by one name: each computer keeps its own, and neither can be saved over the other.
  const own = await desk.card((await desk.change("conflicting")).session);
  assert.match(by(own, "instructions").now, /Second/);
  for (const [box, words] of [[a, "First"], [b, "Second"]]) {
    assert.ok(text(box, "conflicting").endsWith(`${words}\n`));
    assert.equal(fs.existsSync(path.join(folder(box, "conflicting"), ".kuvo-marketplace.json")), false);
  }
  const { revision } = await studio.ok("GET", "kuvo/marketplace/skills/notes");
  await studio.ok("DELETE", "kuvo/marketplace/skills/notes", { was: revision });
  await until(() => !fs.existsSync(folder(b, "notes")), "Removal did not arrive", 25000);
});
