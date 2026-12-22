// Agents make, change, pause and delete bots with the person (PROTOCOL.md, "A conversation's
// asks": proposals; "Bots": agents' tools): a new bot and a deletion wait for their answer on a
// card, whatever the conversation's approval; a change is done at once, with an Undo.
// Real: the boxes, their tool program and the mail between two of them. Stand-ins: the agent (a
// scripted Grok, on full access) and the relay.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const app = { "x-kuvo-from": "app" };
const SESSION = "ses_chief";
const ASKS = `kuvo/sessions/${SESSION}/asks`;
const JOB = "Watch the release board and tell me what slipped.\n\nLook at every open release. Never change one.";
const kit = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

const prepared = box => {
  write(path.join(box.home, "box/opencode.json"), "{}");
  write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(kit));
  write(path.join(box.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
};
const by = (changes, key) => changes.find(change => change.key === key);
const propose = (over = {}) => ["bot_propose", { name: "Scout", job: JOB, ...over }];

/** A computer with a conversation that may use every tool without asking. */
async function desk(t, { ready = () => {} } = {}) {
  const { computer, leases } = await bench(t, { agents: true });
  const box = await computer("Studio");
  prepared(box);
  const directory = path.join(box.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed(SESSION, { title: "Bots for me", directory, metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  ready(box);
  let resident, record, call, turns = 0;
  const bots = () => fs.existsSync(path.join(box.home, "bots"))
    ? fs.readdirSync(path.join(box.home, "bots")).filter(id => !id.startsWith("bot_primary") && fs.existsSync(path.join(box.home, "bots", id, "bot.json"))) : [];
  const d = {
    box, computer, leases, bots,
    call: (...args) => call(...args),
    bot: async id => (await call("GET", "kuvo/bots", undefined, app)).json.bots.find(bot => bot.id === id),
    async start() {
      resident = box.start();
      record = await resident.ready();
      call = box.connect(record);
      await until(async () => (await call("GET", "kuvo/models/offered?refresh=1", undefined, app, 30000)).json?.models?.length, "No model was offered.", 45000, 250);
    },
    stop: () => resident.stop(),
    async restart() { await resident.stop(); await d.start(); },
    /** One turn in which the agent runs these tools through its own tool server, and what each said. */
    async agent(...calls) {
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
      const sent = await request(record, "POST", `kuvo/agents/api/session/${SESSION}/prompt`, { id, text }, app, 45000);
      assert.equal(sent.status, 200, sent.text);
      const said = await until(() => {
        const heard = box.agents.heard().filter(line => line.mcp).slice(before);
        return heard.length >= calls.length && heard.map(line => line.mcp);
      }, () => "The agent's tools never answered. " + resident.log().slice(-2000), 60000);
      await until(async () => {
        const rows = await d.rows();
        return rows.slice(rows.findIndex(row => row.id === id)).some(row => row.type === "idle");
      }, "The turn never ended.", 30000);
      return said;
    },
    rows: (session = SESSION) => box.agents.rows(record, session),
    async cards() {
      const said = await call("GET", ASKS, undefined, app);
      assert.equal(said.status, 200, said.text);
      return said.json.asks;
    },
    async card() {
      const cards = await d.cards();
      assert.equal(cards.length, 1, JSON.stringify(cards));
      return cards[0];
    },
    answer: (card, body, headers = app) => call("POST", `${ASKS}/${card.id}`, body, headers, 45000),
    yes: card => d.answer(card, { answer: "once", version: card.proposal.version }),
    record: words => until(async () => (await d.rows()).filter(row => row.type === "user").map(row => row.metadata?.kuvo?.proposal)
      .filter(Boolean).findLast(kept => kept.words.startsWith(words)), `The conversation never kept "${words}".`, 30000),
    /** What the bot was sent to work on. */
    begun: bot => until(async () => {
      const rows = (await d.rows(bot.session)).filter(row => row.type === "user");
      return rows.length && rows;
    }, "The bot never began.", 30000),
    /** What the last change's step carries. */
    step: () => until(async () => (await d.rows()).flatMap(row => row.content ?? []).filter(step => step.changed).at(-1)?.changed, "No step carried the change.", 20000),
  };
  await d.start();
  return d;
}

test("an agent on full access can't make or delete a bot: only the person's Create does, once, and it starts on its job", { timeout: 240000 }, async t => {
  const d = await desk(t);
  const wakes = [{ when: "2026-01-05T09:00", every: "weekdays", note: "Look at the board" }];
  const [asked] = await d.agent(propose({ wakes, personality: "pragmatist" }));
  assert.equal(asked.isError, false, asked.text);
  assert.match(asked.text, /^Asked the user/);
  assert.match(asked.text, /New Bot/, "for an app that can't show the card");
  let card = await d.card();
  assert.deepEqual([card.kind, card.title, card.dismiss], ["other", "Scout", true]);
  assert.deepEqual([card.proposal.kind, card.proposal.accept, card.proposal.reject], ["bot", "Create", "Not Now"]);
  assert.deepEqual(Object.keys(card.proposal.look).sort(), ["color", "face", "shape"]);
  assert.equal(by(card.proposal.changes, "job").now, JOB, "the real job, not a summary of it");
  assert.equal(by(card.proposal.changes, "wakes").now, "Weekdays at 09:00");
  assert.equal(by(card.proposal.changes, "personality").now, "Pragmatist");
  assert.ok(by(card.proposal.changes, "model").now && by(card.proposal.changes, "first").now);

  // Nothing an agent has makes it: its tools, the routes, or the card's own answer.
  const model = { providerID: "grok-cli", id: (await d.call("GET", "kuvo/models/offered", undefined, app)).json.models[0].id };
  await d.agent(
    ["answer_ask", { session: SESSION, ask: card.id, answer: "once" }],
    propose({ wakes, personality: "pragmatist", answer: "once", create: true, do: "make" }),
  );
  card = await d.card();
  const yes = { answer: "once", version: card.proposal.version };
  for (const headers of [{}, { "x-kuvo-from": "agent" }]) {
    assert.equal((await d.answer(card, yes, headers)).status, 403);
    const around = await d.call("POST", "kuvo/bots", { name: "Around", model, job: "Slip in." }, headers, 30000);
    assert.equal(around.status, 403, around.text);
  }
  assert.deepEqual(d.bots(), []);

  // Renamed by the agent: the same card and face. It waits through a restart.
  const [renamed] = await d.agent(propose({ wakes, name: "Ranger", replaces: "Scout" }));
  assert.match(renamed.text, /in place of the one you proposed before/);
  const newer = await d.card();
  assert.deepEqual([newer.id, newer.title, newer.proposal.look], [card.id, "Ranger", card.proposal.look]);
  await d.restart();
  card = await d.card();

  // Create, sent twice at once and again late: one bot, begun once.
  const pressed = await Promise.all([d.yes(card), d.yes(card)]);
  assert.ok(pressed.some(said => said.status === 200), JSON.stringify(pressed.map(said => said.text)));
  const record = await d.record("Created.");
  assert.equal(d.bots().length, 1);
  const [id] = d.bots();
  assert.equal(record.open, `bot:${id}`);
  const bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.look], ["Ranger", JOB, card.proposal.look]);
  assert.equal(fs.readdirSync(path.join(d.box.home, "bots", id, "wakes")).filter(name => name.endsWith("-weekdays@0900")).length, 1);
  const [first, ...more] = await d.begun(bot);
  assert.ok(first.text.startsWith(JOB) && /Start now/.test(first.text) && /set already[^]*Weekdays at 09:00/.test(first.text), first.text);
  assert.equal(more.length, 0);
  await until(() => d.box.agents.prompts().some(prompt => prompt.includes(`Created the bot Ranger (${id})`)), "The agent never heard.", 30000);
  await d.restart();
  assert.notEqual((await d.yes(card)).status, 200);
  assert.deepEqual(d.bots(), [id]);

  // Deleting asks too, says what goes, and no agent does it.
  const [asks] = await d.agent(["bot_delete", { bot: "ranger" }]);
  assert.match(asks.text, /^Asked the user/);
  for (const headers of [{}, { "x-kuvo-from": "agent" }]) {
    const alone = await d.call("DELETE", `kuvo/bots/${id}`, undefined, headers);
    assert.equal(alone.status, 403, alone.text);
  }
  const deletion = await d.card();
  assert.deepEqual([deletion.proposal.destructive, deletion.proposal.accept], [true, "Delete Bot"]);
  assert.match(by(deletion.proposal.changes, "deletes").now, /conversation is deleted/);
  assert.equal((await d.answer(deletion, { answer: "reject", version: deletion.proposal.version })).status, 200);
  const kept = await d.record("Not deleted");
  assert.deepEqual(d.bots(), [id]);
  assert.equal((await d.answer(kept, { answer: "again" })).status, 200);
  const deleted = await d.yes(await d.card());
  assert.equal(deleted.status, 200, deleted.text);
  assert.deepEqual(d.bots(), []);
});

test("a Create cut short makes that same bot when it's pressed days later", { timeout: 180000 }, async t => {
  const d = await desk(t);
  await d.agent(propose());
  const card = await d.card();
  const file = path.join(d.box.home, "run/proposals", `${card.id}.json`);
  const before = fs.readFileSync(file);
  assert.equal((await d.yes(card)).status, 200);
  const [id] = d.bots();
  const bot = await d.bot(id);
  await d.begun(bot);
  // The box stopped before it kept the answer: the card is open, and the bot is there.
  await d.stop();
  fs.writeFileSync(file, before);
  await d.start();
  const again = await d.yes(await d.card());
  assert.equal(again.status, 200, again.text);
  assert.deepEqual(d.bots(), [id]);
  await d.record("Created.");
  assert.equal((await d.begun(bot)).length, 1, "its job began once");
});

test("turned down, no bot is made and the agent is told; edited on the card, that's the bot", { timeout: 180000 }, async t => {
  const d = await desk(t);
  await d.agent(propose());
  const card = await d.card();
  assert.equal((await d.answer(card, { dismiss: true })).status, 200, "as an app from before the card says it");
  assert.equal((await d.record("Not created")).again, "Show Again");
  assert.deepEqual(d.bots(), []);
  await until(() => d.box.agents.prompts().some(prompt => prompt.includes("The bot Scout wasn’t created.") && prompt.includes("don't propose it again")), "The agent never heard.", 30000);

  await d.agent(propose({ name: "Second" }));
  const other = await d.card();
  const edited = await d.answer(other, { answer: "once", version: other.proposal.version, edited: { name: "Harbor", job: "Only read the board." } });
  assert.equal(edited.status, 200, edited.text);
  const bot = await d.bot(d.bots()[0]);
  assert.deepEqual([bot.name, bot.jobDetails], ["Harbor", "Only read the board."]);
});

test("a bot is changed and paused at once, and the person can undo it until something else changes it", { timeout: 240000 }, async t => {
  const d = await desk(t);
  await d.agent(propose({ wakes: [{ when: "+1d", every: "1d", note: "Look" }] }));
  assert.equal((await d.yes(await d.card())).status, 200);
  await d.record("Created.");
  const [id] = d.bots();

  const [changed] = await d.agent(["bot_change", { bot: "Scout", name: "Ranger", job: "Only read the board.", personality: "Mentor", paused: true }]);
  assert.equal(changed.isError, false, changed.text);
  assert.match(changed.text, /can undo it here/);
  assert.deepEqual(await d.cards(), [], "nothing to answer");
  let bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.personality, bot.paused], ["Ranger", "Only read the board.", "preset.mentor", true]);
  const step = await d.step();
  assert.deepEqual([step.kind, step.title, step.undo, step.open], ["bot", "Ranger", "Undo", `bot:${id}`]);
  assert.deepEqual([by(step.changes, "name").was, by(step.changes, "job").was, by(step.changes, "paused").now], ["Scout", JOB, "Paused"]);
  const [read] = await d.agent(["bot_read", { bot: "ranger" }]);
  assert.match(read.text, /personality: Mentor\n[^]*paused[^]*wake-up: Every day at [^]*job: Only read the board\./);

  assert.equal((await d.answer(step, { answer: "undo" }, {})).status, 403, "the person's, not an agent's");
  await d.restart();
  const undone = await d.answer(step, { answer: "undo" });
  assert.equal(undone.status, 200, undone.text);
  bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.personality, bot.paused], ["Scout", JOB, undefined, false]);
  assert.equal((await d.record("Undone.")).id, step.id);
  assert.equal((await d.answer(step, { answer: "undo" })).status, 404);

  // Changed by the person since: their name isn't undone.
  await d.agent(["bot_change", { bot: "Scout", name: "Ranger" }]);
  const second = await d.step();
  assert.equal((await d.call("PATCH", `kuvo/bots/${id}`, { name: "Mine" }, app, 30000)).status, 200);
  const late = await d.answer(second, { answer: "undo" });
  assert.equal(late.status, 409, late.text);
  assert.equal((await d.bot(id)).name, "Mine");
});

