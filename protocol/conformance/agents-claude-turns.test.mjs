// Claude Code's turns through each resident, on a scripted stand-in (claude.test.ts: "Claude Code's
// context and usage", "Claude Code's reply", "summarizing on its own, as the conversation fills up").
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import { after, before, describe, test } from "node:test";
import {
  answerSessionAsk, askFirst, assertCommandCard, assertMatch, canUse, headers, sessionAsks, hook, idles, result, scriptedClaude, steps, streams, texts,
  stopFixtureHolders, toolCalls, toolResult,
} from "./claude.mjs";
import { openLine, request, toldHeader, until, write, yourInstructions } from "./adapter.mjs";


for (const mode of ["edit", "undo", "crash"]) {
  test(`Claude Code: ${mode === "crash" ? "Interrupted fork" : mode === "edit" ? "Edit and resend" : "Undo then send"} keeps the native context before the cut`, {
    timeout: 90000,
  }, async t => {
    const claude = await scriptedClaude({ nativeHistory: true });
    t.after(() => claude.close());
    if (process.platform === "win32") {
      const git = execFileSync("where.exe", ["git"], { encoding: "utf8" }).trim().split(/\r?\n/)[0];
      claude.env.PATH += path.delimiter + path.dirname(git);
    }
    const id = "ses_claude_native_cut";
    const directory = path.join(claude.home, "projects", id);
    fs.mkdirSync(directory, { recursive: true });
    execFileSync("git", ["-C", directory, "init", "-q"], { env: claude.env });
    write(path.join(directory, "kept.txt"), "before\n");
    claude.seed(id, { directory, model: "default" });
    for (const text of ["Continue", "Replacement", "Earlier", "At the cut", "Later"]) {
      claude.script(text, [...streams("$UUID", [{ type: "text", text: "Answered " + text }]), result(["$UUID"])]);
    }
    await claude.start();
    const send = async (message, text, count) => {
      await claude.prompt(id, text, { id: message });
      await claude.idles(id, count);
      await until(() => {
        try {
          return Array.isArray(JSON.parse(fs.readFileSync(path.join(claude.home, "agents", "sessions", id, "agent.json"), "utf8")).snapshots[message].files);
        } catch { return false; }
      }, "The turn's snapshot was not ready.");
    };
    await send("msg_earlier", "Earlier", 1);
    await send("msg_cut", "At the cut", 2);
    await send("msg_later", "Later", 3);
    const heard = claude.heard().filter(row => row.beforePrompt);
    const prior = heard[1].context;
    const ask = (suffix, body) => request(claude.listener, "POST", claude.route(id) + suffix, body, headers, 45000);
    if (mode === "crash") claude.stopsAsItStarts("", {until: "hold-fork-before-init"});
    if (mode !== "undo") {
      const answer = await ask("/edit-resend", { messageID: "msg_cut", id: "msg_replacement", text: "Replacement" });
      assert.equal(answer.status, 200, answer.text);
    } else {
      const answer = await ask("/revert/stage", { messageID: "msg_cut" });
      assert.equal(answer.status, 200, answer.text);
      await claude.prompt(id, "Replacement", { id: "msg_replacement" });
    }
    if (mode === "crash") {
      const attempted = await until(() => !fs.existsSync(path.join(claude.env.HOME, "claude-start.json")) && claude.heard().find(row => row.resumeAt), "Claude never tried to open the fork");
      await claude.crash();
      await stopFixtureHolders(claude.home);
      await claude.start();
      await claude.prompt(id, "Continue", {id: "msg_continue"});
      await until(() => claude.heard().filter(row => row.beforePrompt).length >= 4, () => claude.log(), 30000);
      const first = claude.heard().filter(row => row.beforePrompt)[3];
      const retried = claude.heard().find(row => row.pid === first.pid && row.resumeAt);
      assert.equal(retried?.resumed, heard[0].native);
      assert.equal(retried?.resumeAt, attempted.resumeAt);
      assert.notEqual(retried.native, attempted.native, "The uninitialized fork was discarded");
      assert.deepEqual(first.context.map(row => row.message), prior.map(row => row.message));
      assert.doesNotMatch(JSON.stringify(first.context), /At the cut|Later/);
      return;
    }
    await until(async () => {
      const rows = await claude.rows(id);
      return rows.at(-1)?.type === "idle" && rows.filter(row => row.type === "idle").length === 2 && rows.some(row => row.id === "msg_replacement");
    }, () => claude.log(), 30000);
    const replacement = claude.heard().filter(row => row.beforePrompt).at(-1);
    const fork = claude.heard().find(row => row.pid === replacement.pid && row.resumeAt);
    assert.equal(fork?.resumed, heard[0].native, "The existing session was not resumed");
    assert.equal(fork?.resumeAt, prior.at(-1).uuid, "The resumed session ended at the wrong message");
    assert.notEqual(replacement.native, heard[0].native, "The old session should be left intact");
    assert.deepEqual(replacement.context.map(row => row.message), prior.map(row => row.message));
    const context = JSON.stringify(replacement.context);
    assert.match(context, /native-only:Earlier/);
    assert.doesNotMatch(context, /At the cut|Later/);
    const rows = await claude.rows(id);
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_earlier", "msg_replacement"]);
    assert.ok(texts(rows).includes("Answered Replacement"));

    // After closing the new session's holder and starting again, the new fork is the
    // one resumed. Neither discarded prompt can reappear in its native context.
    await claude.stop();
    await stopFixtureHolders(claude.home);
    await claude.start();
    await claude.prompt(id, "Continue", { id: "msg_continue" });
    await claude.idles(id, 3);
    const next = claude.heard().filter(row => row.beforePrompt).at(-1);
    assert.equal(next.native, replacement.native);
    assert.notEqual(next.pid, replacement.pid, "The fork must survive closing the holder");
    assert.match(JSON.stringify(next.context), /native-only:Replacement/);
    assert.doesNotMatch(JSON.stringify(next.context), /At the cut|Later/);
  });
}

// A bot's folder and a chat's aren't Git repositories, so no files are kept there: Edit takes the
// conversation (and Claude Code's own) back to the message, and the files stay as they are.
for (const place of ["bot", "chat"]) {
  test(`Claude Code: Edit in a ${place}'s conversation goes back to the message, its files staying as they are`, { timeout: 90000 }, async t => {
    const claude = await scriptedClaude({ nativeHistory: true });
    t.after(() => claude.close());
    const id = `ses_claude_${place}_edit`;
    const directory = place === "bot" ? path.join(claude.home, "bots", "bot_mira") : path.join(claude.home, "chats", id);
    write(path.join(directory, "notes.txt"), "before\n");
    if (place === "bot") write(path.join(directory, "session"), id);
    claude.seed(id, { directory, model: "default", ...(place === "bot" && { metadata: { kuvo: { bot: "bot_mira" } } }) });
    for (const text of ["Replacement", "Earlier", "At the cut", "Later"]) {
      claude.script(text, [...streams("$UUID", [{ type: "text", text: "Answered " + text }]), result(["$UUID"])]);
    }
    await claude.start();
    let count = 0;
    for (const [message, text] of [["msg_earlier", "Earlier"], ["msg_cut", "At the cut"], ["msg_later", "Later"]]) {
      await claude.prompt(id, text, { id: message });
      await claude.idles(id, ++count);
      // (What the agent did, as the turn went.)
      if (message === "msg_cut") write(path.join(directory, "notes.txt"), "after\n");
    }
    const heard = claude.heard().filter(row => row.beforePrompt);
    const prior = heard[1].context;
    const users = rows => rows.filter(row => row.type === "user");
    assert.deepEqual(users(await claude.rows(id)).map(row => [row.id, row.canEdit]), [["msg_earlier", true], ["msg_cut", true], ["msg_later", true]]);
    const answer = await request(claude.listener, "POST", claude.route(id) + "/edit-resend", { messageID: "msg_cut", id: "msg_replacement", text: "Replacement" }, headers, 45000);
    assert.equal(answer.status, 200, answer.text);
    await until(async () => {
      const rows = await claude.rows(id);
      return rows.at(-1)?.type === "idle" && idles(rows).length === 2 && rows.some(row => row.id === "msg_replacement");
    }, () => claude.log(), 30000);
    const replacement = claude.heard().filter(row => row.beforePrompt).at(-1);
    const fork = claude.heard().find(row => row.pid === replacement.pid && row.resumeAt);
    assert.equal(fork?.resumed, heard[0].native, "Claude Code's own conversation was not taken back");
    assert.equal(fork?.resumeAt, prior.at(-1).uuid, "Claude Code was taken back to the wrong message");
    assert.deepEqual(replacement.context.map(row => row.message), prior.map(row => row.message));
    assert.match(JSON.stringify(replacement.context), /native-only:Earlier/);
    assert.doesNotMatch(JSON.stringify(replacement.context), /At the cut|Later/);
    const rows = await claude.rows(id);
    assert.deepEqual(users(rows).map(row => row.id), ["msg_earlier", "msg_replacement"]);
    assert.ok(texts(rows).includes("Answered Replacement"));
    assert.equal(fs.readFileSync(path.join(directory, "notes.txt"), "utf8"), "after\n", "the files stay as they are");
    assert.equal(fs.existsSync(path.join(directory, ".git")), false);
  });
}

/**
 * One resident for a describe's cases, with sessions seeded before it starts: plain ones, and
 * Ask First ones.
 */
function resident(fixture = {}) {
  const pool = { plain: [], ask: [], slot: [] };
  const box = {};
  before(async () => {
    box.claude = await scriptedClaude(fixture);
    for (const [kind, permissions] of [["plain", undefined], ["ask", askFirst]]) {
      for (let index = 1; index <= 12; index++) {
        const id = `ses_claude_${kind}_${String(index).padStart(3, "0")}`;
        const folder = path.join(box.claude.home, "projects", id);
        fs.mkdirSync(folder, { recursive: true });
        box.claude.seed(id, { directory: folder, model: "default", permissions });
        pool[kind].push({ id, folder });
      }
    }
    // Ones Claude Code has a conversation for in its slot, but that haven't been handed to it.
    for (let index = 1; index <= 2; index++) {
      const id = `ses_claude_slot_${String(index).padStart(3, "0")}`;
      const folder = path.join(box.claude.home, "projects", id);
      fs.mkdirSync(folder, { recursive: true });
      box.claude.seed(id, { directory: folder, model: "default" });
      write(path.join(box.claude.home, "agents/sessions", id, "agent.json"), JSON.stringify({
        threads: { "claude-code": { state: { claudeSession: `6f1c2a4e-8b3d-4c5a-9e7f-0a1b2c3d4e5${index}`, claudeStarted: true } } },
      }));
      pool.slot.push({ id, folder });
    }
    await box.claude.start();
  });
  after(async () => box.claude?.close());
  const kind = ({ ask = false, slot = false }) => slot ? "slot" : ask ? "ask" : "plain";
  box.peek = (options = {}) => pool[kind(options)][0];
  box.next = (options = {}) => {
    const session = pool[kind(options)].shift();
    assert.ok(session, "Seed more sessions.");
    return session;
  };
  /** A session's first message, playing `steps`. */
  box.begin = async (steps, options, session = box.next(options)) => {
    const text = `go ${session.id}`;
    box.claude.script(text, steps);
    await box.claude.prompt(session.id, text);
    return session;
  };
  return box;
}

/** A user message the stand-in read, for a session's prompt that starts `text`. */
const heardUser = (claude, text) => claude.heard().filter(line => line.type === "user"
  && line.message.content.some(part => part.type === "text" && part.text.startsWith(text)));

describe("Claude Code's context and usage", () => {
  const box = resident();

  test("how full its context is, as its last request was: what the context ring counts", async () => {
    const session = box.next();
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Read", input: { file_path: path.join(session.folder, "a.ts") } }], { input: 3_000, read: 40_000, write: 1_000, output: 120 }),
      toolResult("toolu_1", "const a = 1"),
      ...streams("$UUID", [{ type: "text", text: "It sets a to 1." }], { input: 200, read: 44_000, write: 300, output: 400 }),
      result(["$UUID"]),
    ], {}, session);
    const rows = await box.claude.idles(id);
    assert.deepEqual(steps(rows).at(-1).tokens, { input: 200, output: 400, reasoning: 0, cache: { read: 44_000, write: 300 } });
  });

  test("on a plan, a turn costs nothing here: the plan pays", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "text", text: "Hi." }]),
      result(["$UUID"], "success", { total_cost_usd: 0.12 }),
    ]);
    await box.claude.idles(id);
    assert.equal((await until(() => box.claude.saved(id).outcome && box.claude.saved(id), "Never saved.")).cost ?? 0, 0);
  });
});

describe("Claude Code's usage with an API key", () => {
  const box = resident({ authMethod: "console_api_key" });

  test("a turn's usage: each request's tokens, and with an API key, what Claude Code says it cost since the turn before", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "ls" } }], { input: 3_000, read: 40_000, write: 1_000, output: 120 }),
      toolResult("toolu_1", "a.ts"),
      ...streams("$UUID", [{ type: "text", text: "One file." }], { input: 200, read: 44_000, write: 300, output: 400 }),
      result(["$UUID"], "success", { total_cost_usd: 0.12 }),
    ]);
    const rows = await box.claude.idles(id);
    // What the reply's footer counts.
    assert.equal(steps(rows).reduce((sum, step) => sum + (step.tokens?.output ?? 0), 0), 520);
    const saved = await until(() => box.claude.saved(id).outcome && box.claude.saved(id), "Never saved.");
    assert.deepEqual(saved.tokens, { input: 3_200, output: 520, reasoning: 0, cache: { read: 84_000, write: 1_300 } });
    assert.ok(Math.abs(saved.cost - 0.12) < 1e-9, String(saved.cost));
    box.claude.script("and now?", [
      ...streams("$UUID", [{ type: "text", text: "Still one." }], { input: 100, read: 45_000, write: 0, output: 50 }),
      result(["$UUID"], "success", { total_cost_usd: 0.2 }),
    ]);
    await box.claude.prompt(id, "and now?");
    await box.claude.idles(id, 2);
    const again = await until(() => box.claude.saved(id).cost > 0.15 && box.claude.saved(id), () => JSON.stringify(box.claude.saved(id)));
    assert.ok(Math.abs(again.cost - 0.2) < 1e-9, String(again.cost));
  });
});

