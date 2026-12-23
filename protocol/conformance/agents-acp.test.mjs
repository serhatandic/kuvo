// An agent spoken to over ACP, through each resident, on a scripted `agy` (acp.mjs): a turn's
// parts, Stop, a release switch in mid-turn, and a conversation that couldn't be saved.
import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import fs from "node:fs";
import path from "node:path";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, request, scratch, until, write } from "./adapter.mjs";
import { assertMatch, headers, holderRecords, idles, keptListener, stopFixtureHolders, stopPids, texts, toolCalls, transcript, twoReleases } from "./claude.mjs";
import { agentsOn, providers, scriptedAcp } from "./acp.mjs";

const provider = providers.agy;
const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });

test("the Rust keeper keeps an ACP turn across a release switch", { timeout: 90000 }, async () => {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  const session = "ses_acpKept";
  const route = "kuvo/agents/api/session/" + session;
  const residents = [];
  let keeper, control;
  try {
    privateHome(home);
    const base = isolatedEnv(root);
    const agy = agentsOn(home, base);
    const env = { ...base, ...agy.env, KUVO_SANDBOX: "off" };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    agy.seed(session);
    agy.script("Wait for switch", [words("Before switch."), { until: "acp-after-switch" }, words("After switch.")]);
    const releases = twoReleases(binary, home, env, relay);
    control = releases.control;
    await control(["select", releases.old]);
    keeper = boxCommand(binary, home, env, relay, ["keep"]);
    const first = await keptListener(home, keeper);
    residents.push(first.pid);
    const prompt = await request(first, "POST", route + "/prompt", { id: "msg_acpKept", text: "Wait for switch" }, headers);
    assert.equal(prompt.status, 200, prompt.text);
    await until(async () => texts(await transcript(first, route)).join("").includes("Before switch."), () => keeper.log());
    const held = () => holderRecords(home).find(record => record.meta?.provider === provider &&
      Object.values(record.meta.turns ?? {}).some(turn => turn.turn === "msg_acpKept"));
    const initial = await until(held, "The turn must be held before switching.");
    await control(["select", releases.next]);
    const second = await keptListener(home, keeper, first.pid);
    residents.push(second.pid);
    await until(() => !fs.existsSync(path.join(home, "run", "previous")) &&
      fs.readFileSync(path.join(home, "active-release"), "utf8").trim() === releases.next,
      "The keeper must confirm the new release.");
    assert.equal(fs.existsSync(path.join(home, "run", "update-cannot")), false);
    const after = await until(() => {
      const record = held();
      return record?.generation > initial.generation && record;
    }, "The new resident must adopt the holder.");
    assert.deepEqual([after.pid, after.child], [initial.pid, initial.child]);
    agy.go("acp-after-switch");
    const rows = await until(async () => {
      const rows = await transcript(second, route);
      return rows.at(-1)?.outcome === "succeeded" && rows;
    }, () => keeper.log(), 30000);
    assert.equal(texts(rows).join(""), "Before switch.After switch.");
    assert.equal(agy.sent("session/prompt").length, 1, "The held turn must not be sent twice.");
  } finally {
    try {
      if (keeper && control) await control(["off"]);
    } finally {
      await keeper?.stop();
      await stopPids(residents);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    }
  }
});

