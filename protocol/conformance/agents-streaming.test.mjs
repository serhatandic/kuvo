// A coding agent's reply as the app follows it on the agents' feed (`kuvo/agents/api/event`, on the
// line): its step, then its words as the agent writes them, each piece where it goes, while the agent
// is still writing; its thinking and tool calls as they go; a summary it makes by itself. On scripted
// stand-ins of every agent: Codex, Claude Code, Grok, Antigravity and Cursor (OpenCode's case is in
// agents-opencode.test.mjs, on its stand-in model).
// A command's output shows as it's printed for those that say it while it runs: Codex, Grok,
// Antigravity and Cursor. Claude Code says a command's output only once it's done (its
// `tool_progress` carries only the time gone by). OpenCode's isn't covered here: its stand-in
// model runs no command.
import assert from "node:assert/strict";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { feedOf, first, rest, whole, wordsGrow } from "./agent-feed.mjs";
import { result, scriptedClaude, streams, toolResult } from "./claude.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";

const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;
/** Prompts `text` on `fixture`'s conversation `id` and checks the words grow, with the feed open first. */
async function promptAndWatch(fixture, id, text, gate) {
  const feed = await feedOf(fixture.listener, id);
  try {
    await fixture.prompt(id, text);
    await wordsGrow(feed, () => fixture.go(gate));
    await fixture.idles(id);
  } finally {
    feed.close();
  }
}

const [printed, later] = ["1 passed\n", "2 passed\n"];
/**
 * Prompts `text` on `fixture`'s conversation `id`, whose agent runs a command that prints `printed`
 * and is held at `gate` before it prints `later`: what it printed shows on the feed while it's
 * still running, and all of it as it's done.
 */
async function promptAndRun(fixture, id, text, gate) {
  const feed = await feedOf(fixture.listener, id);
  try {
    await fixture.prompt(id, text);
    const called = await feed.next((event) => event.type === "session.tool.called", "its command called");
    const call = called.data.id;
    const shown = await feed.next((event) => event.type === "session.tool.progress" && event.data.id === call && event.data.metadata?.output, "its output, while it runs");
    assert.equal(shown.data.metadata.output, printed);
    fixture.go(gate);
    const done = await feed.next((event) => event.type === "session.tool.success" && event.data.id === call, "its command done");
    assert.deepEqual(done.data.content, [{ type: "text", text: printed + later }]);
    await fixture.idles(id);
  } finally {
    feed.close();
  }
}

describe("Codex's reply on the feed", { skip }, () => {
  let codex;
  const item = (method, value) => [method, { item: value }];
  before(async () => {
    if (skip) return;
    codex = await scriptedCodex();
    for (const id of ["ses_stream_words", "ses_stream_tools", "ses_stream_output"]) codex.seed(id);
    await codex.start();
  });
  after(async () => codex?.close());

  test("its words grow as it writes them", { timeout: 60000 }, async () => {
    codex.script("write slowly", [
      item("item/started", { type: "agentMessage", id: "m1", text: "" }),
      ["item/agentMessage/delta", { itemId: "m1", delta: first }],
      { until: "codex-rest" },
      ["item/agentMessage/delta", { itemId: "m1", delta: rest }],
      item("item/completed", { type: "agentMessage", id: "m1", text: whole }),
    ]);
    await promptAndWatch(codex, "ses_stream_words", "write slowly", "codex-rest");
  });

  test("its thinking streams and ends, and a command shows as it's called and when it's done, on its step", { timeout: 60000 }, async () => {
    const id = "ses_stream_tools";
    codex.script("think and run", [
      item("item/started", { type: "reasoning", id: "r1" }),
      ["item/reasoning/summaryTextDelta", { itemId: "r1", delta: "Checking " }],
      ["item/reasoning/summaryTextDelta", { itemId: "r1", delta: "the tests." }],
      item("item/completed", { type: "reasoning", id: "r1", summary: ["Checking the tests."] }),
      item("item/started", { type: "commandExecution", id: "c1", command: "npm test", cwd: "/w" }),
      item("item/completed", { type: "commandExecution", id: "c1", command: "npm test", status: "completed", exitCode: 0, aggregatedOutput: "3 passed\n" }),
      item("item/completed", { type: "agentMessage", id: "m1", text: "They pass." }),
    ]);
    const feed = await feedOf(codex.listener, id);
    try {
      await codex.prompt(id, "think and run");
      const thinking = await feed.next((event) => event.type === "session.reasoning.started", "its thinking");
      const step = thinking.data.assistantMessageID;
      let thought = "";
      for (;;) {
        const event = await feed.next((event) => ["session.reasoning.delta", "session.reasoning.ended"].includes(event.type), "its thinking going on");
        assert.equal(event.data.assistantMessageID, step);
        if (event.type === "session.reasoning.ended") {
          assert.equal(event.data.text, "Checking the tests.");
          break;
        }
        assert.equal(event.data.at, thought.length);
        thought += event.data.delta;
      }
      assert.equal(thought, "Checking the tests.");
      const started = await feed.next((event) => event.type === "session.tool.input.started", "its command starting");
      const call = started.data.id;
      assert.equal(typeof started.data.name, "string");
      const called = await feed.next((event) => event.type === "session.tool.called" && event.data.id === call, "its command called");
      assert.equal(called.data.input.command, "npm test");
      const done = await feed.next((event) => event.type === "session.tool.success" && event.data.id === call, "its command done");
      assert.equal(typeof done.data.assistantMessageID, "string");
      assert.deepEqual(done.data.content, [{ type: "text", text: "3 passed\n" }]);
      await feed.next((event) => event.type === "session.text.ended" && event.data.text === "They pass.", "its answer");
      await feed.next((event) => event.type === "session.execution.succeeded", "its turn ending");
    } finally {
      feed.close();
    }
  });

  test("a command's output shows as it's printed", { timeout: 60000 }, async () => {
    codex.script("run slowly", [
      item("item/started", { type: "commandExecution", id: "c2", command: "npm test", cwd: "/w", status: "inProgress" }),
      ["item/commandExecution/outputDelta", { itemId: "c2", delta: printed }],
      { until: "codex-printed" },
      ["item/commandExecution/outputDelta", { itemId: "c2", delta: later }],
      item("item/completed", { type: "commandExecution", id: "c2", command: "npm test", status: "completed", exitCode: 0, aggregatedOutput: printed + later }),
      item("item/completed", { type: "agentMessage", id: "m2", text: "They pass." }),
    ]);
    await promptAndRun(codex, "ses_stream_output", "run slowly", "codex-printed");
  });
});

