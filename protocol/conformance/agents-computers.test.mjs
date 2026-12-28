// An agent looks after the person's computers: `computers_read` says how each stands, and
// `move_session` moves a conversation to another of them once the person said yes on a card, in
// Full Access too. Real: the boxes, their relay link, moves, tools and cards. Stand-in: the
// scripted Antigravity each conversation runs on.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { Tools } from "./agent-tools.mjs";
import { savedRows, saveItems } from "./queue-store.mjs";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { announcedAgents, seedPeerSetup } from "./peer-fixture.mjs";
import { seedAcpSession } from "./acp.mjs";
import { provider as codex } from "./codex.mjs";
import { transcript } from "./claude.mjs";

const app = { "x-kuvo-from": "app" };
const everything = [{ action: "*", resource: "*", effect: "allow" }];
const kept = (box, id) => fs.existsSync(path.join(box.home, "agents/sessions", id, "session.json"));

/** Studio, whose agents ask, and Lab, joined through a relay; Spare is in the setup and out of reach. */
async function computers(t, { seed = () => {} } = {}) {
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  const { main, member, spare, save } = seedPeerSetup(studio.home, relay.url, 1, 3);
  seedPeerSetup(lab.home, relay.url, 2, 3);
  const heard = Date.now() - 3 * 60 * 60 * 1000;
  save("run/peer-agents.json", { [spare.key]: { at: heard, heard, list: [], kind: spare.kind, features: ["moves", "moves.two-computers", "moves.agents", "moves.side-chats"] } });
  save("run/peer-reach.json", { [spare.key]: heard });
  save("run/peer-reach-checked.json", { [spare.key]: Date.now() });
  const add = (box, id, title, more = {}) => {
    const directory = path.join(box.home, "chats");
    fs.mkdirSync(directory, { recursive: true });
    box.agents.seed(id, { directory, title, metadata: { kuvo: { chat: directory } }, created: 10, updated: 10,
      messages: [{ type: "user", text: `About ${title}` }, { type: "assistant", content: [{ type: "text", text: "Done." }] }], ...more });
  };
  add(studio, "ses_asks", "Asks first");
  add(studio, "ses_full", "Full access", { permissions: everything });
  add(studio, "ses_task", "Fix login");
  add(lab, "ses_build", "Long build");
  seed({ studio, lab, add });
  const a = studio.start(), b = lab.start();
  const [onStudio, onLab] = await Promise.all([a.ready(), b.ready()]);
  const logs = () => a.log() + "\n" + b.log();
  const hears = (box, key) => until(() => {
    try { return announcedAgents(box.home)[key]?.features?.includes("moves.two-computers"); } catch { return false; }
  }, logs, 30000);
  await Promise.all([hears(studio, member.key), hears(lab, main.key)]);
  const ask = studio.connect(onStudio);
  const tool = async (name, args = {}, session = "ses_full") => {
    const answer = await ask("POST", "kuvo/agent-tools", { name, arguments: args, session }, {}, 90000);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const cards = async session => ((await ask("GET", `kuvo/sessions/${session}/asks`, undefined, app)).json?.asks ?? []).filter(each => each.proposal?.kind === "move");
  const card = (session, fits = card => card.proposal.accept) => {
    let last;
    return until(async () => (last = await cards(session)).find(fits), () => `No card: ${JSON.stringify(last)}\n${logs()}`, 30000);
  };
  const answer = (session, card, said) => ask("POST", `kuvo/sessions/${session}/asks/${card.id}`, { answer: said, version: card.proposal.version }, app, 90000);
  /** Asks once Lab is ready to take one: right after a start it says it's still getting ready. */
  const asksToMove = (args, session) => {
    let last;
    return until(async () => (last = await tool("move_session", args, session)).isError === false && last, () => JSON.stringify(last) + "\n" + logs(), 30000);
  };
  const restart = async () => { await a.stop(); await studio.start().ready(); };
  return { restart, studio, lab, onStudio, onLab, main, member, spare, ask, tool, cards, card, answer, asksToMove, logs };
}

test("an agent reads how each computer stands: on with what runs there, and out of reach since when", { timeout: 180000 }, async t => {
  const { lab, tool, logs } = await computers(t);
  await lab.agents.holdTurn("ses_build");
  let said;
  await until(async () => (said = (await tool("computers_read")).text).includes("Long build"), () => said + "\n" + logs(), 30000);
  const line = name => said.split("\n").find(line => line.startsWith(`- ${name}`));
  assert.match(line("Studio"), /^- Studio \(this computer, the main computer\): on\..*Nothing at work$/);
  assert.match(line("Lab"), /^- Lab: on\..* At work: “Long build” \(ses_build, Antigravity, /);
  assert.match(line("Spare"), /^- Spare: out of reach, last heard from 3h ago: it may be asleep, off or offline, which isn't known from here/);
  assert.match(said, /Kuvo can't wake, put to sleep or turn off the user's own computers/);
  const one = await tool("computers_read", { computer: "lab" });
  assert.ok(one.text.startsWith("- Lab: on"), one.text);
  assert.ok(!one.text.includes("Studio"), one.text);
  const none = await tool("computers_read", { computer: "Attic" });
  assert.equal(none.isError, true);
  assert.match(none.text, /There's no computer called Attic\. Your other computers: Lab, Spare\./);
  await lab.agents.finishTurn("ses_build");
});

test("a session moves only once the person says yes, in full access too, and one that can't is refused with why", { timeout: 240000 }, async t => {
  const { studio, lab, tool, card, cards, answer, asksToMove, logs } = await computers(t);
  for (const session of ["ses_asks", "ses_full"]) {
    const asked = await asksToMove({ session: "ses_task", computer: "Lab", why: "The user told me to." }, session);
    assert.match(asked.text, /is for the user to decide: asked them, on a card in this conversation\. Nothing has moved yet\./);
    const shown = await card(session);
    assert.deepEqual([shown.shown.title, shown.shown.line, shown.proposal.reason], ["Move “Fix login” to Lab?", "From Studio", "The user told me to."]);
    assert.match(shown.proposal.changes[0].now, /^Its conversation and wake-ups move with it\. .*Vault items, integrations and browser sign-ins stay on Studio\./);
    assert.ok(kept(studio, "ses_task") && !kept(lab, "ses_task"), "Asking moves nothing.");
  }
  // Not Now leaves it where it is.
  assert.equal((await answer("ses_asks", await card("ses_asks"), "reject")).status, 200);
  assert.ok(kept(studio, "ses_task"));

  const yes = await answer("ses_full", await card("ses_full"), "once");
  assert.equal(yes.status, 200, yes.text);
  await until(() => kept(lab, "ses_task") && !kept(studio, "ses_task"), logs, 60000);
  await until(() => studio.agents.prompts().some(text => text.includes("“Fix login” moved to Lab.")), () => JSON.stringify(studio.agents.prompts()) + logs(), 30000);

  const away = await tool("move_session", { session: "ses_asks", computer: "Spare" });
  assert.equal(away.isError, true);
  assert.match(away.text, /^It can't be moved to Spare: Spare isn’t connected\./);
  assert.deepEqual(await cards("ses_full"), [], "What can't move puts up no card.");
  assert.match((await tool("move_session", { session: "ses_asks", computer: "Studio" })).text, /It's on Studio already\./);
  assert.match((await tool("move_session", { session: "ses_none", computer: "Lab" })).text, /There's no conversation ses_none/);
});

test("a session on another computer moves here from its card, once the turn it runs has ended", { timeout: 240000 }, async t => {
  const { studio, lab, card, answer, asksToMove, logs } = await computers(t);
  await lab.agents.holdTurn("ses_build");
  await asksToMove({ session: "ses_build", computer: "Studio" }, "ses_full");
  const shown = await card("ses_full");
  assert.deepEqual([shown.shown.title, shown.shown.line], ["Move “Long build” to Studio?", "From Lab"]);
  assert.match(shown.proposal.changes[0].now, /If a turn is running, the move waits up to a minute for it to finish\./);
  const yes = answer("ses_full", shown, "once");
  await until(() => fs.readdirSync(path.join(lab.home, "run/moves")).some(name => name.startsWith("mov_")), logs, 30000);
  assert.ok(!kept(studio, "ses_build"), "It waits for the turn.");
  await lab.agents.finishTurn("ses_build");
  const done = await yes;
  assert.equal(done.status, 200, done.text);
  await until(() => kept(studio, "ses_build") && !kept(lab, "ses_build"), logs, 60000);
});

test("a conversation that asks to move itself takes its answered card along, and nobody is woken for it", { timeout: 240000 }, async t => {
  const { studio, lab, onLab, card, answer, asksToMove, logs } = await computers(t);
  const asked = await asksToMove({ computer: "Lab" }, "ses_full");
  assert.match(asked.text, /this conversation moves once your turn is over/);
  const yes = await answer("ses_full", await card("ses_full"), "once");
  assert.equal(yes.status, 200, yes.text);
  await until(() => kept(lab, "ses_full") && !kept(studio, "ses_full"), logs, 60000);
  const rows = await transcript(onLab, "kuvo/agents/api/session/ses_full");
  const answered = rows.map(row => row.metadata?.kuvo?.proposal).filter(Boolean);
  assert.deepEqual(answered.map(card => [card.title, card.words]), [["Move “Full access” to Lab?", "Moves to Lab now."]]);
  assert.deepEqual([...studio.agents.prompts(), ...lab.agents.prompts()], [], "Its agent wasn't woken.");
});

function sideChat(studio, files = []) {
  seedAcpSession(studio.home, "ses_side", codex, {
    directory: path.join(studio.home, "chats"), title: "Aside", metadata: { kuvo: { sideOf: "ses_full" } },
    model: "gpt-test", messages: [{ type: "user", text: "Why?", files }, { type: "idle", outcome: "succeeded" }],
  });
}

/** The card once Lab has said which accounts it has: until then it doesn't mention Codex, and an answer to that earlier card is refused. */
const saysToSignIn = card => /Codex isn’t signed in on Lab yet/.test(card.proposal?.changes[0].now);

test("a conversation moves itself with a side chat whose agent Lab still needs to install", { timeout: 240000 }, async t => {
  const { studio, lab, onLab, card, answer, asksToMove, logs } = await computers(t, { seed: ({ studio }) => sideChat(studio) });
  await asksToMove({ computer: "Lab" }, "ses_full");
  assert.equal((await answer("ses_full", await card("ses_full", saysToSignIn), "once")).status, 200);
  await until(() => ["ses_full", "ses_side"].every(id => kept(lab, id) && !kept(studio, id)), logs, 60000);
  const ask = lab.connect(onLab);
  const state = await until(async () => {
    const answer = await ask("GET", "kuvo/sessions/models?sessions=ses_side", undefined, app);
    const side = answer.json?.sessions?.ses_side;
    return side?.needs && side;
  }, logs, 20000);
  assert.deepEqual(state.model, { providerID: codex, id: "gpt-test" });
  assert.equal(state.runs, false);
  assert.equal(state.needs.account.id, codex);
  assert.equal(state.needs.first, "install");
  assert.equal(state.needs.words, "Sign In installs Codex on {computer} first.");
  const rows = await transcript(onLab, "kuvo/agents/api/session/ses_side");
  assert.deepEqual(rows.map(row => [row.type, row.text ?? row.outcome]), [["user", "Why?"], ["idle", "succeeded"]]);
  assert.deepEqual([...studio.agents.prompts(), ...lab.agents.prompts()], [], "A successful move wakes nobody.");
});

test("a conversation that couldn't move itself stays, and its agent is told why", { timeout: 240000 }, async t => {
  let attachment;
  const { studio, lab, card, answer, asksToMove, logs } = await computers(t, { seed: ({ studio }) => {
    attachment = path.join(studio.home, "attachments", "ses_side", "notes.txt");
    write(attachment, "Notes");
    sideChat(studio, [{ name: "notes.txt", mime: "text/plain", source: { type: "uri", uri: pathToFileURL(attachment).href } }]);
  } });
  await asksToMove({ computer: "Lab" }, "ses_full");
  const shown = await card("ses_full", saysToSignIn);
  // The side chat's attachment expired after the move was offered.
  fs.unlinkSync(attachment);
  assert.equal((await answer("ses_full", shown, "once")).status, 200);
  const told = await until(() => studio.agents.prompts().find(text => text.includes("This conversation didn't move to Lab:")),
    () => JSON.stringify(studio.agents.prompts()) + logs(), 60000);
  assert.match(told, /attachment.*(missing|unreadable)/i);
  for (const id of ["ses_full", "ses_side"]) assert.ok(kept(studio, id) && !kept(lab, id));
});

test("a move that fails after its card was answered is told to the one who asked", { timeout: 240000 }, async t => {
  const { studio, lab, card, answer, asksToMove, logs } = await computers(t);
  await lab.agents.holdTurn("ses_build");
  await asksToMove({ session: "ses_build", computer: "Studio" }, "ses_full");
  // (The turn outlasts the minute a move waits for it, and the card's answer waits less.)
  assert.equal((await answer("ses_full", await card("ses_full"), "once")).status, 200);
  await until(() => studio.agents.prompts().some(text => text.includes("“Long build” is moving to Studio, which isn't done yet.")), () => JSON.stringify(studio.agents.prompts()) + logs(), 30000);
  await until(() => studio.agents.prompts().some(text => text.includes("“Long build” didn't move to Studio:")), () => JSON.stringify(studio.agents.prompts()) + logs(), 90000);
  assert.ok(kept(lab, "ses_build") && !kept(studio, "ses_build"));
  await lab.agents.finishTurn("ses_build");
});

test("a restart while its own move waits for its turn loses nothing: it goes once the turn is over", { timeout: 240000 }, async t => {
  const { studio, lab, card, answer, asksToMove, restart, logs } = await computers(t);
  await studio.agents.holdTurn("ses_full");
  await asksToMove({ computer: "Lab" }, "ses_full");
  assert.equal((await answer("ses_full", await card("ses_full"), "once")).status, 200);
  await until(() => fs.readdirSync(path.join(studio.home, "run/moves")).some(name => name.startsWith("mov_")), logs, 30000);
  await restart();
  assert.ok(kept(studio, "ses_full") && !kept(lab, "ses_full"), "It waits for the turn, which goes on after the restart.");
  await studio.agents.finishTurn("ses_full");
  await until(() => kept(lab, "ses_full") && !kept(studio, "ses_full"), logs, 60000);
  await until(() => !fs.readdirSync(path.join(studio.home, "run/proposals")).some(name => name.startsWith("prp_")), logs, 30000);
});

// Work Queue's definitions are local even while the first copy is arriving or its owner is away.
test("a new computer offers Kuvo's tools during a large first copy and without its main", { timeout: 150000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  seedPeerSetup(studio.home, relay.url, 1, 2);
  seedPeerSetup(lab.home, relay.url, 2, 2);
  const root = box => path.join(box.home, "run/work-queue");
  const stamp = { at: 1, by: { user: true } };
  const items = Array.from({ length: 3000 }, (_, i) => ({
    id: "wqi_" + String(i + 1).padStart(20, "0"), owner: "usr_you", title: "Item " + i,
    number: i + 1, order: i + 1, status: "todo", created: stamp, updated: stamp, events: [], notes: [], sessions: [],
  }));
  saveItems(root(studio), "usr_you", items, "own");
  for (const id of ["ses_join", "ses_away"]) lab.agents.seed(id, { title: "On arrival" });
  const a = studio.start(), b = lab.start();
  await Promise.all([a.ready(), b.ready()]);
  async function first(id) {
    await lab.agents.holdTurn(id);
    const given = lab.agents.sent("session/new").at(-1).params.mcpServers.find(server => server.name === "kuvo");
    const tools = new Tools(given, lab.env);
    try {
      const started = Date.now();
      const names = await tools.open();
      const elapsed = Date.now() - started;
      assert.ok(names.includes("queue_list") && names.includes("find_tools"), names.join(", "));
      assert.ok(elapsed < 4000, `Tool discovery took ${elapsed} ms`);
    } finally { tools.close(); }
    await lab.agents.finishTurn(id);
  }
  await first("ses_join");
  await until(() => savedRows(root(lab), "copy").length === items.length, b.log, 90000, 500);
  await a.stop();
  await first("ses_away");
  if (process.platform === "linux") {
    // /proc reports user and system CPU time in hundredths of a second.
    const ticks = () => fs.readFileSync(`/proc/${b.child.pid}/stat`, "utf8").split(" ")
      .slice(13, 15).reduce((sum, value) => sum + Number(value), 0);
    const before = ticks();
    await delay(4000);
    const used = ticks() - before;
    assert.ok(used < 60, `The idle computer spent ${used} ticks in four seconds`);
  }
});
