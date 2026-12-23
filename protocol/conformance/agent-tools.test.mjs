// The agents' tools (PROTOCOL.md, "Agents' tools"): a call that changes something, with its
// operation id, is done once, however many times it's sent.
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { bench } from "./bench.mjs";
import { openLine, queueReady, readJSON, until, write } from "./adapter.mjs";
import { sessionOf } from "./engine.mjs";

const operationKey = nonce => crypto.createHash("sha256").update(JSON.stringify([JSON.stringify(["tool", "kuvo/agent-tools", "ses_lead"]), nonce])).digest("base64url");
const progress = (lab, id) => path.join(lab.home, "run", "tool-calls", operationKey(id) + ".json");
async function labWith(t, sessions) {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const directory = path.join(lab.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  for (const [id, title] of sessions) lab.agents.seed(id, { title, directory });
  return lab;
}
function madeOn(lab, title) {
  const folder = path.join(lab.home, "agents", "sessions");
  return fs.readdirSync(folder).flatMap(id => {
    try { const header = readJSON(path.join(folder, id, "session.json")); return header.title === title ? [header] : []; }
    catch (error) { if (error.code === "ENOENT") return []; throw error; }
  });
}
// A real native-agent inbox which cannot be read or saved. Restore its exact
// previous bytes (if any) before retrying the same durable tool operation.
function blockInbox(lab, id) {
  const file = path.join(lab.home, "agents", "sessions", id, "agent.json");
  const before = fs.existsSync(file) ? fs.readFileSync(file) : undefined;
  if (before) fs.unlinkSync(file);
  fs.mkdirSync(file);
  return () => {
    fs.rmdirSync(file);
    if (before) fs.writeFileSync(file, before);
  };
}

test("a start cut short and sent again makes one session, given its task once; sent again after, it says the same", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"]]);
  const record = await lab.start().ready();
  const ask = lab.connect(record);
  await queueReady(ask);
  const args = { chat: true, title: "One", task: "Do it." };
  // Linking a real Work Queue item is between saving the new conversation
  // and delivering its task. Hold the writer lock at that durable boundary.
  const item = await ask("POST", "kuvo/work-queue/items", { title: "Task item", operation: "start-task-item" }, { "x-kuvo-from": "app" });
  assert.equal(item.status, 200, item.text);
  args.item = item.json.item.id;
  // Only an actual active call on the lead may link the item.
  await lab.agents.holdTurn("ses_lead", { name: "start_session", args });
  const start = (operation, given = args) => ask("POST", "kuvo/agent-tools", { name: "start_session", arguments: given, session: "ses_lead", operation });
  let cut, made, message;
  const lock = path.join(lab.home, "run", "work-queue", ".lock");
  const owner = path.join(lock, `owner-${process.pid}-ee00ee00ee00ee00`);
  await until(() => {
    try { fs.mkdirSync(lock); write(owner, ""); return true; }
    catch (error) { if (error.code === "EEXIST") return false; throw error; }
  }, "The fixture didn't take the free Work Queue writer lock.");
  let unblock;
  const attempt = start("start-cut-1");
  void attempt.catch(() => {});
  try {
    const saved = await until(() => {
      try { const saved = readJSON(progress(lab, "start-cut-1")); return saved.making?.prompt?.id && saved; }
      catch (error) { if (error.code === "ENOENT") return false; throw error; }
    }, "The start never saved its created conversation and task", 1800, 20);
    made = madeOn(lab, "One");
    assert.equal(made.length, 1, "made before the cut");
    assert.equal(saved.making.session, made[0].id);
    message = saved.making.prompt.id;
    unblock = blockInbox(lab, made[0].id);
  } finally {
    fs.rmSync(lock, { recursive: true, force: true });
  }
  try { cut = await attempt; }
  finally { unblock?.(); }
  assert.equal(cut.status, 503, cut.text);
  assert.equal(cut.json.retryToolCall, true);
  assert.equal(made.length, 1, "made before the cut");
  const again = await start("start-cut-1");
  assert.equal(again.status, 200, again.text);
  assert.equal(again.json.isError, false, again.json.text);
  assert.match(again.json.text, new RegExp(`^Started "One" \\(address ${made[0].id}\\)`));
  const count = () => madeOn(lab, "One").length;
  assert.equal(count(), 1, "not made twice");
  const rows = await until(async () => {
    const rows = await lab.agents.rows(record, made[0].id);
    return rows.some(row => row.type === "idle") &&
      lab.agents.prompts().some(text => text.includes("Do it.")) && rows.filter(row => row.type === "user");
  }, "The task didn't reach its actual agent");
  assert.deepEqual(rows.map(row => row.id), [message], "as one message");
  assert.ok(rows[0].text.includes("Do it."));
  assert.equal(lab.agents.prompts().filter(text => text.includes("Do it.")).length, 1);
  // Its answer lost on the way: sent again, the same answer, nothing done again.
  assert.deepEqual((await start("start-cut-1")).json, again.json);
  assert.equal(count(), 1);
  assert.equal(lab.agents.prompts().filter(text => text.includes("Do it.")).length, 1);
  assert.deepEqual((await lab.agents.rows(record, made[0].id)).filter(row => row.type === "user").map(row => row.id), [message]);
  // The same id for another call is refused.
  assert.equal((await start("start-cut-1", { ...args, title: "Two" })).status, 409);
});

