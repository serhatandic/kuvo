// Grok through each resident, on a scripted `grok agent stdio` (acp.test.ts): its account and
// models, its turns, what it asks, Stop, its own turns and what it keeps going.
import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import fs from "node:fs";
import path from "node:path";
import { boxBinary, boxCommand, isolatedEnv, localRelay, openLine, privateHome, request, scratch, toldHeader, until, write, yourInstructions } from "./adapter.mjs";
import { answerSessionAsk, askFirst, assertCommandCard, assertMatch, headers, holderRecords, idles, keptListener, sessionAsks, stopFixtureHolders, stopPids, texts, toolCalls, transcript, twoReleases } from "./claude.mjs";
import { agentsOn, providers, scriptedAcp } from "./acp.mjs";

const provider = providers.grok;
const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });

test("the Rust keeper keeps a Grok turn across a release switch", { timeout: 90000 }, async () => {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  const session = "ses_grokKept";
  const route = "kuvo/agents/api/session/" + session;
  const residents = [];
  let keeper, control;
  try {
    privateHome(home);
    const base = isolatedEnv(root);
    const grok = agentsOn(home, base);
    const env = { ...base, ...grok.env, KUVO_SANDBOX: "off" };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    grok.seed(session);
    grok.script("Wait for switch", [words("Before switch."), { until: "grok-after-switch" }, words("After switch.")]);
    const releases = twoReleases(binary, home, env, relay);
    control = releases.control;
    await control(["select", releases.old]);
    keeper = boxCommand(binary, home, env, relay, ["keep"]);
    const first = await keptListener(home, keeper);
    residents.push(first.pid);
    const prompt = await request(first, "POST", route + "/prompt", { id: "msg_grokKept", text: "Wait for switch" }, headers);
    assert.equal(prompt.status, 200, prompt.text);
    await until(async () => texts(await transcript(first, route)).join("").includes("Before switch."), () => keeper.log());
    const held = () => holderRecords(home).find(record => record.meta?.provider === provider &&
      Object.values(record.meta.turns ?? {}).some(turn => turn.turn === "msg_grokKept"));
    const initial = await until(held, "Grok's turn must be held before switching.");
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
    }, "The new resident must adopt Grok's holder.");
    assert.deepEqual([after.pid, after.child], [initial.pid, initial.child]);
    grok.go("grok-after-switch");
    const rows = await until(async () => {
      const rows = await transcript(second, route);
      return rows.at(-1)?.outcome === "succeeded" && rows;
    }, () => keeper.log(), 30000);
    assert.equal(texts(rows).join(""), "Before switch.After switch.");
    assert.equal(grok.sent("session/prompt").length, 1, "The held turn must not be sent twice.");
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

test("opening the app reads Grok's account and models without starting Grok", { timeout: 60000 }, async t => {
  const acp = await scriptedAcp({ names: ["grok"], agy: false });
  t.after(() => acp.close());
  const directory = path.join(acp.home, "projects", "cold");
  write(path.join(directory, ".keep"), "");
  acp.seed("ses_grok_cold", provider, { directory });
  await acp.start();
  const accounts = await request(acp.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
  assert.equal(accounts.status, 200, accounts.text);
  const row = accounts.json.data.find((each) => each.id === provider);
  assert.ok(row, "Grok account is missing from the integration list");
  assert.equal(row.connected ?? row.metadata?.signedIn ?? true, true, JSON.stringify(row));
  const offered = await request(acp.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 45000);
  assert.equal(offered.status, 200, offered.text);
  assert.ok(offered.json.models.some((model) => model.providerID === provider), JSON.stringify(offered.json.models.map((model) => model.providerID)));
  assert.equal(acp.heard().filter((line) => line.argv).length, 0, "Listing started Grok");
});

describe("Grok", () => {
  let acp;
  const pool = { plain: [], ask: [] };
  before(async () => {
    acp = await scriptedAcp({ names: ["grok"], agy: false });
    // Conversations on Grok: Approve All (plain), or asking first.
    for (const [kind, permissions] of [["plain"], ["ask", askFirst]]) {
      for (let index = 1; index <= 12; index++) {
        const id = `ses_grok_${kind}_${index}`;
        const directory = path.join(acp.home, "projects", id);
        write(path.join(directory, ".keep"), "");
        acp.seed(id, provider, { directory, permissions });
        pool[kind].push(id);
      }
    }
    // (Ids as the tools take them.)
    for (const id of ["ses_grokWakeOne", "ses_grokWakeTwo"]) {
      const directory = path.join(acp.home, "projects", id);
      write(path.join(directory, ".keep"), "");
      acp.seed(id, provider, { directory });
    }
    await acp.start();
  });
  after(async () => acp?.close());

  /** A conversation on Grok whose first message plays `steps`. */
  async function begin(steps, { ask = false } = {}) {
    const id = pool[ask ? "ask" : "plain"].shift();
    assert.ok(id, "Seed more sessions.");
    if (steps) acp.script(`go ${id}`, steps);
    await acp.prompt(id, `go ${id}`);
    return id;
  }

  test("opening the app reads Grok's account and models without starting Grok", { timeout: 60000 }, async () => {
    const accounts = await request(acp.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
    assert.equal(accounts.status, 200, accounts.text);
    const row = accounts.json.data.find((each) => each.id === provider);
    assert.equal(row?.connected ?? row?.metadata?.signedIn ?? true, true, JSON.stringify(row));
    const offered = await request(acp.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 45000);
    assert.equal(offered.status, 200, offered.text);
    assert.ok(offered.json.models.some((model) => model.providerID === provider), JSON.stringify(offered.json.models.map((model) => model.providerID)));
    assert.equal(acp.heard().filter((line) => line.argv).length, 0, "Listing started Grok");
  });

  test("your instructions for every session go with a new conversation's first message", { timeout: 60000 }, async () => {
    const remove = yourInstructions(acp.home, "Answer in Turkish, always.");
    try {
      const id = await begin([words("Done.")]);
      await acp.idles(id);
      const told = acp.sent("session/prompt").map((message) => message.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")).find((text) => text.includes(`go ${id}`));
      assert.ok(told?.includes(`${toldHeader}\nAnswer in Turkish, always.`), told);
    } finally {
      remove();
    }
  });

  test("a turn: its thinking, its words, a command with its output, its to-do list and how full its context is", { timeout: 60000 }, async () => {
    const id = await begin([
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
    // (Its to-do list is the conversation's list, never a step: #5627.)
    assert.ok(!tools.some((tool) => (tool.tool ?? tool.name) === "todowrite"), JSON.stringify(tools.map((tool) => tool.tool ?? tool.name)));
    assert.deepEqual((await plan(id)).items, [{ title: "Test", active: "Test", state: "done" }, { title: "Ship", active: "Ship", state: "pending" }]);
    assert.equal(idles(rows).at(-1).outcome ?? "succeeded", "succeeded");
  });

  /** The conversation's to-do list, as its newest page says it. */
  async function plan(id) {
    const page = await request(acp.listener, "GET", acp.route(id) + "/message?limit=50&order=desc", undefined, headers);
    assert.equal(page.status, 200, page.text);
    return page.json.plan;
  }

  // A scripted agent brings its to-do list up to date across two turns (#5627): the box says one
  // list on the conversation's newest page, in one shape, with its words; nothing is left under
  // way once a turn ends; the list folds into one row of the transcript once every item is done;
  // and no to-do step is ever a row of the transcript. (Each agent's own tool maps into the same
  // list: box/test/fixtures/todos/agents.json, box/crates/kuvo_engine/src/plan.rs.)
  test("a to-do list brought up to date across two turns is one list, never a step", { timeout: 60000 }, async () => {
    const entries = (...states) => ["Read the failing test", "Fix the parser", "Run the tests"].map((content, n) => ({ content, status: states[n] }));
    const id = await begin([
      { update: { sessionUpdate: "plan", entries: entries("in_progress", "pending", "pending") } },
      words("Reading it."),
      { update: { sessionUpdate: "plan", entries: entries("completed", "in_progress", "pending") } },
      words("Fixed the parser; the tests are next time."),
    ]);
    let rows = await acp.idles(id);
    const first = await plan(id);
    assert.deepEqual(first.items.map((item) => [item.title, item.state]), [["Read the failing test", "done"], ["Fix the parser", "pending"], ["Run the tests", "pending"]], "nothing under way once the turn ends");
    assert.deepEqual([first.done, first.total, first.title, first.count, first.line], [1, 3, "1 of 3 done", "1 of 3", "1/3"]);
    assert.deepEqual([first.shows, first.stale, first.ended, first.from, first.to, first.more ?? null], ["dock", true, false, 0, 3, null]);
    assert.ok(!toolCalls(rows).some((tool) => (tool.tool ?? tool.name) === "todowrite"));

    acp.script(`next ${id}`, [
      { update: { sessionUpdate: "plan", entries: entries("completed", "completed", "in_progress") } },
      words("Running them."),
      { update: { sessionUpdate: "plan", entries: entries("completed", "completed", "completed") } },
      words("All three done."),
    ]);
    await acp.prompt(id, `next ${id}`);
    rows = await acp.idles(id, 2);
    const second = await plan(id);
    assert.deepEqual(second.items.map((item) => item.state), ["done", "done", "done"]);
    assert.deepEqual([second.title, second.row, second.shows, second.ended, second.stale], ["3 of 3", "Plan · 3 of 3 done", "row", true, false]);
    assert.notEqual(second.id, first.id, "the list changed");
    const lastReply = rows.filter((row) => row.type === "assistant").at(-1);
    assert.equal(second.at, lastReply.id, "its row follows the message it last changed in");
    assert.ok(!toolCalls(rows).some((tool) => (tool.tool ?? tool.name) === "todowrite"), "no plan rows");
  });

  test("two conversations on the account share one Grok", { timeout: 60000 }, async () => {
    const before = acp.started("grok").length;
    const first = await begin();
    await acp.idles(first);
    const second = await begin();
    await acp.idles(second);
    const started = acp.started("grok").length - before;
    assert.ok(started <= 1, `Grok was started ${started} times for two conversations.`);
    const opened = acp.sent("session/new").map((message) => message.params.cwd);
    assert.ok(opened.length >= 2);
  });

  test("a command it asks to run waits for you: Allow Once reaches it as the allow-once it offered", { timeout: 60000 }, async () => {
    const id = await begin([
      { update: { sessionUpdate: "tool_call", toolCallId: "t9", kind: "execute", title: "Run `rm -rf build`", status: "pending", rawInput: { command: "rm -rf build" } } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: "t9" }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "always", kind: "allow_always", name: "Always" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
      words("Removed."),
    ], { ask: true });
    const card = await until(async () => (await acp.permissions(id))[0], "No card for the command.");
    assertMatch(card, { action: "shell", resources: ["rm -rf build"] });
    await acp.replyPermission(id, card.id, "once");
    const answer = await acp.answered("session/request_permission");
    assert.deepEqual(answer.result, { outcome: { outcome: "selected", optionId: "yes" } });
    await acp.idles(id);
  });

  test("its question is a card; your answer is what it hears", { timeout: 60000 }, async () => {
    const id = await begin([
      { ask: ["_x.ai/ask_user_question", { toolCallId: "q1", questions: [{ id: "color", question: "Which color?", options: [{ label: "Red" }, { label: "Blue" }] }] }] },
      words("Blue it is."),
    ]);
    const form = await until(async () => (await acp.forms(id))[0], "No card for the question.");
    const answered = await acp.replyForm(id, form.id, { color: "Blue" });
    assert.ok(answered.status < 300, answered.text);
    const answer = await acp.answered("_x.ai/ask_user_question");
    assert.deepEqual(answer.result, { outcome: "accepted", answers: { "Which color?": ["Blue"] } });
    await acp.idles(id);
  });

  test("the app's cards: its command and its question are the conversation's asks, and the answers given there reach it", { timeout: 60000 }, async () => {
    let line, phase = "starting";
    try {
    const id = await begin([
      { update: { sessionUpdate: "tool_call", toolCallId: "t7", kind: "execute", title: "Run `make`", status: "pending", rawInput: { command: "make" } } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: "t7" }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "always", kind: "allow_always", name: "Always" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
      { ask: ["_x.ai/ask_user_question", { toolCallId: "q2", questions: [{ id: "size", question: "Which size?", options: [{ label: "Small" }, { label: "Large" }] }] }] },
      words("Done."),
    ], { ask: true });
    phase = "command card";
    const card = await until(async () => (await sessionAsks(acp.listener, id)).find((ask) => ask.kind === "permission"), "No card for the command.");
    assertCommandCard(card, "make");
    // Followed, as the app follows them: the card, then the card gone once answered.
    phase = "card event stream";
    line = await openLine(acp.listener, "", `kuvo/sessions/${id}/asks/events`, headers, 30000);
    assert.equal(line.status, 200);
    const frames = line.frames();
    assert.ok((await frames.next()).value.asks.some((ask) => ask.id === card.id));
    phase = "command answer";
    await answerSessionAsk(acp.listener, id, card.id, { answer: "once" });
    phase = "command card removed";
    for (;;) {
      const { value } = await frames.next();
      if (!value.asks.some((ask) => ask.id === card.id)) break;
    }
    line.close(); line = undefined;
    assert.deepEqual((await acp.answered("session/request_permission")).result, { outcome: { outcome: "selected", optionId: "yes" } });
    phase = "question card";
    const question = await until(async () => (await sessionAsks(acp.listener, id)).find((ask) => ask.kind === "question"), "No card for the question.");
    assertMatch(question.questions[0], { question: "Which size?", options: [{ value: "Small" }, { value: "Large" }] });
    phase = "question answer";
    await answerSessionAsk(acp.listener, id, question.id, { answers: { [question.questions[0].key]: "Large" } });
    assert.deepEqual((await acp.answered("_x.ai/ask_user_question")).result, { outcome: "accepted", answers: { "Which size?": ["Large"] } });
    await acp.idles(id);
    assert.deepEqual(await sessionAsks(acp.listener, id), []);
    } catch(error) {
      throw new Error(`Grok app cards: ${phase}: ${error.message}\n${acp.log()}`, {cause:error});
    } finally { line?.close(); }
  });

  test("Stop: Grok is told to cancel, the turn ends stopped, and the next message starts Grok again", { timeout: 60000 }, async () => {
    const id = await begin([words("Working."), "hang"]);
    await until(async () => texts(await acp.rows(id)).join("").includes("Working."), "Grok never started its turn.");
    const before = acp.started("grok").length;
    await acp.interrupt(id);
    const rows = await acp.idles(id);
    assert.equal(idles(rows).at(-1).outcome, "interrupted");
    assert.ok(acp.sent("session/cancel").some((message) => message.params.sessionId), "Grok wasn't told to cancel.");
    await acp.prompt(id, "carry on");
    await acp.idles(id, 2);
    assert.ok(acp.started("grok").length > before, "The next message went to the Grok that was stopped.");
  });

  test("a turn it begins on its own after its answer (its task ended) is taken as a turn here", { timeout: 60000 }, async () => {
    const go = `own-${pool.plain[0]}`;
    const id = await begin([
      words("Started a task."),
      { own: { until: go, steps: [words("The task finished: all done."), { ext: ["_x.ai/session/prompt_complete", { promptId: "task-completed-1", stopReason: "end_turn" }] }] } },
    ]);
    await acp.idles(id);
    acp.go(go);
    const rows = await acp.idles(id, 2, "Grok's own turn was never taken.");
    assert.ok(texts(rows).join("").includes("The task finished: all done."), JSON.stringify(texts(rows)));
  });

  test("what it keeps going in the background shows as at work", { timeout: 60000 }, async () => {
    const id = await begin([
      words("Started the server."),
      { ext: ["_x.ai/session/update", { update: { sessionUpdate: "background_tasks", tasks: [{ task_id: "bg1", status: "running", command: "npm run dev", started_at: new Date().toISOString() }] } }] },
    ]);
    await acp.idles(id);
    const work = await until(async () => (await acp.work()).sessions?.[id], "Its background task never showed.");
    assertMatch(work, { tasks: 1 });
  });

  test("its wake-ups are a coding agent's: set by its tools or from the app, kept as its", { timeout: 60000 }, async () => {
    const id = "ses_grokWakeOne";
    if (process.platform !== "win32") {
      fs.mkdirSync(path.join(acp.home, "bin"), { recursive: true });
      fs.copyFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url), path.join(acp.home, "bin", "kuvo-wake"));
      fs.chmodSync(path.join(acp.home, "bin", "kuvo-wake"), 0o755);
    }
    const made = await request(acp.listener, "POST", "kuvo/agent-tools", { name: "schedule_wake_up", arguments: { when: "+2h", note: "Look again." }, session: id }, headers);
    assert.equal(made.status, 200, made.text);
    assert.equal(made.json.isError, false, made.json.text);
    assert.match(made.json.text, /^Scheduled /);
    assert.equal(fs.readFileSync(path.join(acp.home, "wakes", id, "via"), "utf8").trim(), "bridge");
    // One the app sets first, for another of its conversations.
    const other = "ses_grokWakeTwo";
    const added = await request(acp.listener, "POST", `kuvo/wakes/${other}`, { due: Math.floor(Date.now() / 1000) + 3 * 3600, note: "From the app." }, headers);
    assert.equal(added.status, 200, added.text);
    assert.deepEqual(added.json.wakes.map((wake) => wake.note), ["From the app."]);
    assert.equal(fs.readFileSync(path.join(acp.home, "wakes", other, "via"), "utf8").trim(), "bridge");
  });
});

// Both ACP makers share the native conversation checkpoint. The first open fails to save,
// so the next prompt may go only after a newly opened or resumed native ID is persisted.
for (const [name, provider] of [["grok", providers.grok], ["agy", providers.agy]]) {
  test(`ACP (${name}) never sends the next prompt using an unsaved native ID`, {
    timeout: 60000,
    skip: process.platform === "win32" || process.getuid?.() === 0
      ? "The Rust adapter's Unix read-only-folder fault requires an unprivileged process." : false,
  }, async (t) => {
    const acp = await scriptedAcp({ names: [name], grok: name === "grok", agy: name === "agy" });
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
}
