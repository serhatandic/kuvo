// A conversation's to-do list kept up to date (PROTOCOL.md, "A conversation's to-do list";
// #5683): every turn's message reaches the agent with its open list ahead of it, for every agent,
// and none is kept anywhere you read (its transcript, its title, search, read_conversation); a
// long turn that leaves the list untouched is reminded once, in one of Kuvo's own tools' answers;
// and a turn that did some work and didn't bring it up to date folds the card, while one that only
// answered in words leaves it, and the next update brings it back. Real: the resident, its coding
// agents' turns and store, Kuvo's tools through its relay. Stand-ins: Claude Code, Codex and an
// ACP agent (Grok), scripted.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { request, until } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, toolResult } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const KEEP_UP = "If anything on your to-do list has changed, bring it up to date first: tick each item as soon as it's done, and drop what no longer applies.";
const OPEN = [
  "<system-reminder>",
  "Your to-do list has these items open:",
  "- In progress: Check that telemetry arrives (changed just now)",
  "- Not started: Merge the finished pieces (changed just now)",
  KEEP_UP,
  "</system-reminder>",
].join("\n");

/** The conversation's to-do list, as its newest page says it. */
async function planOf(listener, id) {
  const page = await request(listener, "GET", `kuvo/agents/api/session/${id}/message?limit=50&order=desc`, undefined, headers);
  assert.equal(page.status, 200, page.text);
  return page.json.plan;
}

/** None of what's kept of the conversation says its list's note: its rows, its title, search, and
 * what another conversation reads of it. */
async function noteKeptNowhere(listener, id, rows, reader) {
  assert.ok(!JSON.stringify(rows).includes("Your to-do list"), `its transcript: ${JSON.stringify(rows).slice(0, 1500)}`);
  const listed = await request(listener, "GET", "kuvo/sessions/list", undefined, headers);
  assert.ok(!JSON.stringify(listed.json?.sessions?.[id] ?? {}).includes("to-do"), JSON.stringify(listed.json?.sessions?.[id]));
  const found = await request(listener, "GET", "kuvo/search?q=" + encodeURIComponent("Your to-do list"), undefined, headers);
  assert.equal(found.status, 200, found.text);
  assert.deepEqual(found.json.results.filter(row => row.session === id), [], "found in search");
  const read = await request(listener, "POST", "kuvo/agent-tools", { name: "read_conversation", arguments: { of: id }, session: reader }, headers);
  assert.equal(read.status, 200, read.text);
  assert.ok(!read.json.text.includes("Your to-do list") && !read.json.text.includes(KEEP_UP), read.json.text);
}