describe("Claude Code's reply", () => {
  const box = resident();

  test("in steps: its words, a command that failed, the edit it made with what changed, the command passing, then its answer", async () => {
    const session = box.next();
    const file = path.join(session.folder, "a.ts");
    fs.writeFileSync(file, "const a = 1\n");
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "text", text: "Running the tests." }, { type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "npm test" } }]),
      toolResult("toolu_1", "1 failed", { error: true }),
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_2", name: "Edit", input: { file_path: file, old_string: "const a = 1", new_string: "const a = 2" } }]),
      toolResult("toolu_2", "The file has been updated.", { structured: { filePath: file, structuredPatch: [{ oldStart: 1, oldLines: 1, newStart: 1, newLines: 1, lines: ["-const a = 1", "+const a = 2"] }] } }),
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_3", name: "Bash", input: { command: "npm test" } }]),
      toolResult("toolu_3", "3 passed", { structured: { stdout: "3 passed", stderr: "", interrupted: false } }),
      ...streams("$UUID", [{ type: "text", text: "Fixed: a is 2 now." }]),
      result(["$UUID"]),
    ], {}, session);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    const [one, two, three, four] = steps(rows);
    assertMatch(one.content, [
      { type: "text", text: "Running the tests." },
      { type: "tool", name: "shell", state: { status: "error", input: { command: "npm test" }, error: { message: "1 failed" } } },
    ]);
    assertMatch(two.content, [{ type: "tool", name: "edit", state: { status: "completed", input: { path: file }, metadata: { files: [{ file, additions: 1, deletions: 1 }] } } }]);
    assertMatch(three.content, [{ type: "tool", name: "shell", state: { status: "completed", content: [{ type: "text", text: "3 passed" }] } }]);
    assertMatch(four.content, [{ type: "text", text: "Fixed: a is 2 now." }]);
    assert.equal(steps(rows).length, 4);
  });

  // #5250, #5166: what it writes is its reply wherever it falls in the turn, only its thinking is
  // thinking, and thinking is over (time.completed) once something follows it, not at the turn's end.
  test("its words before its last tool calls and after them are both its reply; its thinking ends as the next thing starts", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [
        { type: "thinking", thinking: "Weighing the price feed." },
        { type: "text", text: "Only the price feed needs attention." },
        { type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "ls" } },
      ]),
      { until: "reply-go" },
      toolResult("toolu_1", "a.ts"),
      ...streams("$UUID", [{ type: "thinking", thinking: "Now the wake-up." }, { type: "tool_use", id: "toolu_2", name: "Bash", input: { command: "date" } }]),
      toolResult("toolu_2", "Monday"),
      ...streams("$UUID", [{ type: "text", text: "The weekly check moved to Monday." }]),
      result(["$UUID"]),
    ]);
    const thinking = rows => steps(rows).flatMap(row => row.content.filter(part => part.type === "reasoning"));
    // Mid-turn, a command running after it: the thinking before it is done.
    let seen = [];
    const under = await until(async () => {
      seen = await box.claude.rows(id);
      return toolCalls(seen)[0]?.state.status === "running" && seen;
    }, () => `The first command never ran: ${JSON.stringify(steps(seen))}`, 20000);
    assertMatch(thinking(under), [{ text: "Weighing the price feed." }]);
    assert.ok(thinking(under)[0].time?.completed, JSON.stringify(thinking(under)));
    box.claude.go("reply-go");
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    assert.deepEqual(texts(rows), ["Only the price feed needs attention.", "The weekly check moved to Monday."]);
    assert.deepEqual(thinking(rows).map(part => part.text), ["Weighing the price feed.", "Now the wake-up."]);
    // A finished turn has no thinking under way.
    for (const part of thinking(rows)) assert.ok(part.time?.completed, JSON.stringify(part));
  });

  test("thinking saved open in a step that ended reads done", async () => {
    const session = box.next();
    const saved = [
      { type: "user", id: "msg_saved_open_user", text: "What about the price feed?", time: { created: 1 } },
      { type: "assistant", id: "msg_saved_open", agent: "build", model: { providerID: "claude-code", id: "opus" }, time: { created: 2, completed: 9 },
        finish: "tool-calls", content: [
          { type: "reasoning", text: "Weighing it.", time: { created: 3, streamed: 4 } },
          { type: "text", text: "It needs attention.", time: { created: 5, streamed: 6 } },
        ] },
    ];
    write(path.join(box.claude.home, "agents/sessions", session.id, "messages.json"), JSON.stringify(saved));
    const rows = await box.claude.rows(session.id);
    const [ended] = steps(rows);
    assertMatch(ended.content[0], { type: "reasoning", text: "Weighing it.", time: { created: 3, streamed: 4, completed: 9 } });
    assert.equal(ended.content[1].time.completed, undefined, "words have no end of their own");
  });

  test("Stop mid-turn: it ends stopped, the command still running shows stopped, what it said stays, and the same Claude Code takes your next message", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "text", text: "Building it." }, { type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "npm run build" } }]),
      { wait: "interrupt" },
      result(["$UUID"], "error_during_execution"),
    ]);
    await until(async () => toolCalls(await box.claude.rows(id))[0]?.state.status === "running", "The command never ran.");
    await box.claude.interrupt(id);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    assert.equal(box.claude.heard().filter(line => line.type === "control_request" && line.request?.subtype === "interrupt").length, 1);
    assertMatch(toolCalls(rows)[0].state, { status: "error", error: { type: "aborted" } });
    assert.ok(texts(rows).includes("Building it."), JSON.stringify(rows));
    await box.claude.prompt(id, "try again");
    await box.claude.idles(id, 2);
    // The same Claude Code takes it.
    assert.equal(heardUser(box.claude, "try again")[0].pid, heardUser(box.claude, `go ${id}`)[0].pid);
  });

  test("Stop while it asks: the card goes, Claude Code is told no, and the turn ends stopped", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "rm -rf build" } }]),
      canUse("ask-stop", "Bash", { command: "rm -rf build" }, "toolu_1"),
      { wait: "interrupt" },
      result(["$UUID"], "error_during_execution"),
    ], { ask: true });
    await until(async () => (await box.claude.permissions(id)).length === 1, "The card never showed.");
    await box.claude.interrupt(id);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    const answer = await until(() => box.claude.heard().find(line => line.type === "control_response" && line.response?.request_id === "ask-stop"), "Claude Code was never told.");
    assertMatch(answer.response.response, { behavior: "deny" });
    assert.deepEqual(await box.claude.permissions(id), []);
  });
});

describe("Claude Code's subagents", () => {
  const box = resident();

  test("a foreground Agent call is turned into a background subagent, so a message sent meanwhile is answered before it ends", { timeout: 90000 }, async () => {
    const { id } = box.next();
    const input = { description: "Review the diff", prompt: "Check the change", subagent_type: "general-purpose" };
    const hookGate = `agent-hook-${id}`;
    const endGate = `agent-end-${id}`;
    box.claude.script(`go ${id}`, [
      hook("h-agent", "Agent", input, "toolu_agent"),
      { until: hookGate },
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_agent", name: "Agent", input: { ...input, run_in_background: true } }]),
      { type: "system", subtype: "task_started", task_id: "bg-agent", task_type: "local_agent", description: "Review the diff", tool_use_id: "toolu_agent", is_backgrounded: true, session_id: "$SESSION" },
      ...streams("$UUID", [{ type: "text", text: "The reviewer is working while I go on." }]),
      { wait: "user" },
      ...streams("$UUID2", [{ type: "text", text: "Answered while the reviewer is still running." }]),
      { until: endGate },
      { type: "system", subtype: "task_notification", task_id: "bg-agent", tool_use_id: "toolu_agent", status: "completed", summary: "Review done", session_id: "$SESSION" },
      result(["$UUID", "$UUID2"]),
    ]);
    await box.claude.prompt(id, `go ${id}`);
    const answer = await until(() => box.claude.heard().find(line => line.type === "control_response"
      && line.response?.request_id === "h-agent")?.response?.response,
      "The box never answered its pre-tool-use hook for the Agent call.");
    assert.deepEqual(answer.hookSpecificOutput, {
      hookEventName: "PreToolUse",
      updatedInput: { ...input, run_in_background: true },
    });
    box.claude.go(hookGate);
    await until(async () => texts(await box.claude.rows(id)).includes("The reviewer is working while I go on."),
      "Claude Code did not keep taking steps after starting the subagent.");
    const running = toolCalls(await box.claude.rows(id)).find(tool => tool.name === "subagent");
    assert.ok(running, JSON.stringify(toolCalls(await box.claude.rows(id))));
    assert.equal(running.state?.status, "running");
    const sent = await request(box.claude.listener, "POST", `kuvo/sessions/${id}/send`,
      { id: "msg_whileAgentRuns", words: "What is it doing?", delivery: "steer" }, headers);
    assert.equal(sent.status, 200, sent.text);
    await until(async () => texts(await box.claude.rows(id)).includes("Answered while the reviewer is still running."),
      async () => ["The message was not answered before the subagent ended.", JSON.stringify(texts(await box.claude.rows(id))), box.claude.log()].join("\n"));
    // The subagent hasn't finished: its end gate is still closed.
    assert.ok(!box.claude.heard().some(line => line.type === "system" && line.subtype === "task_notification"), "The subagent ended too early.");
    box.claude.go(endGate);
    await box.claude.idles(id);
  });
});

describe("Kuvo Code's tools for Claude Code", () => {
  const box = resident();

  test("before your message reaches it, Claude Code is told Kuvo Code's tools over its pipe, never on its command line, and they answer", async () => {
    const { id } = await box.begin([...streams("$UUID", [{ type: "text", text: "Hi." }]), result(["$UUID"])]);
    await box.claude.idles(id);
    const heard = box.claude.heard();
    const asked = heard.findIndex(line => line.type === "user"
      && line.message?.content?.some?.(part => part.type === "text" && part.text.startsWith(`go ${id}`)));
    assert.ok(asked >= 0, "Your message never reached Claude Code.");
    const { pid } = heard[asked];
    const told = heard.slice(0, asked)
      .filter(line => line.pid === pid && line.type === "control_request" && line.request?.subtype === "mcp_set_servers");
    const asks = heard.filter(line => line.pid === pid && line.type === "control_request").map(line => line.request.subtype);
    assert.equal(told.length, 1, `Its requests: ${asks.join(", ")}`);
    const tools = told[0].request.servers["kuvo"];
    assert.ok(tools, `Its servers: ${Object.keys(told[0].request.servers).join(", ")}`);
    // (Its key stays off the command line, where any process could read it.)
    const started = heard.find(line => line.pid === pid && line.argv);
    assert.ok(!started.argv.includes("--mcp-config"), started.argv.join(" "));
    // What Claude Code reaches with it: the relay, listing Kuvo Code's tools for that key.
    const [url, key] = tools.type === "http"
      ? [tools.url, tools.headers?.Authorization]
      : [tools.env?.KUVO_TOOL_RELAY, tools.env?.KUVO_TOOL_RELAY_KEY];
    assert.ok(url && key, JSON.stringify({ ...tools, env: Object.keys(tools.env ?? {}), headers: Object.keys(tools.headers ?? {}) }));
    const call = async (body, session) => {
      const answer = await fetch(url, { method: "POST", body: JSON.stringify(body), headers: {
        "Content-Type": "application/json", Accept: "application/json, text/event-stream", Authorization: key,
        ...(session ? { "Mcp-Session-Id": session } : {}),
      } });
      const text = await answer.text();
      assert.equal(answer.status, 200, text);
      const json = JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data:")).slice(5));
      return { json, session: answer.headers.get("mcp-session-id") ?? session };
    };
    const opened = await call({ jsonrpc: "2.0", id: 1, method: "initialize",
      params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "conformance", version: "1" } } });
    const listed = await call({ jsonrpc: "2.0", id: 2, method: "tools/list" }, opened.session);
    const names = (listed.json.result?.tools ?? []).map(tool => tool.name);
    assert.ok(names.includes("find_tools") && names.includes("queue_show"), JSON.stringify(listed.json).slice(0, 400));
    assert.doesNotMatch(JSON.stringify(listed.json.result.tools), /sandbox/i);
  });
});

// A released box's launcher exports the engine's tools setting (`kuvo-link.js engine-config tools`),
// which starts Kuvo Code's browser program through `sh -c`: the resident still serves Kuvo Code's
// tools itself, and Claude Code reaches them.
const releasedTools = JSON.stringify({ mcp: { servers: { "kuvo-browser": { codemode: false, command: ["sh", "-c",
  'K="$HOME/.kuvo-code"; E="$K/engine/2.2.6/opencode"; KUVO_HOME="$K" BUN_BE_BUN=1 exec "$E" --config=/dev/null --no-env-file "$HOME/.kuvo-code/bin/kuvo-browser.js" mcp'] } } } });

describe("Kuvo Code's tools for Claude Code, as a released box starts", () => {
  const box = resident({ env: { OPENCODE_CONFIG_CONTENT: releasedTools } });

  test("with the released engine settings, Claude Code's Kuvo Code tools answer", async () => {
    const { id } = await box.begin([...streams("$UUID", [{ type: "text", text: "Hi." }]), result(["$UUID"])]);
    await box.claude.idles(id);
    const told = box.claude.heard().filter(line => line.type === "control_request" && line.request?.subtype === "mcp_set_servers");
    assert.equal(told.length, 1, "Never told its servers.");
    const tools = told[0].request.servers["kuvo"];
    assert.ok(tools?.env?.KUVO_TOOL_RELAY && tools.env.KUVO_TOOL_RELAY_KEY,
      `Not the relay's: ${JSON.stringify({ command: tools?.command, args: tools?.args })}`);
    const call = async (body, session) => {
      const answer = await fetch(tools.env.KUVO_TOOL_RELAY, { method: "POST", body: JSON.stringify(body), headers: {
        "Content-Type": "application/json", Accept: "application/json, text/event-stream", Authorization: tools.env.KUVO_TOOL_RELAY_KEY,
        ...(session ? { "Mcp-Session-Id": session } : {}),
      } });
      const text = await answer.text();
      assert.equal(answer.status, 200, text);
      const json = JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data:")).slice(5));
      return { json, session: answer.headers.get("mcp-session-id") ?? session };
    };
    const opened = await call({ jsonrpc: "2.0", id: 1, method: "initialize",
      params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "conformance", version: "1" } } });
    const listed = await call({ jsonrpc: "2.0", id: 2, method: "tools/list" }, opened.session);
    assert.ok((listed.json.result?.tools ?? []).some(tool => tool.name === "find_tools"), JSON.stringify(listed.json).slice(0, 400));
  });
});