/** Another of the person's computers, joined to `d`'s through the relay. */
async function add(d, name, implementation) {
  const lab = await d.computer(name, implementation);
  prepared(lab);
  const invite = await d.call("POST", "kuvo/computers/add/code", {}, app, 30000);
  assert.equal(invite.status, 201, invite.text);
  const setup = await d.call("GET", "kuvo/setup");
  await until(() => d.leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const resident = lab.start(implementation);
  const ask = lab.connect(await resident.ready());
  await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1", undefined, app, 30000)).json?.models?.length, `${name} offered no model.`, 45000, 250);
  return { lab, ask, resident };
}

test("a bot is made and changed on another computer, and undone there", { timeout: 300000 }, async t => {
  const d = await desk(t);
  const { lab, ask } = await add(d, "Lab");
  let asked;
  await until(async () => ([asked] = await d.agent(propose({ computer: "Lab" })), !asked.isError), () => `Never proposed for Lab: ${asked?.text}`, 90000, 500);
  const card = await d.card();
  assert.equal(by(card.proposal.changes, "computer").now, "Lab");
  const made = await d.yes(card);
  assert.equal(made.status, 200, made.text);
  assert.deepEqual(d.bots(), []);
  const id = fs.readdirSync(path.join(lab.home, "bots")).find(name => name.startsWith("bot_") && !name.startsWith("bot_primary"));
  const there = async () => (await ask("GET", "kuvo/bots", undefined, app)).json.bots.find(bot => bot.id === id);
  assert.equal((await there()).name, "Scout");

  let changed;
  await until(async () => ([changed] = await d.agent(["bot_change", { bot: "Scout", name: "Ranger" }]), !changed.isError), () => `Never changed: ${changed?.text}`, 60000, 500);
  assert.equal((await there()).name, "Ranger");
  const step = await d.step();
  await until(async () => (await d.call("GET", "kuvo/bots", undefined, app)).json.elsewhere?.some(bot => bot.id === id), "Lab's bot never showed.", 30000);
  const undone = await d.answer(step, { answer: "undo" });
  assert.equal(undone.status, 200, undone.text);
  assert.equal((await there()).name, "Scout");

  // Lab's own agent can't make one there either.
  assert.equal((await ask("POST", "kuvo/bots", { name: "Around", job: "Slip in." }, {})).status, 403);
});

const older = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
test("an older computer can't make a bot from here: the agent hears so in words, and of New Bot", { timeout: 240000, skip: !older && "no previous release (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN)" }, async t => {
  const d = await desk(t);
  await add(d, "Attic", boxBinary(older));
  // (Once its own list has come: it's the older release that can't, not one that's still unheard.)
  await until(async () => (await d.agent(["list_models", { computer: "Attic" }]))[0].isError === false, "Attic never answered.", 90000, 500);
  const [refused] = await d.agent(propose({ computer: "Attic" }));
  assert.equal(refused.isError, true, refused.text);
  assert.match(refused.text, /Attic can’t do this from here yet[^]*New Bot[^]*Attic under Runs on/);
  assert.deepEqual(await d.cards(), []);
});