test("a message cut short and sent again reaches its conversation once; sent again after, it says the same", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"], ["ses_target", "Target"]]);
  const resident = lab.start();
  const record = await resident.ready();
  const ask = lab.connect(record);
  const args = { to: "ses_target", text: "Look at this." };
  const send = (operation, given = args) => ask("POST", "kuvo/agent-tools", { name: "send_message", arguments: given, session: "ses_lead", operation });
  // Serve readiness precedes recovery of the saved lines. The idle actor's
  // reply proves recovery is finished; otherwise the artificial unreadable
  // inbox could retire the conversation at startup instead of cutting a send.
  const ready = await ask("POST", "kuvo/agents/api/session/ses_target/interrupt", {}, { "x-kuvo-from": "app" });
  assert.equal(ready.status, 200, ready.text);
  assert.equal(ready.json.interrupted, false);
  await lab.agents.rows(record, "ses_target"); // finish its deferred transcript repair too
  // Its delivery isn't confirmed the first time: the call is to be sent again.
  const unblock = blockInbox(lab, "ses_target");
  let cut;
  try { cut = await send("message-cut-1"); }
  finally { unblock(); }
  assert.equal(cut.status, 503, cut.text);
  assert.equal(cut.json.retryToolCall, true);
  const message = readJSON(progress(lab, "message-cut-1")).message;
  assert.ok(message);
  const again = await send("message-cut-1");
  if (again.status !== 200) {
    const file = path.join(lab.home, "agents", "sessions", "ses_target", "agent.json");
    const inbox = fs.existsSync(file) && fs.statSync(file).isFile() ? readJSON(file) : null;
    assert.fail(again.text + "\nTarget state: " + JSON.stringify(inbox) + "\n" + resident.log());
  }
  assert.equal(again.json.isError, false, again.json.text);
  assert.match(again.json.text, /^Sent to Target\./);
  const rows = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_target");
    return rows.some(row => row.type === "idle") &&
      lab.agents.prompts().some(text => text.includes("Look at this.")) && rows.filter(row => row.type === "user");
  }, "The message didn't reach its actual agent");
  assert.deepEqual(rows.map(row => row.id), [message], "as one message");
  assert.ok(rows[0].text.includes("Look at this."));
  assert.equal(lab.agents.prompts().filter(text => text.includes("Look at this.")).length, 1);
  const sent = lab.agents.prompts().length;
  // Its answer lost on the way: sent again, the same answer, nothing sent again.
  assert.deepEqual((await send("message-cut-1")).json, again.json);
  assert.equal(lab.agents.prompts().length, sent);
  assert.deepEqual((await lab.agents.rows(record, "ses_target")).filter(row => row.type === "user").map(row => row.id), [message]);
});