describe("summarizing on its own, as the conversation fills up", () => {
  const box = resident();
  // What Claude Code 2.1.319 sends as it summarizes by itself partway through a turn.
  const compacting = { type: "system", subtype: "status", status: "compacting", session_id: "$SESSION" };
  const over = (outcome, more = {}) => ({ type: "system", subtype: "status", status: null, ...(outcome ? { compact_result: outcome } : {}), ...more });
  const boundary = { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "auto", pre_tokens: 180000, post_tokens: 12000 } };
  const summaries = rows => rows.filter(row => row.type === "compaction");
  const notices = rows => rows.flatMap(row => row.type === "synthetic" ? [row.text] : []);
  const working = [
    ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "ls" } }]),
    toolResult("toolu_1", "a.ts"),
    compacting,
  ];
  /** A turn at work, then summarizing, then what `rest` says once the test says go. */
  async function summarizing(rest) {
    const session = box.next();
    await box.begin([...working, { until: `go-${session.id}` }, ...rest], {}, session);
    await until(async () => summaries(await box.claude.rows(session.id)).length === 1, "It never said it was summarizing.");
    return session.id;
  }

  test("while it runs the conversation says so, last, as it happens; it ends as one finished row, the turn going on after it", async () => {
    const id = await summarizing([
      compacting, over("success"), { type: "system", subtype: "init", session_id: "$SESSION" }, boundary,
      ...streams("$UUID", [{ type: "text", text: "Listed." }]), result(["$UUID"]),
    ]);
    const during = await box.claude.rows(id);
    assertMatch(summaries(during), [{ status: "running", reason: "auto" }]);
    assertMatch(during.at(-1), { type: "compaction", status: "running" });
    box.claude.go(`go-${id}`);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    assertMatch(summaries(rows), [{ status: "completed", reason: "auto" }]);
    assert.equal(typeof summaries(rows)[0].time.completed, "number");
    assert.deepEqual(notices(rows), []);
    assert.deepEqual(rows.map(row => row.type), ["user", "assistant", "compaction", "assistant", "idle"]);
    assert.deepEqual(texts(rows), ["Listed."]);
  });

  test("one that fails says so on its row, once, and the turn goes on", async () => {
    const id = await summarizing([
      over("failed", { compact_error: "Conversation too long." }),
      { type: "system", subtype: "notification", key: "error-compacting-conversation", text: "Error compacting conversation", priority: "immediate" },
      ...streams("$UUID", [{ type: "text", text: "Carrying on." }]), result(["$UUID"]),
    ]);
    box.claude.go(`go-${id}`);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    assertMatch(summaries(rows), [{ status: "failed", reason: "auto" }]);
    assert.deepEqual(notices(rows), ["Error compacting conversation"]);
  });

  test("one that ends with nothing summarized doesn't stay under way while the turn goes on", async () => {
    const session = box.next();
    const id = session.id;
    await box.begin([
      ...working, { until: `go-${id}` }, over(), ...streams("$UUID", [{ type: "text", text: "Carrying on." }]),
      { until: `end-${id}` }, result(["$UUID"]),
    ], {}, session);
    await until(async () => summaries(await box.claude.rows(id)).length === 1, "It never said it was summarizing.");
    box.claude.go(`go-${id}`);
    const during = await until(async () => {
      const rows = await box.claude.rows(id);
      return texts(rows).length === 1 && rows;
    }, "It never carried on.");
    assertMatch(summaries(during), [{ status: "failed" }]);
    box.claude.go(`end-${id}`);
    const rows = await box.claude.idles(id);
    assert.equal(summaries(rows).length, 1);
  });

  test("one it lets go of and begins again at once (or a permission mode set meanwhile) is still the one row", async () => {
    const id = await summarizing([
      over(), { type: "system", subtype: "status", status: null, permissionMode: "default" }, compacting, over("success"), boundary,
      ...streams("$UUID", [{ type: "text", text: "Listed." }]), result(["$UUID"]),
    ]);
    box.claude.go(`go-${id}`);
    const rows = await box.claude.idles(id);
    assertMatch(summaries(rows), [{ status: "completed", reason: "auto" }]);
  });

  test("Stop during it: the turn ends stopped and the row isn't left under way", async () => {
    const session = box.next();
    const { id } = await box.begin([...working, { wait: "interrupt" }, result(["$UUID"], "error_during_execution")], {}, session);
    await until(async () => summaries(await box.claude.rows(id)).length === 1, "It never said it was summarizing.");
    await box.claude.interrupt(id);
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    assertMatch(summaries(rows), [{ status: "failed" }]);
  });

  test("Claude Code quitting during it: the row isn't left under way", async () => {
    const id = await summarizing([{ stderr: "Claude Code exited with code 1\n", exit: 1 }]);
    box.claude.go(`go-${id}`);
    const rows = await box.claude.idles(id);
    assertMatch(summaries(rows), [{ status: "failed" }]);
  });

  test("a message you send meanwhile goes to Claude Code, and the row stays the one until it's done", async () => {
    const session = box.next();
    const { id } = await box.begin([
      ...working, { wait: "user" }, { until: `go-${session.id}` }, over("success"), boundary, result(["$UUID", "$UUID2"]),
    ], {}, session);
    await until(async () => summaries(await box.claude.rows(id)).length === 1, "It never said it was summarizing.");
    await box.claude.prompt(id, "and the tests too");
    await until(() => heardUser(box.claude, "and the tests too").length === 1, "Claude Code never took it.");
    // (It hasn't read it yet, and the row still says it's summarizing.)
    const during = await box.claude.rows(id);
    assertMatch(summaries(during), [{ status: "running" }]);
    assert.deepEqual(during.map(row => row.type), ["user", "assistant", "compaction"]);
    box.claude.go(`go-${id}`);
    const rows = await box.claude.idles(id);
    assertMatch(summaries(rows), [{ status: "completed" }]);
    assert.deepEqual(rows.map(row => row.type), ["user", "assistant", "compaction", "user", "idle"]);
  });

  test("told only once it's done (no word as it began): one finished row, not a note", async () => {
    const { id } = await box.begin([boundary, result(["$UUID"])]);
    const rows = await box.claude.idles(id);
    assertMatch(summaries(rows), [{ status: "completed", reason: "auto" }]);
    assert.deepEqual(notices(rows), []);
  });
});

test("a bot isn't shown Claude Code's tools that aren't for bots, and every other conversation keeps them", async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const bot = "ses_toolsBot", plain = "ses_toolsPlain";
  const directory = path.join(claude.home, "bots", "bot_mira");
  write(path.join(directory, "session"), bot);
  claude.seed(bot, { directory, model: "default", metadata: { kuvo: { bot: "bot_mira" } } });
  claude.seed(plain, { model: "default" });
  await claude.start();
  for (const id of [bot, plain]) {
    claude.script(`tools ${id}`, [result(["$UUID"])]);
    await claude.prompt(id, `tools ${id}`);
    await claude.idles(id, 1);
  }
  const hidden = id => {
    const heard = claude.heard();
    const { pid } = heard.find(line => JSON.stringify(line).includes(`tools ${id}`));
    return heard.find(line => line.argv && line.pid === pid).argv.filter(arg => arg.startsWith("--disallowedTools"));
  };
  assert.deepEqual(hidden(bot), ["--disallowedTools=ScheduleWakeup,ListAgents,Workflow,ReportFindings"]);
  assert.deepEqual(hidden(plain), []);
});

test("a bot and a chat take their own summary limits, and following Settings again clears an override", async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const bot = "ses_summaryBot", chat = "ses_summaryChat";
  const directory = path.join(claude.home, "bots", "bot_mira");
  write(path.join(directory, "session"), bot);
  claude.seed(bot, { directory, model:"default", metadata:{kuvo:{bot:"bot_mira"}} });
  claude.seed(chat, { model:"default" });
  write(path.join(claude.home,"box","conversation-compaction.json"), '"600000"');
  await claude.start();
  const ask = (method, route, body) => request(claude.listener, method, route, body, headers, 20000);
  const global = async (id, value) => {
    const page = await ask("GET","kuvo/settings/conversations");
    const row = page.json.groups.flatMap(group=>group.rows).find(row=>row.id===id);
    assert.ok(row, "The box must offer the requested Settings row");
    const changed = await ask("PATCH","kuvo/settings/conversations",{row:id,was:row.revision,value});
    assert.equal(changed.status,200,changed.text);
  };
  const own = async (id, value) => {
    const changed = await ask("PATCH",claude.route(id)+"/summarize",{value});
    assert.equal(changed.status,200,changed.text);
    return changed.json.data.summarize;
  };
  const turn = async (id, text, count, expected) => {
    claude.script(text,[result(["$UUID"], "success", {modelUsage:{default:{contextWindow:1000000}}})]);
    await claude.prompt(id,text);
    await claude.idles(id,count);
    const pid = claude.heard().filter(line => line.type === "user" && line.message.content.some(part => part.type === "text" && part.text.includes(text))).at(-1)?.pid;
    assert.equal(claude.heard().find(line=>line.argv && line.pid===pid)?.env.CLAUDE_CODE_AUTO_COMPACT_WINDOW, String(expected+33000));
  };
  await global("compaction-bots","200");
  await turn(bot,"Bot first",1,200000);
  await turn(chat,"Chat first",1,600000);
  const limits = async () => (await ask("GET","kuvo/settings/conversations")).json.groups
    .flatMap(group=>group.rows).filter(row=>row.id.startsWith("compaction-")).map(row=>[row.id,row.value]);
  const before = await limits();
  assert.deepEqual(before,[["compaction-bots","200"],["compaction-sessions","600"]]);
  const other = (await claude.session(chat)).summarize;
  assertMatch(await own(bot,"250.125k"),{value:"250.125",source:"This conversation",canFollow:true,effective:250125,line:"Summarizes at 250.125k"});
  assert.deepEqual(await limits(),before);
  assert.deepEqual((await claude.session(chat)).summarize,other);
  const small = await ask("PATCH",claude.route(bot)+"/summarize",{value:"40"});
  assert.equal(small.status,400,small.text);
  assert.equal(small.json.message,"Enter 50k or more.");
  const invalid = await ask("PATCH",claude.route(bot)+"/summarize",{value:"not a number"});
  assert.equal(invalid.status,400,invalid.text);
  assert.equal((await claude.session(bot)).summarize.value,"250.125");
  await global("compaction-bots","350");
  await turn(bot,"Bot override",2,250125);
  assertMatch((await claude.session(chat)).summarize,{source:"Sessions and chats",value:""});
  assertMatch(await own(bot,""),{value:"",source:"Bots' conversations",canFollow:false,effective:350000,line:"Summarizes at 350k",placeholder:"350k"});
  await turn(bot,"Bot follows again",3,350000);
  assertMatch(await own(chat,"2000"),{effective:null,line:"2000k exceeds model limit"});
  await turn(chat,"Chat capped by window",2,967000);
});


describe("Claude Code's context window and its summaries", () => {
  const box = resident();
  /** What the Claude Code that took the session's message `text` was started with. */
  const started = (text) => {
    const heard = box.claude.heard();
    const pid = heardUser(box.claude, text).at(-1)?.pid;
    return heard.find(line => line.argv && line.pid === pid);
  };
  const flag = (argv, name) => argv.find(arg => arg.startsWith(name + "="))?.slice(name.length + 1)
    ?? (argv.includes(name) ? argv[argv.indexOf(name) + 1] : undefined);
  const setting = value => fs.writeFileSync(path.join(box.claude.home, "box", "conversation-compaction.json"), JSON.stringify(value));

  test("Claude Code gets the chosen window and summarizes a long conversation at its native threshold", async () => {
    const session = box.next();
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "text", text: "Working." }], { input: 2, read: 399_500 - 502, write: 400, output: 100 }),
      ...streams("$UUID", [{ type: "text", text: "Working." }], { input: 2, read: 401_500 - 502, write: 400, output: 100 }),
      // The pinned CLI's native preflight rule for a 1M model, at the window it was given.
      { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "auto", pre_tokens: 401_500, post_tokens: 18_000 } },
      result(["$UUID"], "success", { modelUsage: { default: { contextWindow: 1_000_000 } } }),
    ], {}, session);
    const rows = await box.claude.idles(id);
    assert.equal(started(`go ${id}`).env.CLAUDE_CODE_AUTO_COMPACT_WINDOW, "433000");
    assertMatch(rows.filter(row => row.type === "compaction"), [{ reason: "auto", status: "completed" }]);
    assert.equal(heardUser(box.claude, `go ${id}`).length, 1);
  });

  test("changing the box's summary setting applies to the next message in the same Claude conversation", async () => {
    try {
      const { id } = await box.begin([result(["$UUID"])]);
      await box.claude.idles(id);
      const first = started(`go ${id}`);
      assert.equal(first.env.CLAUDE_CODE_AUTO_COMPACT_WINDOW, "433000");
      const native = flag(first.argv, "--session-id");
      assert.ok(native, JSON.stringify(first.argv));
      setting("600000");
      box.claude.script(`continue ${id}`, [result(["$UUID"], "success", { modelUsage: { default: { contextWindow: 1_000_000 } } })]);
      await box.claude.prompt(id, `continue ${id}`);
      await box.claude.idles(id, 2);
      const second = started(`continue ${id}`);
      assert.equal(flag(second.argv, "--resume"), native);
      assert.equal(second.env.CLAUDE_CODE_AUTO_COMPACT_WINDOW, "633000");
      setting("never");
      box.claude.script(`once more ${id}`, [result(["$UUID"])]);
      await box.claude.prompt(id, `once more ${id}`);
      await box.claude.idles(id, 3);
      const third = started(`once more ${id}`);
      assert.equal(flag(third.argv, "--resume"), native);
      assert.equal(third.env.DISABLE_AUTO_COMPACT, "1");
    } finally {
      setting("400000");
    }
  });

  test("Claude's session state uses the last request and includes its cached context", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "text", text: "Working." }], { input: 2, read: 238_000, write: 1100, output: 400 }),
      ...streams("$UUID", [{ type: "text", text: "Done." }], { input: 4, read: 240_000, write: 900, output: 300 }),
      result(["$UUID"], "success", { modelUsage: { default: { contextWindow: 1_000_000 } } }),
    ]);
    await box.claude.idles(id);
    const saved = await until(() => box.claude.saved(id).outcome && box.claude.saved(id), "Never saved.");
    assert.deepEqual(saved.context, { used: 241_204, window: 1_000_000 });
  });
});

