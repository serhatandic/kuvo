// An agent's own to-do list stays the agent's (#5750): Kuvo tells it nothing of it. A message from
// you or from another conversation (a bot's, a lead's) reaches the agent as written, with no list
// or reminder ahead of it; a long turn's Kuvo tools answer only what they answer; Kuvo offers no
// to-do tool of its own; and the agent's to-do step is an ordinary step of its transcript, with no
// list beside the page. Real: the resident, its coding agents' turns and store, Kuvo's tools through
// its relay. Stand-in: Claude Code, scripted.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { request, until } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, toolResult } from "./claude.mjs";

test("an agent's to-do list is never said back to it, and its step is an ordinary step", { timeout: 180000 }, async () => {
  const claude = await scriptedClaude();
  try {
    const [id, lead] = ["ses_todoWorker", "ses_todoLead"];
    for (const each of [id, lead]) {
      const directory = path.join(claude.home, "projects", each);
      fs.mkdirSync(directory, { recursive: true });
      claude.seed(each, { directory, model: "default" });
    }
    await claude.start();
    const todos = [
      { content: "Check that telemetry arrives", status: "in_progress", activeForm: "Checking that telemetry arrives" },
      { content: "Merge the finished pieces", status: "pending", activeForm: "Merging the finished pieces" },
    ];
    const command = (n) => [...streams("$UUID", [{ type: "tool_use", id: `toolu_c${n}`, name: "Bash", input: { command: `echo ${n}` } }]),
      toolResult(`toolu_c${n}`, `${n}`, { structured: { stdout: `${n}`, stderr: "", interrupted: false } })];
    claude.script("Start", [...streams("$UUID", [{ type: "tool_use", id: "toolu_t1", name: "TodoWrite", input: { todos } }]),
      toolResult("toolu_t1", "Todos have been modified successfully."), ...streams("$UUID", [{ type: "text", text: "On it." }]), result(["$UUID"])]);
    claude.script("Next", [...streams("$UUID", [{ type: "text", text: "Still on it." }]), result(["$UUID"])]);
    const projects = { name: "list_projects", arguments: {} };
    claude.script("From the lead", [...Array.from({ length: 21 }, (_, n) => command(n)).flat(),
      ...streams("$UUID", [{ type: "tool_use", id: "toolu_projects", name: "mcp__kuvo__call_tool", input: projects }]),
      { until: "long-turn-ends" }, toolResult("toolu_projects", "Projects read."),
      ...streams("$UUID", [{ type: "text", text: "Heard." }]), result(["$UUID"])]);
    const said = () => claude.heard().filter(line => line.type === "user" && !line.isSynthetic && !line.isMeta)
      .map(line => typeof line.message.content === "string" ? line.message.content : line.message.content.filter(part => part.type === "text").map(part => part.text).join("\n"));

    await claude.prompt(id, "Start");
    await claude.idles(id, 1);
    // Your next message, with its list open: as you wrote it.
    await claude.prompt(id, "Next");
    await claude.idles(id, 2);
    assert.equal(said().at(-1), "Next");
    // Another conversation's message (as a bot hands work on): as it was written.
    const sent = await request(claude.listener, "POST", "kuvo/agent-tools", { name: "send_message", arguments: { to: id, text: "From the lead", delivery: "now" }, session: lead }, headers);
    assert.equal(sent.status, 200, sent.text);
    assert.equal(sent.json.isError ?? false, false, sent.json.text);
    let steps = [];
    await until(async () => {
      steps = (await claude.rows(id)).filter(row => row.type === "assistant").flatMap(row => row.content.filter(part => part.type === "tool"));
      return steps.length >= 23 && steps.some(step => step.name === "kuvo_list_projects" && step.state?.status === "running");
    }, () => `The long turn's steps never came: ${steps.length}`, 30000, 100);
    assert.ok(said().at(-1).includes("From the lead") && !said().at(-1).includes("to-do list"), said().at(-1));

    // A long turn that left its list untouched: Kuvo's tools answer only what they answer, and
    // offer no to-do tool.
    const relay = JSON.parse(fs.readFileSync(path.join(claude.home, "run/agents/relay.json"), "utf8"));
    assert.ok(relay.keys[id], "Its agent holds no key to Kuvo's tools.");
    const mcp = async (method, params) => {
      const response = await fetch(`http://127.0.0.1:${relay.port}/mcp`, { method: "POST", headers: {
        Authorization: "Bearer " + relay.keys[id], "Content-Type": "application/json", Accept: "application/json,text/event-stream",
      }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) });
      assert.equal(response.status, 200);
      const text = await response.text();
      return JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data:")).slice(5)).result;
    };
    try {
      const answered = await mcp("tools/call", { name: "call_tool", arguments: projects });
      assert.equal(answered.isError ?? false, false, JSON.stringify(answered));
      assert.ok(!JSON.stringify(answered.content).includes("to-do list"), JSON.stringify(answered.content));
      const tools = (await mcp("tools/list", {})).tools.map(tool => tool.name);
      // Native tools/list is deliberately sparse; find_tools describes the rest (a315065e3a).
      assert.ok(tools.includes("find_tools") && tools.includes("call_tool"), tools.join(", "));
      assert.ok(!tools.includes("list_projects"), tools.join(", "));
      const found = await mcp("tools/call", { name: "find_tools", arguments: { query: "list_projects" } });
      assert.equal(found.isError ?? false, false, JSON.stringify(found));
      assert.ok(JSON.parse(found.content[0].text.split("\n")[0]).some(tool => tool.name === "list_projects"), JSON.stringify(found));
      const catalog = await mcp("tools/call", { name: "find_tools", arguments: {} });
      assert.equal(catalog.isError ?? false, false, JSON.stringify(catalog));
      // Long catalogs give all names on the first line. Short ones describe each tool.
      const [first, ...rest] = catalog.content[0].text.split("\n");
      const names = first.includes(": ") ? [first, ...rest].map(line => line.split(": ")[0]) : first.split(", ");
      assert.ok(names.includes("list_projects"), JSON.stringify(catalog));
      assert.ok(!names.some(name => name.includes("todo")), JSON.stringify(catalog));
      assert.ok(!tools.some(name => name.includes("todo")), tools.join(", "));
    } finally {
      claude.go("long-turn-ends");
    }
    await claude.idles(id, 3);

    // Its to-do step is a step like any other, and the page says no list of its own.
    const page = await request(claude.listener, "GET", `kuvo/agents/api/session/${id}/message?limit=50&order=desc`, undefined, headers);
    assert.equal(page.status, 200, page.text);
    assert.equal(page.json.plan, undefined, JSON.stringify(page.json.plan));
    const step = page.json.data.flatMap(row => row.content ?? []).find(part => part.type === "tool" && part.id === "toolu_t1");
    assert.ok(step, "its to-do step isn't in its transcript");
    const listed = await request(claude.listener, "GET", "kuvo/sessions/list", undefined, headers);
    const row = listed.json?.sessions?.[id] ?? {};
    assert.ok(!("plan" in row) && !("planLine" in row), JSON.stringify(row));
  } catch (error) {
    throw new Error([error.message, claude.log()].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
});