describe("Claude Code's reply on the feed", { skip }, () => {
  let claude;
  const folder = (id) => path.join(claude.home, "projects", id);
  before(async () => {
    if (skip) return;
    claude = await scriptedClaude();
    for (const id of ["ses_stream_claude_words", "ses_stream_claude_summary"]) {
      write(path.join(folder(id), ".keep"), "");
      claude.seed(id, { directory: folder(id), model: "default" });
    }
    await claude.start();
  });
  after(async () => claude?.close());

  test("its words grow as it writes them", { timeout: 60000 }, async () => {
    const frames = streams("$UUID", [{ type: "text", text: whole }]);
    const at = frames.findIndex((frame) => frame.event?.type === "content_block_delta");
    const piece = (text) => ({ ...frames[at], event: { ...frames[at].event, delta: { type: "text_delta", text } } });
    frames.splice(at, 1, piece(first), { until: "claude-rest" }, piece(rest));
    claude.script("write slowly", [...frames, result(["$UUID"])]);
    await promptAndWatch(claude, "ses_stream_claude_words", "write slowly", "claude-rest");
  });

  test("a summary it makes by itself is told as it starts and as it ends", { timeout: 60000 }, async () => {
    const id = "ses_stream_claude_summary";
    claude.script("fill up", [
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "ls" } }]),
      toolResult("toolu_1", "a.ts"),
      { type: "system", subtype: "status", status: "compacting", session_id: "$SESSION" },
      { until: "claude-summarized" },
      { type: "system", subtype: "status", status: null, compact_result: "success" },
      { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "auto", pre_tokens: 180000, post_tokens: 12000 } },
      ...streams("$UUID", [{ type: "text", text: "Listed." }]),
      result(["$UUID"]),
    ]);
    const feed = await feedOf(claude.listener, id);
    try {
      await claude.prompt(id, "fill up");
      const started = await feed.next((event) => event.type === "session.compaction.started", "its summary starting");
      assert.equal(started.data.reason, "auto");
      claude.go("claude-summarized");
      await feed.next((event) => event.type === "session.compaction.ended", "its summary done");
      await feed.next((event) => event.type === "session.execution.succeeded", "its turn ending");
    } finally {
      feed.close();
    }
  });
});

