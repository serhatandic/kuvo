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
/** A session that one started. */
const CHILD = "ses_child";
const ASKS = `kuvo/sessions/${SESSION}/asks`;
const JOB = "Watch the release board and tell me what slipped.\n\nLook at every open release. Never change one.";
const kit = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

const prepared = box => {
  write(path.join(box.home, "box/opencode.json"), "{}");
  write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(kit));
  write(path.join(box.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
};
const byId = (a, b) => (a.id < b.id ? -1 : 1);
const by = (changes, key) => changes.find(change => change.key === key);
const pause = ms => new Promise(done => setTimeout(done, ms));
/** What changes this bot waits from here until it's let go: the box takes one change at a time by this claim. */
const holdChanges = (box, id) => {
  const lock = path.join(box.home, "run/bots-deleting", `${id}.lock`);
  fs.mkdirSync(lock, { recursive: true });
  fs.writeFileSync(path.join(lock, `owner-${process.pid}-0123456789abcdef`), "");
  return () => fs.rmSync(lock, { recursive: true, force: true });
};
const propose = (over = {}) => ["bot_propose", { name: "Scout", job: JOB, ...over }];

/** An agent's tool call of Kuvo's, as its script has it: announced, called, and through. */
function calling(toolCallId, name, args) {
  const through = { name, arguments: args };
  return [
    { update: { sessionUpdate: "tool_call", toolCallId, kind: "other", title: "mcp__kuvo__call_tool", status: "in_progress", rawInput: through } },
    { mcp: { name: "call_tool", arguments: through } },
    { update: { sessionUpdate: "tool_call_update", toolCallId, status: "completed", rawOutput: "Done." } },
  ];
}

/** A computer with a conversation that may use every tool without asking. */
async function desk(t, { ready = () => {} } = {}) {
  const { computer, leases } = await bench(t, { agents: true });
  const box = await computer("Studio");
  prepared(box);
  const directory = path.join(box.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed(SESSION, { title: "Bots for me", directory, metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  box.agents.seed(CHILD, { title: "Helping", directory, metadata: { kuvo: { startedBy: SESSION, line: [SESSION], depth: 1, approval: "fullAccess", applied: "fullAccess" } } });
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
    agent: (...calls) => d.agentIn(SESSION, ...calls),
    /** The agent has its next turn, about to call its tools. */
    turnBegins: () => { const text = `turn ${turns + 1}`; return () => until(() => box.agents.prompts().some(prompt => prompt.includes(text)), "The turn never began.", 30000); },
    async agentIn(session, ...calls) {
      const text = `turn ${++turns}`;
      const before = box.agents.heard().filter(line => line.mcp).length;
      box.agents.script(text, calls.flatMap(([name, args], at) => calling(`call_${turns}_${at}`, name, args)));
      const id = `msg_turn${String(turns).padStart(4, "0")}`;
      const sent = await request(record, "POST", `kuvo/agents/api/session/${session}/prompt`, { id, text }, app, 45000);
      assert.equal(sent.status, 200, sent.text);
      const said = await until(() => {
        const heard = box.agents.heard().filter(line => line.mcp).slice(before);
        return heard.length >= calls.length && heard.map(line => line.mcp);
      }, () => "The agent's tools never answered. " + resident.log().slice(-2000), 60000);
      await until(async () => {
        const rows = await d.rows(session);
        return rows.slice(rows.findIndex(row => row.id === id)).some(row => row.type === "idle");
      }, "The turn never ended.", 30000);
      return said;
    },
    rows: (session = SESSION) => box.agents.rows(record, session),
    async cards(session = SESSION) {
      const said = await call("GET", `kuvo/sessions/${session}/asks`, undefined, app);
      assert.equal(said.status, 200, said.text);
      return said.json.asks;
    },
    /** What an agent did at once here that can still be taken back, or why it can't: by id, as they come in no order. */
    async undos() {
      return ((await call("GET", `kuvo/sessions/${SESSION}/asks`, undefined, app)).json.undos ?? []).sort(byId);
    },
    async card(session) {
      const cards = await d.cards(session);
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
    /** What the last change's step carries: a line for each thing it changed. */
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
  assert.equal(by(card.proposal.changes, "job").first, 2, "its first lines, with the rest a press away");
  const when = by(card.proposal.changes, "when");
  assert.deepEqual([when.now, when.fact], ["Starts now, then weekdays at 09:00", "time"], "it starts at once, and says so");
  const told = by(card.proposal.changes, "wake:0");
  assert.deepEqual([told?.title, told?.now], ["Told each time", "Look at the board"], "what it's told each time, before the person says yes");
  assert.deepEqual([by(card.proposal.changes, "personality").now, by(card.proposal.changes, "personality").more], ["Personality: Pragmatist", true]);
  assert.match(by(card.proposal.changes, "model").now, /^Uses your Grok account with /);
  assert.equal(card.proposal.edit, undefined, "its texts are changed where they're read");

  // Nothing an agent has makes it: its tools, the routes, or the card's own answer. (`answer_ask`
  // is for what a session it started asks: that one's proposal isn't its to answer either.)
  await d.agentIn(CHILD, propose({ name: "Helper" }));
  const childs = await d.card(CHILD);
  const reason = "They want it";
  for (const said of await d.agent(
    ["answer_ask", { session: CHILD, ask: childs.id, reason, decision: "allow" }],
    ["answer_ask", { session: CHILD, ask: childs.id, reason, answer: "Create" }],
  )) {
    assert.equal(said.isError, true, said.text);
    assert.match(said.text, /doesn't ask prp_/, "refused for what it is, not for whose session it's in");
  }
  assert.equal((await d.card(CHILD)).id, childs.id, "it still waits for the person");
  assert.deepEqual(d.bots(), []);
  const model = { providerID: "grok-cli", id: (await d.call("GET", "kuvo/models/offered", undefined, app)).json.models[0].id };
  await d.agent(propose({ wakes, personality: "pragmatist", answer: "once", create: true, do: "make" }));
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
  assert.deepEqual([record.open, record.line, record.changes], [`bot:${id}`, "Weekdays at 09:00", []], "a line of what it is, not the whole card again");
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
  // Renamed while the card is open: it asks about the bot by the name it has now, and a yes to the
  // old name isn't taken.
  const before = await d.card();
  assert.equal(before.title, "Ranger");
  assert.equal((await d.call("PATCH", `kuvo/bots/${id}`, { name: "Harbor" }, app, 30000)).status, 200);
  assert.equal((await d.yes(before)).status, 409);
  const deletion = await d.card();
  assert.deepEqual([deletion.title, deletion.shown.title], ["Harbor", "Delete Harbor?"]);
  assert.deepEqual([deletion.proposal.destructive, deletion.proposal.accept, deletion.proposal.reject], [true, "Delete", "Keep"]);
  assert.deepEqual(deletion.shown.line, "This can’t be undone.");
  assert.match(by(deletion.proposal.changes, "deletes").now, /conversation is deleted/);
  assert.equal((await d.answer(deletion, { answer: "reject", version: deletion.proposal.version })).status, 200);
  const kept = await d.record("Not deleted");
  assert.equal(kept.title, "Delete Harbor?");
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

  // Gone from this computer since (moved away, or deleted): it was made, so it isn't made again.
  assert.equal((await d.call("DELETE", `kuvo/bots/${id}`, undefined, app, 30000)).status, 200);
  await d.stop();
  fs.writeFileSync(file, before);
  await d.start();
  const late = await d.yes(await d.card());
  assert.equal(late.status, 200, late.text);
  assert.deepEqual(d.bots(), []);
});

test("a Create cut short after the person changed the card finishes that bot, and only that one", { timeout: 180000 }, async t => {
  const d = await desk(t);
  await d.agent(propose());
  const card = await d.card();
  const file = path.join(d.box.home, "run/proposals", `${card.id}.json`);
  // What's on disk while the bot is being made: what a box that stops then starts again from.
  let kept;
  const watching = setInterval(() => {
    const now = fs.existsSync(file) && fs.readFileSync(file, "utf8");
    if (now && !d.bots().length) kept = now;
  }, 1);
  const edited = { name: "Harbor", job: "Only read the board." };
  const made = await d.answer(card, { answer: "once", version: card.proposal.version, edited });
  clearInterval(watching);
  assert.equal(made.status, 200, made.text);
  const [id] = d.bots();
  const bot = await d.bot(id);
  await d.begun(bot);
  await d.stop();
  fs.writeFileSync(file, kept);
  await d.start();

  const again = await d.card();
  assert.deepEqual([again.title, by(again.proposal.changes, "job").now], [edited.name, edited.job], "the card is what they said yes to");
  assert.ok(again.proposal.accept && again.proposal.note);
  const other = { name: "Lagoon", job: "Do something else." };
  assert.notEqual((await d.answer(card, { answer: "once", version: card.proposal.version, edited: other })).status, 200);
  assert.notEqual((await d.answer(again, { answer: "once", version: again.proposal.version, edited: other })).status, 200);
  const [refused] = await d.agent(propose({ replaces: "Harbor", ...other }));
  assert.equal(refused.isError, true, "nor does the agent put another in its place");
  const finished = await d.yes(again);
  assert.equal(finished.status, 200, finished.text);
  assert.equal((await d.record("Created.")).title, "Harbor");
  assert.deepEqual(d.bots(), [id]);
  const now = await d.bot(id);
  assert.deepEqual([now.name, now.jobDetails], [edited.name, edited.job]);
  assert.equal((await d.begun(bot)).length, 1, "its job began once");
});

test("Create waits while the agent reads what the person wrote; the card then says what's different", { timeout: 180000 }, async t => {
  const d = await desk(t);
  await d.agent(propose({ wakes: [{ when: "2026-01-05T09:00", every: "1w", note: "Look at the board" }] }));
  const card = await d.card();
  assert.equal(card.proposal.holds, undefined);
  assert.match(card.shown.note, /say so below/);
  assert.ok(card.proposal.changes.every(change => !change.changed));

  // They ask for something else. Until the agent is through with that there's no yes to the old one.
  d.box.agents.script("Make it Fridays", [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "One moment." } } },
    { until: "reads-on" },
    ...calling("call_fridays", "bot_propose", { name: "Scout", job: "Only read the board.", wakes: [{ when: "2026-01-09T16:00", every: "1w", note: "Look at the board" }] }),
    { until: "turn-over" },
  ]);
  const wrote = await d.call("POST", `kuvo/agents/api/session/${SESSION}/prompt`, { id: "msg_fridays", text: "Make it Fridays, and shorter" }, app, 45000);
  assert.equal(wrote.status, 200, wrote.text);
  const held = await until(async () => { const now = await d.card(); return now.proposal.holds && now; }, "The card never waited.", 30000);
  assert.match(held.proposal.holds, /[Rr]eading your message$/);
  const early = await d.yes(held);
  assert.equal(early.status, 409, early.text);
  assert.deepEqual(d.bots(), []);

  d.box.agents.go("reads-on");
  let last;
  const newer = await until(async () => { last = await d.card(); return last.proposal.version !== card.proposal.version && !last.proposal.holds && last; },
    () => `It was never proposed again: ${JSON.stringify([last.proposal, d.box.agents.heard().findLast(line => line.mcp)])}`, 30000);
  assert.equal(newer.id, card.id);
  assert.deepEqual(newer.proposal.changes.filter(change => change.changed).map(change => change.key), ["job", "when"]);
  assert.equal(by(newer.proposal.changes, "when").now, "Starts now, then every Friday at 16:00");
  assert.equal(newer.shown.note, "Changed what it does and when.");
  // The agent's turn may go on: the new one can be said yes to.
  assert.equal((await d.yes(newer)).status, 200);
  assert.equal(d.bots().length, 1);
  d.box.agents.go("turn-over");
});

test("a created bot says how its first work goes, and keeps the start of its first result", { timeout: 180000 }, async t => {
  const d = await desk(t);
  const says = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
  d.box.agents.script(JOB.split("\n")[0], [says("Looking."), { until: "first-done" }, says("**Two releases slipped.** Ask Mira about both.")]);
  d.box.agents.script("And now", [says("Nothing new.")]);
  await d.agent(propose());
  assert.equal((await d.yes(await d.card())).status, 200);
  const [id] = d.bots();
  const first = async () => (await d.bot(id)).first;
  await until(async () => (await first())?.state === "working", "It never said it's at work.", 30000);
  d.box.agents.go("first-done");
  const done = await until(async () => { const now = await first(); return now?.state === "done" && now; }, "Its first work never ended.", 30000);
  assert.equal(done.words, "Its first work is done.");
  assert.match(done.result, /Two releases slipped\. Ask Mira about both\.$/, "in plain words");

  // It says other things later, also after a restart: the card keeps its first.
  const bot = await d.bot(id);
  assert.equal((await d.call("POST", `kuvo/agents/api/session/${bot.session}/prompt`, { id: "msg_later", text: "And now?" }, app, 45000)).status, 200);
  await until(async () => (await d.bot(id)).lastReply === "Nothing new.", "It never answered.", 30000);
  assert.equal((await first()).result, done.result);
  await d.restart();
  assert.equal((await first()).result, done.result);
  // One made in New Bot has no card to say it on.
  const model = { providerID: "grok-cli", id: (await d.call("GET", "kuvo/models/offered", undefined, app)).json.models[0].id };
  const own = await d.call("POST", "kuvo/bots", { name: "Mine", model, job: "Wait." }, app, 30000);
  assert.ok(own.status < 300, own.text);
  assert.equal((await d.bot(own.json.bot.id)).first, undefined);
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
  assert.match(changed.text, /can undo it\./);
  assert.deepEqual(await d.cards(), [], "nothing to answer");
  let bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.personality, bot.paused], ["Ranger", "Only read the board.", "preset.mentor", true]);
  // A line for each, so that each goes back by itself; a job with the lines that differ.
  const lines = await d.step();
  assert.deepEqual(lines.map(line => [line.kind, line.title, line.words, line.undo, line.open]), [
    ["bot", "Scout", "Now called Ranger", "Undo", `bot:${id}`],
    ["bot", "Scout", "Job changed", "Undo", `bot:${id}`],
    ["bot", "Scout", "Now has the personality Mentor", "Undo", `bot:${id}`],
    ["bot", "Scout", "Paused. It won’t start by itself.", "Resume", `bot:${id}`],
  ]);
  const [name, job, personality, held] = lines;
  assert.ok(lines.every(line => line.look.face), "with its face");
  assert.match(by(job.changes, "job").patch, /^\+Only read the board\.$/m);
  assert.deepEqual([name, personality, held].flatMap(line => line.changes), [], "the line itself says it");
  assert.deepEqual(await d.undos(), lines.map(line => ({ id: line.id })).sort(byId));
  const [read] = await d.agent(["bot_read", { bot: "ranger" }]);
  assert.match(read.text, /personality: Mentor\n[^]*paused[^]*wake-up: Every day at [^]*job: Only read the board\./);

  assert.equal((await d.answer(name, { answer: "undo" }, {})).status, 403, "the person's, not an agent's");
  // The route keeps no Undo, so it isn't an agent's.
  for (const headers of [{}, { "x-kuvo-from": "agent" }]) {
    const around = await d.call("PATCH", `kuvo/bots/${id}`, { name: "Around" }, headers, 30000);
    assert.equal(around.status, 403, around.text);
    const letGo = await d.call("POST", `kuvo/wakes/${bot.session}/pause`, { paused: false }, headers, 30000);
    assert.equal(letGo.status, 403, letGo.text);
  }
  assert.deepEqual([(await d.bot(id)).name, (await d.bot(id)).paused], ["Ranger", true]);
  await d.restart();
  const resumed = await d.answer(held, { answer: "undo" });
  assert.equal(resumed.status, 200, resumed.text);
  bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.personality, bot.paused], ["Ranger", "Only read the board.", "preset.mentor", false], "only that one went back");
  const record = await d.record("No longer paused");
  assert.deepEqual([record.id, record.undone, record.title], [held.id, true, "Ranger"]);
  assert.deepEqual(await d.undos(), [name, job, personality].map(line => ({ id: line.id })).sort(byId));
  assert.equal((await d.answer(held, { answer: "undo" })).status, 404);
  for (const [line, words] of [[job, "Job is as it was"], [personality, "Has no personality again"], [name, "Has its name back"]]) {
    const undone = await d.answer(line, { answer: "undo" });
    assert.equal(undone.status, 200, undone.text);
    assert.equal((await d.record(words)).id, line.id);
  }
  bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails, bot.personality, bot.paused], ["Scout", JOB, undefined, false]);
  assert.deepEqual(await d.undos(), []);

  // Changed by the person since: their name isn't undone, and the line stops offering it.
  await d.agent(["bot_change", { bot: "Scout", name: "Ranger" }]);
  const [second] = await d.step();
  assert.equal((await d.call("PATCH", `kuvo/bots/${id}`, { name: "Mine" }, app, 30000)).status, 200);
  await until(async () => (await d.undos())[0]?.past === "Name was changed again since", async () => `It still offers Undo: ${JSON.stringify(await d.undos())}`, 20000);
  const late = await d.answer(second, { answer: "undo" });
  assert.equal(late.status, 409, late.text);
  assert.equal((await d.bot(id)).name, "Mine");
});