test("Claude Code hears its open list ahead of the next message, and nothing of it is kept", { timeout: 120000 }, async () => {
  const claude = await scriptedClaude();
  try {
    const [id, other, plain] = ["ses_todoClaude", "ses_todoReader", "ses_todoNone"];
    for (const each of [id, other, plain]) {
      const directory = path.join(claude.home, "projects", each);
      fs.mkdirSync(directory, { recursive: true });
      claude.seed(each, { directory, model: "default" });
    }
    await claude.start();
    const todos = [
      { content: "Check that telemetry arrives", status: "in_progress", activeForm: "Checking that telemetry arrives" },
      { content: "Merge the finished pieces", status: "pending", activeForm: "Merging the finished pieces" },
    ];
    claude.script("Start", [...streams("$UUID", [{ type: "tool_use", id: "toolu_t1", name: "TodoWrite", input: { todos } }]),
      toolResult("toolu_t1", "Todos have been modified successfully."), ...streams("$UUID", [{ type: "text", text: "On it." }]), result(["$UUID"])]);
    claude.script("Next", [...streams("$UUID", [{ type: "text", text: "Still on it." }]), result(["$UUID"])]);
    const said = () => claude.heard().filter(line => line.type === "user" && !line.isSynthetic && !line.isMeta)
      .map(line => typeof line.message.content === "string" ? line.message.content : line.message.content.filter(part => part.type === "text").map(part => part.text).join("\n"));
    await claude.prompt(id, "Start");
    await claude.idles(id, 1);
    assert.ok(!said().at(-1).includes("to-do list"), `no list before it wrote one: ${said().at(-1)}`);
    await claude.prompt(id, "Next");
    const rows = await claude.idles(id, 2);
    assert.equal(said().at(-1), `${OPEN}\n\nNext`);
    // Another agent's message is a turn like yours: the list ahead of it too.
    claude.script("From the lead", [...streams("$UUID", [{ type: "text", text: "Heard." }]), result(["$UUID"])]);
    const sent = await request(claude.listener, "POST", "kuvo/agent-tools", { name: "send_message", arguments: { to: id, text: "From the lead", delivery: "now" }, session: other }, headers);
    assert.equal(sent.status, 200, sent.text);
    assert.equal(sent.json.isError ?? false, false, sent.json.text);
    await claude.idles(id, 3);
    assert.ok(said().at(-1).startsWith(`${OPEN}\n\n`) && said().at(-1).includes("From the lead"), said().at(-1));
    // A conversation without a list: nothing added.
    await claude.prompt(plain, "Next");
    await claude.idles(plain, 1);
    assert.equal(said().at(-1), "Next");
    await noteKeptNowhere(claude.listener, id, await claude.rows(id), other);
  } catch (error) {
    throw new Error([error.message, claude.log()].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
});

test("Codex hears its open list ahead of the next message, and its transcript keeps none of it", { timeout: 120000 }, async () => {
  const codex = await scriptedCodex();
  try {
    const id = "ses_todoCodex";
    const directory = path.join(codex.home, "projects", id);
    fs.mkdirSync(directory, { recursive: true });
    codex.seed(id, { directory });
    await codex.start();
    codex.script("Start", [["turn/plan/updated", { plan: [{ step: "Check that telemetry arrives", status: "inProgress" }, { step: "Merge the finished pieces", status: "pending" }] }],
      ["item/completed", { item: { type: "agentMessage", id: "a1", text: "On it." } }]]);
    await codex.prompt(id, "Start");
    await codex.idles(id, 1);
    await codex.prompt(id, "Next");
    const rows = await codex.idles(id, 2);
    const heard = codex.sent("turn/start").map(message => message.params.input.filter(part => part.type === "text").map(part => part.text).join("\n"));
    assert.ok(!heard[0].includes("to-do list"), heard[0]);
    // (Its plan, brought up to date in place in one step, changed at the latest as that step ended.)
    assert.equal(heard.at(-1), `${OPEN}\n\nNext`);
    assert.ok(!JSON.stringify(rows).includes("Your to-do list"), JSON.stringify(rows).slice(0, 1500));
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
});

test("an ACP agent (Grok) hears its open list ahead of the next message, and its transcript keeps none of it", { timeout: 120000 }, async () => {
  const acp = await scriptedAcp({ names: ["grok"], agy: false });
  try {
    const id = "ses_todoGrok";
    const directory = path.join(acp.home, "projects", id);
    fs.mkdirSync(directory, { recursive: true });
    acp.seed(id, providers.grok, { directory });
    await acp.start();
    acp.script(`start ${id}`, [{ update: { sessionUpdate: "plan", entries: [{ content: "Check that telemetry arrives", status: "in_progress" }, { content: "Merge the finished pieces", status: "pending" }] } },
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "On it." } } }]);
    await acp.prompt(id, `start ${id}`);
    await acp.idles(id, 1);
    await acp.prompt(id, `next ${id}`);
    const rows = await acp.idles(id, 2);
    const heard = acp.sent("session/prompt").map(message => message.params.prompt.filter(part => part.type === "text").map(part => part.text).join("\n"));
    assert.ok(!heard[0].includes("to-do list"), heard[0]);
    assert.ok(heard.at(-1).startsWith(`${OPEN}\n\n`), heard.at(-1));
    assert.ok(heard.at(-1).endsWith(`next ${id}`), heard.at(-1));
    assert.ok(!JSON.stringify(rows).includes("Your to-do list"), JSON.stringify(rows).slice(0, 1500));
  } catch (error) {
    throw new Error([error.message, acp.log()].join("\n"), { cause: error });
  } finally {
    await acp.close();
  }
});