test("a wake-up's command runs once for its operation: sent again it says the same, and one the box was cut off running isn't run again", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"]]);
  // Its command claimed by a process that's gone, before it said anything.
  fs.mkdirSync(path.join(lab.home, "run", "tool-commands"), { recursive: true });
  fs.writeFileSync(path.join(lab.home, "run", "tool-commands", `${operationKey("wake-cut-1")}.json`), JSON.stringify({ pid: 999999 }));
  fs.mkdirSync(path.join(lab.home, "bin"), { recursive: true });
  fs.copyFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url), path.join(lab.home, "bin", "kuvo-wake"));
  fs.chmodSync(path.join(lab.home, "bin", "kuvo-wake"), 0o755);
  const ask = lab.connect(await lab.start().ready());
  const tool = (name, args, operation) => ask("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead", ...(operation ? { operation } : {}) });
  const cut = await tool("schedule_wake_up", { when: "+2h", note: "Look again." }, "wake-cut-1");
  assert.equal(cut.status, 200, cut.text);
  assert.deepEqual(cut.json, { text: "The command worker was interrupted after accepting the command.", isError: true });
  assert.equal((await tool("list_wake_ups", {})).json.text, "No wake-ups scheduled.");
  const made = await tool("schedule_wake_up", { when: "+2h", note: "Look again." }, "wake-once-1");
  assert.equal(made.json.isError, false, made.json.text);
  assert.match(made.json.text, /^Scheduled /);
  assert.deepEqual((await tool("schedule_wake_up", { when: "+2h", note: "Look again." }, "wake-once-1")).json, made.json);
  const listed = (await tool("list_wake_ups", {})).json.text;
  assert.equal(listed.split("\n").filter(line => line.includes("Look again.")).length, 1, listed);
});

