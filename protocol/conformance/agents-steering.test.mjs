// A busy conversation hears native steers without interruption; other adapters wait for completion.
// The stand-ins gate a real tool completion or hold the current turn open. The Rust
// resident, its queue, and all its agent adapters run for real.
import assert from "node:assert/strict";
import test from "node:test";
import path from "node:path";
import { request, until, write } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, texts } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { scriptedCursor } from "./cursor.mjs";

const lead = "ses_steerLead";
const target = "ses_steerTarget";
const sendLetter = (fixture, text, delivery) => request(fixture.listener, "POST", "kuvo/agent-tools",
  { name: "send_message", session: lead, arguments: { to: target, text, ...(delivery ? { delivery } : {}) } }, headers);
const send = (fixture, id, words, delivery) => request(fixture.listener, "POST", `kuvo/sessions/${target}/send`, { id, words, delivery }, headers);
const seed = (fixture, seedOne) => {
  for (const id of [lead, target]) {
    const directory = path.join(fixture.home, "projects", id);
    write(path.join(directory, "notes.txt"), "");
    seedOne(id, { directory });
  }
};
/** The turn has them all and hasn't read them: they wait in the conversation, with nothing to press. */
const handedOver = async (fixture, count) => {
  const queue = await until(async () => {
    const queue = await request(fixture.listener, "GET", `kuvo/sessions/${target}/queue?items=1`, undefined, headers);
    return queue.json?.items?.length === count && queue.json.items.every(item => item.on === "engine" && item.actions && !item.actions.running.go) && queue;
  }, "The messages weren't in the turn");
  for (const item of queue.json.items) assert.deepEqual([item.shownIn, item.actions.running.menu], ["conversation", []], queue.text);
};
const acpWords = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });

