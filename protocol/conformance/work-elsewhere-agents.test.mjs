// Agent versions of the remote-work cases awaiting the 4.7 engine removal.
// Run this file directly; switch these into work-elsewhere.test.mjs when the gaps are fixed.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const leadFile = process.env.KUVO_LEAD_BIN || new URL("../../box/dist/kuvo-link.js", import.meta.url).pathname;
const lead = fs.existsSync(leadFile) ? boxBinary(leadFile) : null;
// (The TypeScript box doesn't run on native Windows: a lead there is the Rust box's, once it has
// its tools.)
const skip = !lead ? "no lead box (KUVO_LEAD_BIN)" : lead.typescript && process.platform === "win32" ? "the TypeScript box doesn't run on native Windows" : false;

// Studio (the lead's computer, KUVO_LEAD_BIN) and Lab (the box under test) joined through the
// relay; `seed` gives each its agent conversations and Lab's files before Lab starts.
async function joined(t, seed) {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio", lead);
  const lab = await computer("Lab");
  fs.mkdirSync(path.join(studio.home, "..", "work"), { recursive: true });
  fs.mkdirSync(path.join(lab.home, "..", "app"), { recursive: true });
  studio.agents.seed("ses_lead", { title: "Lead", directory: path.join(studio.home, "..", "work") });
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joinedLab = await lab.join(invite.json.code);
  assert.equal(joinedLab.code, 0, joinedLab.log);
  const studioKey = setup.json.you.key;
  seed({ lab, studioKey });
  const labBox = lab.start();
  const labCall = lab.connect(await labBox.ready());
  const tool = async (name, args = {}) => {
    const answer = await main("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead" });
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  return { studio, lab, labBox, labCall, main, tool, studioKey, relay };
}

const storedSessions = computer => {
  const folder = path.join(computer.home, "agents/sessions");
  return (fs.existsSync(folder) ? fs.readdirSync(folder) : []).flatMap(id => {
    const file = path.join(folder, id, "session.json");
    return fs.existsSync(file) ? [readJSON(file)] : [];
  });
};

test("a lead on another computer starts a session here as if it lived here, then lists, reads and stops it", { timeout: 120000, skip: skip || (!boxBinary().typescript && "Rust gap: remote start with inherited model") }, async t => {
  const { studio, lab, main, tool, studioKey } = await joined(t, ({ lab }) => {
    const api = path.join(lab.home, "..", "projects", "api");
    fs.mkdirSync(api, { recursive: true });
    write(path.join(lab.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: api, name: "api" }] }));
    // The reference still lists the engine catalog alongside agents. Make that inventory known,
    // so an unknown provider is refused as such rather than as a temporary listing failure.
    lab.engine.models = [{ id: "m1", providerID: "p", name: "Model One", cost: [{ input: 1, output: 1 }] }];
    lab.engine.providers = [{ id: "p", name: "P" }];
    lab.engine.defaultModel = { providerID: "p", id: "m1" };
    lab.agents.script("Fix the sign-in.", ["hang"]);
    lab.agents.script("Go.", ["hang"]);
  });
  // The lead's computer knows Lab takes starts once Lab has said so.
  let last;
  await until(async () => {
    last = await tool("list_projects", { computer: "Lab" });
    return /^(\[On Lab\] )?Projects on Lab:\n- api: /.test(last.text);
  }, () => `Lab's projects never came: ${JSON.stringify(last)}`, 60000, 500);
  const said = await tool("start_session", { computer: "Lab", project: "api", title: "Sign-in", task: "Fix the sign-in." });
  assert.equal(said.isError, false, said.text);
  const made = storedSessions(lab).find(each => each.title === "Sign-in");
  assert.ok(made, "made on Lab");
  assert.match(said.text, new RegExp(`Started "Sign-in" in api \\(address ${made.id}\\)`));
  assert.equal(made.location.directory, fs.realpathSync(path.join(lab.home, "..", "projects", "api")));
  assert.equal(made.metadata.kuvo.startedBy, "ses_lead");
  assert.equal(made.metadata.kuvo.lead.box, "Studio");
  assert.equal(made.metadata.kuvo.lead.key, studioKey);
  assert.match(made.metadata.kuvo.call, /^cal_/);
  const told = await until(() => lab.agents.prompts().find(text => text.includes("Fix the sign-in.")), "Its task never reached it.", 20000, 100);
  assert.match(told, /^\[Message from [^\]]+ on Studio · ses_lead\]/);
  assert.match(told, /Fix the sign-in\.$/);
  // Its models, read from here.
  const models = await tool("list_models", { computer: "Lab" });
  assert.equal(models.isError, false, models.text);
  assert.match(models.text, /grok-cli\/acp-test \((?:acp-test|ACP Test)\)/);
  // From here, the lead stops it as one of its own.
  assert.deepEqual(await until(async () => {
    const stopped = await tool("stop_session", { session: made.id });
    return !stopped.isError && stopped;
  }, "The lead never stopped it.", 30000, 500), { text: "Stopped \"Sign-in\".", isError: false });
  await until(() => lab.agents.sent("session/cancel").length === 1, "stopped on Lab");

  // A model it names that Lab has no account for: refused, saying so; nothing made.
  const before = storedSessions(lab).length;
  const refused = await tool("start_session", { computer: "Lab", project: "api", title: "Elsewhere", task: "Try.", model: "nowhere/x" });
  assert.equal(refused.isError, true);
  assert.match(refused.text, /There's no account for nowhere on this machine\. Use list_models to see the models you can use\./);
  assert.equal(storedSessions(lab).length, before);
  // One it names that runs there, with the effort it asks.
  const named = await tool("start_session", { computer: "Lab", project: "api", title: "Named", task: "Go.", model: "grok-cli/acp-test" });
  assert.equal(named.isError, false, named.text);
  assert.match(named.text, /Started "Named" in api \(address ses_\w+\): (?:acp-test|ACP Test)\./);
  const working = storedSessions(lab).find(each => each.title === "Named");
  assert.ok(working, "made on Lab");
  assert.deepEqual(working.model, { providerID: "grok-cli", id: "acp-test" });

  // The lead is a bot's conversation: its Stop All on Studio reaches Lab, where what's under it
  // that's at work stops.
  const bot = path.join(studio.home, "bots", "bot_lead1");
  write(path.join(bot, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_lead1", name: "Lead", job: "", look: { color: "mint", shape: "round", face: "calm" }, created: "2026-10-01T09:00:00Z", updated: "2026-10-01T09:00:00Z" }));
  write(path.join(bot, "session"), "ses_lead");
  write(path.join(bot, "via"), "bridge");
  write(path.join(bot, "MEMORY.md"), "# Lead's memory\n");
  fs.mkdirSync(path.join(bot, "wakes"), { recursive: true });
  await until(() => lab.agents.prompts().some(text => text.endsWith("Go.")), "Named never got its task.");
  const stopAll = await main("POST", "kuvo/bots/bot_lead1/stop-all");
  assert.equal(stopAll.status, 200, stopAll.text);
  await until(() => lab.agents.sent("session/cancel").length === 2, "Stop All never reached Lab.", 30000, 250);
});

test("a conversation writes to one on another computer and reads its conversation there", { timeout: 180000, skip: skip || (!boxBinary().typescript && "Rust gap: reading an agent conversation from another computer (the 4.7 removal)") }, async t => {
  const { lab, tool } = await joined(t, ({ lab }) => {
    lab.agents.seed("ses_docs", { title: "Docs", directory: path.join(lab.home, "..", "app"), updated: 5, messages: [
      { id: "msg_1", type: "user", text: "Write the release notes.", time: { created: 1 } },
      { id: "msg_2", type: "assistant", content: [{ type: "text", text: "The notes are in NOTES.md." }], time: { created: 2, completed: 2 } },
      { type: "idle", outcome: "succeeded", time: { created: 2 } },
    ] });
  });
  // Once Lab has told the lead's computer who's there.
  let last;
  await until(async () => {
    last = await tool("list_agents");
    return /- Docs \(session, on Lab[^)]*\) address: ses_docs/.test(last.text);
  }, () => `Lab's agents never came: ${JSON.stringify(last)}`, 60000, 500);
  const sent = await tool("send_message", { to: "Docs", text: "Add the new flag." });
  assert.deepEqual(sent, { text: "On its way to Docs on Lab. Its answer, if it writes one, comes to you as a message.", isError: false });
  const told = await until(() => lab.agents.prompts().find(text => text.includes("Add the new flag.")), () => "The message never reached Docs: " + JSON.stringify(lab.agents.prompts()), 60000, 250);
  assert.match(told, /(?:^|\n)\[Message from Lead[^\]]* · ses_lead\] \(To answer, use send_message to ses_lead\.\)\n\nAdd the new flag\.$/);
  const read = await tool("read_conversation", { of: "Docs" });
  assert.equal(read.isError, false, read.text);
  assert.match(read.text, /^Docs's conversation \(session, on Lab[^)]*, address ses_docs\), oldest first\./);
  assert.match(read.text, /The notes are in NOTES\.md\./);
});