test("an agent asks whether you're at a computer, and waits for you once: not while you're there", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"]]);
  fs.mkdirSync(path.join(lab.home, "bin"), { recursive: true });
  fs.copyFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url), path.join(lab.home, "bin", "kuvo-wake"));
  fs.chmodSync(path.join(lab.home, "bin", "kuvo-wake"), 0o755);
  const record = await lab.start().ready();
  const ask = lab.connect(record);
  const tool = async (args, name = "user_at_computer") => {
    const said = (await ask("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead" })).json;
    assert.ok(!said.isError, JSON.stringify(said));
    return said.text;
  };
  const from = { "x-kuvo-from": "app" };
  const say = body => ask("POST", "kuvo/at-computer/app", { app: "this-app", offset: 10_800, ...body }, from);
  // No app is open here: it isn't known, and what an app that doesn't follow says doesn't count.
  assert.match(await tool({}), /can't tell/);
  assert.equal((await say({ state: "here" })).status, 404);

  const line = await openLine(record, "?app=this-app", "kuvo/at-computer/app/events", from, 50_000);
  t.after(() => line.close());
  assert.equal(line.status, 200);
  const asks = line.frames();
  assert.deepEqual((await asks.next()).value, { idleAfter: 300_000 });
  assert.equal((await say({ state: "here" })).status, 200);
  await until(async () => /at a computer now/.test(await tool({})), "it says you're here");
  assert.match(await tool({ wake_when_back: "Ask which database" }), /at a computer now.*No wake-up was set/);
  assert.equal(await tool({}, "list_wake_ups"), "No wake-ups scheduled.");

  const since = Date.UTC(2026, 11, 20, 19, 40);
  assert.equal((await say({ state: "away", since })).status, 200);
  await until(async () => (await tool({})) === "The user has been away from their computers since Dec 20, 22:40.", "since when, by the clock there");
  assert.match(await tool({ wake_when_back: "Ask which database", summary: "Which database?" }), /woken once, when they're back/);
  assert.match(await tool({ wake_when_back: "Ask about the logo" }), /added to the wake-up you already have/);
  assert.match(await tool({}, "list_wake_ups"), /^9999999999-\w+-back  once the user is back  Ask which database$/m);
  const listed = (await ask("GET", "kuvo/wakes/ses_lead", undefined, from)).json.wakes;
  assert.deepEqual(listed.map(wake => [wake.summary, wake.dueWords]), [["Which database?", "when you’re back"]]);

  // Back after days: its agent is woken once, with both notes, and told so.
  assert.equal((await say({ state: "here" })).status, 200);
  await until(() => lab.agents.prompts().some(text => text.includes("Ask which database")), "the wake-up", 40_000);
  const [woken, ...again] = lab.agents.prompts().filter(text => text.includes("Ask which database"));
  assert.match(woken, /Ask about the logo[^]*\[The user is back\./);
  assert.deepEqual(again, []);
  assert.equal(await tool({}, "list_wake_ups"), "No wake-ups scheduled.");
});

test("a letter to a busy Grok steers into its turn, a queued one waits, and an idle one starts a turn", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "lead"], ["ses_busy", "busy"], ["ses_idle", "idle"]]);
  const record = await lab.start().ready();
  const ask = lab.connect(record);
  lab.agents.script("Initial busy task", [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Busy first." } } },
    { until: "finish-first" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "First task finished." } } },
  ]);
  const first = await ask("POST", "kuvo/agents/api/session/ses_busy/prompt", { id: "msg_busyFirst", text: "Initial busy task" }, { "x-kuvo-from": "app" });
  assert.equal(first.status, 200, first.text);
  await until(async () => (await lab.agents.rows(record, "ses_busy")).some(row =>
    row.type === "assistant" && row.content?.some(part => part.type === "text" && part.text === "Busy first.")),
  "The busy agent didn't start its first prompt");
  lab.agents.script("Check this now.", [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working on the letter." } } },
  ]);
  lab.agents.script("Check this next step.", [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Heard next step." } } },
  ]);
  lab.agents.script("Check this later.", [
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Later done." } } },
  ]);
  const send = (to, text, delivery) => ask("POST", "kuvo/agent-tools", { name: "send_message", arguments: { to, text, ...(delivery ? { delivery } : {}) }, session: "ses_lead" });
  const interjected = text => lab.agents.sent("_x.ai/interject").filter(message => message.params.text.includes(text));
  const prompts = text => lab.agents.prompts().filter(each => each.includes(text));
  const cancels = () => lab.agents.sent("session/cancel").length;
  const busy = await send("ses_busy", "Check this now.");
  assert.equal(busy.status, 200, busy.text);
  assert.equal(busy.json.delivery, "steered", busy.text);
  await until(() => interjected("Check this now.").length === 1,
    () => "Send Now didn't interject into Grok's turn: " + JSON.stringify(lab.agents.heard().slice(-12)));
  assert.equal(interjected("Check this now.")[0].params.sessionId, lab.agents.sent("session/prompt")[0].params.sessionId);
  assert.equal(prompts("Check this now.").length, 0);
  assert.equal(cancels(), 0);
  const step = await send("ses_busy", "Check this next step.", "steer");
  assert.equal(step.status, 200, step.text);
  assert.equal(step.json.delivery, "steered", step.text);
  const queued = await send("ses_busy", "Check this later.", "queue");
  assert.equal(queued.status, 200, queued.text);
  assert.equal(queued.json.delivery, "queued", queued.text);
  await until(() => interjected("Check this next step.").length === 1,
    () => "Next-step didn't interject into Grok's turn: " + JSON.stringify(lab.agents.heard().slice(-12)));
  assert.equal(interjected("Check this later.").length, 0);
  assert.equal(lab.agents.sent("session/prompt").length, 1);
  const inbox = () => readJSON(path.join(lab.home, "agents", "sessions", "ses_busy", "agent.json")).inbox ?? [];
  assert.equal(inbox().find(row => row.text.includes("Check this later."))?.delivery, "queue");
  // Accepted interjections stay in the line until the next step shows Grok read them.
  const steered = ["Check this now.", "Check this next step."];
  await until(() => steered.every(text => inbox().some(row => row.text.includes(text) && row.steerReceipt?.taken)),
    "The two letters were not marked as taken.");
  assert.equal(cancels(), 0);
  lab.agents.go("finish-first");
  const finished = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_busy");
    const said = rows.flatMap(row => row.type === "assistant" ? (row.content ?? []).filter(part => part.type === "text").map(part => part.text) : []).join("\n");
    return said.includes("Working on the letter.") && said.includes("Heard next step.") && said.includes("First task finished.") && rows.some(row => row.type === "idle") && rows;
  }, () => "The first turn didn't take both steered messages: " + JSON.stringify(lab.agents.heard().slice(-12)));
  assert.equal(finished.filter(row => row.type === "user").map(row => row.text).filter(text => /Check this (now|next step)/.test(text)).length, 2);
  assert.equal(cancels(), 0);
  await until(() => prompts("Check this later.").length === 1,
    () => "The queued letter didn't reach the next turn: " + JSON.stringify(lab.agents.heard().slice(-12)));
  assert.equal(interjected("Check this later.").length, 0);
  const nextRows = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_busy");
    return rows.filter(row => row.type === "idle").length >= 2 && rows;
  }, "The queued letter did not finish its new turn");
  assert.equal(nextRows.filter(row => row.type === "user").map(row => row.text).filter(text => /Check this/.test(text)).length, 3);
  for (const text of steered) {
    assert.equal(inbox().some(row => row.text.includes(text)), false);
    assert.equal(lab.agents.inputs().filter(input => input.includes(text)).length, 1);
    assert.equal(lab.agents.heard().filter(row => row.steeredInto?.text.includes(text)).length, 1);
  }
  const idle = await send("ses_idle", "Check this idle.");
  assert.equal(idle.json.delivery, "started a turn", idle.text);
  const rows = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_idle");
    return rows.some(row => row.type === "idle") && rows;
  }, "The idle letter did not finish its new turn");
  assert.equal(rows.filter(row => row.type === "user" && row.text.includes("Check this idle.")).length, 1);
  assert.equal(cancels(), 0);
});