for (const [name, provider] of Object.entries({ agy: providers.agy })) {
  async function fixture(t) {
    const acp = await scriptedAcp({ names: [name], grok: name === "grok", agy: name === "agy" });
    t.after(() => acp.close());
    seed(acp, (id, options) => acp.seed(id, provider, options));
    await acp.start();
    return acp;
  }
  const heard = (acp, text) => acp.sent("session/prompt").filter(message => JSON.stringify(message.params.prompt).includes(text));
  test(`${name}: Send Now waits for a natural prompt end when native steering is unavailable`, { timeout: 90000 }, async t => {
    const acp = await fixture(t);
    acp.script("First task", [acpWords("Working first"), { until: "first-done" }, acpWords("First finished")]);
    acp.script("Now letter", [acpWords("Heard the letter")]);
    await acp.prompt(target, "First task");
    await until(async () => texts(await acp.rows(target)).join("").includes("Working first"), "First turn didn't start");
    const answer = await sendLetter(acp, "Now letter");
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.delivery, "queued", answer.text);
    assert.equal(heard(acp, "Now letter").length, 0);
    assert.equal(acp.sent("session/cancel").length, 0);
    acp.go("first-done");
    await until(() => heard(acp, "Now letter").length === 1, () => "The letter never reached the agent: " + acp.log());
    assert.equal(acp.sent("session/cancel").length, 0);
    const rows = await acp.idles(target, 2);
    assert.ok(texts(rows).join("").includes("First finished"), "The first task was cut short");
    // The transcript's end row can precede the resident's turn-end admission.
    // Wait for the conversation's own running state before sending as idle.
    await until(async () => {
      const state = await request(acp.listener, "GET", `kuvo/sessions/${target}/location`, undefined, headers);
      assert.equal(state.status, 200, state.text);
      return state.json.running === false;
    }, "The conversation did not become idle");
    acp.script("Idle letter", [acpWords("Heard the idle letter")]);
    const idle = await sendLetter(acp, "Idle letter");
    assert.equal(idle.status, 200, idle.text);
    assert.equal(idle.json.delivery, "started a turn", idle.text);
    await until(() => heard(acp, "Idle letter").length === 1, "The idle letter did not begin a turn");
    assert.equal(acp.sent("session/cancel").length, 0);
    await acp.idles(target, 3);
  });
  test(`${name}: a next-step message waits through tool completion and the rest of the prompt`, { timeout: 90000 }, async t => {
    const acp = await fixture(t);
    acp.script("Second task", [
      acpWords("Working second"),
      { update: { sessionUpdate: "tool_call", toolCallId: "tool1", kind: "execute", title: "Run make", status: "in_progress", rawInput: { command: "make" } } },
      { until: "tool-ended" },
      { update: { sessionUpdate: "tool_call_update", toolCallId: "tool1", status: "completed", rawOutput: { stdout: "done", exit_code: 0 } } },
      acpWords("Continuing after tool"), { until: "turn-ended" }, acpWords("Task completed."),
    ]);
    acp.script("Next step message", [acpWords("Heard next step")]);
    await acp.prompt(target, "Second task");
    await until(async () => texts(await acp.rows(target)).join("").includes("Working second"), "Second turn didn't start");
    const next = name === "grok"
      ? await sendLetter(acp, "Next step message", "steer")
      : await send(acp, "msg_nextStep", "Next step message", "steer");
    assert.equal(next.status, 200, next.text);
    if (name === "grok") assert.equal(next.json.delivery, "queued", next.text);
    assert.equal(heard(acp, "Next step message").length, 0, "Sent before the step ended");
    assert.equal(acp.sent("session/cancel").length, 0);
    acp.go("tool-ended");
    await until(async () => texts(await acp.rows(target)).join("").includes("Continuing after tool"), "The tool did not complete naturally");
    assert.equal(heard(acp, "Next step message").length, 0);
    assert.equal(acp.sent("session/cancel").length, 0);
    acp.go("turn-ended");
    await until(() => heard(acp, "Next step message").length === 1, () => "The finished prompt did not take the message: " + acp.log(), 15000);
    assert.equal(acp.sent("session/cancel").length, 0);
    const rows = await acp.idles(target, 2);
    assert.ok(texts(rows).join("").includes("Task completed."));
  });
  test(`${name}: a letter explicitly queued for after the turn doesn't cancel it at a tool boundary`, { timeout: 90000 }, async t => {
    const acp = await fixture(t);
    acp.script("First task", [
      acpWords("Working"),
      { update: { sessionUpdate: "tool_call", toolCallId: "tool1", kind: "execute", title: "Run make", status: "in_progress", rawInput: { command: "make" } } },
      { until: "tool-ended" },
      { update: { sessionUpdate: "tool_call_update", toolCallId: "tool1", status: "completed", rawOutput: { stdout: "done", exit_code: 0 } } },
      acpWords("Still working"), { until: "turn-ended" }, acpWords("Done."),
    ]);
    acp.script("After turn message", [acpWords("Heard after turn")]);
    await acp.prompt(target, "First task");
    await until(async () => texts(await acp.rows(target)).join("").includes("Working"), "Turn didn't start");
    const queued = await sendLetter(acp, "After turn message", "queue");
    assert.equal(queued.status, 200, queued.text);
    assert.equal(queued.json.delivery, "queued", queued.text);
    acp.go("tool-ended");
    await until(async () => texts(await acp.rows(target)).join("").includes("Still working"), "Tool didn't finish");
    assert.equal(heard(acp, "After turn message").length, 0);
    assert.equal(acp.sent("session/cancel").length, 0);
    acp.go("turn-ended");
    await until(() => heard(acp, "After turn message").length === 1, "The queued letter didn't reach the next turn");
    await acp.idles(target, 2);
    assert.equal(acp.sent("session/cancel").length, 0);
  });
}