test("Undo takes back only what the agent changed, whatever the person changes at the same moment", { timeout: 240000 }, async t => {
  const d = await desk(t);
  await d.agent(propose());
  assert.equal((await d.yes(await d.card())).status, 200);
  await d.record("Created.");
  const [id] = d.bots();
  const rename = name => d.call("PATCH", `kuvo/bots/${id}`, { name }, app, 30000);

  // The person's new name is on its way when the agent changes the job.
  const begins = d.turnBegins();
  let letGo = holdChanges(d.box, id);
  const mine = rename("Mine");
  await pause(500);
  const agents = d.agent(["bot_change", { bot: id, job: "Only read the board." }]);
  await begins();
  await pause(1500);
  letGo();
  assert.equal((await mine).status, 200);
  const [changed] = await agents;
  assert.equal(changed.isError, false, changed.text);
  const [step, ...others] = await d.step();
  assert.deepEqual([step.words, others], ["Job changed", []]);
  assert.equal((await d.answer(step, { answer: "undo" })).status, 200);
  let bot = await d.bot(id);
  assert.deepEqual([bot.name, bot.jobDetails], ["Mine", JOB]);

  // And when the person takes back the agent's name.
  await d.agent(["bot_change", { bot: id, name: "Ranger" }]);
  const [second] = await d.step();
  letGo = holdChanges(d.box, id);
  const theirs = rename("Harbor");
  await pause(500);
  const undone = d.answer(second, { answer: "undo" });
  await pause(1000);
  letGo();
  assert.equal((await theirs).status, 200);
  assert.equal((await undone).status, 409);
  assert.equal((await d.bot(id)).name, "Harbor");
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
  const { lab, ask, resident } = await add(d, "Lab");
  let asked;
  await until(async () => ([asked] = await d.agent(propose({ computer: "Lab" })), !asked.isError), () => `Never proposed for Lab: ${asked?.text}`, 90000, 500);
  const card = await d.card();
  assert.equal(by(card.proposal.changes, "computer").now, "Runs on Lab");
  const made = await d.yes(card);
  assert.equal(made.status, 200, made.text);
  assert.deepEqual(d.bots(), []);
  const id = fs.readdirSync(path.join(lab.home, "bots")).find(name => name.startsWith("bot_") && !name.startsWith("bot_primary"));
  const there = async () => (await ask("GET", "kuvo/bots", undefined, app)).json.bots.find(bot => bot.id === id);
  assert.equal((await there()).name, "Scout");

  let changed;
  await until(async () => ([changed] = await d.agent(["bot_change", { bot: "Scout", name: "Ranger" }]), !changed.isError), () => `Never changed: ${changed?.text}`, 60000, 500);
  assert.equal((await there()).name, "Ranger");
  const [step] = await d.step();
  await until(async () => (await d.call("GET", "kuvo/bots", undefined, app)).json.elsewhere?.some(bot => bot.id === id), "Lab's bot never showed.", 30000);
  const undone = await d.answer(step, { answer: "undo" });
  assert.equal(undone.status, 200, undone.text);
  assert.equal((await there()).name, "Scout");

  // How its first work went is said here too, for the card it was created on.
  const elsewhere = async () => (await d.call("GET", "kuvo/bots", undefined, app)).json.elsewhere?.find(bot => bot.id === id)?.first;
  await until(async () => (await elsewhere())?.state === "done", async () => `Lab's bot never said how it went: ${JSON.stringify(await elsewhere())}`, 30000);

  // Lab's own agent can't make one there either.
  assert.equal((await ask("POST", "kuvo/bots", { name: "Around", job: "Slip in." }, {})).status, 403);

  // With Lab gone there's no Create for one there, and the card says why.
  await d.agent(propose({ name: "Second", computer: "Lab" }));
  assert.equal((await d.card()).proposal.accept, "Create");
  await resident.stop();
  const alone = await until(async () => { const now = await d.card(); return !now.proposal.accept && now; }, "Lab was never said to be away.", 120000, 500);
  assert.match(alone.proposal.note, /^Lab is offline\./);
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