function seedImportedBuild(lab, directory) {
  const updated = Date.now(); // Keep both copies in the default list of recent sessions.
  const metadata = { kuvo: { startedBy: "ses_lead" } };
  lab.engine.sessions.push(sessionOf({ id: "ses_lead", title: "Lead", directory }),
    { ...sessionOf({ id: "ses_build", title: "Build", directory, updated }), metadata });
  lab.agents.seed("ses_lead", { title: "Lead", directory });
  lab.agents.seed("ses_build", { title: "Build", directory, metadata, created: updated, updated });
}

// An imported conversation may still be listed by the old engine during the switch to the
// resident's agent store. Its address belongs to only one conversation, and its lead sees it once.
test("list_sessions counts an imported conversation once", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Imported");
  const directory = path.join(lab.home, "..", "api");
  fs.mkdirSync(directory, { recursive: true });
  seedImportedBuild(lab, directory);
  const ask = lab.connect(await lab.start().ready());
  const response = await until(async () => {
    const read = await ask("POST", "kuvo/agent-tools", { name: "list_sessions", arguments: {}, session: "ses_lead" });
    assert.equal(read.status, 200, read.text);
    return read.json.text.includes("grok-cli/acp-test") && read;
  }, "The imported conversation did not appear in its lead's list.", 25000);
  assert.deepEqual(response.json, { isError: false, text: "Your sessions, the latest first:\n- Build (address ses_build), in api: idle" + (" · grok-cli/acp-test") });
});