test("Grok: letters and messages for the next step reach the same running turn", { timeout: 90000 }, async t => {
  const acp = await scriptedAcp({ names: ["grok"], grok: true, agy: false });
  t.after(() => acp.close());
  seed(acp, (id, options) => acp.seed(id, providers.grok, options));
  acp.script("First task", [
    acpWords("Working"),
    { update: { sessionUpdate: "tool_call", toolCallId: "tool1", kind: "execute", title: "Run make", status: "in_progress", rawInput: { command: "make" } } },
    { until: "tool-ended" },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "tool1", status: "completed", rawOutput: { stdout: "done", exit_code: 0 } } },
    acpWords("Continuing after tool"), { until: "turn-ended" }, acpWords("Task completed."),
  ]);
  acp.script("Now letter", [acpWords("Heard now letter")]);
  acp.script("Next step message", [acpWords("Heard next step")]);
  await acp.start();
  await acp.prompt(target, "First task");
  await until(async () => texts(await acp.rows(target)).join("").includes("Working"), "Turn didn't start");
  const answer = await sendLetter(acp, "Now letter");
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.delivery, "steered", answer.text);
  const next = await send(acp, "msg_nextStep", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  const interjections = await until(() => {
    const sent = acp.sent("_x.ai/interject");
    return sent.length === 2 && sent;
  }, () => "Grok never got both interjections: " + JSON.stringify(acp.heard().slice(-8)));
  const promptSession = acp.sent("session/prompt")[0].params.sessionId;
  assert.ok(interjections.every(message => message.params.sessionId === promptSession));
  assert.ok(JSON.stringify(interjections[0].params).includes("Now letter"));
  assert.equal(interjections[1].params.interjectionId, "msg_nextStep");
  assert.match(interjections[1].params.text, /Next step message/);
  assert.ok(interjections[0].params.interjectionId && interjections[0].params.interjectionId !== "msg_nextStep");
  assert.equal(acp.sent("session/prompt").length, 1);
  assert.equal(acp.sent("session/cancel").length, 0);
  await handedOver(acp, 2);
  acp.go("tool-ended");
  // Taken into the running turn: both rows land before the turn ends, each with the ID it was sent as.
  const afterTool = await until(async () => {
    const rows = await acp.rows(target);
    const users = rows.filter(row => row.type === "user");
    return users.some(row => row.id === interjections[0].params.interjectionId && row.text?.includes("Now letter"))
      && users.some(row => row.id === "msg_nextStep" && row.text?.includes("Next step message")) && rows;
  }, () => "The steered messages never showed in the running conversation: " + JSON.stringify(acp.heard().slice(-8)), 8000);
  assert.equal(afterTool.filter(row => row.type === "idle").length, 0, "The turn ended before the steered messages arrived");
  const heard = await until(async () => {
    const rows = await acp.rows(target);
    const said = texts(rows).join("");
    return said.includes("Heard now letter") && said.includes("Heard next step") && said.includes("Continuing after tool") && rows;
  }, () => "Grok didn't hear both messages at its next step: " + JSON.stringify(acp.heard().slice(-8)), 10000);
  assert.equal(heard.filter(row => row.type === "idle").length, 0, "The turn ended before the steered messages were heard");
  assert.equal(acp.sent("session/cancel").length, 0);
  acp.go("turn-ended");
  const rows = await acp.idles(target, 1);
  assert.equal(rows.filter(row => row.type === "idle").length, 1);
  assert.ok(texts(rows).join("").includes("Task completed."));
  assert.equal(acp.sent("session/prompt").length, 1);
  assert.equal(acp.sent("session/cancel").length, 0);
});

test("Claude Code: letters and messages for the next step reach the same running turn", { timeout: 90000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  seed(claude, (id, options) => claude.seed(id, { ...options, model: "default" }));
  claude.script("First task", [
    ...streams("$UUID", [{ type: "text", text: "Working" }]),
    { wait: "user" }, { wait: "user" }, { until: "end" },
    result(["$UUID", "$UUID2", "$UUID3"]),
  ]);
  await claude.start();
  await claude.prompt(target, "First task");
  await until(async () => texts(await claude.rows(target)).join("").includes("Working"), "Turn didn't start");
  const answer = await sendLetter(claude, "Now letter");
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.delivery, "steered", answer.text);
  const next = await send(claude, "msg_nextStep", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  const heard = text => claude.heard().filter(row => row.type === "user" && JSON.stringify(row.message.content).includes(text));
  await until(() => heard("Now letter").length === 1 && heard("Next step message").length === 1, "Claude didn't receive both messages into its turn");
  assert.equal(heard("Now letter")[0].pid, heard("First task")[0].pid);
  assert.equal(heard("Next step message")[0].pid, heard("First task")[0].pid);
  assert.equal((await claude.rows(target)).filter(row => row.type === "idle").length, 0);
  // Taken into the turn, neither still waits in the queue over the composer (Work Queue #980).
  await handedOver(claude, 2);
  claude.go("end");
  await claude.idles(target);
});