describe("Claude Code, nothing dropped", () => {
  const box = resident();
  async function turn(frames) {
    const { id } = await box.begin([...frames, result(["$UUID"])]);
    return box.claude.idles(id);
  }
  const notices = rows => rows.flatMap(row => row.type === "synthetic" ? [row.text] : []);

  test("a picture a tool brings back, and a server tool's results", async () => {
    const id = box.peek().id;
    const rows = await turn([
      { type: "assistant", message: { id: "a1", content: [{ type: "tool_use", id: "r1", name: "Read", input: { file_path: "/tmp/shot.png" } }] }, parent_tool_use_id: null, user_message_uuids: ["$UUID"] },
      { type: "user", message: { content: [{ type: "tool_result", tool_use_id: "r1", content: [{ type: "image", source: { type: "base64", media_type: "image/png", data: "CCCC" } }] }] }, parent_tool_use_id: null },
      { type: "assistant", message: { id: "a2", content: [{ type: "server_tool_use", id: "s1", name: "web_search", input: { query: "kuvo" } }, { type: "web_search_tool_result", tool_use_id: "s1", content: [{ type: "web_search_result", title: "Kuvo", url: "https://kuvo.run" }] }] }, parent_tool_use_id: null },
    ]);
    const [read, search] = toolCalls(rows);
    // Kept as a file of its own beside the session's attachments.
    const kept = createHash("sha256").update(Buffer.from("CCCC", "base64")).digest("hex");
    assertMatch(read.state.content, [{ type: "text", text: "" }, { type: "file", mime: "image/png" }]);
    assert.ok(read.state.content[1].uri.endsWith(`/attachments/${id}/transcript-pictures/${kept}.png`), read.state.content[1].uri);
    assert.ok(fs.existsSync(fileURLToPath(read.state.content[1].uri)));
    assertMatch(search, { name: "websearch", state: { status: "completed", content: [{ type: "text", text: "Kuvo — https://kuvo.run" }] } });
  });

  test("what Claude Code says about itself: compacting, retrying, and a kind this bridge doesn't know", async () => {
    const rows = await turn([
      { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "auto" } },
      { type: "system", subtype: "api_retry", attempt: 2, max_retries: 10, error_status: 529, error: "overloaded" },
      { type: "system", subtype: "api_retry", attempt: 3, max_retries: 10, error_status: 529, error: "overloaded" },
      { type: "system", subtype: "brand_new_thing", content: "Something new to read." },
      { type: "system", subtype: "post_turn_summary", summary: "Already shown." },
    ]);
    assert.deepEqual(notices(rows), ["Claude's API is overloaded: trying again (2/10).", "Something new to read."]);
    assertMatch(rows.filter(row => row.type === "compaction"), [{ status: "completed", reason: "auto" }]);
  });

  test("several hooks failing the same way at the same moment show as one row, and the same failure again later as another", async () => {
    const failed = { type: "system", subtype: "hook_response", hook_name: "SessionStart:compact", hook_event: "SessionStart", outcome: "error", stderr: "Failed to run" };
    const rows = await turn([failed, failed, failed, failed, { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "auto" } }, failed]);
    const row = "Your SessionStart:compact hook failed: Failed to run.";
    assert.deepEqual(notices(rows), [row, row]);
    assert.deepEqual(rows.map(row => row.type), ["user", "synthetic", "compaction", "synthetic", "idle"]);
  });

  test("Claude Code's early warning of a limit says how much is used, and calls it close only near the end (#257)", async () => {
    const rows = await turn([
      { type: "rate_limit_event", rate_limit_info: { status: "allowed_warning", rateLimitType: "seven_day", utilization: 0.25, surpassedThreshold: 0.25 } },
      { type: "rate_limit_event", rate_limit_info: { status: "allowed_warning", rateLimitType: "five_hour", utilization: 0.93, surpassedThreshold: 0.9 } },
      { type: "rate_limit_event", rate_limit_info: { status: "allowed_warning", rateLimitType: "seven_day_opus", utilization: 0.4 } },
      { type: "rate_limit_event", rate_limit_info: { status: "allowed_warning", rateLimitType: "seven_day_opus", utilization: 0.6 } },
      { type: "rate_limit_event", rate_limit_info: { status: "allowed_warning", rateLimitType: "seven_day_opus", utilization: 0.92 } },
    ]);
    assert.deepEqual(notices(rows), [
      "You've used 25% of your weekly Claude limit.",
      "You're close to your 5-hour Claude limit: 93% used.",
      "You've used 40% of your weekly Opus limit.",
      "You're close to your weekly Opus limit: 92% used.",
    ]);
  });
});