describe("Grok's and Antigravity's replies on the feed", { skip }, () => {
  let acp;
  const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
  before(async () => {
    if (skip) return;
    acp = await scriptedAcp({ names: ["grok", "agy"] });
    for (const [id, provider] of [["ses_stream_grok", providers.grok], ["ses_stream_agy", providers.agy], ["ses_output_grok", providers.grok], ["ses_output_agy", providers.agy]]) {
      const directory = path.join(acp.home, "projects", id);
      write(path.join(directory, ".keep"), "");
      acp.seed(id, provider, { directory });
    }
    await acp.start();
  });
  after(async () => acp?.close());

  for (const [name, id] of [["Grok", "ses_stream_grok"], ["Antigravity", "ses_stream_agy"]]) {
    test(`${name}'s words grow as it writes them`, { timeout: 60000 }, async () => {
      acp.script(`write slowly ${id}`, [words(first), { until: `${id}-rest` }, words(rest)]);
      await promptAndWatch(acp, id, `write slowly ${id}`, `${id}-rest`);
    });
  }

  for (const [name, id] of [["Grok", "ses_output_grok"], ["Antigravity", "ses_output_agy"]]) {
    test(`a command ${name} runs shows its output as it's printed`, { timeout: 60000 }, async () => {
      const run = { toolCallId: "run1", title: "npm test", kind: "execute", rawInput: { command: "npm test" } };
      const output = (status, text) => ({ update: { sessionUpdate: "tool_call_update", toolCallId: "run1", status, content: [{ type: "content", content: { type: "text", text } }] } });
      acp.script(`run slowly ${id}`, [
        { update: { sessionUpdate: "tool_call", ...run, status: "in_progress" } },
        output("in_progress", printed),
        { until: `${id}-printed` },
        output("completed", printed + later),
        words("They pass."),
      ]);
      await promptAndRun(acp, id, `run slowly ${id}`, `${id}-printed`);
    });
  }
});

describe("Cursor's reply on the feed", { skip }, () => {
  let cursor;
  const id = "ses_stream_cursor";
  const running = "ses_output_cursor";
  before(async () => {
    if (skip) return;
    cursor = await scriptedCursor({ signedIn: true });
    for (const each of [id, running]) {
      const directory = path.join(cursor.home, "projects", each);
      write(path.join(directory, ".keep"), "");
      cursor.seed(each, { directory });
    }
    await cursor.start();
  });
  after(async () => cursor?.close());

  test("its words grow as it writes them", { timeout: 60000 }, async () => {
    cursor.script("write slowly", {
      steps: [{ type: "text-delta", text: first }, { until: "cursor-rest" }, { type: "text-delta", text: rest }],
      result: { status: "finished" },
    });
    await promptAndWatch(cursor, id, "write slowly", "cursor-rest");
  });

  test("a command's output shows as it's printed", { timeout: 60000 }, async () => {
    const shell = { type: "shell", args: { command: "npm test" } };
    const printing = (content) => ({ type: "shell-tool-call-delta", callId: "s1", modelCallId: "m1", stream: "stdout", content });
    cursor.script("run slowly", {
      steps: [
        { type: "tool-call-started", callId: "s1", toolCall: shell },
        printing(printed),
        { until: "cursor-printed" },
        printing(later),
        { type: "tool-call-completed", callId: "s1", toolCall: { ...shell, result: { status: "success", value: { exitCode: 0, stdout: printed + later, stderr: "" } } } },
        { type: "text-delta", text: "They pass." },
      ],
      result: { status: "finished" },
    });
    await promptAndRun(cursor, running, "run slowly", "cursor-printed");
  });
});

// Two computers joined as a real setup: the conversation on Owner, its agent there; the app on
// Listing follows it as it does one on another computer (`kuvo/peer-session/<owner>/<id>/events`,
// on Listing's line) and sends to it through Listing's box.
test("a conversation on another of your computers streams its words to the app on this one, as they're written", { skip, timeout: 120000 }, async (t) => {
  const session = "ses_streamElsewhere";
  const { computer, leases } = await bench(t, { agents: true });
  const listing = await computer("Listing");
  const owner = await computer("Owner");
  const listingRecord = await listing.start().ready();
  const primary = listing.connect(listingRecord);
  const setup = await primary("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invitation = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invitation.status, 201, invitation.text);
  await until(() => leases.leaseFor(setup.json.setup), "The listing computer did not claim its setup.");
  const joined = await owner.join(invitation.json.code);
  assert.equal(joined.code, 0, joined.log);
  owner.agents.seed(session, { directory: owner.home });
  const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
  owner.agents.script("write slowly from there", [words(first), { until: "elsewhere-rest" }, words(rest)]);
  const target = owner.connect(await owner.start().ready());
  const key = (await target("GET", "kuvo/setup")).json.you.key;
  const app = { "x-kuvo-from": "app" };
  await until(async () => {
    const scope = await primary("GET", `kuvo/sessions/${session}/submissions?scope=1`, undefined, app);
    return scope.json?.currentOwner === key && scope.json.canSubmit;
  }, "Listing never learned where the conversation lives.", 30000, 50);

  // Followed once Owner says its feed is: nothing of the turn is missed from then on.
  const feed = await feedOf(listingRecord, session, `kuvo/peer-session/${key}/${session}/events`);
  const send = (id, text) => primary("POST", `kuvo/sessions/${session}/delivery?computer=${key}`, { id, text, message: {} }, app);
  try {
    const sent = await send("msg_streamElsewhere", "write slowly from there");
    assert.equal(sent.status, 202, sent.text);
    await wordsGrow(feed, () => owner.agents.go("elsewhere-rest"));
  } finally {
    feed.close();
  }
});