test("Codex: letters and messages for the next step reach the same running turn", { timeout: 90000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  seed(codex, (id, options) => codex.seed(id, options));
  codex.script("First task", [
    ["item/completed", { item: { type: "agentMessage", id: "working", text: "Working" } }],
    { until: "end" },
  ]);
  await codex.start();
  await codex.prompt(target, "First task");
  await until(async () => texts(await codex.rows(target)).join("").includes("Working"), "Turn didn't start");
  const answer = await sendLetter(codex, "Now letter");
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.delivery, "steered", answer.text);
  const next = await send(codex, "msg_nextStep", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  const steers = await until(() => {
    const messages = codex.sent("turn/steer");
    return messages.length === 2 && messages;
  }, "Codex didn't receive both messages into its turn");
  assert.ok(JSON.stringify(steers[0]).includes("Now letter"));
  assert.ok(JSON.stringify(steers[1]).includes("Next step message"));
  assert.equal(steers[0].params.expectedTurnId, steers[1].params.expectedTurnId);
  assert.equal(codex.sent("turn/start").length, 1);
  codex.go("end");
  await codex.idles(target);
});

test("Codex: a confirmed native refusal waits without stopping the running turn", { timeout: 90000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  seed(codex, (id, options) => codex.seed(id, options));
  codex.script("First task", [
    ["item/completed", { item: { type: "agentMessage", id: "working", text: "Working" } }],
    { until: "end" },
  ]);
  codex.script("Now letter", [["item/completed", { item: { type: "agentMessage", id: "heard", text: "Heard the letter" } }]]);
  await codex.start();
  await codex.prompt(target, "First task");
  await until(async () => texts(await codex.rows(target)).join("").includes("Working"), "Turn didn't start");
  write(path.join(codex.root, "codex-refuses-steers"), "");
  const answer = await sendLetter(codex, "Now letter");
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.delivery, "queued", answer.text);
  await until(() => codex.sent("turn/steer").length === 1, "Codex never saw the steer");
  assert.equal(codex.sent("turn/start").length, 1);
  assert.equal(codex.sent("turn/interrupt").length, 0);
  codex.go("end");
  await until(() => codex.sent("turn/start").length === 2, "A refused steer never went at the natural end");
  assert.equal(codex.sent("turn/steer").length, 1);
  assert.equal(codex.sent("turn/interrupt").length, 0);
  assert.ok(JSON.stringify(codex.sent("turn/start")[1]).includes("Now letter"));
  await codex.idles(target, 2);
});

test("Antigravity: completing a hidden tool does not interrupt the prompt", { timeout: 90000 }, async t => {
  const acp = await scriptedAcp({ names: ["agy"], agy: true, grok: false });
  t.after(() => acp.close());
  seed(acp, (id, options) => acp.seed(id, providers.agy, options));
  acp.script("Hidden task", [
    acpWords("Working"),
    { update: { sessionUpdate: "tool_call", toolCallId: "hidden", kind: "other", title: "start_subagent", status: "in_progress", rawInput: { name: "start_subagent" } } },
    { until: "hidden-ended" },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "hidden", status: "completed" } },
    acpWords("Working after hidden tool"), { until: "hidden-turn-ended" },
  ]);
  await acp.start();
  await acp.prompt(target, "Hidden task");
  await until(async () => texts(await acp.rows(target)).join("").includes("Working"), "Turn didn't start");
  const next = await send(acp, "msg_hiddenStep", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  assert.equal(acp.sent("session/cancel").length, 0);
  acp.go("hidden-ended");
  await until(async () => texts(await acp.rows(target)).join("").includes("Working after hidden tool"), "The hidden tool never completed");
  assert.equal(acp.sent("session/prompt").length, 1);
  assert.equal(acp.sent("session/cancel").length, 0);
  acp.go("hidden-turn-ended");
  await until(() => acp.sent("session/prompt").some(message => JSON.stringify(message.params.prompt).includes("Next step message")),
    "The message did not reach the next prompt");
  assert.equal(acp.sent("session/cancel").length, 0);
  await acp.idles(target, 2);
});