describe("summarizing when you ask (/compact)", () => {
  const box = resident();
  // What Claude Code 2.1.318 sends for it, in order.
  const compacts = (more = {}) => [
    { type: "system", subtype: "status", status: "compacting" },
    { type: "system", subtype: "hook_started", hook_name: "SessionStart:compact", hook_event: "SessionStart", hook_id: "h1" },
    { type: "system", subtype: "hook_response", hook_name: "SessionStart:compact", hook_event: "SessionStart", hook_id: "h1", outcome: "success", exit_code: 0 },
    { type: "system", subtype: "status", status: null, compact_result: "success", ...more },
    { type: "system", subtype: "init", session_id: "$SESSION" },
    { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", pre_tokens: 32985, post_tokens: 10541 } },
    { type: "user", isSynthetic: true, message: { role: "user", content: "This session is being continued from a previous conversation." } },
    { type: "user", isReplay: true, message: { role: "user", content: "<local-command-stdout>Compacted </local-command-stdout>" } },
    { type: "command_lifecycle", command: "compact" },
    { type: "result", subtype: "success", is_error: false, result: "", num_turns: 0, session_id: "$SESSION" },
  ];
  const words = rows => rows.flatMap(row => row.type === "synthetic" ? [row.text] : []);
  const users = rows => rows.filter(row => row.type === "user").map(row => row.text.split("\n", 1)[0]);

  /** A session after a turn, and what its summary plays. */
  async function afterATurn(summary) {
    const { id } = await box.begin([...streams("$UUID", [{ type: "text", text: "HARBOUR" }]), result(["$UUID"])]);
    await box.claude.idles(id);
    box.claude.script("/compact", summary);
    return id;
  }
  const compact = async id => {
    const answer = await box.claude.compact(id);
    assert.equal(answer.status, 200, answer.text);
    return answer.json.data;
  };

  test("a message of yours that starts with /compact reaches Claude Code as the words you wrote: it's not a command, and nothing is summarized", async () => {
    const id = await afterATurn(compacts());
    box.claude.script("/compact please", [...streams("$UUID", [{ type: "text", text: "Sure." }]), result(["$UUID"])]);
    await box.claude.prompt(id, "/compact please");
    const rows = await box.claude.idles(id, 2);
    const typed = heardUser(box.claude, "/compact please").at(-1);
    assert.equal(typed.message.content.filter(part => part.type === "text").map(part => part.text).join("").split("\n\n<from-phone>")[0], "/compact please");
    assert.equal(typed.client_composed, true);
    assert.equal(rows.some(row => row.type === "compaction"), false);
    assert.deepEqual(users(rows), [`go ${id}`, "/compact please"]);
  });

  test("Kuvo's own summarizing is typed as you would, and ends on its first result: the row shows it, the conversation stays as it was", async () => {
    const id = await afterATurn(compacts());
    const before = heardUser(box.claude, "/compact").length;
    assert.equal((await compact(id)).state, "compacting");
    const rows = await box.claude.idles(id, 2);
    assert.equal(heardUser(box.claude, "/compact").length, before + 1);
    const typed = heardUser(box.claude, "/compact").at(-1).message.content;
    assert.equal(typed.filter(part => part.type === "text").map(part => part.text).join(""), "/compact");
    assert.equal(heardUser(box.claude, "/compact").at(-1).client_composed, undefined);
    assert.equal(idles(rows)[1].outcome, "succeeded");
    assertMatch(rows.find(row => row.type === "compaction"), { status: "completed", reason: "manual" });
    assert.deepEqual(words(rows), []);
    assert.deepEqual(texts(rows), ["HARBOUR"]);
    assert.deepEqual(users(rows), [`go ${id}`]);
  });

  test("one Claude Code hasn't started on is refused, saying why", async () => {
    const { id } = box.next();
    const answer = await box.claude.compact(id);
    assert.equal(answer.status, 400, answer.text);
    assert.match(answer.text, /There's nothing to summarize yet: Claude Code hasn't started on this conversation\./);
  });

  test("one whose agent has a conversation saved but hasn't seen this one is refused, saying why", async () => {
    const { id } = box.next({ slot: true });
    const answer = await box.claude.compact(id);
    assert.equal(answer.status, 400, answer.text);
    assert.match(answer.text, /hasn't started on this conversation/);
  });

  test("one that fails shows why, though its result says it went through", async () => {
    const id = await afterATurn([
      { type: "system", subtype: "status", status: null, compact_result: "failed", compact_error: "Not enough messages to compact." },
      { type: "result", subtype: "success", is_error: false, result: "", num_turns: 0 },
    ]);
    await compact(id);
    const rows = await box.claude.idles(id, 2);
    assertMatch(rows.find(row => row.type === "compaction"), { status: "failed" });
    assert.equal(idles(rows)[1].error?.message, "Claude Code couldn't summarize the conversation: Not enough messages to compact.");
    box.claude.script("After failed summary", [...streams("$UUID", [{type:"text",text:"Continuing."}]),result(["$UUID"])]);
    await box.claude.prompt(id,"After failed summary");await box.claude.idles(id,3);
    const next=box.claude.heard().filter(row=>row.type==="user").at(-1);
    assert.equal(next.message.content.findLast(part=>part.type==="text").text.split("\n\n<from-phone>")[0],"After failed summary");
  });

  test("Stop during it: Claude Code is told to stop, and the row says it didn't", async () => {
    const id = await afterATurn([{ wait: "interrupt" }, result(["$UUID"], "error_during_execution")]);
    const before = heardUser(box.claude, "/compact").length;
    await compact(id);
    await until(() => heardUser(box.claude, "/compact").length === before + 1, "Claude Code was never asked.");
    await box.claude.interrupt(id);
    const rows = await box.claude.idles(id, 2);
    assert.equal(box.claude.heard().filter(line => line.type === "control_request" && line.request?.subtype === "interrupt").length, 1);
    assert.equal(idles(rows)[1].outcome, "interrupted");
    assertMatch(rows.find(row => row.type === "compaction"), { status: "failed" });
    assert.deepEqual(texts(rows), ["HARBOUR"]);
  });

  test("a hook that fails as it compacts still says so", async () => {
    const id = await afterATurn([
      { type: "system", subtype: "hook_response", hook_name: "SessionStart:compact", hook_event: "SessionStart", outcome: "error", stderr: "Failed to run" },
      ...compacts(),
    ]);
    await compact(id);
    const rows = await box.claude.idles(id, 2);
    assert.deepEqual(words(rows), ["Your SessionStart:compact hook failed: Failed to run."]);
  });

  test("shows as one row, not a second one for what Claude Code says as it summarizes", async () => {
    const id = await afterATurn(compacts());
    await compact(id);
    const rows = await box.claude.idles(id, 2);
    assertMatch(rows.filter(row => row.type === "compaction"), [{ status: "completed", reason: "manual" }]);
  });
});

describe("Claude Code's permissions", () => {
  const box = resident();
  const decision = answer => answer.response?.hookSpecificOutput?.permissionDecision;
  const cards = async (id, count = 1) => until(async () => {
    const asked = await box.claude.permissions(id);
    return asked.length === count && asked;
  }, `There were never ${count} cards.`);
  const home = () => box.claude.env.HOME;

  test("Ask First: a command it would run is your card on its step; Allow Once lets it run", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "npm test" } }]),
      hook("h1", "Bash", { command: "npm test" }, "toolu_1"), { reply: "h1" },
      canUse("c1", "Bash", { command: "npm test" }, "toolu_1", { title: "Claude wants to run npm test" }), { reply: "c1" },
      toolResult("toolu_1", "3 passed"),
      ...streams("$UUID", [{ type: "text", text: "They pass." }]),
      result(["$UUID"]),
    ], { ask: true });
    // Asked, even where Claude Code's own settings would let it run.
    assert.equal(decision(await box.claude.answered(id, "h1")), "ask");
    const [card] = await cards(id);
    assertMatch(card, { action: "shell", resources: ["npm test"], message: "Claude wants to run npm test", source: { type: "tool", id: "toolu_1" } });
    await box.claude.replyPermission(id, card.id, "once");
    assert.deepEqual((await box.claude.answered(id, "c1")).response, { behavior: "allow", updatedInput: { command: "npm test" }, toolUseID: "toolu_1" });
    const rows = await box.claude.idles(id);
    assertMatch(toolCalls(rows)[0], { name: "shell", state: { status: "completed", content: [{ type: "text", text: "3 passed" }] } });
  });

  test("the app's cards: its command and its question are the conversation's asks, and the answers given there reach it", async () => {
    const questions = [{ question: "Which size?", header: "Size", options: [{ label: "Small" }, { label: "Large" }], multiSelect: false }];
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_9", name: "Bash", input: { command: "make" } }]),
      hook("h9", "Bash", { command: "make" }, "toolu_9"), { reply: "h9" },
      canUse("c9", "Bash", { command: "make" }, "toolu_9"), { reply: "c9" },
      toolResult("toolu_9", "built"),
      canUse("q9", "AskUserQuestion", { questions }, "toolu_10"), { reply: "q9" },
      result(["$UUID"]),
    ], { ask: true });
    const card = await until(async () => (await sessionAsks(box.claude.listener, id)).find(ask => ask.kind === "permission"), "No card for the command.");
    assertCommandCard(card, "make");
    await answerSessionAsk(box.claude.listener, id, card.id, { answer: "once" });
    assertMatch((await box.claude.answered(id, "c9")).response, { behavior: "allow" });
    const question = await until(async () => (await sessionAsks(box.claude.listener, id)).find(ask => ask.kind === "question"), "No card for the question.");
    assertMatch(question.questions[0], { question: "Which size?", options: [{ value: "Small" }, { value: "Large" }] });
    await box.claude.idles(id);
    await answerSessionAsk(box.claude.listener, id, question.id, { answers: { [question.questions[0].key]: "Large" } });
    await until(() => box.claude.heard().some(line => line.type === "user" && line.message.content.some(part => part.text?.includes("Which size?") && part.text.includes("Large"))), "The answer never started a new turn.");
    assert.deepEqual(await sessionAsks(box.claude.listener, id), []);
  });

  test("Allow Always: Claude Code keeps it for this session only, and the same command isn't asked about again; one more in the line is", async () => {
    const suggestions = [{ type: "addRules", rules: [{ toolName: "Bash", ruleContent: "npm test" }], behavior: "allow", destination: "localSettings" }];
    const { id } = await box.begin([
      canUse("c1", "Bash", { command: "npm test" }, "toolu_1", { permission_suggestions: suggestions }), { reply: "c1" },
      hook("h2", "Bash", { command: "npm test" }, "toolu_2"), { reply: "h2" },
      canUse("c2", "Bash", { command: "npm test" }, "toolu_2"), { reply: "c2" },
      hook("h3", "Bash", { command: "npm test && rm -rf build" }, "toolu_3"), { reply: "h3" },
      result(["$UUID"]),
    ], { ask: true });
    const [card] = await cards(id);
    await box.claude.replyPermission(id, card.id, "always");
    // Not written into the project's own Claude settings.
    assert.deepEqual((await box.claude.answered(id, "c1")).response.updatedPermissions, [{ ...suggestions[0], destination: "session" }]);
    assert.equal(decision(await box.claude.answered(id, "h2")), undefined);
    assertMatch((await box.claude.answered(id, "c2")).response, { behavior: "allow" });
    assert.equal(decision(await box.claude.answered(id, "h3")), "ask");
    await box.claude.idles(id);
    assert.deepEqual(await box.claude.permissions(id), []);
  });

  test("Allow Always on an edit lets every later edit in the session through, to other files and by other tools, without asking", async () => {
    const session = box.next({ ask: true });
    const [a, b] = [path.join(session.folder, "a.ts"), path.join(session.folder, "b.ts")];
    fs.writeFileSync(a, "const a = 1\n");
    fs.writeFileSync(b, "const b = 1\n");
    const second = { file_path: b, old_string: "const b = 1", new_string: "const b = 2" };
    const created = { file_path: path.join(session.folder, "c.ts"), content: "export {}\n" };
    const { id } = await box.begin([
      canUse("c1", "Edit", { file_path: a, old_string: "const a = 1", new_string: "const a = 2" }, "toolu_1"), { reply: "c1" },
      hook("h2", "Edit", second, "toolu_2"), { reply: "h2" },
      canUse("c2", "Edit", second, "toolu_2"), { reply: "c2" },
      hook("h3", "Write", created, "toolu_3"), { reply: "h3" },
      canUse("c3", "Write", created, "toolu_3"), { reply: "c3" },
      result(["$UUID"]),
    ], {}, session);
    const [card] = await cards(id);
    await box.claude.replyPermission(id, card.id, "always");
    assertMatch((await box.claude.answered(id, "c1")).response, { behavior: "allow" });
    assert.equal(decision(await box.claude.answered(id, "h2")), undefined);
    assertMatch((await box.claude.answered(id, "c2")).response, { behavior: "allow" });
    assert.equal(decision(await box.claude.answered(id, "h3")), undefined);
    assertMatch((await box.claude.answered(id, "c3")).response, { behavior: "allow" });
    await box.claude.idles(id);
    assert.deepEqual(await box.claude.permissions(id), []);
  });

  test("Deny: an edit's card shows what it would change; Claude Code is told you declined, and the turn goes on", async () => {
    const session = box.next({ ask: true });
    const file = path.join(session.folder, "a.ts");
    fs.writeFileSync(file, "const a = 1\n");
    const edit = { file_path: file, old_string: "const a = 1", new_string: "const a = 2" };
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Edit", input: edit }]),
      canUse("c1", "Edit", edit, "toolu_1"), { reply: "c1" },
      toolResult("toolu_1", "The user declined this.", { error: true }),
      ...streams("$UUID", [{ type: "text", text: "Leaving it as it is." }]),
      result(["$UUID"]),
    ], {}, session);
    const [card] = await cards(id);
    assertMatch(card, { action: "edit", resources: [file], metadata: { files: [{ file, additions: 1, deletions: 1 }] } });
    await box.claude.replyPermission(id, card.id, "reject");
    assert.deepEqual((await box.claude.answered(id, "c1")).response, { behavior: "deny", message: "The user declined this.", toolUseID: "toolu_1" });
    const rows = await box.claude.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    assertMatch(toolCalls(rows)[0], { name: "edit", state: { status: "error" } });
    assert.ok(texts(rows).includes("Leaving it as it is."));
  });

  test("Deny with a lead's reason: Claude Code hears the reason as the denial's message", async () => {
    const session = box.next({ ask: true });
    const file = path.join(session.folder, "b.ts");
    fs.writeFileSync(file, "const b = 1\n");
    const edit = { file_path: file, old_string: "const b = 1", new_string: "const b = 2" };
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Edit", input: edit }]),
      canUse("c1", "Edit", edit, "toolu_1"), { reply: "c1" },
      toolResult("toolu_1", "Lead: Not now.", { error: true }),
      ...streams("$UUID", [{ type: "text", text: "Understood." }]),
      result(["$UUID"]),
    ], {}, session);
    const [card] = await cards(id);
    await box.claude.replyPermission(id, card.id, "reject", "Lead: Not now.");
    assert.deepEqual((await box.claude.answered(id, "c1")).response, { behavior: "deny", message: "Lead: Not now.", toolUseID: "toolu_1" });
    await box.claude.idles(id);
  });

  test("Approve All: what it asks about runs without a card, but reading a .env file still asks", async () => {
    const session = box.next();
    const edit = { file_path: path.join(session.folder, "a.ts"), old_string: "1", new_string: "2" };
    const secrets = path.join(session.folder, ".env");
    const { id } = await box.begin([
      hook("h1", "Edit", edit, "toolu_1"), { reply: "h1" },
      canUse("c1", "Edit", edit, "toolu_1"), { reply: "c1" },
      canUse("c2", "Bash", { command: "rm -rf build" }, "toolu_2"), { reply: "c2" },
      hook("h3", "Read", { file_path: secrets }, "toolu_3"), { reply: "h3" },
      canUse("c3", "Read", { file_path: secrets }, "toolu_3"), { reply: "c3" },
      result(["$UUID"]),
    ], {}, session);
    assert.equal(decision(await box.claude.answered(id, "h1")), undefined);
    assertMatch((await box.claude.answered(id, "c1")).response, { behavior: "allow", updatedInput: edit });
    assertMatch((await box.claude.answered(id, "c2")).response, { behavior: "allow" });
    assert.equal(decision(await box.claude.answered(id, "h3")), "ask");
    const [card] = await cards(id);
    assertMatch(card, { action: "read", resources: [secrets] });
    await box.claude.replyPermission(id, card.id, "once");
    assertMatch((await box.claude.answered(id, "c3")).response, { behavior: "allow" });
    await box.claude.idles(id);
  });

  test("reading a file outside the project asks first, as the engine's agents do, but not Claude Code's own: its memory, a long output it saved, its background commands' output", async () => {
    const keys = path.join(home(), ".ssh", "id_ed25519");
    const settings = path.join(home(), ".claude");
    const saved = path.join(settings, "projects", "-tmp-project", "0b5e1f1c-0000-4000-8000-000000000000", "tool-results", "toolu_0.txt");
    const memory = path.join(settings, "projects", "-tmp-project", "memory", "MEMORY.md");
    const unix = process.platform !== "win32";
    const uid = unix ? process.getuid() : 0;
    const own = [
      ["Read", { file_path: saved }],
      ["Read", { file_path: path.join(path.dirname(saved), "pages", "1.png") }],
      ["Read", { file_path: memory }],
      ["Write", { file_path: path.join(path.dirname(memory), "testing.md"), content: "Run the tests with bun test." }],
      ...(unix ? [["Read", { file_path: `/tmp/claude-${uid}/-tmp-project/0b5e1f1c-0000-4000-8000-000000000000/tasks/b1.output` }]] : []),
    ];
    const outside = [`${saved}/../../../../../.ssh/id_ed25519`, ...(unix ? [`/tmp/claude-${uid}/notes.txt`] : []), path.join(settings, "settings.json")];
    const { id } = await box.begin([
      hook("h1", "Read", { file_path: keys }, "toolu_1"), { reply: "h1" },
      canUse("c1", "Read", { file_path: keys }, "toolu_1"), { reply: "c1" },
      ...own.flatMap(([tool, input], index) => [
        hook(`own-h${index}`, tool, input, `toolu_own${index}`), { reply: `own-h${index}` },
        canUse(`own-c${index}`, tool, input, `toolu_own${index}`), { reply: `own-c${index}` },
      ]),
      ...outside.flatMap((file, index) => [hook(`out-h${index}`, "Read", { file_path: file }, `toolu_out${index}`), { reply: `out-h${index}` }]),
      result(["$UUID"]),
    ]);
    assert.equal(decision(await box.claude.answered(id, "h1")), "ask");
    const [card] = await cards(id);
    assertMatch(card, { action: "external_directory", resources: [keys] });
    await box.claude.replyPermission(id, card.id, "reject");
    assertMatch((await box.claude.answered(id, "c1")).response, { behavior: "deny" });
    for (const index of own.keys()) {
      assert.equal(decision(await box.claude.answered(id, `own-h${index}`)), undefined, JSON.stringify(own[index]));
      assertMatch((await box.claude.answered(id, `own-c${index}`)).response, { behavior: "allow" });
    }
    for (const [index, file] of outside.entries()) assert.equal(decision(await box.claude.answered(id, `out-h${index}`)), "ask", file);
    await box.claude.idles(id);
    assert.deepEqual(await box.claude.permissions(id), []);
  });

  test("its own files aren't outside the project, but your rules still hold for them: Ask First asks before it writes its memory", async () => {
    const memory = path.join(home(), ".claude", "projects", "-tmp-project", "memory", "MEMORY.md");
    const { id } = await box.begin([
      hook("h1", "Write", { file_path: memory, content: "-" }, "toolu_1"), { reply: "h1" },
      hook("h2", "Read", { file_path: memory }, "toolu_2"), { reply: "h2" },
      result(["$UUID"]),
    ], { ask: true });
    assert.equal(decision(await box.claude.answered(id, "h1")), "ask");
    assert.equal(decision(await box.claude.answered(id, "h2")), undefined);
    await box.claude.idles(id);
  });

  test("your Blocks refuse a tool before it runs, under Approve All too: any command in a line counts, and Claude Code is told why", async () => {
    const settings = path.join(box.claude.home, "box/kuvo-settings-v1.json");
    fs.writeFileSync(settings, JSON.stringify({ policies: [{ action: "tool.use", resource: "shell:rm *", effect: "deny" }] }));
    try {
      const { id } = await box.begin([
        hook("h1", "Bash", { command: "npm test && rm -rf build" }, "toolu_1"), { reply: "h1" },
        hook("h2", "Bash", { command: "npm test" }, "toolu_2"), { reply: "h2" },
        canUse("c3", "Bash", { command: "rm -rf build" }, "toolu_3"), { reply: "c3" },
        result(["$UUID"]),
      ]);
      const refused = (await box.claude.answered(id, "h1")).response.hookSpecificOutput;
      assert.equal(refused.permissionDecision, "deny");
      assert.match(refused.permissionDecisionReason, /Settings › Permissions/);
      assert.equal(decision(await box.claude.answered(id, "h2")), undefined);
      // Asked about by Claude Code all the same: refused, with no card.
      assertMatch((await box.claude.answered(id, "c3")).response, { behavior: "deny" });
      await box.claude.idles(id);
      assert.deepEqual(await box.claude.permissions(id), []);
    } finally {
      fs.writeFileSync(settings, "{}\n");
    }
  });

  test("in Build, a plan mode it went into on its own it leaves when its plan is done, and carries on", async () => {
    const { id } = await box.begin([canUse("c1", "ExitPlanMode", { plan: "# The plan" }, "toolu_1"), { reply: "c1" }, result(["$UUID"])]);
    assertMatch((await box.claude.answered(id, "c1")).response, { behavior: "allow", updatedInput: { plan: "# The plan" } });
    await box.claude.idles(id);
    assert.deepEqual(await box.claude.permissions(id), []);
  });

  test("a question it asks is a form: your answers reach it, and dismissing one tells it so", async () => {
    const questions = [{ question: "Which database?", header: "Database", options: [{ label: "Postgres" }, { label: "SQLite", description: "One file" }], multiSelect: false }];
    const { id } = await box.begin([
      canUse("q1", "AskUserQuestion", { questions }, "toolu_1"), { reply: "q1" },
      canUse("q2", "AskUserQuestion", { questions }, "toolu_2"), { reply: "q2" },
      canUse("q3", "AskUserQuestion", { questions }, "toolu_3"), { reply: "q3" },
      result(["$UUID"]),
    ]);
    await box.claude.idles(id);
    const forms = await box.claude.forms(id);
    assert.equal(forms.length, 3);
    const [first, second, third] = [1, 2, 3].map(n => forms.find(each => each.metadata.tool.id === "toolu_" + n));
    assert.equal((await box.claude.dismissForm(id, second.id)).status, 200);
    assert.equal((await box.claude.replyForm(id, first.id, { q0: "SQLite" })).status, 200);
    assert.equal((await box.claude.dismissForm(id, third.id, "Leave it for now.")).status, 200);
    assert.deepEqual(await box.claude.forms(id), []);
  });
});