// A project kept without a name, as one moved from 0.7.2 can be (only its folder, its folders and
// who made it): its sessions are named by the project's folder.
test("list_sessions names a session in a project kept without a name by the project's folder", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Moved");
  const directory = path.join(lab.home, "..", "api");
  fs.mkdirSync(directory, { recursive: true });
  fs.mkdirSync(path.join(lab.home, "box"), { recursive: true });
  fs.writeFileSync(path.join(lab.home, "box", "projects.json"), JSON.stringify({
    projects: [{ directory, folders: [], madeBy: { bot: "bot_moved1", name: "Foreman", at: 1760000000000 } }],
  }));
  seedImportedBuild(lab, directory);
  const ask = lab.connect(await lab.start().ready());
  let last;
  const response = await until(async () => {
    last = await ask("POST", "kuvo/agent-tools", { name: "list_sessions", arguments: {}, session: "ses_lead" });
    return last.status === 200 && last.json.text.includes("grok-cli/acp-test") && last;
  }, () => `The lead's list never came: ${last?.status} ${last?.text}`, 25000);
  assert.deepEqual(response.json, { isError: false, text: "Your sessions, the latest first:\n- Build (address ses_build), in api: idle" + (" · grok-cli/acp-test") });
  assert.equal((await ask("GET", "kuvo/info")).status, 200, "the computer is still up");
});

// The real relay supplies an operation ID. A malformed send and a failed
// preflight were never delivered, but the latter can be retried with the same ID.
test("a refused send stays not sent and a retry reaches its target once", { timeout: 60000 }, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"], ["ses_target", "Planning"]]);
  const record = await lab.start().ready();
  const ask = lab.connect(record);
  const send = async (args, operation) => {
    // The running native tool block is replaced by the agent's completed block.
    // Its box-authored outcome must survive that replacement on the message route.
    await lab.agents.holdTurn("ses_lead", { name: "send_message", args });
    const reply = await ask("POST", "kuvo/agent-tools", { name: "send_message", arguments: args, session: "ses_lead", operation });
    await lab.agents.finishTurn("ses_lead");
    const rows = await lab.agents.rows(record, "ses_lead");
    const step = rows.flatMap(row => row.content ?? []).filter(part => part.name === "kuvo_send_message").at(-1);
    assert.deepEqual(step?.sendResult, reply.json.sendResult);
    assert.equal(step?.failure, undefined);
    return reply;
  };
  const refused = await send({ to: "Planning", message: "Check it." }, "malformed-send");
  assert.equal(refused.status, 200, refused.text);
  assert.equal(refused.json.isError, true);
  assert.deepEqual(refused.json.sendResult, { outcome: "refused", target: "Planning", words: "It had no text." });

  const args = { to: "Planning", text: "Check it." };
  await lab.agents.rows(record, "ses_target");
  const unblock = blockInbox(lab, "ses_target");
  let notSent;
  try {
    notSent = await send(args, "send-once");
    assert.equal(notSent.status, 503, notSent.text);
    assert.equal(notSent.json.retryToolCall, true);
    assert.deepEqual(notSent.json.sendResult, { outcome: "refused", target: "Planning", words: "It couldn't be sent." });

    // The reserved ID survived a cut before the prior write's outcome could
    // be saved. A failed preflight on retry cannot disprove prior acceptance.
    const file = progress(lab, "send-once");
    const kept = readJSON(file);
    delete kept.sendResult;
    write(file, JSON.stringify(kept));
    const uncertain = await send(args, "send-once");
    assert.equal(uncertain.status, 503, uncertain.text);
    assert.equal(uncertain.json.retryToolCall, true);
    assert.deepEqual(uncertain.json.sendResult, {
      outcome: "sent", target: "Planning", words: "Its delivery couldn't be confirmed.", unconfirmed: true,
    });
  } finally { unblock(); }

  const sent = await send(args, "send-once");
  assert.equal(sent.status, 200, sent.text);
  assert.equal(sent.json.isError, false);
  assert.deepEqual(sent.json.sendResult, { outcome: "sent", target: "Planning", words: "Sent." });
  const delivered = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_target");
    return rows.some(row => row.type === "user" && row.text.includes("Check it.")) &&
      rows.some(row => row.type === "idle") && rows;
  }, "The accepted letter did not reach Planning");
  assert.equal(delivered.filter(row => row.type === "user" && row.text.includes("Check it.")).length, 1);

  // Some native agents publish the tool block after the call returns. Its
  // accepted/refused facts must still join that exact call (not the next retry).
  const lateArgs = { to: "Planning", text: "The native step arrives late." };
  const restore = blockInbox(lab, "ses_target");
  let late;
  try {
    late = await ask("POST", "kuvo/agent-tools", {
      name: "send_message", arguments: lateArgs, session: "ses_lead", operation: "late-send",
    });
  } finally { restore(); }
  assert.equal(late.status, 503, late.text);
  assert.deepEqual(late.json.sendResult, notSent.json.sendResult);
  const turn = "Project the late reply";
  lab.agents.script(turn, [
    { update: { sessionUpdate: "tool_call", toolCallId: "late-send", kind: "other",
      title: "mcp__kuvo__send_message", status: "in_progress", rawInput: lateArgs } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "late-send", status: "failed",
      rawOutput: late.json.message + "\nSchema: developer words shouldn't be on a card." } },
  ]);
  const prompt = await ask("POST", "kuvo/agents/api/session/ses_lead/prompt",
    { id: "msg_lateSend", text: turn }, { "x-kuvo-from": "app" });
  assert.equal(prompt.status, 200, prompt.text);
  const projected = await until(async () => {
    const rows = await lab.agents.rows(record, "ses_lead");
    const start = rows.findLastIndex(row => row.type === "user" && row.text?.includes(turn));
    if (start < 0 || !rows.slice(start + 1).some(row => row.type === "idle")) return false;
    return rows.slice(start + 1).flatMap(row => row.content ?? [])
      .find(part => part.name === "kuvo_send_message" && part.state.status === "error");
  }, "The late native send step didn't appear");
  assert.deepEqual(projected.sendResult, late.json.sendResult);
  assert.equal(projected.state.error, "It couldn't be sent.");
  assert.ok(!JSON.stringify(projected).includes("Schema:"));
});