test("Antigravity: a message sent while it waits on a subagent steers into the turn", { timeout: 90000 }, async t => {
  const acp = await scriptedAcp({ names: ["agy"], agy: true, grok: false });
  t.after(() => acp.close());
  seed(acp, (id, options) => acp.seed(id, providers.agy, options));
  const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
  const record = (native, steps) => write(path.join(brain, native, ".system_generated", "logs", "transcript.jsonl"), steps.map((step, index) => JSON.stringify({ step_index: index, status: "DONE", ...step })).join("\n") + "\n");
  acp.script("Wait for reviewer", [
    acpWords("Working"),
    { update: { sessionUpdate: "tool_call", toolCallId: "sub", kind: "other", title: "invoke_subagent", status: "in_progress", rawInput: { name: "invoke_subagent" } } },
    acpWords("Waiting for the reviewer."),
    { left: "reviewer-done" },
    acpWords("The reviewer found nothing."),
  ]);
  acp.script("Next step message", [acpWords("Heard next step")]);
  await acp.start();
  await acp.prompt(target, "Wait for reviewer");
  const native = await until(() => acp.sent("session/prompt").find(message => message.params.prompt.some(part => part.text?.includes("Wait for reviewer")))?.params.sessionId, "agy never had the prompt");
  await until(async () => texts(await acp.rows(target)).join("").includes("Waiting for the reviewer."), "It never said it waits");
  const at = new Date().toISOString();
  const child = "0b9e5c2e-1d2a-4f6b-9c3e-7a1b2c3d4e5f";
  const steps = [
    { type: "USER_INPUT", created_at: at, content: "Wait for reviewer" },
    { type: "PLANNER_RESPONSE", tool_calls: [{ name: "invoke_subagent", args: { Role: '"Reviewer"' } }] },
    { type: "GENERIC", content: `Created At: ${at}\nCreated the following subagent: {\n  "conversationId":  "${child}",\n  "role":  "Reviewer"\n}` },
    { type: "PLANNER_RESPONSE", content: "Waiting for the reviewer." },
  ];
  record(native, steps);
  const next = await send(acp, "msg_subagentSteer", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  await until(() => acp.sent("session/prompt").some(message => JSON.stringify(message.params.prompt).includes("Next step message")), () => "The message didn't reach agy: " + JSON.stringify(acp.heard().slice(-8)), 8000);
  await until(() => acp.heard().some(line => line.answeredEarly !== undefined), "agy wasn't asked mid-wait");
  const waiting = await until(async () => {
    const rows = await acp.rows(target);
    return texts(rows).join("").includes("Heard next step") && rows;
  }, "Its answer never showed.", 8000);
  assert.equal(waiting.filter(row => row.type === "idle").length, 0, "The turn ended before the steered message was answered");
  assert.ok(waiting.some(row => row.type === "user" && row.id === "msg_subagentSteer"), JSON.stringify(waiting.filter(row => row.type === "user")));
  assert.equal(acp.sent("session/prompt").length, 2);
  assert.equal(acp.sent("session/cancel").length, 0);
  const withSteer = [...steps,
    { type: "USER_INPUT", created_at: new Date().toISOString(), content: "Next step message" },
    { type: "PLANNER_RESPONSE", content: "Heard next step" },
  ];
  record(native, withSteer);
  acp.go("reviewer-done");
  record(native, [...withSteer,
    { type: "SYSTEM_MESSAGE", content: `[Message] sender=${child} priority=MESSAGE_PRIORITY_HIGH content=Nothing found.` },
    { type: "PLANNER_RESPONSE", content: "The reviewer found nothing." },
  ]);
  const rows = await acp.idles(target, 1);
  assert.equal(rows.filter(row => row.type === "idle").length, 1, JSON.stringify(rows.slice(-4)));
  assert.match(texts(rows).join(""), /Waiting for the reviewer\..*Heard next step.*The reviewer found nothing\./s);
  assert.equal(acp.sent("session/prompt").length, 2);
  assert.equal(acp.sent("session/cancel").length, 0);
});

test("Antigravity: closing a failed turn isn't a next-step boundary", { timeout: 90000 }, async t => {
  const acp = await scriptedAcp({ names: ["agy"], agy: true, grok: false });
  t.after(() => acp.close());
  seed(acp, (id, options) => acp.seed(id, providers.agy, options));
  acp.script("Failing task", [
    acpWords("Working"),
    { until: "fail" },
    { error: { code: -32000, message: "Fixture turn failed." } },
  ]);
  await acp.start();
  await acp.prompt(target, "Failing task");
  await until(async () => texts(await acp.rows(target)).join("").includes("Working"), "Turn didn't start");
  const next = await send(acp, "msg_failedStep", "Next step message", "steer");
  assert.equal(next.status, 200, next.text);
  acp.go("fail");
  const rows = await acp.idles(target);
  assert.equal(rows.filter(row => row.type === "idle").at(-1).outcome, "failed");
  let queue;
  await until(async () => {
    queue = await request(acp.listener, "GET", `kuvo/sessions/${target}/queue?items=1`, undefined, headers);
    assert.equal(queue.status, 200, queue.text);
    return queue.json.paused === true && queue.json.items?.filter(item => item.id === "msg_failedStep").length === 1;
  }, () => "The failed turn did not hold the message: " + queue?.text);
  assert.equal(acp.sent("session/prompt").length, 1);
  assert.equal(acp.sent("session/cancel").length, 0);
});

test("Cursor: messages for Send Now, next-step and after-turn do not cut off a running tool or turn", { timeout: 90000 }, async (t) => {
  const cur = await scriptedCursor({ signedIn: true });
  t.after(() => cur.close());
  seed(cur, (id, options) => cur.seed(id, options));
  await cur.start();

  // 1. Send Now on a local Cursor run steers into the running turn (Run.steer).
  cur.script("Cursor first", { steps: [{ type: "text-delta", text: "Working first" }, { until: "cursor-first-ended" }, { type: "text-delta", text: "Finished first." }] });
  cur.script("Cursor now letter", { steps: [{ type: "text-delta", text: "Heard now letter" }] });
  await cur.prompt(target, "Cursor first");
  await until(async () => texts(await cur.rows(target)).join("").includes("Working first"), "Cursor first turn didn't start");
  const nowAns = await sendLetter(cur, "Cursor now letter");
  assert.equal(nowAns.status, 200, nowAns.text);
  assert.equal(nowAns.json.delivery, "steered", nowAns.text);
  const firstSteer = await until(() => {
    const sent = cur.steers();
    return sent.length === 1 && sent[0];
  }, () => "Now letter didn't reach the running Cursor turn: " + cur.log());
  assert.ok(firstSteer.text.includes("Cursor now letter"));
  assert.equal(firstSteer.agentId, cur.sent().at(-1).agentId, "Steered into another Cursor agent");
  assert.equal(cur.sent().filter(e => e.text.includes("Cursor now letter")).length, 0, "Steered message started a turn of its own");
  assert.equal(cur.cancels().length, 0);
  const nowRows = await until(async () => {
    const rows = await cur.rows(target);
    return texts(rows).join("").includes("Heard now letter")
      && rows.some(row => row.type === "user" && row.text?.includes("Cursor now letter")) && rows;
  }, "Cursor didn't hear the now letter before the turn ended", 8000);
  assert.equal(nowRows.filter(row => row.type === "idle").length, 0, "The turn ended before the now letter arrived");
  cur.go("cursor-first-ended");
  const firstRows = await cur.idles(target, 1);
  assert.ok(texts(firstRows).join("").includes("Finished first."));
  assert.ok(texts(firstRows).join("").indexOf("Heard now letter") < texts(firstRows).join("").indexOf("Finished first."));
  assert.equal(cur.cancels().length, 0);

  // 2. Explicit next-step on local Cursor steers mid-turn too, without cutting off the tool.
  cur.script("Cursor second", {
    steps: [
      { type: "text-delta", text: "Working second" },
      { type: "tool-call-started", callId: "ct1", toolCall: { type: "shell", args: { command: "make" } } },
      { until: "cursor-tool-ended" },
      { type: "tool-call-completed", callId: "ct1", toolCall: { type: "shell", args: { command: "make" }, result: { status: "success", value: { exitCode: 0, stdout: "done" } } } },
      { type: "text-delta", text: "Still working second" },
      { until: "cursor-second-ended" },
      { type: "text-delta", text: "Finished second." },
    ],
  });
  cur.script("Cursor next step", { steps: [{ type: "text-delta", text: "Heard next step" }] });
  await cur.prompt(target, "Cursor second");
  await until(async () => texts(await cur.rows(target)).join("").includes("Working second"), "Cursor second turn didn't start");
  const toolAgent = cur.sent().at(-1).agentId;
  const next = await send(cur, "msg_cursorNextStep", "Cursor next step", "steer");
  assert.equal(next.status, 200, next.text);
  const secondSteer = await until(() => {
    const sent = cur.steers();
    return sent.length === 2 && sent[1];
  }, () => "Next-step didn't reach the running Cursor turn: " + cur.log(), 8000);
  assert.ok(secondSteer.text.includes("Cursor next step"));
  assert.equal(secondSteer.agentId, toolAgent, "Steered into another Cursor agent");
  assert.equal(cur.sent().filter(e => e.text.includes("Cursor next step")).length, 0, "Steered message started a turn of its own");
  assert.equal(cur.cancels().length, 0);
  const nextRows = await until(async () => {
    const rows = await cur.rows(target);
    return texts(rows).join("").includes("Heard next step")
      && rows.some(row => row.type === "user" && row.id === "msg_cursorNextStep") && rows;
  }, "Cursor didn't hear the next-step message before the turn ended", 8000);
  assert.equal(nextRows.filter(row => row.type === "idle").length, 1, "The turn ended before the next-step message arrived");
  cur.go("cursor-tool-ended");
  await until(async () => texts(await cur.rows(target)).join("").includes("Still working second"), "The tool never completed");
  assert.equal(cur.cancels().length, 0);
  cur.go("cursor-second-ended");
  const secondRows = await cur.idles(target, 2);
  assert.ok(texts(secondRows).join("").includes("Finished second."));
  assert.ok(texts(secondRows).join("").indexOf("Heard next step") < texts(secondRows).join("").indexOf("Finished second."));
  assert.equal(cur.cancels().length, 0);

  // 3. Explicit after-turn (delivery: "queue") does NOT cancel at tool boundary and waits for turn end.
  cur.script("Cursor third", {
    steps: [
      { type: "text-delta", text: "Working third" },
      { type: "tool-call-started", callId: "ct2", toolCall: { type: "shell", args: { command: "make" } } },
      { until: "cursor-tool2-ended" },
      { type: "tool-call-completed", callId: "ct2", toolCall: { type: "shell", args: { command: "make" }, result: { status: "success", value: { exitCode: 0, stdout: "done" } } } },
      { type: "text-delta", text: "Still going" },
      { until: "cursor-turn3-ended" },
      { type: "text-delta", text: "Finished third." },
    ],
  });
  cur.script("Cursor after turn", { steps: [{ type: "text-delta", text: "Heard after turn" }] });
  await cur.prompt(target, "Cursor third");
  await until(async () => texts(await cur.rows(target)).join("").includes("Working third"), "Cursor third turn didn't start");
  const queued = await sendLetter(cur, "Cursor after turn", "queue");
  assert.equal(queued.status, 200, queued.text);
  assert.equal(queued.json.delivery, "queued", queued.text);
  cur.go("cursor-tool2-ended");
  await until(async () => texts(await cur.rows(target)).join("").includes("Still going"), "Third turn tool didn't finish");
  assert.equal(cur.sent().filter((e) => e.text.includes("Cursor after turn")).length, 0);
  assert.equal(cur.cancels().length, 0);
  cur.go("cursor-turn3-ended");
  await until(() => cur.sent().some((e) => e.text.includes("Cursor after turn")), "Queued letter didn't reach next Cursor turn");
  await cur.idles(target, 4);
  assert.equal(cur.cancels().length, 0);
});