describe("Antigravity over ACP", () => {
  let acp;
  before(async () => {
    acp = await scriptedAcp();
    for (const id of ["ses_acp_turn", "ses_acp_stop"]) {
      const directory = path.join(acp.home, "projects", id);
      write(path.join(directory, ".keep"), "");
      acp.seed(id, provider, { directory });
    }
    await acp.start();
  });
  after(async () => acp?.close());

  async function begin(id, steps) {
    acp.script(`go ${id}`, steps);
    await acp.prompt(id, `go ${id}`);
    return id;
  }

  test("a turn: its thinking, its words, a command with its output, its to-do list and how full its context is", { timeout: 60000 }, async () => {
    const id = await begin("ses_acp_turn", [
      { update: { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Thinking it over." } } },
      words("Running the tests."),
      { update: { sessionUpdate: "tool_call", toolCallId: "t1", kind: "execute", title: "Run `npm test`", status: "in_progress", rawInput: { command: "npm test" } } },
      { update: { sessionUpdate: "tool_call_update", toolCallId: "t1", status: "completed", rawOutput: { stdout: "all passed", exit_code: 0 } } },
      { update: { sessionUpdate: "plan", entries: [{ content: "Test", status: "completed" }, { content: "Ship", status: "in_progress" }] } },
      { update: { sessionUpdate: "usage_update", size: 200000, used: 1200 } },
      words("All good."),
    ]);
    const rows = await acp.idles(id);
    assert.ok(texts(rows).join("").includes("Running the tests."), JSON.stringify(texts(rows)));
    assert.ok(texts(rows).join("").includes("All good."));
    const tools = toolCalls(rows);
    assertMatch(tools.find((tool) => tool.tool === "shell" || tool.name === "shell"), { state: { status: "completed", input: { command: "npm test" } } });
    assert.ok(tools.some((tool) => (tool.tool ?? tool.name) === "todowrite"), JSON.stringify(tools.map((tool) => tool.tool ?? tool.name)));
    assert.equal(idles(rows).at(-1).outcome ?? "succeeded", "succeeded");
  });

  test("Stop: Antigravity is told to cancel, the turn ends stopped, and the next message starts Antigravity again", { timeout: 60000 }, async () => {
    const id = await begin("ses_acp_stop", [words("Working."), "hang"]);
    await until(async () => texts(await acp.rows(id)).join("").includes("Working."), "Antigravity never started its turn.");
    const before = acp.started("agy").length;
    await acp.interrupt(id);
    const rows = await acp.idles(id);
    assert.equal(idles(rows).at(-1).outcome, "interrupted");
    assert.ok(acp.sent("session/cancel").some((message) => message.params.sessionId), "Antigravity wasn't told to cancel.");
    await acp.prompt(id, "carry on");
    await acp.idles(id, 2);
    assert.ok(acp.started("agy").length > before, "The next message went to the agent that was stopped.");
  });
});

test("Antigravity never sends the next prompt using an unsaved native ID", {
  timeout: 60000,
  skip: process.platform === "win32" || process.getuid?.() === 0
    ? "The Rust adapter's Unix read-only-folder fault requires an unprivileged process." : false,
}, async (t) => {
  const acp = await scriptedAcp();
  const id = "ses_save_failure";
  const folder = path.join(acp.home, "agents/sessions", id);
  acp.seed(id, provider, { state: {} });
  acp.go("hold-session-new");
  t.after(async () => {
    fs.chmodSync(folder, 0o700);
    await acp.close();
  });
  await acp.start();
  const { feedOf } = await import("./agent-feed.mjs");
  const feed = await feedOf(acp.listener, id);
  try {
    await acp.prompt(id, "The conversation must be saved.");
    await until(() => acp.sent("session/new").length, "the ACP native create");
    fs.chmodSync(folder, 0o500);
    acp.go("finish-session-new");
    await feed.next(e => /^session\.execution\.(failed|interrupted)$/.test(e.type), "the refused turn");
    assert.equal(acp.sent("session/prompt").length, 0);
    fs.chmodSync(folder, 0o700);
    acp.script("Try now", [{ until: "finish-retry" }, words("Done.")]);
    await acp.prompt(id, "Try now");
    await until(() => acp.sent("session/prompt").length === 1, "the next native prompt");
    const native = acp.sent("session/prompt")[0].params.sessionId;
    const agent = JSON.parse(fs.readFileSync(path.join(folder, "agent.json"), "utf8"));
    assert.equal(agent.threads[provider].state.acpSession, native, "the native ID must be durable before any prompt is sent");
  } finally {
    acp.go("finish-retry");
    feed.close();
  }
});