async function begin(computer, call, id, text, steps) {
  computer.agents.script(text, steps);
  const sent = await call("POST", `kuvo/agents/api/session/${id}/prompt`, { id: "msg_" + id.slice(4) + text.replace(/\W/g, ""), text }, { "x-kuvo-from": "app" });
  assert.equal(sent.status, 200, sent.text);
  await until(() => computer.agents.prompts().some(prompt => prompt.includes(text)), `The agent never heard ${text}.`, 20000);
}
test("a letter from another computer honors now and explicitly queued delivery", {
  timeout: 120000, skip: skip || ((lead?.typescript || boxBinary().typescript) && "Send Now from another computer is the Rust box's (KUVO_LEAD_BIN to a Rust box)."),
}, async t => {
  const { lab, labCall, tool } = await joined(t, ({ lab }) => {
    lab.agents.seed("ses_docs", { title: "Docs", directory: path.join(lab.home, "..", "app") });
    lab.agents.script("Check now.", [{ until: "letter-done" }]);
  });
  await begin(lab, labCall, "ses_docs", "Being busy", ["hang"]);
  await until(async () => (await tool("list_agents")).text.includes("address: ses_docs"), "Lab did not announce Docs", 60000, 250);
  const sent = await tool("send_message", { to: "ses_docs", text: "Check now." });
  assert.equal(sent.isError, false, sent.text);
  await until(() => lab.agents.prompts().some(text => text.endsWith("Check now.")), () => "The letter did not Send Now: " + JSON.stringify({ prompts: lab.agents.prompts(), cancellations: lab.agents.sent("session/cancel") }), 60000, 250);
  assert.equal(lab.agents.sent("session/cancel").length, 1);
  const queued = await tool("send_message", { to: "ses_docs", text: "After this turn.", delivery: "queue" });
  assert.equal(queued.isError, false, queued.text);
  await until(async () => {
    const queue = await labCall("GET", "kuvo/sessions/ses_docs/queue?items=1", undefined, { "x-kuvo-from": "app" });
    return queue.json?.items?.some(item => JSON.stringify(item).includes("After this turn."));
  }, "The queued letter did not arrive", 60000, 250);
  assert.equal(lab.agents.sent("session/cancel").length, 1);
  lab.agents.go("letter-done");
  await until(() => lab.agents.prompts().some(text => text.endsWith("After this turn.")), "The queued letter never reached Docs.");
});