test("a long turn is reminded once; a working turn without an update folds the card, words alone don't, and the next update brings it back", { timeout: 180000 }, async () => {
  const claude = await scriptedClaude();
  try {
    const id = "ses_todoKept";
    const directory = path.join(claude.home, "projects", id);
    fs.mkdirSync(directory, { recursive: true });
    claude.seed(id, { directory, model: "default" });
    await claude.start();
    const list = (first) => [
      { content: "Check that telemetry arrives", status: first, activeForm: "Checking that telemetry arrives" },
      { content: "Merge the finished pieces", status: "pending", activeForm: "Merging the finished pieces" },
    ];
    const write = (n, first) => [...streams("$UUID", [{ type: "tool_use", id: `toolu_w${n}`, name: "TodoWrite", input: { todos: list(first) } }]),
      toolResult(`toolu_w${n}`, "Todos have been modified successfully.")];
    const command = (n) => [...streams("$UUID", [{ type: "tool_use", id: `toolu_c${n}`, name: "Bash", input: { command: `echo ${n}` } }]),
      toolResult(`toolu_c${n}`, `${n}`, { structured: { stdout: `${n}`, stderr: "", interrupted: false } })];
    const words = (text) => [...streams("$UUID", [{ type: "text", text }]), result(["$UUID"])];
    claude.script("Start", [...write(1, "in_progress"), ...words("On it.")]);
    claude.script("Only answer", words("It's going fine."));
    // (One of its steps is a Kuvo tool whose answer carried the reminder, as Claude Code keeps it.)
    const kuvoTool = [...streams("$UUID", [{ type: "tool_use", id: "toolu_k1", name: "mcp__kuvo__list_projects", input: {} }]),
      toolResult("toolu_k1", `No projects yet.\n\n<system-reminder>\n${KEEP_UP}\n</system-reminder>`)];
    claude.script("Keep working", [...Array.from({ length: 21 }, (_, n) => command(n)).flat(), ...kuvoTool, { until: "long-turn-ends" }, ...words("Done for now.")]);
    claude.script("Bring it up to date", [...write(2, "completed"), ...words("Ticked.")]);
    const shows = async () => (await planOf(claude.listener, id))?.shows;

    await claude.prompt(id, "Start");
    await claude.idles(id, 1);
    assert.equal(await shows(), "dock");
    // A turn that only answered in words: the card stays.
    await claude.prompt(id, "Only answer");
    await claude.idles(id, 2);
    assert.equal(await shows(), "dock", "a turn of words alone folded it");

    // A long turn: 21 steps and the list untouched. One of Kuvo's tools tells it once.
    await claude.prompt(id, "Keep working");
    let steps = [];
    await until(async () => {
      steps = (await claude.rows(id)).filter(row => row.type === "assistant").flatMap(row => row.content.filter(part => part.type === "tool"));
      return steps.length >= 22;
    }, () => `The long turn's steps never came: ${steps.length}`, 30000, 100);
    const relay = JSON.parse(fs.readFileSync(path.join(claude.home, "run/agents/relay.json"), "utf8"));
    assert.ok(relay.keys[id], "Its agent holds no key to Kuvo's tools.");
    const tool = async () => {
      const response = await fetch(`http://127.0.0.1:${relay.port}/mcp`, { method: "POST", headers: {
        Authorization: "Bearer " + relay.keys[id], "Content-Type": "application/json", Accept: "application/json,text/event-stream",
      }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "list_projects", arguments: {} } }) });
      assert.equal(response.status, 200);
      const text = await response.text();
      return JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data:")).slice(5)).result;
    };
    try {
      const first = await tool();
      assert.equal(first.content.at(-1).text, `<system-reminder>\n${KEEP_UP}\n</system-reminder>`, JSON.stringify(first.content));
      const second = await tool();
      assert.ok(!JSON.stringify(second.content).includes(KEEP_UP), "reminded again before the list changed");
    } finally {
      claude.go("long-turn-ends");
    }
    const kept = await claude.idles(id, 3);
    assert.ok(!JSON.stringify(kept).includes(KEEP_UP), "the reminder was kept with its tool's step");
    assert.ok(JSON.stringify(kept).includes("No projects yet."), "the tool's own answer is kept");
    // It did work and didn't bring the list up to date: the card folds into its row.
    assert.equal(await shows(), "row", "a working turn without an update left the card up");

    // The next update brings it back.
    await claude.prompt(id, "Bring it up to date");
    await claude.idles(id, 4);
    const back = await planOf(claude.listener, id);
    assert.deepEqual([back.shows, back.done, back.total], ["dock", 1, 2]);
  } catch (error) {
    throw new Error([error.message, claude.log()].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
});