describe("Claude Code, instructions that changed as its conversation goes on", () => {
  const box = resident();
  /** A message's words, without the block a link adds for a phone. */
  const words = text => text.replace(/\n\n<from-phone>[\s\S]*<\/from-phone>$/, "");
  /** The session's last message as Claude Code was sent it. */
  const lastSent = id => {
    const pids = new Set(box.claude.heard().filter(line => line.type === "user" && words(line.message.content.findLast(part => part.type === "text")?.text ?? "").includes(id)).map(line => line.pid));
    const sent = box.claude.heard().filter(line => line.type === "user" && pids.has(line.pid) && !line.isSynthetic);
    return words(sent.at(-1).message.content.findLast(part => part.type === "text").text);
  };
  /** What started the Claude Code that took the session's last message. */
  const started = id => {
    const pid = box.claude.heard().filter(line => line.type === "user" && line.message.content.some(part => part.type === "text" && part.text.includes(id))).at(-1)?.pid;
    return box.claude.heard().filter(line => line.pid === pid);
  };
  /** Kuvo Code's instructions for the session, as the box has them from its next start. */
  async function instruct(id, entries) {
    await box.claude.stop();
    const file = path.join(box.claude.home, "agents/sessions", id, "agent.json");
    const agent = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
    agent.kuvoInstructions = { ...agent.kuvoInstructions, ...entries };
    for (const [key, value] of Object.entries(entries)) if (value === undefined) delete agent.kuvoInstructions[key];
    write(file, JSON.stringify(agent));
    await box.claude.start();
  }
  /** A message (naming its session, so its Claude Code is found), answered. */
  async function answered(id, text, turns, steps) {
    box.claude.script(`${text} ${id}`, steps ?? [result(["$UUID"])]);
    await box.claude.prompt(id, `${text} ${id}`);
    return box.claude.idles(id, turns);
  }

  test("your instructions for every session are what a new conversation starts with", async () => {
    const { id } = box.next();
    const remove = yourInstructions(box.claude.home, "Answer in Turkish, always.");
    try {
      await answered(id, "first", 1);
      const told = JSON.stringify(started(id));
      assert.ok(told.includes(toldHeader) && told.includes("Answer in Turkish, always."), told.slice(0, 2000));
      assert.equal(lastSent(id), `first ${id}`);
    } finally {
      remove();
    }
  });

  test("moved to another folder, the conversation it goes on with is told what changed, once; unchanged, nothing extra", async () => {
    const { id } = box.next();
    await instruct(id, { "kuvo.worktree": "You work in the worktree at /old/place/tree." });
    await answered(id, "first", 1);
    // A new conversation has them as its instructions: no note.
    assert.ok(JSON.stringify(started(id)).includes("/old/place/tree"));
    assert.equal(lastSent(id), `first ${id}`);
    // It moved (another computer, another folder), and the box started again there.
    await instruct(id, { "kuvo.worktree": "You work in the worktree at /new/place/tree.", "kuvo.moved": "You moved to this computer from the Old Mac." });
    await answered(id, "second", 2);
    // The same conversation, which keeps the instructions it started with: what changed goes with the message.
    assert.ok(started(id).find(line => line.argv)?.argv.some(arg => arg.startsWith("--resume")));
    const told = lastSent(id);
    assert.ok(told.includes("/new/place/tree"), told);
    assert.ok(told.includes("You moved to this computer from the Old Mac."), told);
    assert.match(told, /These earlier parts no longer hold at all, each named by how it starts: “You work in the worktree at \/old\/place\/tree\.”\./);
    assert.ok(told.endsWith(`\n\nsecond ${id}`), told);
    // Unchanged since: nothing more.
    await answered(id, "third", 3);
    assert.equal(lastSent(id), `third ${id}`);
  });

  test("a conversation from before Kuvo Code kept what it was told hears its instructions as they are now, once", async () => {
    const { id } = box.next();
    await instruct(id, { "kuvo.moved": "You moved to this computer from the Old Mac." });
    await answered(id, "first", 1);
    // As a conversation kept by an older bridge: it has no word of what it was told.
    await box.claude.stop();
    const file = path.join(box.claude.home, "agents/sessions", id, "agent.json");
    const agent = JSON.parse(fs.readFileSync(file, "utf8"));
    for (const slot of Object.values(agent.threads ?? {})) delete slot.state?.claudeTold;
    delete agent.claudeTold;
    write(file, JSON.stringify(agent));
    assert.ok(!fs.readFileSync(file, "utf8").includes("claudeTold"));
    await box.claude.start();
    await answered(id, "second", 2);
    assert.ok(lastSent(id).includes("You moved to this computer from the Old Mac."));
    assert.ok(lastSent(id).endsWith(`\n\nsecond ${id}`));
    await answered(id, "third", 3);
    assert.equal(lastSent(id), `third ${id}`);
  });

  test("changed while Claude Code runs: a message that starts with / is told what changed too, as ordinary words", async () => {
    const { id } = box.next();
    await answered(id, "first", 1);
    // Its worktree changed: it starts again, going on with the same conversation.
    await instruct(id, { "kuvo.worktree": "You work in the worktree at /a/tree." });
    box.claude.script("/review", [result(["$UUID"])]);
    await box.claude.prompt(id, "/review");
    await box.claude.idles(id, 2);
    const typed = box.claude.heard().filter(line => line.type === "user").at(-1);
    const said = words(typed.message.content.findLast(part => part.type === "text").text);
    assert.ok(said.includes("You work in the worktree at /a/tree."));
    assert.ok(said.endsWith("\n\n/review"));
    assert.ok(box.claude.heard().find(line => line.argv && line.pid === typed.pid).argv.some(arg => arg.startsWith("--resume")));
    await answered(id, "go on", 3);
    assert.equal(lastSent(id), `go on ${id}`);
  });

  // (Its first half, a message Claude Code never took because it quit, depends on the line
  // handing that message over again after the exit: 4.1b's retry of missed messages.)
  test("a message Claude Code took and failed on: what changed isn't said again", async () => {
    const { id } = box.next();
    await answered(id, "first", 1);
    await instruct(id, { "kuvo.project-folders": "The project's other folder is /elsewhere." });
    // It takes it, and fails on it (Claude's API overloaded).
    const rows = await answered(id, "second", 2, [result(["$UUID"], "error_during_execution", { result: "Overloaded" })]);
    assert.ok(lastSent(id).includes("/elsewhere"));
    // Claude Code goes on, and the turn fails in Claude's words.
    assertMatch(idles(rows)[1], { outcome: "failed", error: { message: "Overloaded" } });
    await answered(id, "third", 3);
    assert.equal(lastSent(id), `third ${id}`);
  });

  test("once Claude Code summarized its conversation, what it has is what it was started with: nothing more to say", async () => {
    const { id } = box.next();
    await answered(id, "first", 1);
    await instruct(id, { "kuvo.worktree": "You work in the worktree at /b/tree." });
    // Kuvo summarizes it (its own /compact, typed to Claude Code).
    box.claude.script("/compact", [
      { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", pre_tokens: 100 }, parent_tool_use_id: null },
      result(["$UUID"]),
    ]);
    assert.equal((await box.claude.compact(id)).status, 200);
    await box.claude.idles(id, 2);
    await answered(id, "after", 3);
    assert.equal(lastSent(id), `after ${id}`);
  });
});

describe("what Claude Code says as it stops", () => {
  const box = resident();
  const windows = process.platform === "win32";
  const plain = "Claude Code process exited with code 1";
  const carryOn = "Your previous step was interrupted when your process stopped. Carry on with the user's request and any added messages from where you left off; check what already happened before repeating any actions.";
  /** A message the next Claude Code stops before taking, having said `stderr`: how its turn ends. */
  async function stopsAsItStarts(id, stderr, more) {
    const turns = idles(await box.claude.rows(id)).length + 1;
    const directory = fs.realpathSync(path.join(box.claude.home, "projects", id));
    const starts = () => box.claude.heard().filter(line => line.startupExit && line.cwd === directory);
    const before = starts().length;
    // A single exited process is retried and no longer ends the logical turn.
    // The user sees the startup diagnostic only if recovery keeps failing.
    box.claude.stopsAsItStarts(stderr, { ...more, repeat: true });
    const text = `go ${turns} ${id}`;
    box.claude.script(text, [result(["$UUID"])]);
    try {
      await box.claude.prompt(id, text);
      const rows = await box.claude.idles(id, turns);
      assert.equal(idles(rows).length, turns, "Recovery must not create extra logical turns");
      assert.equal(starts().length - before, 4,
        `One original start and three recovery attempts: ${JSON.stringify(starts().slice(before))}\n${box.claude.log()}`);
      return idles(rows)[turns - 1];
    } finally {
      fs.rmSync(path.join(box.claude.env.HOME, "claude-start.json"), { force: true });
    }
  }
  const said = async (id, stderr, more) => (await stopsAsItStarts(id, stderr, more)).error?.message;

  test("stopped before it took your message, the turn fails with the last line it said, without a secret or a stack", async () => {
    const { id } = box.next();
    for (const [line, told] of [
      ["cannot reach https://me:p@ss@proxy.test/v1", "cannot reach https://…@proxy.test/v1"],
      ["sent Bearer abc.def-ghi, Authorization: Basic Zm9v", "sent Bearer …, Authorization: …"],
      [`API_KEY="a b" TOKEN=k1 x-api-key: k2`, `API_KEY=… TOKEN=… x-api-key: …`],
      [`{"apiKey":"k3","password": "k4"}`, `{"apiKey":…,"password": …}`],
      ["password: k5 auth_token: k6", "password: … auth_token: …"],
      ["ran it with --token k7 --api-key=k8", "ran it with --token … --api-key=…"],
      ["Invalid token sk-ant-oat01-abcdefghijklmnop", "Invalid token sk-ant-…"],
    ]) {
      const ended = await stopsAsItStarts(id, `${line}\n`);
      try {
        assertMatch(ended, { outcome: "failed", error: { message: `${plain}: ${told}` } });
      } catch (error) {
        throw new Error(`${error.message}\nFixture resident log:\n${box.claude.log()}`, { cause:error });
      }
    }
    // Its stack, and the runtime's banner, aren't why.
    assert.equal(await said(id, "Error: out of memory\n    at run (cli.js:1:1)\n\nBun v1.3.14 (macOS arm64)\n"), `${plain}: Error: out of memory`);
  });

  test("a plain sentence keeps its words", async () => {
    const { id } = box.next();
    for (const line of ["Bearer token expired", "Invalid API key: not found", "Invalid token: expired", "max_tokens=4096 is too many", "Authorization failed for that account"]) {
      assert.equal(await said(id, `${line}\n`), `${plain}: ${line}`);
    }
  });

  test("a line too long to keep whole is left out, so no piece of a token gets through", async () => {
    const { id } = box.next();
    assert.equal(await said(id, `sk-ant-oat01-${"a".repeat(5000)}\n`), plain);
  });

  test("what an earlier Claude Code said isn't why a later one stopped", async () => {
    const { id } = box.next();
    assert.equal(await said(id, "the first one's reason\n"), `${plain}: the first one's reason`);
    assert.equal(await said(id, ""), plain);
  });

  test("one being replaced, still writing as it goes, doesn't speak for the new one", async () => {
    const setting = value => fs.writeFileSync(path.join(box.claude.home, "box", "conversation-compaction.json"), JSON.stringify(value));
    try {
      const { id } = box.next();
      // It answers, leaving something running that holds its error output.
      box.claude.script(`first ${id}`, [{ linger: { stderr: "the old one's last words\n", until: "old-goes" } }, result(["$UUID"])]);
      await box.claude.prompt(id, `first ${id}`);
      await box.claude.idles(id, 1);
      // The summary setting changed: the next message starts another, which stops as it starts,
      // once what the old one left has spoken.
      const conversations = () => box.claude.heard().filter(line => line.argv?.some(arg => arg.startsWith("--session-id") || arg.startsWith("--resume"))).length;
      const before = conversations();
      setting("600000");
      const ended = stopsAsItStarts(id, "", { until: "new-goes" });
      await until(() => conversations() > before, "The next Claude Code never started.");
      box.claude.go("old-goes");
      // (On Windows what Claude Code left running ends with it: nothing of it is left to speak.)
      if (!windows) await until(() => box.claude.heard().some(line => line.lingered), "What the old one left never spoke.");
      box.claude.go("new-goes");
      const terminal = await ended;
      assertMatch(terminal, { outcome: "failed" });
      const lifecycle = path.join(box.claude.home, "run", "agents", "hold", "lifecycle.log");
      const exits = () => fs.existsSync(lifecycle)
        ? fs.readFileSync(lifecycle, "utf8").split("\n").filter(line => line.includes('"child exited"') && line.includes(id))
        : [];
      assert.equal(terminal.error?.message, plain, [
        JSON.stringify(box.claude.heard().filter(line => line.startupExit)),
        ...exits(), box.claude.log(),
      ].join("\n"));
    } finally {
      fs.rmSync(path.join(box.claude.home, "box", "conversation-compaction.json"), { force: true });
    }
  });

  test("a warning from a turn that went through isn't why a later one stopped", async () => {
    const { id } = box.next();
    box.claude.script(`first ${id}`, [{ stderr: "warning: something old\n" }, result(["$UUID"])]);
    await box.claude.prompt(id, `first ${id}`);
    assertMatch(idles(await box.claude.idles(id, 1))[0], { outcome: "succeeded" });
    box.claude.script(`second ${id}`, [{ exit: 1 }]);
    box.claude.script(carryOn, [{ exit: 1 }]);
    await box.claude.prompt(id, `second ${id}`);
    const ended = idles(await box.claude.idles(id, 2))[1];
    assertMatch(ended, { outcome: "failed", error: { message: "The agent's process repeatedly stopped before finishing the turn." } });
  });

  test("Claude Code quitting after it took your message resumes the same turn without a failure", async () => {
    const { id } = box.next();
    box.claude.script(`go ${id}`, [{ stderr: "Error: out of memory\n    at run (cli.js:1:1)\n\nBun v1.3.14 (macOS arm64)\n", exit: 1 }]);
    box.claude.script(carryOn, [...streams("$UUID", [{ type: "text", text: "Recovered and finished." }]), result(["$UUID"])]);
    await box.claude.prompt(id, `go ${id}`);
    const rows = await box.claude.idles(id, 1);
    const ended = idles(rows)[0];
    assertMatch(ended, { outcome: "succeeded" });
    assert.equal(idles(rows).length, 1);
    assert.equal(rows.filter(row => row.type === "user").length, 1);
    assert.ok(texts(rows).includes("Recovered and finished."), JSON.stringify(rows));
    assert.equal(ended.error, undefined);
  });


  test("Claude Code quitting while a command runs: the command's step doesn't stay running", async () => {
    const { id } = await box.begin([
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_dead", name: "Bash", input: { command: "npm run build" } }]),
      { sleep: 300 },
      { stderr: "Killed\n", exit: 137 },
    ]);
    const rows = await box.claude.idles(id);
    const command = toolCalls(rows).find(part => part.callID === "toolu_dead" || part.id === "toolu_dead") ?? toolCalls(rows)[0];
    assert.ok(command, JSON.stringify(rows));
    assert.notEqual(command.state.status, "running", JSON.stringify(command));
    assert.notEqual(command.state.status, "pending", JSON.stringify(command));
  });

  test("with its error output held open by what it left running: what comes after it stopped still counts", {
    skip: windows && "On Windows what Claude Code left running ends with it, so nothing speaks after it.",
  }, async () => {
    const { id } = box.next();
    assert.equal(await said(id, "", { linger: { stderr: "said as it went\n", after: 300 } }), `${plain}: said as it went`);
  });

  test("with its error output held open by what it left running: the failure doesn't wait for long, and leaves out a line still coming", async () => {
    const { id } = box.next();
    try {
      assert.equal(await said(id, "a whole line\nhttps://me:hunt", { linger: { stderr: "er2@proxy\n", until: "held-goes" } }), `${plain}: a whole line`);
      // Recovery makes several attempts; the final one must still finish promptly
      // without waiting indefinitely for the descendant's inherited stderr.
      const last = box.claude.heard().findLast(line => line.startupExit);
      assert.ok(last && Date.now() - last.at < 8000, JSON.stringify(last));
    } finally {
      box.claude.go("held-goes");
    }
  });

  test("with its error output held open by what it left running: you can stop the turn while it waits", async () => {
    const { id } = box.next();
    try {
      box.claude.stopsAsItStarts("", { linger: { until: "waits-goes" } });
      box.claude.script(`go ${id}`, [result(["$UUID"])]);
      const before = box.claude.heard().filter(line => line.argv).length;
      await box.claude.prompt(id, `go ${id}`);
      await until(() => box.claude.heard().filter(line => line.argv).length > before, "Claude Code never started.");
      try { await box.claude.interrupt(id); }
      catch(error) { throw new Error(`Stop refused for ${id} at ${Date.now()}: ${error.message}\nRows: ${JSON.stringify(await box.claude.rows(id))}\nFixture resident log:\n${box.claude.log()}`, {cause:error}); }
      assertMatch(idles(await box.claude.idles(id, 1))[0], { outcome: "interrupted" });
    } finally {
      box.claude.go("waits-goes");
    }
  });
});

test("background output during model configuration reaches the conversation", { timeout: 60000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const id = "ses_controlOutput";
  const directory = path.join(claude.home, "projects", id);
  fs.mkdirSync(directory, { recursive: true });
  claude.seed(id, { directory, model: "default" });
  const task = { task_id: "t_during_control", task_type: "local_bash", description: "Build during configuration" };
  claude.script("control:set_model", [
    { type: "system", subtype: "task_started", ...task, tool_use_id: "tool_during_control", is_backgrounded: true, session_id: "$SESSION" },
    { type: "system", subtype: "background_tasks_changed", tasks: [task], session_id: "$SESSION" },
  ]);
  claude.script("Configure", [result(["$UUID"])]);
  await claude.start();
  await claude.prompt(id, "Configure");
  await claude.idles(id, 1);
  assertMatch(await claude.work(), { sessions: { [id]: { commands: 1 } } });
});

describe("Claude Code's background commands", () => {
  const box = resident();
  const bash = (call, command) => ({ type: "assistant", message: { id: `m_${call}`, role: "assistant", model: "opus", content: [{ type: "tool_use", id: call, name: "Bash", input: { command, run_in_background: true } }] }, parent_tool_use_id: null, session_id: "$SESSION" });
  const started = (task, call, more = {}) => ({ type: "system", subtype: "task_started", task_id: task, task_type: "local_bash", description: "In the background", tool_use_id: call, is_backgrounded: true, session_id: "$SESSION", ...more });
  const live = tasks => ({ type: "system", subtype: "background_tasks_changed", tasks: tasks.map(task => ({ task_id: task, task_type: "local_bash", description: "In the background" })), session_id: "$SESSION" });
  const ended = (task, call, more = {}) => ({ type: "system", subtype: "task_notification", task_id: task, status: "completed", tool_use_id: call, summary: "exit code 0", session_id: "$SESSION", ...more });
  const listed = id => until(async () => (await box.claude.work()).sessions[id], "The command it left running was never listed.");
  // The aggregate count is immediate; a bar row settles for one second so
  // momentary commands never flash into the conversation.
  const settledBar = id => {
    let bar;
    return until(async () => {
      bar = await box.claude.work(`/${id}`);
      return bar.commands.length === 1 && bar;
    }, () => "The running command never appeared in the bar: " + JSON.stringify(bar));
  };
  const gone = id => until(async () => !(await box.claude.work()).sessions[id], "The command it left running stayed listed.");
  const words = text => text.replace(/\n\n<from-phone>[\s\S]*<\/from-phone>$/, "");
  const took = (id, text) => box.claude.heard().find(line => {
    if (line.type !== "user") return false;
    const sent = words(line.message.content.findLast(part => part.type === "text")?.text ?? "");
    const message = `${text} ${id}`;
    // A new process may carry the saved conversation before the actual prompt.
    return sent === message || (sent.startsWith("This conversation began with another agent,") && sent.endsWith(`\n\nUser message:\n${message}`));
  })?.pid;

  test("a command it leaves running shows in the bar with what it printed, until it ends", async () => {
    const { id } = box.next();
    box.claude.printed("t_server", "ready on :3000\n");
    box.claude.script(`go ${id}`, [bash("tool_server", "npm run dev"), started("t_server", "tool_server"), live(["t_server"]), result(["$UUID"]),
      { until: "server-ends" }, ended("t_server", "tool_server"), live([])]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    assertMatch(await listed(id), { commands: 1, subagents: 0, tasks: 0 });
    const bar = await settledBar(id);
    assert.equal(bar.commands.length, 1);
    assertMatch(bar.commands[0], { command: "npm run dev", agents: true });
    // What's at work under it besides itself, as the session lists say: nothing.
    const { working, asking, sessions, words: pieces } = bar.activity;
    assert.equal(working, 0);
    assert.equal(asking, 0);
    assert.deepEqual(sessions, []);
    assert.ok(Array.isArray(pieces) && pieces.length === 0, "no count pieces for an idle session");
    // The Activity dot still shows the command; the conversation's own
    // Working row is driven by its turn, not the background feed.
    assert.equal(bar.atWork, true);
    await until(async () => {
      const read = await request(box.claude.listener, "GET", `kuvo/sessions/${id}/open?limit=50`, undefined, headers);
      return read.status === 200 && read.json.running === false;
    }, "A background command kept the finished conversation Working");
    const output = `/${id}/commands/${bar.commands[0].id}/output`;
    assertMatch(await box.claude.work(output), { output: "ready on :3000", cut: false, state: "running" });
    // It ends: the bar lets it go, and what it printed stands.
    box.claude.go("server-ends");
    await gone(id);
    assertMatch(await until(async () => {
      const read = await box.claude.work(output);
      return read.state === "ended" && read;
    }, "Its end never showed."), { command: { command: "npm run dev" }, state: "ended" });
  });

  test("stopping a background command uses its own description in the conversation", async () => {
    const { id } = await box.begin([
      bash("tool_build", "npm run build"),
      started("t_build", "tool_build", { description: "Build the project" }),
      ...streams("$UUID", [{ type: "tool_use", id: "tool_stop", name: "TaskStop", input: { task_id: "t_build" } }]),
      toolResult("tool_stop", "Stopped."),
      ended("t_build", "tool_build", { status: "stopped" }), live([]),
      result(["$UUID"]),
    ]);
    await box.claude.idles(id, 1);
    const stopped = toolCalls(await box.claude.rows(id)).find(tool => tool.name === "taskstop");
    assertMatch(stopped, { title: "Stopped a background command", doing: "Stopping a background command",
      state: { input: { title: "Build the project" } } });
  });

  // (claude.test.ts: "a command it leaves running shows in the bar; when it ends, the turn it starts
  // on its own shows too"; #5205: every tool of that turn was refused, "Kuvo Code's settings don't
  // allow this", in a conversation with nothing asked first.)
  test("when a command it left running ends after the turn, the turn Claude Code begins on its own shows, and its tools run", async () => {
    const { id } = box.next();
    const said = (call, content) => ({ type: "assistant", message: { id: `m_${call}`, role: "assistant", model: "opus", content }, parent_tool_use_id: null, session_id: "$SESSION", user_message_uuids: [] });
    box.claude.script(`go ${id}`, [bash("tool_job", "cargo build"), started("t_job", "tool_job"), live(["t_job"]), result(["$UUID"]),
      { until: "job-ends" }, ended("t_job", "tool_job"), live([]),
      said("own_1", [{ type: "tool_use", id: "toolu_own", name: "Bash", input: { command: "cat build.log" } }]),
      hook("own-h1", "Bash", { command: "cat build.log" }, "toolu_own"), { reply: "own-h1" },
      toolResult("toolu_own", "Finished"),
      said("own_2", [{ type: "text", text: "The build finished." }]),
      result([])]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    box.claude.go("job-ends");
    const answered = (await box.claude.answered(id, "own-h1")).response;
    assert.notEqual(answered?.hookSpecificOutput?.permissionDecision, "deny", JSON.stringify(answered));
    const rows = await box.claude.idles(id, 2, "The turn it began on its own never showed.");
    assert.ok(texts(rows).includes("The build finished."), JSON.stringify(rows.slice(-4)));
    // Its reply shows as any other: its turn's row says nothing before it (no centred line).
    assert.deepEqual(rows.flatMap(row => row.type === "synthetic" ? [row.text] : []), [""]);
  });

  // (The last turn's rules: between turns there's no one to ask, so what your rules ask about
  // is refused, and what they let go goes.)
  for (const ask of [false, true]) test(`a tool it runs between turns goes by the last turn's rules: ${ask ? "Ask First refuses a command" : "nothing asked first lets it run"}`, async () => {
    const { id } = box.next({ ask });
    box.claude.script(`go ${id}`, [result(["$UUID"]), { until: `between-${id}` },
      hook("between-h1", "Bash", { command: "ls" }, "toolu_between"), { reply: "between-h1" }]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    box.claude.go(`between-${id}`);
    const answered = (await box.claude.answered(id, "between-h1")).response?.hookSpecificOutput;
    assert.equal(answered?.permissionDecision, ask ? "deny" : undefined, JSON.stringify(answered));
  });

  // (claude.test.ts: "a turn it begins while an undo is staged is stopped, and the undo stays".)
  test("a turn it begins on its own while an Undo is staged is stopped, unshown, and the Undo stays", async () => {
    const { id } = box.next();
    box.claude.script(`go ${id}`, [bash("tool_staged", "cargo build"), started("t_staged", "tool_staged"), live(["t_staged"]), result(["$UUID"]),
      { until: "staged-ends" }, ended("t_staged", "tool_staged"), live([]),
      { type: "assistant", message: { id: "m_staged_own", role: "assistant", model: "opus", content: [{ type: "text", text: "About the build." }] }, parent_tool_use_id: null, session_id: "$SESSION", user_message_uuids: [] },
      { wait: "interrupt" }, result([], "error_during_execution")]);
    await box.claude.prompt(id, `go ${id}`);
    const rows = await box.claude.idles(id, 1);
    const messageID = rows.find(row => row.type === "user").id;
    const staged = await request(box.claude.listener, "POST", `${box.claude.route(id)}/revert/stage`, { messageID }, headers, 45000);
    assert.equal(staged.status, 200, staged.text);
    box.claude.go("staged-ends");
    await until(() => box.claude.heard().some(line => line.type === "control_request" && line.request?.subtype === "interrupt"),
      () => ["It was never stopped.", JSON.stringify(box.claude.heard().slice(-5)), box.claude.log()].join("\n"));
    await until(async () => !(await box.claude.work()).sessions[id], "The command it left running stayed listed.");
    const after = await box.claude.rows(id);
    assert.equal(idles(after).length, 1);
    assert.ok(!texts(after).includes("About the build."));
    assert.equal((await box.claude.session(id)).revert?.messageID, messageID);
  });

  // (claude.test.ts: "a turn of its own answered before your message: your turn ends with the
  // result that answers yours".)
  test("a turn of its own still ending as your message goes doesn't end yours", async () => {
    const { id } = box.next();
    const said = (call, text, uuids) => ({ type: "assistant", message: { id: `m_${call}`, role: "assistant", model: "opus", content: [{ type: "text", text }] }, parent_tool_use_id: null, session_id: "$SESSION", user_message_uuids: uuids });
    box.claude.script(`go ${id}`, [bash("tool_late", "cargo build"), started("t_late", "tool_late"), live(["t_late"]), result(["$UUID"]),
      { until: "late-ends" }, ended("t_late", "tool_late"), live([]), said("late_own", "About the build.", []),
      { wait: "interrupt" }, { until: "late-result" }, result([], "error_during_execution")]);
    box.claude.script(`next ${id}`, [said("late_next", "Here's the next step.", ["$UUID"]), result(["$UUID"])]);
    await box.claude.prompt(id, `go ${id}`);
    const rows = await box.claude.idles(id, 1);
    const messageID = rows.find(row => row.type === "user").id;
    // (Staged, the turn it begins is turned away: it's still ending as your next message goes.)
    const staged = await request(box.claude.listener, "POST", `${box.claude.route(id)}/revert/stage`, { messageID }, headers, 45000);
    assert.equal(staged.status, 200, staged.text);
    box.claude.go("late-ends");
    await until(() => box.claude.heard().some(line => line.type === "control_request" && line.request?.subtype === "interrupt"), "It was never stopped.");
    await box.claude.prompt(id, `next ${id}`);
    await until(() => heardUser(box.claude, `next ${id}`).length, "Claude Code never got the next message.");
    box.claude.go("late-result");
    // (Your message made the Undo final: the rows are its turn's on.)
    const after = await until(async () => {
      const rows = await box.claude.rows(id);
      return rows.at(-1)?.type === "idle" && texts(rows).includes("Here's the next step.") && rows;
    }, () => ["Your turn never ended with its answer.", box.claude.log()].join("\n"));
    // (Before, the end of its own turn ended yours, failed, before Claude Code read your message.)
    assert.deepEqual(idles(after).map(idle => idle.outcome).filter(outcome => outcome !== "succeeded"), [], JSON.stringify(after));
  });

  // (Were it said to run while only what it left running goes, a client would show "Working…" and
  // Stop under a reply that's done.)
  test("a turn that ended with a command left running isn't said to run, though the command is at work", async () => {
    const { id } = box.next();
    box.claude.script(`go ${id}`, [bash("tool_preview", "npm run preview"), started("t_preview", "tool_preview"), live(["t_preview"]), result(["$UUID"]),
      { until: "preview-ends" }, ended("t_preview", "tool_preview"), live([])]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    assertMatch(await listed(id), { commands: 1 });
    const read = async route => {
      const answer = await request(box.claude.listener, "GET", route, undefined, { "x-kuvo-from": "app" }, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    // At work, as its row says, while the command runs...
    await until(async () => (await read("kuvo/sessions/list")).sessions?.[id]?.running === true, "Its row never said it was at work.");
    // ...but its turn is over: where it is comes to say nothing runs (once the list has taken in
    // the turn's end), and neither do the agents.
    try {
      let where;
      await until(async () => (where = await read(`kuvo/sessions/${id}/location`)).running === false,
        () => `Where it is still said its turn ran: ${JSON.stringify(where)}`);
      assert.equal(where.place, "agents");
      assert.equal((await read("kuvo/agents/api/session/active")).data[id], undefined);
    } finally {
      box.claude.go("preview-ends");
    }
    await gone(id);
  });

  test("Stop on what it left running ends it, through Claude Code", async () => {
    const { id } = box.next();
    box.claude.script(`go ${id}`, [bash("tool_watch", "npm run watch"), started("t_watch", "tool_watch"), live(["t_watch"]), result(["$UUID"])]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    assertMatch(await listed(id), { commands: 1 });
    await box.claude.stopBackground(id);
    await gone(id);
    assert.ok(box.claude.heard().some((line) => line.type === "control_request" && line.request?.subtype === "stop_task" && line.request.task_id === "t_watch"),
      "Claude Code was never told to stop it.");
  });

  test("a finished background command shows the final output file after Claude Code forgets its output", async () => {
    const { id } = box.next();
    const file = path.join(box.claude.home, `build-${id}.output`);
    box.claude.printed("t_build", "Compiling\n");
    box.claude.script(`go ${id}`, [bash("tool_build", "cargo build"), started("t_build", "tool_build"), live(["t_build"]), result(["$UUID"]),
      { until: "build-ends" }, ended("t_build", "tool_build", { output_file: file }), live([])]);
    await box.claude.prompt(id, `go ${id}`);
    await box.claude.idles(id, 1);
    await listed(id);
    const [command] = (await settledBar(id)).commands;
    const output = `/${id}/commands/${command.id}/output`;
    assertMatch(await box.claude.work(output), { command: { id: command.id, agents: true }, output: "Compiling", state: "running" });
    fs.writeFileSync(file, "Compiling\nFinished\n");
    box.claude.printed("t_build");
    box.claude.go("build-ends");
    await gone(id);
    assertMatch(await until(async () => {
      const read = await box.claude.work(output);
      return read.state === "ended" && read;
    }, "Its end never showed."), { command: { id: command.id, agents: true }, output: "Compiling\nFinished", state: "ended" });
  });

  test("a foreground command keeps its start time when moved to the background", async () => {
    const { id } = box.next();
    const before = Date.now();
    box.claude.script(`go ${id}`, [started("t_moved", "tool_moved", { is_backgrounded: false }), { until: "moves" },
      { type: "system", subtype: "task_updated", task_id: "t_moved", patch: { is_backgrounded: true }, session_id: "$SESSION" }, live(["t_moved"]),
      result(["$UUID"]), { until: "moved-ends" }, ended("t_moved", "tool_moved"), live([])]);
    await box.claude.prompt(id, `go ${id}`);
    await until(() => took(id, "go"), "Claude Code never took the message.");
    const startedBy = Date.now();
    await new Promise(resolve => setTimeout(resolve, 400));
    box.claude.go("moves");
    await listed(id);
    const [command] = (await settledBar(id)).commands;
    assert.ok(command.started >= before && command.started < startedBy + 250, JSON.stringify({ before, startedBy, command }));
    box.claude.go("moved-ends");
    await gone(id);
    await box.claude.idles(id, 1);
  });

  test("changing the summary setting leaves Claude Code's background command running", async () => {
    const setting = path.join(box.claude.home, "box", "conversation-compaction.json");
    try {
      const { id } = box.next();
      box.claude.script(`go ${id}`, [bash("tool_tests", "scripts/test.sh"), started("t_tests", "tool_tests"), live(["t_tests"]), result(["$UUID"])]);
      await box.claude.prompt(id, `go ${id}`);
      await box.claude.idles(id, 1);
      await listed(id);
      fs.writeFileSync(setting, JSON.stringify("200000"));
      // Its next message goes to the same Claude Code: starting another would end the tests.
      box.claude.script(`still ${id}`, [result(["$UUID"]), { until: "tests-end" }, ended("t_tests", "tool_tests"), live([])]);
      await box.claude.prompt(id, `still ${id}`);
      await box.claude.idles(id, 2);
      assert.equal(took(id, "still"), took(id, "go"));
      assertMatch(await box.claude.work(), { sessions: { [id]: { commands: 1 } } });
      // Once they're done, the next starts one with the new setting.
      box.claude.go("tests-end");
      await gone(id);
      // Rust now continues a background completion as its own turn. Finish
      // that turn before checking which process takes the next user message.
      let completed = 2;
      await until(() => heardUser(box.claude, "Claude Code reported these background task notifications:").some(line =>
        line.message.content.some(part => part.type === "text" && part.text.includes('"task_id":"t_tests"'))),
      "Claude never took the background completion.");
      await box.claude.idles(id, ++completed);
      box.claude.script(`then ${id}`, [result(["$UUID"])]);
      await box.claude.prompt(id, `then ${id}`);
      await box.claude.idles(id, completed + 1);
      const next = took(id, "then");
      assert.ok(next, JSON.stringify(box.claude.heard().filter(line => line.type === "user").slice(-5)));
      assert.notEqual(next, took(id, "go"));
      const launched = box.claude.heard().find(line => line.argv && line.pid === next);
      assert.equal(launched.env.CLAUDE_CODE_AUTO_COMPACT_WINDOW, "233000");
    } finally {
      fs.rmSync(setting, { force: true });
    }
  });
});

test("opening a legacy picture keeps its bytes under attachments, and the next turn never rewrites old rows", {timeout:120000},async()=>{
  const claude=await scriptedClaude();
  const id="ses_legacyPicture",folder=path.join(claude.home,"agents/sessions",id),old=path.join(folder,"messages.json"),dbFile=path.join(folder,"messages-v1.sqlite");
  const raw=Buffer.from("A screenshot with bytes. ".repeat(16384)),data=raw.toString("base64");
  const row={type:"user",id:"msg_legacyPicture",text:"Review this \\🌙",time:{created:1},files:[{mime:"image/png",name:"screen.png",source:{type:"uri",uri:"data:image/png;base64,"+data}}]};
  try{
    claude.seed(id,{model:"opus"});write(old,JSON.stringify([row,{...row,id:"msg_againPicture"},{type:"idle",id:"msg_legacyPictureIdle",time:{created:2},outcome:"succeeded"}]));
    claude.script("Another screenshot",[
      ...streams("$UUID",[{type:"tool_use",id:"picture_call",name:"Read",input:{file_path:"screen.png"}}]),
      {type:"user",message:{content:[{type:"tool_result",tool_use_id:"picture_call",content:[{type:"image",source:{type:"base64",media_type:"image/png",data}}]}]},parent_tool_use_id:null},
      ...streams("$UUID",[{type:"text",text:"Done."}]),result(["$UUID"])
    ]);
    await claude.start();
    const opened=await claude.rows(id);
    assert.deepEqual(opened.filter(row=>row.type==="user").map(row=>row.id),["msg_legacyPicture","msg_againPicture"]);
    const uri=opened[0].files[0].source.uri;
    assert.ok(uri.startsWith("file:"),uri.slice(0,100));
    assert.deepEqual(fs.readFileSync(fileURLToPath(uri)),raw);
    assert.equal(opened[1].files[0].source.uri,uri);
    const pictures=path.join(claude.home,"attachments",id,"transcript-pictures");
    assert.equal(fs.readdirSync(pictures).length,1);
    const portable=fs.readFileSync(old,"utf8");
    assert.doesNotMatch(portable,/data:image\//);assert.match(portable,/screen.png/);
    const db=new DatabaseSync(dbFile);
    try{db.exec("CREATE TRIGGER old_message_is_immutable BEFORE UPDATE ON message WHEN old.id IN ('msg_legacyPicture','msg_againPicture') BEGIN SELECT RAISE(ABORT,'old message rewritten'); END;");}finally{db.close();}
    await claude.prompt(id,"Another screenshot");
    const final=await claude.idles(id,2);
    assert.equal(final.at(-1).outcome,"succeeded");
    assert.ok(toolCalls(final).some(tool=>tool.state?.content?.some(output=>output.type==="file"&&output.uri===uri)));
    assert.equal(fs.readdirSync(pictures).length,1);
    assert.equal(fs.readFileSync(old,"utf8"),portable);
    await claude.stop();await claude.start();
    const again=await claude.rows(id);assert.deepEqual(again,final);
  }finally{await claude.close();}
});

// The app follows the bot's own conversation before the question arrives. Hold
// the native turn open until the tool has returned and work has continued.
for (const count of [1, 3]) {
  test(`a working bot posts ${count} question${count === 1 ? "" : "s"} in one call and hears the answers as a message`, { timeout: 90000 }, async t => {
    const bot = await scriptedClaude({});
    t.after(() => bot.close());
    write(path.join(bot.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    write(path.join(bot.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    const listener = await bot.start();
    const call = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const model = { providerID: "claude-code", id: "opus" };
    await until(async () => (await call("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each =>
      each.providerID === model.providerID && each.id === model.id), "Missing fixture model.");
    const made = await call("POST", "kuvo/bots", { name: "Scout", model, request: "bot-asks-request" });
    assert.equal(made.status, 201, made.text);
    const { id, session } = made.json.bot;
    await bot.idles(session);
    const questions = ["Which size?", "Which color?", "Which day?"].slice(0, count).map((question, i) => ({
      question, header: ["Size", "Color", "Day"][i], multiSelect: false,
      options: [[ "Small", "Large" ], [ "Blue", "Red" ], [ "Monday", "Friday" ]][i].map(label => ({ label })),
    }));
    const input = { questions };
    const status = "Kuvo showed your question. The user’s answer will arrive as a new message. Continue with other work meanwhile.";
    bot.script("Make a plan", [
      { until: "ask" },
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_plan", name: "AskUserQuestion", input }]),
      canUse("plan", "AskUserQuestion", input, "toolu_plan"),
      { reply: "plan", deny: [toolResult("toolu_plan", status, { error: true })] },
      ...streams("$UUID", [{ type: "text", text: "Still working." }]),
      { until: "finish" }, result(["$UUID"]),
    ]);
    await bot.prompt(session, "Make a plan");
    const now = async () => (await call("GET", "kuvo/bots")).json.bots.find(row => row.id === id).now;
    await until(async () => (await now()).working === 1, "The bot never started.");
    // A newer worktree file prevents the session list from publishing a
    // fresh inventory. A conversation's own asks must still stream.
    const file = path.join(bot.home, "box", "worktrees.json");
    if (count === 3) write(file, '{"formatVersion":999}');
    const watch = Buffer.from(JSON.stringify({ cards: `kuvo/sessions/${session}/asks/events` })).toString("base64url");
    const line = await openLine(listener, "?watch=" + watch, undefined, headers, 20000);
    try {
      const frames = line.frames();
      const next = async () => {
        for (;;) {
          const { value: frame, done } = await frames.next();
          assert.equal(done, false, "The ask stream ended.");
          if (frame.t === "cards") return frame.d.asks;
        }
      };
      assert.deepEqual(await next(), []);
      bot.go("ask");
      const posted = await next();
      assert.equal(posted.length, 1);
      const [card] = posted;
      assertMatch(card, { kind: "question", session, posted: true, shown: { waits: false } });
      assert.deepEqual(card.questions.map(q => q.question), questions.map(q => q.question));
      const rows = await until(async () => {
        const rows = await bot.rows(session);
        return texts(rows).includes("Still working.") && rows;
      }, "The question blocked the bot.");
      if (count === 3) write(file, '{"formatVersion":1}');
      assertMatch(await now(), { working: 1, asking: 0 });
      const reply = bot.heard().find(row => row.type === "control_response" && row.response?.request_id === "plan");
      assertMatch(reply.response, { subtype: "success", response: { message: status, toolUseID: "toolu_plan" } });
      assertMatch(toolCalls(rows).at(-1), { name: "question", state: { status: "completed" } });
      const opened = await call("GET", `kuvo/sessions/${session}/open?limit=50`);
      const tool = toolCalls(opened.json.data).find(call => call.name === "question");
      assert.equal(tool.state.status, "completed");
      assert.equal(tool.failure, undefined);
      bot.go("finish");
      await bot.idles(session, 2);
      await until(async () => (await now()).asking === 1, "The idle bot lost its question.");
      // Only when the bot finishes its other work does this question need the user's answer.
      assert.deepEqual(await next(), [{ ...card, shown: { ...card.shown, waits: true } }]);
      const answers = Object.fromEntries(card.questions.map(q => [q.key, q.options[0].value]));
      await answerSessionAsk(listener, session, card.id, { answers });
      assert.deepEqual(await next(), []);
      await until(() => bot.heard().some(row => row.type === "user" && row.message.content.some(part =>
        questions.every(q => part.text?.includes(q.question) && part.text.includes(q.options[0].label)))), "Missing answers.");
    } finally {
      line.close();
      bot.go("finish");
    }
  });
}