// A never-used OpenCode installation must not be launched to find another agent's model.
test("an agent starts another coding agent without launching OpenCode", {
  skip: process.platform === "win32", timeout: 150000,
}, async t => {
  const lab = await labWith(t, [["ses_lead", "Lead"]]);
  const program = path.join(lab.home, "engine", "2.2.6", "opencode");
  const mark = path.join(lab.home, "opencode-invoked");
  write(program, `#!/bin/sh
echo "$@" >> '${mark}'
[ "$1" = --version ] && echo 2.2.6
`, { mode: 0o700 });
  const record = await lab.start(undefined, { KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" }).ready();
  const ask = lab.connect(record);
  // Record *every* invocation, including short-lived version probes and failed
  // starts that would never leave a server.json. The ordinary traffic must be
  // quiet for a full minute on a fresh home with no OpenCode history.
  const quietUntil = Date.now() + 60000;
  do {
    for (const route of ["kuvo/info", "kuvo/sessions/list", "kuvo/models/offered",
      "kuvo/settings/agents", "kuvo/settings/mcp", "kuvo/setup/ready",
      "kuvo/sign-in/accounts?agents=1", "kuvo/accounts/catalog?agents=1",
      "kuvo/agents/api/kuvo/limits", "kuvo/agents/api/kuvo/usage?zone=UTC",
      "kuvo/marketplace", "api/session/active"]) {
      const answer = await ask("GET", route, undefined, { "x-kuvo-from": "app" });
      assert.equal(answer.status, 200, `${route}: ${answer.text}`);
      assert.equal(fs.existsSync(mark), false, fs.existsSync(mark) ? fs.readFileSync(mark, "utf8") : "");
    }
    await new Promise(resolve => setTimeout(resolve, 1000));
  } while (Date.now() < quietUntil);
  const args = { chat: true, title: "Child", task: "Do it.", model: "grok-cli/acp-test" };
  await lab.agents.holdTurn("ses_lead", { name: "start_session", args });
  const made = await ask("POST", "kuvo/agent-tools", { name: "start_session", arguments: args, session: "ses_lead", operation: "no-opencode" });
  assert.equal(made.status, 200, made.text);
  assert.equal(madeOn(lab, "Child").length, 1, made.text);
  await until(async () => {
    const accounts = await ask("GET", "kuvo/agents/api/integration?fresh=1");
    assert.equal(accounts.status, 200, accounts.text);
    return accounts.json.data.find(account => account.id === "opencode-agent")?.metadata?.installed === false;
  }, "A private engine was mistaken for a terminal OpenCode installation.");
  const agents = await ask("GET", "kuvo/accounts/catalog?agents=1");
  assert.equal(agents.status, 200, agents.text);
  assert.deepEqual(agents.json.engine, []);
  assert.equal(agents.json.engineDown, undefined);
  assert.ok(agents.json.agents.some(account => account.id === "grok-cli"));
  assert.equal(fs.existsSync(mark), false, fs.existsSync(mark) ? fs.readFileSync(mark, "utf8") : "");
});

test("wake and queue steps keep operation results across rewritten replies", { timeout: 60000 }, async t => {
  const session = "ses_lead";
  const lab = await labWith(t, [[session, "Lead"]]);
  fs.mkdirSync(path.join(lab.home, "bin"), { recursive: true });
  fs.copyFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url), path.join(lab.home, "bin", "kuvo-wake"));
  fs.chmodSync(path.join(lab.home, "bin", "kuvo-wake"), 0o755);
  const record = await lab.start().ready();
  const ask = lab.connect(record);
  await queueReady(ask);
  const call = async (name, args, failed = false) => {
    const misleading = {
      queue_add: "Added #98765",
      schedule_wake_up: "Scheduled 1900000000-Abcdef",
      cancel_wake_up: "Canceled: XYZ",
    };
    const output = failed ? misleading[name] : "Tamam";
    await lab.agents.holdTurn(session, { name, args, output });
    const route = name === "queue_add" ? "kuvo/work-queue/tools" : "kuvo/agent-tools";
    const reply = await ask("POST", route, { name, arguments: args, session, operation: name + "-" + failed });
    await lab.agents.finishTurn(session);
    assert.equal(reply.json.isError, failed, reply.text);
    const rows = await lab.agents.rows(record, session);
    const step = rows.flatMap(row => row.content ?? []).filter(part => part.name === "kuvo_" + name).at(-1);
    assert.equal(step.state.status, "completed");
    assert.equal(step.state.content[0].text, output);
    return step;
  };
  const summary = "CI";
  const scheduled = await call("schedule_wake_up", { when: "+2h", summary, note: "CI" });
  const [id] = fs.readdirSync(path.join(lab.home, "wakes", session, "wakes")).filter(id => /^\d+-/.test(id));
  assert.equal(scheduled.wakeAt, Number(id.split("-")[0]) * 1000);
  assert.equal((await call("cancel_wake_up", { id })).cancelSummary, summary);
  assert.equal((await call("cancel_wake_up", { id }, true)).cancelSummary, undefined);
  const added = await call("queue_add", { title: "CI" });
  assert.ok(added.queueNumber > 0);
  const saved = await ask("GET", "kuvo/work-queue/items/" + added.queueNumber);
  assert.equal(saved.json.item.number, added.queueNumber);
  assert.equal((await call("queue_add", {}, true)).queueNumber, undefined);
  assert.equal((await call("schedule_wake_up", { when: "?", note: "CI" }, true)).wakeAt, undefined);
});
