// A lead puts a session it started on another model while it works (switch_model): the session
// finishes the step it's at and goes on with the same work on the new model by itself. Nothing says
// it stopped, what waits stays where it was, and each model's use is counted as its own. The box
// is real; the agents' own programs are the stand-ins.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, texts, toolCalls, toolResult, transcript } from "./claude.mjs";
import { standInCodex } from "./codex.mjs";

const lead = "ses_lead", task = "Make the parts", later = "Then paint them", carryOn = "Carry on with my last message…";
const usage = output => ({ input: 100, read: 0, write: 0, output });

/** Claude Code, with Codex beside it, and a session of the lead's in the middle of its first step. */
async function working(t) {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  standInCodex(claude.env.HOME);
  Object.assign(claude.env, { CODEX_HOME: path.join(claude.env.HOME, ".codex"), KUVO_CODEX_ROOT: claude.env.HOME });
  claude.codexHeard = () => fs.readFileSync(path.join(claude.env.HOME, "codex-heard.jsonl"), "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
  const folder = path.join(claude.home, "..", "work");
  fs.mkdirSync(folder, { recursive: true });
  claude.seed(lead, { directory: folder });
  claude.script(task, [
    ...streams("$UUID", [{ type: "text", text: "Making part one." }, { type: "tool_use", id: "toolu_one", name: "Bash", input: { command: "make one" } }], usage(40)),
    { until: "one-made" }, toolResult("toolu_one", "one made"), { wait: "interrupt" }, result(["$UUID"], "error_during_execution"),
  ]);
  claude.script(later, [...streams("$UUID", [{ type: "text", text: "Painted." }], usage(3)), result(["$UUID"])]);
  await claude.start();
  const tool = async (name, args) => {
    const answer = await request(claude.listener, "POST", "kuvo/agent-tools", { name, arguments: args, session: lead }, headers, 45000);
    assert.equal(answer.status, 200, answer.text);
    assert.equal(answer.json.isError, false, answer.text);
    return answer.json.text;
  };
  const started = await tool("start_session", { task, folder, worktree: false, title: "Parts", model: "claude-code/opus", wake: "none", review: false });
  const session = /\(address (ses_\w+)\)/.exec(started)[1];
  const rows = () => transcript(claude.listener, `kuvo/agents/api/session/${session}`);
  const told = async () => `${JSON.stringify(await rows())}\n${claude.log().slice(-4000)}`;
  const shows = (check, why, timeout = 30000) => {
    let last = [];
    return until(async () => { last = await rows(); return check(last) && last; }, () => `${why}\n${JSON.stringify(last)}\n${claude.log().slice(-4000)}`, timeout);
  };
  await shows(rows => toolCalls(rows).length === 1, "Its first step never began.");
  // (The person's own next message, which waits its turn.)
  await claude.prompt(session, later, { delivery: "queue" });
  return { claude, session, tool, rows, shows, told };
}

/** What each model answered in the conversation. */
const answers = rows => rows.filter(row => row.type === "assistant").map(row => [`${row.model.providerID}/${row.model.id}`, texts([row]).join(" ")]);

/** What Insights counts, by model, once it has both. */
async function counted(claude) {
  const call = (method, route, body) => request(claude.listener, method, `kuvo/agents/api/kuvo/insights${route}`, body, headers, 45000);
  await call("POST", "/refresh", {});
  return until(async () => {
    const answer = await call("GET", "?period=7&zone=UTC");
    const data = answer.json?.data;
    return answer.status === 200 && data && !data.scanning && data.breakdowns.model.length >= 2 && data.breakdowns.model;
  }, "Insights never counted both models.", 30000, 300);
}

test("a session switched at work goes on by itself on another model of its agent", { timeout: 120000 }, async t => {
  const { claude, session, tool, shows, told } = await working(t);
  claude.script(carryOn, [...streams("$UUID", [{ type: "text", text: "Made part two." }], usage(7)), result(["$UUID"])]);

  const said = await tool("switch_model", { session, model: "claude-code/sonnet" });
  assert.match(said, /goes on/, said);
  claude.go("one-made");
  const rows = await shows(rows => rows.filter(row => row.type === "idle").length === 2, "It never went on.");

  assert.deepEqual(answers(rows), [["claude-code/opus", "Making part one."], ["claude-code/sonnet", "Made part two."], ["claude-code/sonnet", "Painted."]], await told());
  assert.deepEqual(rows.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded", "succeeded"], await told());
  assert.deepEqual(toolCalls(rows).map(part => part.state.status), ["completed"], await told());
  assert.equal(rows.filter(row => row.type === "system" && /switched to Sonnet/.test(row.text)).length, 1, await told());

  // Its own agent has the conversation: the same one goes on, on the new model, told only to carry on.
  const heard = claude.heard();
  const at = heard.findIndex(line => line.type === "user" && JSON.stringify(line.message).includes("Carry on with my last message"));
  const first = heard.find(line => line.type === "user" && JSON.stringify(line.message).includes(task));
  assert.equal(heard[at].pid, first.pid, JSON.stringify(heard));
  const models = heard.slice(0, at).filter(line => line.pid === first.pid && line.request?.subtype === "set_model").map(line => line.request.model);
  assert.match(models.at(-1) ?? "", /sonnet/, JSON.stringify(models));
  const asked = heard.filter(line => line.type === "user").map(line => JSON.stringify(line.message));
  assert.equal(asked.filter(text => text.includes(task)).length, 1, JSON.stringify(asked));
  // (Painted, its next turn, may be counted by now too: 103 more, all the new model's.)
  const used = await counted(claude);
  const tokens = name => used.find(row => row.name === name)?.tokens;
  assert.equal(tokens("opus"), 140, JSON.stringify(used));
  assert.ok([107, 210].includes(tokens("sonnet")), JSON.stringify(used));
});

test("a session switched at work to another agent goes on there, with what was done told once", { timeout: 120000 }, async t => {
  const { claude, session, tool, shows, told } = await working(t);
  const said = await tool("switch_model", { session, model: "codex-cli/gpt-test" });
  assert.match(said, /goes on/, said);
  claude.go("one-made");
  const rows = await shows(rows => rows.filter(row => row.type === "idle").length === 2, "It never went on.");

  assert.deepEqual(answers(rows), [["claude-code/opus", "Making part one."], ["codex-cli/gpt-test", "Done."], ["codex-cli/gpt-test", "Done."]], await told());
  assert.deepEqual(rows.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded", "succeeded"], await told());
  assert.deepEqual(toolCalls(rows).map(part => part.state.status), ["completed"], await told());
  assert.equal(rows.filter(row => row.type === "system" && /switched to GPT Test/.test(row.text)).length, 1, await told());

  // The other agent never saw this conversation: it gets the message and what was done, once.
  const asked = claude.codexHeard().filter(line => line.message?.method === "turn/start").map(line => line.message.params.input.map(part => part.text ?? "").join("\n"));
  assert.equal(asked.length, 2, JSON.stringify(asked));
  assert.equal(asked[0].split(task).length, 2, asked[0]);
  assert.equal(asked[0].split("make one").length, 2, asked[0]);
  assert.ok(asked[1].includes(later) && !asked[1].includes("make one"), asked[1]);
});
