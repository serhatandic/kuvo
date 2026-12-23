// An agent proposes a skill in a chat and the person's answer on its card is what saves it
// (PROTOCOL.md, "A conversation's asks": proposals).
// Real: the box and its tool program. Stand-ins: the agent (a scripted Antigravity, on full access) and the relay.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const app = { "x-kuvo-from": "app" };
const SESSION = "ses_writer";
const ASKS = `kuvo/sessions/${SESSION}/asks`;
const TEXT = "Follow these steps in order.\n\n## Steps\n1. Bump the version.\n2. Tag it.";

/** A computer with one conversation that may use every tool without asking. */
async function desk(t, env = {}) {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  write(path.join(box.home, "box/opencode.json"), "{}");
  const directory = path.join(box.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  for (const id of [SESSION, "ses_other"]) {
    box.agents.seed(id, { title: "Skill for our releases", directory, metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  }
  let resident, record, call, turns = 0;
  const desk = {
    box,
    folder: name => path.join(box.home, "config/opencode/skills", name),
    skill: name => fs.readFileSync(path.join(desk.folder(name), "SKILL.md"), "utf8"),
    call: (...args) => call(...args),
    async start() {
      resident = box.start(undefined, env);
      record = await resident.ready();
      call = box.connect(record);
    },
    async restart() {
      await resident.stop();
      await desk.start();
    },
    /** One turn in which the agent runs these tools through its own tool server, and what each said. */
    async agent(calls, session = SESSION) {
      const text = `turn ${++turns}`;
      const before = box.agents.heard().filter(line => line.mcp).length;
      box.agents.script(text, calls.flatMap(([name, args], at) => {
        const through = { name, arguments: args };
        const toolCallId = `call_${turns}_${at}`;
        return [
          { update: { sessionUpdate: "tool_call", toolCallId, kind: "other", title: "mcp__kuvo__call_tool", status: "in_progress", rawInput: through } },
          { mcp: { name: "call_tool", arguments: through } },
          { update: { sessionUpdate: "tool_call_update", toolCallId, status: "completed", rawOutput: "Done." } },
        ];
      }));
      const id = `msg_turn${String(turns).padStart(4, "0")}`;
      const sent = await request(record, "POST", `kuvo/agents/api/session/${session}/prompt`, { id, text }, app, 45000);
      assert.equal(sent.status, 200, sent.text);
      const said = await until(() => {
        const heard = box.agents.heard().filter(line => line.mcp).slice(before);
        return heard.length >= calls.length && heard.map(line => line.mcp);
      }, () => "The agent's tools never answered. " + resident.log().slice(-2000), 30000);
      await until(async () => {
        const rows = await box.agents.rows(record, session);
        return rows.slice(rows.findIndex(row => row.id === id)).some(row => row.type === "idle");
      }, "The turn never ended.", 30000);
      return said;
    },
    rows: () => box.agents.rows(record, SESSION),
    async cards() {
      const said = await call("GET", ASKS, undefined, app);
      assert.equal(said.status, 200, said.text);
      return said.json.asks;
    },
    async card() {
      const cards = await desk.cards();
      assert.equal(cards.length, 1, JSON.stringify(cards));
      return cards[0];
    },
    answer: (card, body, headers = app) => call("POST", `${ASKS}/${card.id}`, body, headers),
    /** The conversation's record of the last answer, once it has it. */
    record: words => until(async () => (await desk.rows()).filter(row => row.type === "user" || row.type === "synthetic").map(row => row.metadata?.kuvo?.proposal)
      .filter(Boolean).findLast(kept => kept.words.startsWith(words)), `The conversation never kept "${words}".`, 30000),
  };
  await desk.start();
  return desk;
}
const propose = (over = {}) => ["skill_propose", { name: "release-checklist", description: "Cutting a release", instructions: TEXT, ...over }];
const by = (card, key) => card.proposal.changes.find(change => change.key === key);

test("an agent proposes a skill, and only the person's Add saves it, as they left it", { timeout: 150000 }, async t => {
  const d = await desk(t);
  const [asked] = await d.agent([propose()]);
  assert.equal(asked.isError, false, asked.text);
  assert.match(asked.text, /^Asked the user/);
  let card = await d.card();
  assert.deepEqual([card.kind, card.posted, card.dismiss, card.title], ["other", true, true, "Release checklist"]);
  assert.deepEqual([card.proposal.kind, card.proposal.line, card.proposal.accept, card.proposal.reject], ["skill", "New skill", "Add Skill", "Not Now"]);
  assert.equal(by(card, "description").now, "Cutting a release");
  assert.equal(by(card, "instructions").now, TEXT);
  // (An app from before the card shows this instead, and can put it away.)
  assert.match(card.message, /up-to-date Kuvo/);

  // Nothing an agent has saves it, on full access too.
  assert.equal(fs.existsSync(d.folder("release-checklist")), false);
  const tries = await d.agent([
    ["answer_ask", { session: SESSION, ask: card.id, answer: "once" }],
    ["answer_session", { session: SESSION, answer: "once" }],
    ["skill_propose", { ...propose()[1], save: true, answer: "once" }],
  ]);
  card = await d.card();
  const yes = { answer: "once", version: card.proposal.version };
  for (const headers of [{}, { "x-kuvo-from": "agent" }]) {
    const alone = await d.answer(card, yes, headers);
    assert.equal(alone.status, 403, alone.text);
    const around = await d.call("POST", "kuvo/marketplace/skills/create", { name: "release-checklist", description: "Cutting a release", instructions: TEXT }, headers);
    assert.equal(around.status, 403, around.text);
  }
  assert.equal(fs.existsSync(d.folder("release-checklist")), false, JSON.stringify(tries));
  assert.equal((await d.card()).id, card.id);

  // Proposed again, it takes the open one's place; an answer to the old text isn't taken.
  const [again] = await d.agent([propose({ instructions: TEXT + "\n3. Push it." })]);
  assert.match(again.text, /in place of the one you proposed before/);
  const newer = await d.card();
  assert.equal(newer.id, card.id);
  assert.match(by(newer, "instructions").now, /Push it/);
  assert.equal((await d.answer(newer, yes)).status, 409);

  // It waits through a restart, and is saved with what the person changed on it.
  await d.restart();
  const kept = await d.card();
  assert.deepEqual(kept.proposal, newer.proposal);
  const added = await d.answer(kept, { answer: "once", version: kept.proposal.version, edited: { name: "Release steps", instructions: "Just tag it." } });
  assert.equal(added.status, 200, added.text);
  assert.equal(d.skill("release-steps"), '---\nname: "release-steps"\ndescription: "Cutting a release"\n---\n\nJust tag it.\n');
  assert.equal(fs.existsSync(d.folder("release-checklist")), false);
  assert.deepEqual(await d.cards(), []);
  const record = await d.record("Added.");
  assert.deepEqual([record.title, record.open], ["Release steps", "skill:release-steps"]);
  await until(() => d.box.agents.prompts().some(prompt => prompt.includes("Added the skill release-steps") && prompt.includes("changed the text")), "The agent never heard.", 30000);

  // Another conversation finds it, and the Marketplace lists it.
  const [list, whole] = await d.agent([["skill_read", {}], ["skill_read", { name: "release-steps" }]], "ses_other");
  assert.match(list.text, /release-steps: Cutting a release/);
  assert.match(whole.text, /Just tag it\./);
});

test("a change shows only what differs, says what changed since, and turned down leaves nothing", { timeout: 150000 }, async t => {
  const d = await desk(t);
  const made = await d.call("POST", "kuvo/marketplace/skills/create", { name: "release", description: "Release notes", instructions: "# Release\n\nWrite the notes.\n\nSay what you checked." }, app);
  assert.ok(made.status < 300, made.text);
  const before = d.skill("release");
  const change = text => ["skill_propose", { skill: "release", instructions: text }];
  const [asked] = await d.agent([change("# Release\n\nWrite the notes.\n\nSay what you couldn't check.")]);
  assert.equal(asked.isError, false, asked.text);
  let card = await d.card();
  assert.deepEqual([card.proposal.line, card.proposal.accept, card.proposal.edit], ["What changes", "Save", "Edit Text"]);
  assert.match(by(card, "instructions").patch, /-Say what you checked\.\n\+Say what you couldn't check\./);
  assert.deepEqual(card.proposal.changes.filter(each => !each.same).map(each => each.key), ["instructions"]);

  // Not now, as an app from before the card says it: nothing changes, and it can be opened again.
  assert.equal((await d.answer(card, { dismiss: true })).status, 200);
  assert.equal(d.skill("release"), before);
  const record = await d.record("Not saved");
  assert.equal(record.again, "Show Again");
  assert.deepEqual(await d.cards(), []);
  assert.equal((await d.answer(record, { answer: "again" }, {})).status, 403);
  assert.equal((await d.answer(record, { answer: "again" })).status, 200);
  card = await d.card();

  // Changed by hand meanwhile: the card says so, and what was seen before isn't saved over it.
  const editor = await d.call("GET", "kuvo/marketplace/skill-editor?skill=release", undefined, app);
  const byHand = await d.call("PATCH", "kuvo/marketplace/skills/release", { was: editor.json.revision, description: "Release notes", instructions: "# Release\n\nWrite short notes.\n\nSay what you checked." }, app);
  assert.equal(byHand.status, 200, byHand.text);
  const late = await d.answer(card, { answer: "once", version: card.proposal.version });
  assert.equal(late.status, 409, late.text);
  assert.match(d.skill("release"), /Write short notes/);
  const now = await d.card();
  assert.match(now.proposal.note, /changed since/);
  assert.match(by(now, "instructions").patch, /-Write short notes\./);
  const saved = await d.answer(now, { answer: "once", version: now.proposal.version });
  assert.equal(saved.status, 200, saved.text);
  assert.match(d.skill("release"), /couldn't check/);

  // A name that's taken: said of the name, and the card stays with nothing saved.
  await d.agent([propose()]);
  const other = await d.card();
  const taken = await d.answer(other, { answer: "once", version: other.proposal.version, edited: { name: "Release" } });
  assert.equal(taken.status, 409, taken.text);
  assert.equal(taken.json.field, "name");
  assert.match(taken.json.message, /already have a skill called Release/);
  assert.equal((await d.card()).id, other.id);
  assert.match(d.skill("release"), /couldn't check/);
  assert.equal((await d.answer(other, { answer: "reject", version: other.proposal.version })).status, 200);
  await d.record("Not added");
  assert.deepEqual(fs.readdirSync(path.dirname(d.folder("x"))), ["release"]);
});

test("an offer nobody answers needs nobody, ends by itself without waking its agent, and can be shown again", { timeout: 150000 }, async t => {
  const life = 12000;
  const d = await desk(t, { KUVO_TEST_OFFER_LIFE_MS: String(life) });
  await d.agent([propose()]);
  const card = await d.card();
  assert.equal(card.shown.waits, false);
  // In the bell, without a sound, and never among what needs the person.
  const notice = async () => (await d.call("GET", "kuvo/notices", undefined, app)).json.notices.find(each => each.notice.data?.request === card.id)?.notice;
  const told = await until(notice, "The offer has no notice.", 8000);
  assert.deepEqual([told.category, told.data.quiet, told.body], ["permission", "1", "Add the skill Release checklist?"]);
  const list = (await d.call("GET", "kuvo/sessions/list", undefined, app)).json;
  assert.deepEqual([list.needsYou, list.sessions[SESSION].asked], [[], undefined]);

  const turns = d.box.agents.prompts().length;
  const record = await d.record("Not added: no answer in 3 days");
  assert.equal(record.again, "Show Again");
  assert.deepEqual(await d.cards(), []);
  await until(async () => !await notice(), "The notice of an offer that ended stayed.", 8000);
  assert.equal(d.box.agents.prompts().length, turns, "its agent was woken");
  assert.equal(fs.existsSync(d.folder("release-checklist")), false);

  assert.equal((await d.answer(record, { answer: "again" })).status, 200);
  const again = await d.card();
  assert.equal((await d.answer(again, { answer: "once", version: again.proposal.version })).status, 200);
  await d.record("Added.");
});
