// A bot and the sessions it starts talk through Kuvo itself (PROTOCOL.md, "Work"): each request of
// the bot's (its task, or its message) is told of as its first turn ends, and once more, with all it
// said since, as nothing it left running goes on, across a restart; what the session says by itself
// after that is told once too, unless the user wrote to it last; a question it asks reaches its bot at
// once, every part of it, and is answered part by part; the session's messages to its bot aren't
// delivered (its turn's end is its one channel), and it's told so in its own instructions. Through
// a real bot on Claude Code's stand-in.
import { putWork, savedTold } from "./work-store.mjs";
import { runningFolder } from "./running-work.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { after, before, describe, test } from "node:test";
import { openLine, request, until, withoutPersonLine, write } from "./adapter.mjs";
import { offShape } from "./match.mjs";
import { asksWhich } from "./acp.mjs";
import { askFirst, canUse, provider, result, scriptedClaude, streams, toolResult } from "./claude.mjs";
import { setWakes } from "./wakes.mjs";
import { savedLine } from "./line.mjs";

const headers = { "x-kuvo-from": "app" };
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

const say = text => ({ type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: `say_${Math.random().toString(36).slice(2)}`, role: "assistant", model: "opus", content: [{ type: "text", text }] } });
const bash = (call, command) => ({ type: "assistant", message: { id: `m_${call}`, role: "assistant", model: "opus", content: [{ type: "tool_use", id: call, name: "Bash", input: { command, run_in_background: true } }] }, parent_tool_use_id: null, session_id: "$SESSION" });
const started = (task, call) => ({ type: "system", subtype: "task_started", task_id: task, task_type: "local_bash", description: "In the background", tool_use_id: call, is_backgrounded: true, session_id: "$SESSION" });
const live = tasks => ({ type: "system", subtype: "background_tasks_changed", tasks: tasks.map(task => ({ task_id: task, task_type: "local_bash", description: "In the background" })), session_id: "$SESSION" });
const ended = (task, call) => ({ type: "system", subtype: "task_notification", task_id: task, status: "completed", tool_use_id: call, summary: "exit code 0", session_id: "$SESSION" });

/**
 * A bot on Claude Code's stand-in, made before a describe's cases (its box started with `env`
 * besides), and what they ask of it.
 */
function botHarness(env = {}, routineVerdict) {
  let claude, bot, listener;
  const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
  /** One of the agents' tools, called from the conversation `session` (the bot's by default). */
  const tool = async (name, args, session = bot.session) => {
    const answer = await ask("POST", "kuvo/agent-tools", { name, arguments: args, session });
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  /** Every message's words, as the stand-in for each conversation's Claude Code read them. */
  const said = () => claude.heard().filter(line => line.type === "user").flatMap(line => {
    const content = line.message?.content;
    if (typeof content === "string") return [content];
    return (content ?? []).filter(part => part.type === "text").map(part => part.text);
  });
  /** What the bot was woken with of `session`, a line each (news that came together is one message). */
  const wakes = session => said().flatMap(text => withoutPersonLine(text).split(/\n\n(?=\[Session )/))
    .filter(text => text.startsWith("[Session ") && text.includes(`(address ${session})`));
  /** A session the bot starts, its task `task` (scripted as `steps`). */
  const start = async (task, steps, more = {}) => {
    claude.script(task, steps);
    const answer = await tool("start_session", { task, chat: true, title: task, wake: "both", review: false, ...more });
    assert.equal(answer.isError, false, answer.text);
    return /\(address (ses_\w+)\)/.exec(answer.text)[1];
  };
  let barriers = 0;
  /**
   * Until what the bot was to hear so far has reached it: a session it starts now finishes, and
   * its finish is heard. The bot hears its news in order, so anything still to come before it
   * (told twice, told again) has come by then.
   */
  const heardSoFar = async () => {
    const task = `Barrier ${++barriers}`;
    const session = await start(task, [say(`${task}: done.`), result(["$UUID"])]);
    await until(() => wakes(session).some(text => text.startsWith("[Session finished]")), `${task}'s finish never reached the bot.`, 30000, 100);
  };
  /** The box's answer to the stand-in's request `id`. */
  const answered = id => until(() => claude.heard().find(line => line.type === "control_response" && line.response?.request_id === id)?.response,
    `The box never answered ${id}.`, 20000);
  /**
   * A question never holds its session: Claude Code is told at once that the answer comes later
   * (its request `id`), and the bot's answer reaches the session as a message of its own, each
   * part's question with its answer (`parts`, question to answer).
   */
  const answerReaches = async (id, parts) => {
    const reply = (await answered(id)).response;
    assert.equal(reply.behavior, "deny", JSON.stringify(reply));
    assert.match(reply.message, /answer will arrive as a new message/);
    const words = Object.entries(parts).map(([question, answer]) => `${question}\n${answer}`).join("\n\n");
    await until(() => said().some(text => text.includes(words)),
      () => `The answer never reached the session:\n${words}\n---\n${said().slice(-4).join("\n---\n")}`, 20000, 100);
  };

  before(async () => {
    // (The small pass that checks routine news runs on the cheapest model Claude Code lists: its
    // Haiku, listed as it lists it.)
    const catalog = routineVerdict && [
      { value: "default", resolvedModel: "claude-opus-5-5", displayName: "Default (recommended)", description: "Opus 5.5 · Recommended" },
      { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5", description: "Opus 5.5 · Most capable" },
      { value: "haiku", resolvedModel: "claude-haiku-5-5", displayName: "Haiku 5.5", description: "Haiku 5.5 · Fastest" },
    ];
    claude = await scriptedClaude({ env, routineVerdict, ...(catalog && { catalog }) });
    write(path.join(claude.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(claude.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    listener = await claude.start();
    await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === provider && each.id === "opus"),
      "Claude Code's model was never offered.", 45000, 250);
    const made = await ask("POST", "kuvo/bots", {
      name: "Foreman", model: { providerID: provider, id: "opus" }, request: "bot-sessions-request",
      ...(routineVerdict && { job: "Monitor builds", startJob: true }),
    });
    assert.equal(made.status, 201, made.text);
    bot = made.json.bot;
    await claude.idles(bot.session, 1, "The bot never greeted you.");
  });
  after(async () => { await claude?.close(); });
  return {
    get claude() { return claude; }, get bot() { return bot; },
    get listener() { return listener; }, set listener(started) { listener = started; },
    ask, tool, said, wakes, start, answered, answerReaches, heardSoFar,
  };
}

describe("ask notifications", () => {
  const h = botHarness();
  const get = async route => (await h.ask("GET", route)).json;
  const question = id => [
    canUse(id, "AskUserQuestion", { questions: [{ question: "Which color?", header: "Color", options: [{ label: "Red" }, { label: "Blue" }] }] }, "toolu_" + id),
    { reply: id }, result(["$UUID"]),
  ];
  const permission = id => [canUse(id, "Bash", { command: "npm test" }, "toolu_" + id), { reply: id }, result(["$UUID"])];
  const user = "ses_user", orphan = "ses_orphan";
  let owned, command;
  const notices = async category => (await get("kuvo/notices")).notices
    .filter(row => row.notice.category === category).map(row => row.notice.data.session);
  const counts = () => get("kuvo/setup/waiting/counts");

  const needsYou = async () => (await get("kuvo/sessions/list")).needsYou.map(row => row.session).sort();
  const cards = async id => (await get(`kuvo/sessions/${id}/asks`)).asks;

  before(async () => {
    // (The bot's turn goes on after it reads what they ask, until the test says so.)
    h.claude.script("[Session asks]…", [{ until: "bot-is-done" }, say("The color is yours to pick."), result(["$UUID"])]);
    owned = await h.start("Pick a color", question("color"));
    command = await h.start("Check the build", permission("build"), { approval: "askFirst" });
    for (const session of [owned, command]) {
      await until(() => h.wakes(session).some(line => line.startsWith("[Session asks]")), "Missing bot wake for " + session, 30000);
    }
    h.claude.seed(user);
    h.claude.seed(orphan, { permissions: askFirst, metadata: { kuvo: {
      startedBy: "ses_gone", by: { bot: "bot_gone", name: "Gone" }, wake: ["asks"],
    } } });
    for (const [id, steps] of [[user, question("mine")], [orphan, permission("alone")]]) {
      h.claude.script(id, steps);
      await h.claude.prompt(id, id);
    }
    await until(async () => (await notices("question")).includes(user) && (await notices("permission")).includes(orphan),
      "The user's question and orphaned permission never reached the bell.", 30000);
    await until(async () => (await counts()).dock === 2, "The user's two asks never reached the Dock.", 20000);
  });

  test("only asks for the user reach the sidebar, Dock and menu", async () => {
    for (const id of [owned, command]) assert.equal((await get(`kuvo/sessions/${id}/asks`)).asks.length, 1);
    const { sessions, bots, dock } = await counts();
    assert.deepEqual({ sessions, bots, dock }, { sessions: 2, bots: 0, dock: 2 });
    const list = await get("kuvo/sessions/list");
    assert.deepEqual(list.needsYou.map(row => row.session).sort(), [orphan, user]);
    for (const id of [owned, command]) assert.equal(list.sessions[id].asked, undefined);
    for (const id of [orphan, user]) assert.ok(list.sessions[id].asked > 0);
    const menu = await get("kuvo/box/at-work");
    assert.deepEqual(menu.asking.map(row => row.id).sort(), [orphan, user]);
    assert.deepEqual(menu.waiting, { sessions: 2, bots: 0, queue: 0 });
  });

  test("only the user-started question reaches the user's bell", async () => {
    assert.deepEqual(await notices("question"), [user]);
  });

  test("only the orphaned permission falls back to the user", async () => {
    assert.deepEqual(await notices("permission"), [orphan]);
  });

  test("the bot hears both asks instead of sharing them with the user", async () => {
    for (const id of [owned, command]) {
      const card = (await get(`kuvo/sessions/${id}/asks`)).asks[0];
      const wake = h.wakes(id).find(line => line.startsWith("[Session asks]"));
      const short = /\(ask (\w{3,8})\)/.exec(wake)?.[1];
      assert.ok(short && short !== card.id, wake);
      const listed = await h.tool("list_sessions", { search: id });
      assert.ok(listed.text.includes(`(ask ${short})`), listed.text);
      assert.ok(!(await notices(card.kind)).includes(id));
    }
    assert.deepEqual(await cards(h.bot.session), []);
  });

  test("a wrong id never answers even a single ask and the refusal gives the current ask", async () => {
    const [card] = await cards(owned);
    const wrong = await h.tool("answer_ask", { session: owned, ask: card.id + "1", answer: "Red", reason: "Brand" });
    assert.ok(wrong.isError);
    assert.equal((await cards(owned))[0].id, card.id);
    assert.doesNotMatch(wrong.text, /was answered/);
    assert.match(wrong.text, /Which color/);
    const id = /\(ask (\w+)\)/.exec(wrong.text)?.[1];
    assert.ok(id && h.wakes(owned).some(text => text.includes(`(ask ${id})`)), wrong.text);
  });

  test("Kuvo starting again under the bot's turn leaves them with the bot", async () => {
    await h.claude.crash();
    h.listener = await h.claude.start();
    await until(async () => (await needsYou()).length === 2, "The user's asks never came back.", 20000);
    for (const id of [owned, command]) {
      let rows;
      await until(async () => (rows = await h.claude.rows(id), await cards(id)).length === 1,
        () => `A session's own card never came back:\n${JSON.stringify(rows.slice(-4))}\n${h.claude.log().split("\n").slice(-20).join("\n")}`, 20000);
    }
    // (Time for a look at who has them.)
    await new Promise(resolve => setTimeout(resolve, 5000));
    assert.deepEqual(await needsYou(), [orphan, user]);
    assert.deepEqual(await cards(h.bot.session), []);
    for (const id of [owned, command]) assert.equal(h.wakes(id).filter(line => line.startsWith("[Session asks]")).length, 1, h.wakes(id).join("\n"));
  });

  test("one the bot gives to the user is theirs everywhere, told once", async () => {
    const [card] = await cards(command);
    const given = await h.tool("answer_ask", { session: command, ask: card.id, decision: "user" });
    assert.equal(given.isError, false, given.text);
    await until(async () => (await needsYou()).includes(command), "It never reached the sidebar.", 20000);
    await until(async () => (await notices("permission")).includes(command), "It never reached the bell.", 20000);
    assert.deepEqual((await cards(h.bot.session)).map(each => [each.id, each.shown.in?.session]), [[card.id, command]]);
    assert.equal((await counts()).dock, 3);
    assert.ok(!(await needsYou()).includes(owned));
  });

  test("the starter hears the whole question twice before the user hears it once", async () => {
    const reported = (await notices("report")).filter(id => id === h.bot.session).length;
    // The permission may still be in Claude's line. Only hold the color reminder.
    const first = h.wakes(owned).find(line => line.startsWith("[Session asks]"));
    h.claude.script(first.split("\n")[0], [{ until: "second-turn" }, result(["$UUID"])]);
    h.claude.go("bot-is-done");
    const heard = () => h.wakes(owned).filter(line => line.startsWith("[Session asks]"));
    await until(() => heard().length === 2, () => `Missing reminder. ${JSON.stringify(receipt(h.claude, owned))}`, 20000);
    assert.equal(heard()[1], heard()[0]);
    assert.ok(!(await needsYou()).includes(owned));
    assert.ok(!(await notices("question")).includes(owned));
    assert.deepEqual((await cards(h.bot.session)).map(each => each.shown.in?.session), [command]);
    // Restart after the reminder was read. Its turn must still be the second.
    await h.claude.crash();
    h.listener = await h.claude.start();
    h.claude.go("second-turn");
    await until(async () => (await needsYou()).includes(owned), "It never reached the sidebar.", 20000);
    await until(async () => (await notices("question")).includes(owned), "It never reached the bell.", 20000);
    assert.deepEqual((await cards(h.bot.session)).map(each => each.shown.in?.session).sort(), [owned, command].sort());
    await until(async () => (await counts()).dock === 4, "It never reached the Dock.", 20000);
    // A second notification can follow the first Dock update.
    await new Promise(resolve => setTimeout(resolve, 3000));
    assert.deepEqual((await notices("question")).filter(id => id === owned), [owned]);
    assert.deepEqual((await notices("permission")).filter(id => id === command), [command]);
    assert.equal(heard().length, 2);
    // What the bot says of leaving it is in its chat, and no second notice.
    assert.ok(JSON.stringify(await h.claude.rows(h.bot.session)).includes("The color is yours to pick."));
    assert.equal((await notices("report")).filter(id => id === h.bot.session).length, reported);
  });

  test("the bot hears one asked during a long turn, in a turn of its own if that one never read it", async () => {
    h.claude.script("Think it over", [{ until: "thought-over" }, result(["$UUID"])]);
    h.claude.script("[Session asks]…", [{ until: "bot-read-it" }, result(["$UUID"])]);
    await h.claude.prompt(h.bot.session, "Think it over");
    const late = await h.start("Pick a shape", question("shape"));
    await until(() => h.wakes(late).some(line => line.startsWith("[Session asks]")), "The bot never heard it.", 30000);
    h.claude.go("thought-over");
    // Finishing the previous turn must not pass the question to the person while the bot reads it.
    await new Promise(resolve => setTimeout(resolve, 5000));
    assert.ok(!(await needsYou()).includes(late), "It's still the bot's");
    assert.equal((await cards(late)).length, 1);
    h.claude.go("bot-read-it");
    await until(async () => (await needsYou()).includes(late), "It never became the user's.", 20000);
    await until(async () => (await notices("question")).includes(late), "It never reached the bell.", 20000);
  });

  test("what the bot read before a restart, and leaves unanswered after it, is the user's, told once", async () => {
    h.claude.script("[Session asks]…", [{ until: "font-was-read" }, result(["$UUID"])]);
    const left = await h.start("Pick a font", question("font"));
    await until(() => h.wakes(left).some(line => line.startsWith("[Session asks]")), "The bot never heard it.", 30000);
    await until(() => h.claude.kept(h.bot.session).some(row => row.text?.includes(`(address ${left})`)), "The bot never read it.", 20000);
    assert.ok(!(await needsYou()).includes(left));
    await h.claude.stop();
    h.listener = await h.claude.start();
    // (Its turn ended with the restart, or goes on after it until now: either way it's over.)
    h.claude.go("font-was-read");
    await until(async () => (await needsYou()).includes(left), "It never became the user's.", 30000);
    await until(async () => (await notices("question")).includes(left), "It never reached the bell.", 20000);
    // Keep watching for a duplicate notification after the bot has let go.
    await new Promise(resolve => setTimeout(resolve, 3000));
    assert.deepEqual((await notices("question")).filter(id => id === left), [left]);
    assert.equal((await cards(left)).length, 1);
    assert.equal((await cards(h.bot.session)).filter(each => each.shown.in?.session === left).length, 1);
    // (Other news can stand in the same message, such as its finish, and what another session asks anew.)
    const heard = h.claude.kept(h.bot.session).filter(row => row.type === "user"
      && row.text?.split("\n").some(line => line.startsWith("[Session asks]") && line.includes(`(address ${left})`)));
    assert.equal(heard.length, 2, `Expected two deliveries: ${JSON.stringify(heard)}`);
  });

  test("a starter waiting on a blocking permission cannot keep a child waiting", async () => {
    const lead = "ses_blocked", child = "ses_waiting";
    h.claude.seed(lead, { permissions: askFirst });
    h.claude.seed(child, { metadata: { kuvo: { startedBy: lead, line: [lead], wake: ["asks"], depth: 1 } } });
    h.claude.script(lead, permission("blocked"));
    h.claude.script(child, question("waiting"));
    await h.claude.prompt(lead, lead);
    await until(async () => (await cards(lead)).length === 1, "Lead did not block.");
    await h.claude.prompt(child, child);
    await until(async () => (await notices("question")).includes(child), "The two sessions stayed blocked.", 20000);
    assert.ok((await needsYou()).includes(child));
    assert.equal((await cards(child)).length, 1);
  });

  test("what's asked while the bot is held at a usage limit is the user's", async () => {
    h.claude.script("Go to the limit", [usageLimit(3600)]);
    await h.claude.prompt(h.bot.session, "Go to the limit");
    let rows;
    await until(() => (rows = h.claude.kept(h.bot.session)).some(row => row.type === "idle" && row.outcome === "failed"),
      () => "The bot never stopped at its limit: " + JSON.stringify(rows.slice(-4)), 20000);
    const held = await h.start("Pick a size", question("size"));
    await until(async () => (await needsYou()).includes(held), "It never became the user's.", 30000);
    await until(async () => (await notices("question")).includes(held), "It never reached the bell.", 20000);
    const [card] = await cards(held);
    const { key, options: [first] } = card.questions[0];
    const answered = await h.ask("POST", `kuvo/sessions/${h.bot.session}/asks/${encodeURIComponent(card.id)}`, { answers: { [key]: first.value } });
    assert.equal(answered.status, 200, answered.text);
    await until(async () => !(await needsYou()).includes(held) && !(await cards(h.bot.session)).some(each => each.id === card.id), "The answered ask stayed.", 20000);
  });
});

// The wire marker identifies the notice. The saved receipt identifies which request it answered.
const notices = (wakes, session) => wakes(session).map(line => /^\[Session ([^\]]+)\]/.exec(line)?.[1]);
const receipt = (claude, session) => savedTold(claude.home).sessions[session];
const usageLimit = seconds => result(["$UUID"], "error_during_execution", {
  result: "Claude AI usage limit reached" + (seconds ? "|" + Math.floor(Date.now() / 1000 + seconds) : ""),
  errors: ["Claude AI usage limit reached"],
});

// Use a bot of its own so the two starts don't count against the other bot's ten-minute limit.
describe("a bot's approval mode", () => {
  const h = botHarness();

  test("a session it starts is made with its lead and its mode, and is listed as the bot's", async () => {
    const { ask, bot, claude, start, tool } = h;
    const route = `kuvo/sessions/${bot.session}/approval`;
    const check = async (lead, mode) => {
      assert.equal(lead.status, 200, lead.text);
      assert.equal(lead.json.approval, mode);
      const session = await start(`Made with its lead in ${mode}`, [say("Ok."), result(["$UUID"])]);
      const record = JSON.parse(fs.readFileSync(path.join(claude.home, "agents", "sessions", session, "session.json"), "utf8"));
      assert.equal(record.metadata.kuvo.startedBy, bot.session);
      assert.deepEqual(record.metadata.kuvo.by, { bot: bot.id, name: "Foreman" });
      assert.equal(record.metadata.kuvo.approval, lead.json.approval);
      const listed = await tool("list_sessions", {});
      assert.match(listed.text, new RegExp(session));
    };
    await check(await ask("GET", route), "fullAccess");
    await check(await ask("PUT", route, { approval: "askFirst" }), "askFirst");
  });
});

describe("a bot and the sessions it starts", () => {
  const h = botHarness();
  const { ask, tool, said, wakes, start, answerReaches, heardSoFar } = h;
  let claude, bot, listener;
  before(() => { ({ claude, bot, listener } = h); });

  test("a question of three parts reaches the bot at once, every part, and is answered part by part", async () => {
    const questions = [
      { question: "Which database?", header: "Database", options: [{ label: "Postgres" }, { label: "SQLite", description: "One file" }], multiSelect: false },
      { question: "Which features?", header: "Features", options: [{ label: "Auth" }, { label: "Billing", description: "Stripe" }], multiSelect: true },
      { question: "What's it called?", header: "Name", options: [{ label: "Tide" }, { label: "Pool" }], multiSelect: false },
    ];
    claude.script("[Session asks]…", [{ until: "plan-answered" }, result(["$UUID"])]);
    const session = await start("Plan the app", [canUse("ask3", "AskUserQuestion", { questions }, "toolu_ask3"), { reply: "ask3" }, say("Planned."), result(["$UUID"])]);
    const wake = await until(() => wakes(session).find(text => text.startsWith("[Session asks]")), () => `The bot was never asked.\n${said().slice(-4).join("\n---\n")}\n${claude.log()}`, 30000, 100);
    for (const part of ["1. Database: Which database? (pick one, or your own words)", "- SQLite: One file", "2. Features: Which features? (pick one or more, or your own words)", "- Billing: Stripe", "3. Name: What's it called?", "- Pool"]) {
      assert.ok(wake.includes(part), `The wake leaves out "${part}":\n${wake}`);
    }
    const id = /\(ask (\S+?)\)/.exec(wake)[1];
    // list_sessions says it whole too.
    const listed = await tool("list_sessions", {});
    assert.ok(listed.text.includes("2. Features: Which features?") && listed.text.includes(`(ask ${id})`), listed.text);
    await claude.idles(session);
    const get = async route => (await ask("GET", route)).json;
    const rows = (await get("kuvo/sessions/list")).sessions;
    const now = (await get("kuvo/bots")).bots.find(row => row.id === bot.id).now;
    const counts = await get("kuvo/setup/waiting/counts");
    assert.deepEqual({
      asking: now.asking, needsYou: now.state === "needsYou",
      lead: rows[bot.session].asked, child: rows[session].asked,
      sessions: counts.sessions, bots: counts.bots, dock: counts.dock,
      notices: (await get("kuvo/notices")).notices.filter(row => row.notice.category === "question"),
    }, { asking: 0, needsYou: false, lead: undefined, child: undefined, sessions: 0, bots: 0, dock: 0, notices: [] });
    // One part missing: refused, nothing answered.
    const short = await tool("answer_ask", { session, ask: id, reason: "From the plan", answer: JSON.stringify({ 1: "SQLite", 2: ["Auth"] }) });
    assert.equal(short.isError, true, short.text);
    assert.match(short.text, /Part 3 has no answer/);
    const answer = await tool("answer_ask", { session, reason: "From the plan", answer: JSON.stringify({ 1: "sqlite", Features: ["Auth", "Billing"], 3: "Call it Lagoon" }) });
    assert.equal(answer.isError, false, answer.text);
    claude.go("plan-answered");
    await answerReaches("ask3", { "Which database?": "SQLite", "Which features?": "Auth, Billing", "What's it called?": "Call it Lagoon" });
    await claude.idles(session, 2);
  });

  test("a Claude output watch never holds a report or counts as another process", async () => {
    const watch = bash("tool_watch", 'f=/tmp/claude-501/project/session/tasks/t_build.output; tail -n +1 -f $f | grep --line-buffered -E "error|png"');
    watch.message.content[0].name = "Monitor";
    const session = await start("Make the drafts", [
      bash("tool_build", "cargo build"), started("t_build", "tool_build"), live(["t_build"]),
      watch, started("t_watch", "tool_watch"), live(["t_build", "t_watch"]),
      ended("t_build", "tool_build"), live(["t_watch"]),
      { type: "system", subtype: "status", status: "requesting", session_id: "$SESSION", user_message_uuids: ["$UUID"] },
      say("The drafts are ready."), result(["$UUID"]),
    ]);
    await claude.idles(session, 1);
    await heardSoFar();
    assert.equal((await ask("GET", `kuvo/sessions/${session}/open`)).json.running, false);
    assert.equal((await claude.work()).sessions[session], undefined);
    await until(async () => (await ask("GET", "kuvo/sessions/list")).json.sessions?.[session]?.atWork === false,
      "The output watch kept the sidebar busy.", 15000, 100);
    assert.ok(wakes(session).some(text => text.endsWith("The drafts are ready.")), wakes(session).join("\n"));
  });

  test("an idle lead can read four working sessions without acquiring a turn", async () => {
    const sessions = [];
    for (let i = 0; i < 4; i++) {
      sessions.push(await start(`Watch build ${i}`, [say("Watching."), { until: "four-end" }, result(["$UUID"])]));
    }
    await until(async () => {
      const feed = (await ask("GET", `kuvo/work/background/${bot.session}`)).json;
      return sessions.every(session => feed.activity?.sessions?.some(row => row.session === session));
    }, "All four sessions should appear under Activity.", 30000, 100);
    assert.equal((await ask("GET", `kuvo/sessions/${bot.session}/open`)).json.running, false);
    claude.go("four-end");
    for (const session of sessions) await claude.idles(session, 1);
  });

  test("a question while something it started still runs reaches the bot at once", async () => {
    // We call the tool for the bot. Its turn ends only once the call returns,
    // or the question is still open at turn end and earns a reminder.
    claude.script("[Session asks]…", [{ until: "ship-answered" }, result(["$UUID"])]);
    const session = await start("Build and ask", [
      bash("tool_long", "cargo build --release"), started("t_long", "tool_long"), live(["t_long"]),
      canUse("askbg", "AskUserQuestion", { questions: [{ question: "Ship it now?", header: "Ship", options: [{ label: "Yes" }, { label: "No" }], multiSelect: false }] }, "toolu_askbg"),
      { reply: "askbg" }, say("Waiting on the build."), result(["$UUID"]),
      { background: [ended("t_long", "tool_long"), live([])], afterFile: "long-build-ends" },
    ]);
    const asked = Date.now();
    const wake = await until(() => wakes(session).find(text => text.startsWith("[Session asks]")), "The bot wasn't woken while the build ran.", 15000, 100).catch(async error => {
      const kept = path.join(claude.home, "run", "work");
      const files = fs.existsSync(kept) ? fs.readdirSync(kept).map(name => `${name}: ${fs.readFileSync(path.join(kept, name), "utf8").slice(0, 1500)}`) : [];
      throw new Error([error.message, `forms: ${JSON.stringify(await claude.forms(session))}`, `rows: ${JSON.stringify((await claude.rows(session)).slice(-4)).slice(-1500)}`,
        `bot rows: ${JSON.stringify((await claude.rows(bot.session)).slice(-4)).slice(-2500)}`, ...files, claude.log().split("\n").slice(-40).join("\n")].join("\n"));
    });
    assert.ok(Date.now() - asked < 15000);
    assert.match(wake, /Ship it now\? \(pick one, or your own words\)/);
    assert.ok((await claude.work()).sessions[session], "the build still runs");
    const id = /\(ask (\S+?)\)/.exec(wake)[1];
    assert.equal((await tool("answer_ask", { session, ask: id, reason: "Go", answer: "Yes" })).isError, false);
    claude.go("ship-answered");
    await answerReaches("askbg", { "Ship it now?": "Yes" });
    await claude.idles(session, 2);
    // Claude now continues on the background completion as its own turn, and asks again there:
    // that reaches the bot at once too.
    claude.script("[Session asks]…", [{ until: "keep-answered" }, result(["$UUID"])]);
    claude.script("Claude Code reported these background task notifications:", [
      canUse("askAfter", "AskUserQuestion", { questions: [{ question: "Keep the release build?", header: "Keep", options: [{ label: "Yes" }, { label: "No" }], multiSelect: false }] }, "toolu_askAfter"),
      { reply: "askAfter" }, { until: "completion-report-ends" }, say("The build finished and its output was verified."), result(["$UUID"]),
    ]);
    claude.go("long-build-ends");
    await until(() => said().some(text => text.startsWith("Claude Code reported these background task notifications:") && text.includes('"task_id":"t_long"')),
      "Claude never took the background completion.");
    const again = await until(() => wakes(session).find(text => text.startsWith("[Session asks]") && text.includes("Keep the release build?")),
      () => `Its ask in a turn it began by itself never reached the bot.\n${wakes(session).join("\n---\n")}`, 15000, 100);
    const second = /\(ask (\S+?)\)/.exec(again)[1];
    assert.equal((await tool("answer_ask", { session, ask: second, reason: "Keep", answer: "Yes" })).isError, false);
    claude.go("keep-answered");
    claude.go("completion-report-ends");
    await answerReaches("askAfter", { "Keep the release build?": "Yes" });
    await claude.idles(session, 4);
    // The build is over: its report, with what it said while that ran too, and what the bot's own
    // answer had it say after: in one where that was under way by then.
    const reports = () => wakes(session).filter(text => text.startsWith("[Session finished]")).join("\n\n");
    await until(() => reports().includes("received Keep the release build?"), () => `Its final report never came.\n${wakes(session).join("\n---\n")}`, 30000, 100);
    // (Given time to come twice.)
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.deepEqual(notices(wakes, session).slice(0, 3), ["asks", "asks", "finished"], `told:\n${wakes(session).join("\n---\n")}`);
    assert.deepEqual(wakes(session).filter(line => line.startsWith("[Session asks]")), [wake, again]);
    const phrases = ["Waiting on the build.", "received Ship it now?", "The build finished and its output was verified.", "received Keep the release build?"];
    assert.deepEqual(phrases.map(words => reports().split(words).length - 1), [1, 1, 1, 1], reports());
    assert.deepEqual(phrases.map(words => reports().indexOf(words)), phrases.map(words => reports().indexOf(words)).sort((a, b) => a - b), reports());
  });

  test("a request whose commands run on is told of once, as the last of them ends, with all it said", async () => {
    const report = `Report: ${"the parser now handles every case in the spec, with tests for each; ".repeat(4)}nothing left.`;
    assert.ok(report.length >= 200);
    const notified = "Claude Code reported these background task notifications:";
    // (Each task's end comes on its own, so the stand-in takes other messages meanwhile.)
    const session = await start("Build, test and report", [
      bash("tool_b1", "cargo build"), started("t_b1", "tool_b1"), bash("tool_b2", "cargo test"), started("t_b2", "tool_b2"), live(["t_b1", "t_b2"]),
      say(report), result(["$UUID"]),
      { background: [ended("t_b1", "tool_b1"), live(["t_b2"])], afterFile: "b1-ends" },
      { background: [ended("t_b2", "tool_b2"), live([])], afterFile: "b2-ends" },
    ]);
    const finished = () => wakes(session).filter(text => text.startsWith("[Session finished]"));
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    await claude.idles(session, 1);
    // The build's end: a turn it begins by itself, a short word, while its tests still run.
    claude.script(notified, [say("The build is done; the tests still run."), result(["$UUID"])]);
    claude.go("b1-ends");
    await claude.idles(session, 2);
    // The user has a turn with it meanwhile.
    claude.script("How is it going?", [say("Going well; the tests still run."), result(["$UUID"])]);
    await claude.prompt(session, "How is it going?");
    await claude.idles(session, 3);
    await heardSoFar();
    assert.deepEqual(wakes(session), [], "told while its commands ran");
    // The tests' end: another short word; then it carries on by itself twice, at length too.
    const chatter = `Already handled those: ${"nothing new has come of the background tasks since the report, ".repeat(4)}done.`;
    assert.ok(chatter.length >= 200);
    claude.script(notified, [
      say("Those background tasks are done."), result(["$UUID"]),
      { until: "chatter-1" }, say(chatter), result([]),
      { until: "chatter-2" }, say("Still nothing new since the report."), result([]),
    ]);
    claude.go("b2-ends");
    await claude.idles(session, 4);
    // Nothing runs any more: its report, with everything it said, in order.
    const last = await until(() => finished()[0], () => `Its report never came.\n${told()}`, 20000, 100);
    assert.ok(last.endsWith(`:\n${report}\n\nThe build is done; the tests still run.\n\nGoing well; the tests still run.\n\nThose background tasks are done.`), last);
    claude.go("chatter-1");
    await claude.idles(session, 5);
    claude.go("chatter-2");
    await claude.idles(session, 6);
    // (Given time to come again. The user wrote to it last, so what it does by itself since is theirs.)
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.equal(wakes(session).length, 1, told());
    // The bot writes to it again: a new request, answered once.
    claude.script("Now lint it", [say("Lint is clean."), result(["$UUID"])]);
    assert.equal((await tool("send_message", { to: session, text: "Now lint it" })).isError, false);
    await until(() => finished().length >= 2, () => `Its second request was never answered.\n${told()}`, 20000, 100);
    assert.match(finished()[1], /:\nLint is clean\.$/);
    // A retry must not turn this second report into a third.
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.equal(wakes(session).length, 2, told());
  });

  test("a message from the bot while its build runs is answered at once, and the build's report comes once it ends", async () => {
    const report = `Build report: ${"the release build passed, every target linked and the checks are green; ".repeat(3)}done.`;
    const session = await start("Build it alone", [
      bash("tool_solo", "cargo build --release"), started("t_solo", "tool_solo"), live(["t_solo"]),
      say("Building; I'll report when it's done."), result(["$UUID"]),
      { background: [ended("t_solo", "tool_solo"), live([])], afterFile: "solo-ends" },
    ]);
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    const reports = () => wakes(session).filter(text => text.startsWith("[Session finished]"));
    await claude.idles(session, 1);
    await heardSoFar();
    assert.deepEqual(wakes(session), [], "told while its build ran");
    claude.script("How is the build going?", [say("Still building."), result(["$UUID"])]);
    assert.equal((await tool("send_message", { to: session, text: "How is the build going?" })).isError, false);
    await until(() => reports().length === 1, told, 20000, 100);
    assert.match(reports()[0], /Still building[\s\S]*cargo build --release/);
    claude.script("Claude Code reported these background task notifications:", [say(report), result(["$UUID"])]);
    claude.go("solo-ends");
    await claude.idles(session, 3);
    await until(() => reports().length === 2, told, 20000, 100);
    assert.ok(reports()[1].endsWith(`:\n${report}`), reports()[1]);
    await heardSoFar();
    assert.equal(reports().length, 2, told());
  });

  // The bot stopped it once, then set it going again with a message: what it asks after that is
  // news, though it hasn't finished a turn since (11-29: an ask sat unseen all night).
  test("a question from a session its bot stopped and set going again reaches the bot", async () => {
    const session = await start("Work, then wait", [say("First part done."), result(["$UUID"])]);
    await until(() => wakes(session).find(text => text.startsWith("[Session finished]")), "Its first turn's end never reached the bot.", 30000, 100);
    assert.equal((await tool("stop_session", { session })).isError, false);
    claude.script("Carry on, then ask", [
      say("Carrying on."),
      canUse("askAgain", "AskUserQuestion", { questions: [{ question: "Which lane?", header: "Lane", options: [{ label: "Wait" }, { label: "Report" }], multiSelect: false }] }, "toolu_askAgain"),
      { reply: "askAgain" }, say("Asked."), result(["$UUID"]),
    ]);
    assert.equal((await tool("send_message", { to: session, text: "Carry on, then ask" })).isError, false);
    const wake = await until(() => wakes(session).find(text => text.startsWith("[Session asks]")),
      () => `The bot was never woken by its ask.\n${wakes(session).join("\n---\n")}`, 20000, 100);
    assert.match(wake, /Which lane\?/);
    const id = /\(ask (\S+?)\)/.exec(wake)[1];
    assert.equal((await tool("answer_ask", { session, ask: id, reason: "Go on", answer: "Wait" })).isError, false);
    await answerReaches("askAgain", { "Which lane?": "Wait" });
  });

  test("its turn's end reaches the bot with its whole final message", async () => {
    const report = ["# Report", "", ...Array.from({ length: 60 }, (_, at) => `- Step ${at + 1}: done, with its tests and notes on what changed.`), "", "Nothing left."].join("\n");
    const session = await start("Write the long report", [say("Working on it."), say(report), result(["$UUID"])]);
    const wake = await until(() => wakes(session).find(text => text.startsWith("[Session finished]")), "Its finish never reached the bot.", 30000, 100);
    assert.ok(report.length > 1200);
    assert.ok(wake.endsWith(`\n${report}`) && wake.startsWith(`[Session finished] "Write the long report"`), `The wake cut its report:\n${wake.slice(0, 300)}…${wake.slice(-200)}`);
  });

  test("a restart between its turn's end and the bot hearing of it: heard once", async () => {
    const session = await start("Finish before the restart", [say("Done before the restart."), result(["$UUID"])]);
    // Its end is kept to be told (the box gathers for a few seconds before it writes).
    const kept = path.join(claude.home, "run", "work", "wakes.json");
    await until(() => fs.existsSync(kept) && fs.readFileSync(kept, "utf8").includes("Done before the restart."), "Its end was never kept to be told.", 20000, 20);
    await claude.stop();
    h.listener = listener = await claude.start();
    await until(() => wakes(session).some(text => text.includes("Done before the restart.")), "It was never told after the restart.", 30000, 100);
    await heardSoFar();
    assert.equal(wakes(session).filter(text => text.includes("Done before the restart.")).length, 1, "told more than once");
  });

  // A session that schedules its own wake-up within the request ("I'll look at CI in an hour") is
  // finished once that wake-up's turn ends, with what it says then (#5584); one that schedules a
  // repeating wake-up is finished at once.
  test("a wake-up the session schedules for itself within the request holds its finish, which carries what it says then too", async () => {
    const report = `CI report: ${"every job on the branch passed, and the release build and its checks are green; ".repeat(3)}done.`;
    const session = await start("Watch CI", [{ until: "ci-scheduled" }, say("CI runs; I'll look at it in an hour."), result(["$UUID"])]);
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    const made = await tool("schedule_wake_up", { when: "+1h", note: "Look at CI.\nci-wake-up" }, session);
    assert.equal(made.isError, false, made.text);
    claude.go("ci-scheduled");
    await claude.idles(session, 1);
    // Leave time for a premature report while the scheduled wake is still pending.
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.deepEqual(wakes(session), [], `told while its wake-up was due: ${told()}`);
    // Its wake-up comes (Wake Up Now): its turn is the request's, and its finish.
    claude.script("ci-wake-up", [say(report), result(["$UUID"])]);
    const route = `kuvo/wakes/${encodeURIComponent(session)}`;
    const listed = (await ask("GET", route)).json.wakes;
    assert.equal(listed.length, 1, JSON.stringify(listed));
    assert.equal((await ask("POST", `${route}/now`, { wake: listed[0].id })).status, 200);
    const done = await until(() => wakes(session).find(text => text.startsWith("[Session finished]")), () => `Its finish never came after its wake-up.\n${told()}`, 20000, 100);
    assert.ok(done.endsWith(`:\nCI runs; I'll look at it in an hour.\n\n${report}`), done);
    // A late wake must not repeat the combined report.
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.equal(wakes(session).length, 1, told());

    // A repeating one doesn't hold it: finished at once.
    const daily = await start("Watch CI daily", [{ until: "daily-scheduled" }, say("I'll look at CI every day."), result(["$UUID"])]);
    const every = await tool("schedule_wake_up", { when: "+1h", every: "1d", note: "Look at CI again." }, daily);
    assert.equal(every.isError, false, every.text);
    claude.go("daily-scheduled");
    const once = await until(() => wakes(daily).find(text => text.startsWith("[Session finished]")), () => `A repeating wake-up held its finish.\n${wakes(daily).join("\n---\n")}`, 20000, 100);
    assert.match(once, /I'll look at CI every day\.$/);
  });

  // The box restarts while a finish is held (here by the session's own wake-up): it's held on, and
  // told once, as the wake-up's turn ends; a restart after that tells it no more (#5584).
  test("a restart while a finish is held: told once, when what holds it is over, and never again", async () => {
    const report = `Deploy report: ${"the deploy reached every region, the health checks passed and nothing rolled back; ".repeat(3)}done.`;
    const session = await start("Deploy and check", [{ until: "deploy-scheduled" }, say("Deploying; I'll check it in an hour."), result(["$UUID"])]);
    const finished = () => wakes(session).filter(text => text.startsWith("[Session finished]"));
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    const made = await tool("schedule_wake_up", { when: "+1h", note: "Check the deploy.\ndeploy-wake-up" }, session);
    assert.equal(made.isError, false, made.text);
    claude.go("deploy-scheduled");
    await claude.idles(session, 1);
    await until(() => savedTold(claude.home)?.waiting?.[session], "Its finish was never held.", 20000, 100);
    await claude.stop();
    h.listener = listener = await claude.start();
    // Recovery must not deliver a held report, even after the first idle.
    await new Promise(resolve => setTimeout(resolve, 8000));
    assert.deepEqual(finished(), [], `told after the restart while still held: ${told()}`);
    claude.script("deploy-wake-up", [say(report), result(["$UUID"])]);
    const route = `kuvo/wakes/${encodeURIComponent(session)}`;
    const listed = (await ask("GET", route)).json.wakes;
    assert.equal(listed.length, 1, JSON.stringify(listed));
    // (Wake Up Now, once the coding agents are back.)
    let sent;
    await until(async () => (sent = await ask("POST", `${route}/now`, { wake: listed[0].id })).status === 200,
      () => `Wake Up Now never went: ${sent?.status} ${sent?.text}`, 20000, 250);
    const done = await until(() => finished()[0], () => `Its held finish never came after the restart.\n${told()}`, 30000, 100);
    assert.ok(done.endsWith(`:\nDeploying; I'll check it in an hour.\n\n${report}`), done);
    // An extra delivery could follow the first report.
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.equal(finished().length, 1, told());
    await claude.stop();
    h.listener = listener = await claude.start();
    // Catch a duplicate if recovery replays the report delivered before restart.
    await new Promise(resolve => setTimeout(resolve, 8000));
    assert.equal(finished().length, 1, `told again after another restart: ${told()}`);
  });

  test("three sessions finishing together while the bot is mid-turn: each reaches the bot once", async () => {
    claude.script("Stay busy for a while", [say("Busy."), { until: "bot-free" }, say("Free."), result(["$UUID"])]);
    await claude.prompt(bot.session, "Stay busy for a while");
    await until(() => said().some(text => text.startsWith("Stay busy for a while")), "The bot's turn never started.", 20000, 100);
    const sessions = [];
    for (const task of ["First of three", "Second of three", "Third of three"]) sessions.push(await start(task, [say(`${task}: done.`), result(["$UUID"])]));
    for (const session of sessions) await claude.idles(session, 1);
    claude.go("bot-free");
    for (const session of sessions) {
      await until(() => wakes(session).some(text => text.startsWith("[Session finished]")), () => `${session}'s finish never reached the bot.\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
    }
    await heardSoFar();
    for (const session of sessions) assert.equal(wakes(session).filter(text => text.startsWith("[Session finished]")).length, 1, `${session} was told more than once`);
  });

  // #5632: while the bot is busy, its sessions' news waits in its queue as one entry, naming the
  // session and what it did last: the next news goes in its place, with both reports, and takes it
  // back. The user's message goes ahead of it, and the bot reads the user first.
  test("a busy bot's queue holds one entry of news, and the user's message goes ahead of it", async () => {
    claude.script("Busy with something else", [say("Busy."), { until: "bot-free-5632" }, say("Free."), result(["$UUID"])]);
    await claude.prompt(bot.session, "Busy with something else");
    await until(() => said().some(text => text.startsWith("Busy with something else")), "The bot's turn never started.", 20000, 100);
    const session = await start("Merge its news", [say("First report: the parser is done."), result(["$UUID"])]);
    let seen = [];
    // (What waits in its agent's line. The queue its person sees lists only what they wrote.)
    const line = async () => (seen = (await ask("GET", `kuvo/agents/api/session/${bot.session}/inbox`)).json?.data ?? []);
    const noteOf = row => row.payload?.metadata?.kuvo?.note;
    const news = async () => (await line()).filter(row => noteOf(row)?.from === "Its sessions");
    // (A first read can say what was before.)
    const lists = words => until(async () => isDeepStrictEqual((await ask("GET", `kuvo/sessions/${bot.session}/queue?items=1`)).json.items?.map(item => item.words), words), `The queue never listed just ${JSON.stringify(words)}.`, 20000, 100);
    const first = await until(async () => (await news())[0], () => `Its first news never waited in the bot's queue:\n${JSON.stringify(seen, null, 1)}\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
    assert.equal(noteOf(first).line, "“Merge its news” finished");
    await lists([]);
    // The bot writes to it again: a second request, answered while the first news still waits.
    claude.script("Now the tests", [say("Second report: the tests pass."), result(["$UUID"])]);
    assert.equal((await tool("send_message", { to: session, text: "Now the tests" })).isError, false);
    await claude.idles(session, 2);
    const merged = await until(async () => { const waiting = await news(); return waiting.length === 1 && waiting[0].id !== first.id && waiting[0]; },
      () => `Its second news never took the first's place:\n${JSON.stringify(seen, null, 1)}`, 30000, 100);
    assert.equal(noteOf(merged).line, "“Merge its news” finished");
    // The user writes to the bot meanwhile: ahead of the news.
    const sent = await ask("POST", `kuvo/sessions/${bot.session}/send`, { id: "msg_userAheadOfNews", words: "From the user, while you work", delivery: "queue" });
    assert.equal(sent.status, 200, sent.text);
    await until(async () => (await line()).length === 2, () => `The user's message never waited:\n${JSON.stringify(seen, null, 1)}`, 20000, 100);
    await lists(["From the user, while you work"]);
    claude.go("bot-free-5632");
    await until(() => wakes(session).length >= 2, () => `Its news never reached the bot.\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
    const read = said();
    const user = read.findIndex(text => text.startsWith("From the user, while you work"));
    const told = read.filter(text => text.includes(`(address ${session})`));
    assert.ok(user >= 0 && user < read.indexOf(told[0]), `The bot read its news before the user:\n${read.slice(-4).join("\n---\n")}`);
    assert.equal(told.length, 1, `told in more than one message:\n${told.join("\n---\n")}`);
    assert.match(withoutPersonLine(told[0]), /First report: the parser is done\.[\s\S]*\[Session finished\][\s\S]*Second report: the tests pass\.$/);
    await heardSoFar();
    assert.equal(said().filter(text => text.includes(`(address ${session})`)).length, 1, "told again");
  });

  test("a failed session the bot writes to once is told failed once more, not again and again", async () => {
    const failing = { type: "result", subtype: "error_during_execution", is_error: true, session_id: "$SESSION", user_message_uuids: ["$UUID"], result: "The tool broke.", errors: ["The tool broke."] };
    claude.script("Try once more", [say("Trying."), failing]);
    const session = await start("Break at once", [say("Starting."), failing]);
    const failed = () => wakes(session).filter(text => text.startsWith("[Session failed]"));
    await until(() => failed().length >= 1, () => `Its failure never reached the bot.\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
    const sent = await tool("send_message", { to: session, text: "Try once more" });
    assert.equal(sent.isError, false, sent.text);
    await claude.idles(session, 2);
    await until(() => failed().length >= 2, () => `The second failure never reached the bot.\n${failed().join("\n---\n")}`, 30000, 100);
    await heardSoFar();
    assert.equal(failed().length, 2, `told of its failures:\n${failed().join("\n---\n")}`);
    // A restart after both were told tells neither again.
    await claude.stop();
    h.listener = listener = await claude.start();
    await heardSoFar();
    assert.equal(failed().length, 2, `told again after a restart:\n${failed().join("\n---\n")}`);
  });

  // A retry at the same limit and a background completion mustn't replay the previous report.
  test("a follow-up stopped at a usage limit twice is paused once, without a stale report", { timeout: 150000 }, async () => {
    const report = `Report: ${"the importer reads every file in the folder and checks each row against the schema; ".repeat(3)}nothing left.`;
    const notified = "Claude Code reported these background task notifications:";
    const session = await start("Look at the importer", [say("Looked: it's in src/import."), result(["$UUID"])]);
    const finished = () => wakes(session).filter(text => text.startsWith("[Session finished]"));
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    await until(() => finished().length === 1, () => `Its task's finish never came.\n${told()}`, 30000, 100);
    claude.script("Check the imports", [say(report), result(["$UUID"])]);
    assert.equal((await tool("send_message", { to: session, text: "Check the imports" })).isError, false);
    await until(() => finished().length === 2, () => `Its report never came.\n${told()}`, 30000, 100);
    assert.ok(finished()[1].endsWith(`:\n${report}`), finished()[1]);
    // The follow-up: it works on it, leaves a watcher running, and its limit stops it partway.
    claude.script("Now the exports", [say("Writing the exports."), bash("tool_x1", "npm run watch"), started("t_x1", "tool_x1"), live(["t_x1"]),
      usageLimit(25), { background: [ended("t_x1", "tool_x1"), live([])], afterFile: "x1-ends" }]);
    assert.equal((await tool("send_message", { to: session, text: "Now the exports" })).isError, false);
    await until(() => wakes(session).length === 3, () => `No limit notice.\n${told()}`, 30000, 100);
    // The bot writes again: it waits for the limit's reset, goes, and ends at the same limit.
    claude.script("Go on with the exports", [usageLimit(25)]);
    assert.equal((await tool("send_message", { to: session, text: "Go on with the exports" })).isError, false);
    // (It goes only at the reset, 25 s after the follow-up's script: waited for from then on, not
    // for a fixed while from now.)
    await until(async () => (await claude.rows(session)).filter(row => row.type === "idle").length >= 4,
      () => `The try at the limit never ended.\n${claude.log().split("\n").slice(-30).join("\n")}`, 60000, 200);
    // The second limit holds even a background completion. Let its timer
    // expire while paused, then release it without sending another message.
    claude.script(notified, [say("The watcher stopped."), result(["$UUID"])]);
    claude.go("x1-ends");
    const queue = `kuvo/sessions/${session}/queue`;
    const completion = await until(async () => {
      return savedLine(claude.home, session).find(item => item.metadata?.kuvo?.nativeCompletion && item.metadata.kuvo.routineAt <= Date.now());
    }, "The completion never reached the paused queue.", 20000, 100);
    assert.equal((await ask("GET", queue)).json.paused, true);
    assert.equal((await ask("POST", queue + "/resume", {})).json.paused, false);
    const rows = await claude.idles(session, 5, "Its own turn never ended.");
    assert.deepEqual(rows.filter(row => row.type === "user").slice(4).map(row => row.id), [completion.id]);
    await heardSoFar();
    assert.deepEqual(notices(wakes, session), ["finished", "finished", "paused"]);
  });

  test("a running session's conversation reads while it works, and a message to it goes", async () => {
    const session = await start("Work a long while", [say("Halfway through the long work."), { until: "long-work-goes" }, say("All done."), result(["$UUID"])]);
    await until(async () => (await claude.rows(session)).some(row => row.type === "assistant"), "It never started.", 20000, 100);
    const read = await tool("read_conversation", { of: session });
    assert.equal(read.isError, false, read.text);
    assert.match(read.text, /Halfway through the long work\./);
    assert.doesNotMatch(read.text, /can't be read|Try again later/);
    const sent = await tool("send_message", { to: session, text: "Keep going." });
    assert.equal(sent.isError, false, sent.text);
    assert.doesNotMatch(sent.text, /There's no agent called/);
    claude.go("long-work-goes");
    await claude.idles(session, 1);
  });

  test("its message to the bot isn't delivered: it's told its report reaches it; to another agent it goes, and it's told so in its own instructions", async () => {
    const session = await start("Report by message", [say("Ready."), result(["$UUID"])]);
    await claude.idles(session, 1);
    // Told in its own instructions, as its agent is told Kuvo's.
    const agent = JSON.parse(fs.readFileSync(path.join(claude.home, "agents", "sessions", session, "agent.json"), "utf8"));
    assert.match(agent.kuvoInstructions["kuvo.started"], /Your last message reaches Foreman by itself, once for each of Foreman's requests/);
    assert.match(agent.kuvoInstructions["kuvo.started"], /use your question tool/);
    // list_agents marks the bot as its starter, the one its report reaches once for each request.
    const agents = await tool("list_agents", {}, session);
    assert.match(agents.text, new RegExp(`address: ${bot.session} \\(your starter: your last message reaches them by itself, once for each of their requests, when your turn ends`), agents.text);
    const before = said().length;
    const refused = await tool("send_message", { to: bot.session, text: "Here's my report." }, session);
    assert.equal(refused.isError, true, refused.text);
    assert.equal(refused.text, "Not sent: Kuvo sends Foreman your result by itself, once you're done. Report by ending your turn when your work and checks are done, or ask with your question tool.");
    const byName = await tool("send_message", { to: "Foreman", text: "Here's my report." }, session);
    assert.equal(byName.isError, true, byName.text);
    // To another agent: delivered as before.
    const other = await start("Another session", [say("Heard."), result(["$UUID"])]);
    await claude.idles(other, 1);
    const sent = await tool("send_message", { to: other, text: "Check the build." }, session);
    assert.equal(sent.isError, false, sent.text);
    await until(() => said().some(text => text.includes("Check the build.")), "The other agent never got it.", 20000, 100);
    assert.ok(!said().slice(before).some(text => text.includes("Here's my report.")), "it reached the bot");
  });

  test("a session the user started is as it was: it writes to the bot, and lists it plainly", async () => {
    const own = "ses_userstarted01";
    claude.seed(own, { directory: path.join(claude.home, "..") });
    const agents = await tool("list_agents", {}, own);
    assert.doesNotMatch(agents.text, /\(your starter:/);
    const sent = await tool("send_message", { to: bot.session, text: "A note from the user's session." }, own);
    assert.equal(sent.isError, false, sent.text);
    await until(() => said().some(text => text.includes("A note from the user's session.")), "It never reached the bot.", 20000, 100);
  });

  test("a stop at a usage limit is said as that, not as the user's pause", async () => {
    const limited = { type: "result", subtype: "error_during_execution", is_error: true, session_id: "$SESSION", user_message_uuids: ["$UUID"],
      result: "Claude AI usage limit reached|" + Math.floor(Date.now() / 1000 + 3600), errors: ["Claude AI usage limit reached"] };
    const session = await start("Hit the limit", [say("Starting."), { type: "system", subtype: "api_error", error: { type: "rate_limit_error", message: "usage limit reached" }, session_id: "$SESSION" }, limited]);
    await claude.idles(session, 1);
    let last = "";
    const listed = await until(async () => {
      last = (await tool("list_sessions", {})).text;
      return /stopped at a usage limit/.test(last) && last;
    }, () => `Never listed at its limit:\n${last}`, 20000, 200);
    assert.doesNotMatch(listed, /paused/);
    const message = await tool("send_message", { to: session, text: "Go on." });
    assert.doesNotMatch(message.text, /user paused/);
  });

  test("the bot's message to a running session steers it", async () => {
    const session = await start("Long task", [say("Starting the long task."), { until: "long-task-goes" }, { wait: "user" }, say("Steered: $UUID2"), result(["$UUID", "$UUID2"])]);
    await until(async () => (await claude.rows(session)).some(row => row.type === "assistant"), "It never started.", 20000, 100);
    const sent = await tool("send_message", { to: session, text: "Also update the docs." });
    assert.equal(sent.isError, false, sent.text);
    assert.equal(sent.delivery, "steered");
    await until(() => said().some(text => text.includes("Also update the docs.")), "It never reached the running turn.", 20000, 100);
    claude.go("long-task-goes");
    const rows = await claude.idles(session, 1);
    assert.equal(rows.filter(row => row.type === "idle").length, 1, "taken in its turn, not after it");
  });

  // Activity's one feed for the bot's conversation (#5196, #5606): its sessions at work, those that
  // ended (the latest started first, each as the box says it ended), and no dot for any of them:
  // they're the bot's sessions, not its conversation's own work.
  test("its conversation's Activity lists its sessions at work and those that ended, with no dot for them", async () => {
    const done = await start("Tidy the readme", [say("Tidied."), result(["$UUID"])]);
    await claude.idles(done, 1);
    const stopped = await start("Rename the module", [say("Renaming."), { until: "rename-never-ends" }, result(["$UUID"])]);
    const working = await start("Watch the build", [say("Watching."), { until: "watch-ends" }, result(["$UUID"])]);
    const route = `kuvo/work/background/${bot.session}`;
    const atWork = async () => (await ask("GET", route)).json?.activity?.sessions?.some(row => row.session === stopped);
    await until(atWork, "The session to stop never showed at work.", 30000, 100);
    assert.equal((await tool("stop_session", { session: stopped })).isError, false);
    let feed;
    await until(async () => {
      const answer = await ask("GET", route);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(offShape("GET", route, answer), null);
      feed = answer.json;
      return feed.activity?.sessions?.some(row => row.session === working)
        && feed.finished.some(row => row.session === stopped) && feed.finished.some(row => row.session === done);
    }, () => `The feed never listed them: ${JSON.stringify(feed)}`, 30000, 100);
    assert.equal(feed.atWork, false, "the bot's sessions at work are no work of its conversation's own");
    assert.deepEqual(feed.finished.filter(row => [done, stopped].includes(row.session)).map(row => [row.session, row.state]),
      [[stopped, "stopped"], [done, "finished"]]);
    assert.ok(!feed.finished.some(row => [working, bot.session].includes(row.session)), JSON.stringify(feed.finished));
    claude.go("watch-ends");
    await claude.idles(working, 1);
  });
});

describe("a message that arrives in the middle of the user's turn", () => {
  const h = botHarness();
  const { ask, tool, said, start } = h;
  let claude, bot;
  before(() => { ({ claude, bot } = h); });

  // Another agent's message arrives while the bot is on what the user asked: the turn is still the
  // user's, so the bot passes their go on in its own words, and starts a session for it.
  test("another agent's message in the middle of the user's turn doesn't stop the bot from passing their go on", async () => {
    const session = await start("Prepare the change", [say("Ready when you are."), result(["$UUID"])], { wake: "none" });
    await claude.idles(session, 1);
    claude.script("Go for it", [say("Passing it on."), { wait: "user" },
      { type: "command_lifecycle", command_uuid: "$UUID2", state: "started", session_id: "$SESSION" }, say("Read the note."), { until: "go-passed-on" }, say("Passed on."), result(["$UUID", "$UUID2"])]);
    const asked = await ask("POST", `kuvo/agents/api/session/${bot.session}/prompt`, { id: "msg_usersgo01", text: "Go for it" });
    assert.equal(asked.status, 200, asked.text);
    const turn = async () => {
      const rows = claude.kept(bot.session);
      const at = rows.findIndex(row => row.id === "msg_usersgo01");
      return at < 0 ? [] : rows.slice(at);
    };
    await until(async () => (await turn()).some(row => row.type === "assistant"), "The bot never began the user's turn.", 20000, 100);
    const own = "ses_userstarted01";
    claude.seed(own, { directory: path.join(claude.home, "..") });
    const note = await tool("send_message", { to: bot.session, text: "For your information: the nightly build passed." }, own);
    assert.equal(note.isError, false, note.text);
    assert.equal(note.delivery, "steered");
    await until(async () => (await turn()).some(row => row.metadata?.kuvo?.parts?.mail?.session === own), "The note never reached the bot's turn.", 20000, 100);
    const go = "The user says go: make the change you prepared.";
    const sent = await tool("send_message", { to: session, text: go });
    assert.equal(sent.isError, false, sent.text);
    await start("Watch how the change lands", [say("Watching."), result(["$UUID"])], { wake: "none" });
    assert.ok(!(await turn()).some(row => row.type === "idle"), "the user's turn ended before the bot passed it on");
    await until(() => said().some(text => text.includes(go)), "The go never reached the session.", 20000, 100);
    claude.go("go-passed-on");
    await until(async () => (await turn()).some(row => row.type === "idle"), "The user's turn never ended.", 20000, 100);
  });
});

describe("session reports at a usage limit", () => {
  const h = botHarness();
  const { ask, tool, wakes, start, heardSoFar } = h;
  let claude;
  before(() => { claude = h.claude; });

  test("a usage limit pauses the follow-up until reset and its report answers that request once", async () => {
    const session = await start("import-01", [say("report-01"), result(["$UUID"])]);
    await until(() => wakes(session).length, "No initial report", 30000);
    claude.script("export-02", [say("step-02"), usageLimit(12)]);
    claude.script("[Limit reset] Your usage limit reset. Go on with what you were doing.", [say("report-02"), result(["$UUID"])]);
    assert.equal((await tool("send_message", { to: session, text: "export-02" })).isError, false);
    await until(() => wakes(session).length >= 2, "No limit notice", 30000);
    const [first, second] = (await claude.rows(session)).filter(row => row.type === "user");
    assert.deepEqual(notices(wakes, session), ["finished", "paused"]);
    assert.equal(receipt(claude, session).request, first.id);
    await until(() => wakes(session).length >= 3, "No resumed report", 45000);
    await heardSoFar();
    assert.deepEqual(notices(wakes, session), ["finished", "paused", "finished"]);
    assert.equal(receipt(claude, session).request, second.id);
    assert.equal(wakes(session)[2].split("\n").at(-1), "report-02");
  });

  test("a usage limit without automatic resume is told as a failure, and the request finishes once it goes on", async () => {
    // No reset time on an account where a retry could spend money.
    write(path.join(claude.env.HOME, "claude-usage.json"), JSON.stringify({
      subscription_type: "max", rate_limits_available: true,
      rate_limits: { five_hour: { utilization: 100 }, extra_usage: { is_enabled: true, used_credits: 100, monthly_limit: 5000 } },
    }));
    const limits = "kuvo/agents/api/kuvo/limits";
    assert.equal((await ask("POST", limits + "/refresh", {})).status, 200);
    await until(async () => (await ask("GET", limits)).json.data.accounts
      .find(account => account.provider === provider)?.extras?.length, "No extra usage", 30000);
    const session = await start("manual-03", [usageLimit()]);
    await until(() => wakes(session).length, "No limit notice", 30000);
    assert.equal((await ask("GET", `kuvo/sessions/${session}/queue`)).json.limit.goesOn, "you");
    assert.deepEqual(notices(wakes, session), ["failed"]);
    const asked = (await claude.rows(session)).find(row => row.type === "user").id;
    assert.deepEqual([receipt(claude, session).request, receipt(claude, session).open?.request], [undefined, asked]);
  });
});

// A session's report reaches its bot whole, and is never replaced by what it says after it. Claude
// Code hands what ended in a turn to the model with its next request, with no message of its own:
// Kuvo begins no turn after it for that (before, one began, and its "already handled" reply was
// told in the report's place). A later completion begins a turn, and the report comes at its end.
describe("a session's report, and what it left running", () => {
  const h = botHarness();
  const { tool, said, wakes, start, heardSoFar } = h;
  let claude, bot;
  before(() => { ({ claude, bot } = h); });
  const notified = "Claude Code reported these background task notifications:";
  const requesting = () => ({ type: "system", subtype: "status", status: "requesting", session_id: "$SESSION", user_message_uuids: ["$UUID"] });
  const finished = session => wakes(session).filter(text => text.startsWith("[Session finished]"));
  const told = session => `told:\n${wakes(session).join("\n---\n")}\n${claude.log().split("\n").slice(-20).join("\n")}`;
  const noticed = task => said().some(text => text.startsWith(notified) && text.includes(`"task_id":"${task}"`));
  const report = what => `${what}: ${"every check passed, and each change has a test that failed before it; ".repeat(4)}done.`;
  // (Kuvo gives Claude Code five seconds to begin a turn for what ended before it begins one.)
  const settle = () => new Promise(resolve => setTimeout(resolve, 8000));

  test("a command whose end it was handed before its report begins no turn after it, and its report is told", async () => {
    const text = report("Checks report");
    const session = await start("Run the checks, then report", [
      bash("tool_checks", "npm test"), started("t_checks", "tool_checks"), live(["t_checks"]),
      ended("t_checks", "tool_checks"), live([]), requesting(),
      say(text), result(["$UUID"]),
    ]);
    const done = await until(() => finished(session)[0], () => `Its finish never came.\n${told(session)}`, 30000, 100);
    assert.ok(done.endsWith(`:\n${text}`), done);
    await settle();
    assert.equal(noticed("t_checks"), false, "a turn was begun for a command it had been handed");
    assert.equal((await claude.rows(session)).filter(row => row.type === "idle").length, 1);
    assert.equal(finished(session).length, 1, told(session));
  });

  test("a subagent whose result it was handed before its report begins no turn after it", async () => {
    const text = report("Review report");
    const call = "toolu_reviewBefore";
    const session = await start("Have it reviewed, then report", [
      ...streams("$UUID", [{ type: "tool_use", id: call, name: "Agent", input: { description: "Review it", prompt: "Review the diff", subagent_type: "reviewer", run_in_background: true } }]),
      { type: "system", subtype: "task_started", task_id: "ag_reviewBefore", task_type: "local_agent", description: "Review it", tool_use_id: call, is_backgrounded: true, session_id: "$SESSION" },
      toolResult(call, "Async agent launched successfully."),
      ...streams("$UUID", [{ type: "text", text: "Looks right." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
      { type: "system", subtype: "task_notification", task_id: "ag_reviewBefore", tool_use_id: call, status: "completed", summary: "Looks right.", session_id: "$SESSION" },
      requesting(),
      say(text), result(["$UUID"]),
    ]);
    const done = await until(() => finished(session)[0], () => `Its finish never came.\n${told(session)}`, 30000, 100);
    assert.ok(done.endsWith(`:\n${text}`), done);
    await settle();
    assert.equal(noticed("ag_reviewBefore"), false, "a turn was begun for a subagent whose result it had");
    assert.equal(finished(session).length, 1, told(session));
  });

  for (const [kind, later] of [
    ["news", `The release build ended after my report and failed: ${"the linker ran out of memory on the arm64 target; ".repeat(4)}I'll look at it next.`],
    ["nothing new", `Nothing new: ${"that build's end changes nothing in my report; ".repeat(5)}the report stands.`],
  ]) test(`a command that ends after its report, with ${kind}: told once, at its turn's end, with the report whole`, async () => {
    const text = report(`Build report, ${kind}`);
    const task = `t_after${kind.replace(/\W/g, "")}`, call = `tool_${task}`, gate = `${task}-ends`;
    const session = await start(`Build and report, ${kind}`, [
      bash(call, "cargo build --release"), started(task, call), live([task]),
      say(text), result(["$UUID"]),
      { until: gate }, ended(task, call), live([]),
    ]);
    await claude.idles(session, 1);
    await heardSoFar();
    assert.equal(finished(session).length, 0, told(session));
    claude.script(notified, [say(later), result(["$UUID"])]);
    claude.go(gate);
    await claude.idles(session, 2);
    assert.ok(noticed(task), "what ended after the report began no turn");
    const last = await until(() => finished(session)[0], () => told(session), 30000, 100);
    assert.ok(last.endsWith(`:\n${text}\n\n${later}`), last);
    await settle();
    assert.equal(finished(session).length, 1, told(session));
  });

  // (As an older Claude Code that hands nothing over says it, the first's command ending in its turn
  // begins one after it. Its result is pending delivery, but the command itself is over.)
  for (const handed of [true, false]) test(`two requests in a row, the second waiting for the first's turn to end: a report each, in order${handed ? "" : ", after a turn begun by what ended in the first"}`, async () => {
    const name = handed ? "First" : "Earlier";
    const first = report(`${name} report`), second = report(`${name} next report`);
    const task = `t_first${name}`, call = `tool_${task}`;
    const ends = handed ? [] : [bash(call, "npm run lint"), started(task, call), live([task]), ended(task, call), live([])];
    const session = await start(`${name} request`, [say(`Working on the ${name.toLowerCase()}.`), { until: `${name}-ends` }, ...ends, say(first), result(["$UUID"])]);
    await until(async () => (await claude.rows(session)).some(row => row.type === "assistant"), "It never started.", 20000, 100);
    if (!handed) claude.script(notified, [say("Already handled."), result(["$UUID"])]);
    claude.script(`${name} next request`, [say(second), result(["$UUID"])]);
    const sent = await tool("send_message", { to: session, text: `${name} next request`, delivery: "queue" });
    assert.equal(sent.isError, false, sent.text);
    claude.go(`${name}-ends`);
    await claude.idles(session, handed ? 2 : 3);
    await until(() => finished(session).length >= 2, () => `A report never came.\n${told(session)}`, 30000, 100);
    const [one, two] = finished(session);
    assert.ok(one.startsWith(`[Session finished] "${name} request"`) && one.endsWith(`\n${first}${handed ? "" : "\n\nAlready handled."}`), one);
    assert.ok(two.endsWith(`:\n${second}`) && !two.includes(first), two);
    await settle();
    assert.equal(finished(session).length, 2, told(session));
  });

  // Kuvo restarts after its turn's end, its build still running, and the build ends while it's
  // down: the report comes once it's back, once, and not again after another restart.
  test("a restart between its turn's end with its build running and the build's end: the report comes once", async () => {
    const session = await start("Build across a restart", [
      bash("tool_across", "cargo build --locked"), started("t_across", "tool_across"), live(["t_across"]),
      say("Building across the restart."), result(["$UUID"]),
      { background: [ended("t_across", "tool_across"), live([])], afterFile: "across-ends" },
    ]);
    await claude.idles(session, 1);
    // (Its build and its waiting report are kept.)
    const work = path.join(claude.home, "run", "work");
    await until(() => fs.existsSync(path.join(runningFolder(claude.home), `bridge.${session}.json`)) && savedTold(claude.home)?.waiting?.[session],
      () => fs.readdirSync(work).filter(name => name.endsWith(".json")).map(name => `${name}: ${fs.readFileSync(path.join(work, name), "utf8").slice(0, 800)}`).join("\n"), 20000, 100);
    claude.script(notified, [say("Built across the restart."), result(["$UUID"])]);
    // (A crash leaves its agent running, as an update does; a plain stop would end it too.)
    await claude.crash();
    claude.go("across-ends");
    h.listener = await claude.start();
    await until(() => finished(session).length === 1, () => told(session), 60000, 100);
    assert.ok(finished(session)[0].endsWith(":\nBuilding across the restart.\n\nBuilt across the restart."), told(session));
    await claude.stop();
    h.listener = await claude.start();
    // Watch through restart for a second completion report.
    await new Promise(resolve => setTimeout(resolve, 18000));
    assert.equal(finished(session).length, 1, told(session));
  });

  // The bot is in a turn, or being summarized, as the report comes: it hears it once after it.
  for (const busy of ["in a turn", "being summarized"]) test(`the report of a request that waited for its build reaches a bot that's ${busy}, once`, async () => {
    const name = busy.replace(/\W/g, ""), gate = `${name}-over`, task = `t_${name}`, call = `tool_${task}`;
    if (busy === "in a turn") {
      claude.script(`Busy ${name}`, [say("Busy."), { until: gate }, say("Free."), result(["$UUID"])]);
      await claude.prompt(bot.session, `Busy ${name}`);
      await until(() => said().some(text => text.startsWith(`Busy ${name}`)), "The bot's turn never started.", 20000, 100);
    } else {
      claude.script("/compact", [
        { type: "system", subtype: "status", status: "compacting" }, { until: gate },
        { type: "system", subtype: "status", status: null, compact_result: "success" },
        { type: "system", subtype: "compact_boundary", compact_metadata: { trigger: "manual", pre_tokens: 32985, post_tokens: 10541 } },
        { type: "result", subtype: "success", is_error: false, result: "", num_turns: 0, session_id: "$SESSION" },
      ]);
      const summary = await claude.compact(bot.session);
      assert.equal(summary.status, 200, summary.text);
    }
    const session = await start(`Build for a bot ${busy}`, [
      bash(call, "cargo build --release"), started(task, call), live([task]),
      say(`Building ${name}.`), result(["$UUID"]),
      { background: [ended(task, call), live([])], afterFile: `${task}-ends` },
    ]);
    await claude.idles(session, 1);
    claude.script(notified, [say(`Built ${name}.`), result(["$UUID"])]);
    claude.go(`${task}-ends`);
    await claude.idles(session, 2);
    // (Gathered and sent meanwhile.)
    await new Promise(resolve => setTimeout(resolve, 10000));
    assert.equal(wakes(session).length, 0, "the bot read its news before it was free");
    claude.go(gate);
    await until(() => wakes(session).length, () => `Its report never reached the bot.\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
    await heardSoFar();
    const told = wakes(session);
    assert.deepEqual(notices(wakes, session), ["finished"], told.join("\n---\n"));
    assert.ok(told[0].endsWith(`:\nBuilding ${name}.\n\nBuilt ${name}.`), told[0]);
  });
});

// Every event of the coding agents' conversations goes unheard by those who follow them (as when a
// listener falls behind, or the feed does): what a session asks, and its turn's end, still reach its
// bot, read again from the sessions themselves.
describe("a bot whose box hears none of its sessions' events", () => {
  const h = botHarness({ KUVO_TEST_AGENT_EVENTS_UNHEARD: "1" });
  const { tool, wakes, start, answerReaches } = h;

  test("a question its session asks still reaches the bot", async () => {
    const session = await start("Ask unheard", [
      canUse("askUnheard", "AskUserQuestion", { questions: [{ question: "Which way?", header: "Way", options: [{ label: "Left" }, { label: "Right" }], multiSelect: false }] }, "toolu_askUnheard"),
      { reply: "askUnheard" }, say("Went."), result(["$UUID"]),
    ]);
    const wake = await until(() => wakes(session).find(text => text.startsWith("[Session asks]")),
      () => `The bot was never woken by its ask.\n${wakes(session).join("\n---\n")}`, 30000, 100);
    assert.match(wake, /Which way\?/);
    const id = /\(ask (\S+?)\)/.exec(wake)[1];
    assert.equal((await tool("answer_ask", { session, ask: id, reason: "Go", answer: "Left" })).isError, false);
    await answerReaches("askUnheard", { "Which way?": "Left" });
  });

  test("its turn's end still reaches the bot", async () => {
    const session = await start("Finish unheard", [say("All done, unheard."), result(["$UUID"])]);
    const done = await until(() => wakes(session).find(text => text.startsWith("[Session finished]")),
      () => `Its finish never reached the bot.\n${wakes(session).join("\n---\n")}`, 30000, 100);
    assert.match(done, /All done, unheard\./);
  });
});

// The user answers what a session asked within the bot's request after its tool returned,
// and after the request's finish was told: the turn their answer begins carries on that request,
// whose finish is told once more, with what it says then (#5584).
describe("a bot whose session's ask is answered late", () => {
  const h = botHarness();
  const { ask, tool, wakes, start } = h;

  test("a late answer to what it asked within the request is told as that request's finish once more", async () => {
    const session = await start("Make the project", [{ until: "asked-late" }, say("Asked the user to make Lagoon; waiting on their answer."), result(["$UUID"])]);
    const finished = () => wakes(session).filter(text => text.startsWith("[Session finished]"));
    const told = () => `told:\n${wakes(session).join("\n---\n")}`;
    // (The session asks once its request has reached it, as a session can: an ask from before its
    // request was written isn't within it, and its late answer re-opens nothing.)
    await until(async () => (await h.claude.rows(session)).some(row => row.type === "user" && row.text?.includes("Make the project")),
      "The session never had its request.", 20000, 100);
    const asked = await tool("make_project", { name: "Lagoon" }, session);
    assert.equal(asked.isError, false, asked.text);
    h.claude.go("asked-late");
    const first = await until(() => finished()[0], () => `Its first finish never came.\n${told()}`, 20000, 100);
    assert.match(first, /waiting on their answer\.$/);
    const card = await until(async () => (await ask("GET", "kuvo/work/asks")).json?.asks?.find(each => each.project === "Lagoon"), "The ask was never kept.", 10000, 100);
    const report = `Went on without Lagoon: ${"the work now lives in the existing project, its tests pass and nothing new was made; ".repeat(3)}done.`;
    h.claude.script("[The user answered] The user said no to making Lagoon. Don't ask again for it: go on without it, or ask them in a line what they'd like instead.", [say(report), result(["$UUID"])]);
    assert.equal((await ask("POST", `kuvo/work/asks/${card.id}`, { answer: "deny" })).status, 200);
    const again = await until(() => finished()[1], () => `The turn its late answer began was never told.\n${told()}\n${h.claude.log().split("\n").slice(-20).join("\n")}`, 20000, 100);
    assert.ok(again.endsWith(`:\n${report}`), again);
    // A repeat of either report can arrive after both have been read.
    await new Promise(resolve => setTimeout(resolve, 6000));
    assert.equal(finished().length, 2, told());
  });
});

// make_project asks the user first. The question is a card in the conversation that asked, the bot
// goes on meanwhile, and the project is made and its answer told whenever the user allows it.
describe("a bot that asks before it makes a project", () => {
  const h = botHarness();
  const { ask, tool, said } = h;
  const cards = async () => (await ask("GET", `kuvo/sessions/${h.bot.session}/asks`)).json.asks;
  const answer = (card, body) => ask("POST", `kuvo/sessions/${h.bot.session}/asks/${card.id}`, body);
  const heard = words => until(() => said().some(text => text.startsWith("[The user answered]") && text.includes(words)),
    () => `The bot never heard of ${words}:\n${said().slice(-4).join("\n---\n")}`, 30000, 100);
  /** The answered card, where its conversation has the answer. */
  const landed = async (title, words, opens) => {
    const kept = async () => (await h.claude.rows(h.bot.session)).map(row => row.metadata?.kuvo?.proposal).filter(card => card?.title === title);
    const cards = await until(async () => { const found = await kept(); return found.length && found; }, `${title} left nothing in the chat.`, 20000, 100);
    assert.equal(cards.length, 1);
    assert.equal(cards[0].kind, "project");
    assert.match(cards[0].words, words);
    assert.equal(cards[0].open?.split(":")[0], opens);
  };
  /** The tool's answer, which must come without the user's. */
  const asked = async args => {
    // Measure whether the tool returns while the question remains open.
    const answered = await Promise.race([tool("make_project", args), new Promise(resolve => setTimeout(resolve, 10000, "held"))]);
    assert.notEqual(answered, "held", "the tool held the bot's turn while the question waited");
    assert.equal(answered.isError, false, answered.text);
  };

  test("the question shows in its conversation, and allowing it makes the project in the folder picked", async () => {
    const holding = tool("make_project", { name: "Harbor Notes" }).catch(() => {});
    const card = await until(async () => (await cards())[0], "The bot's question never showed in its conversation.", 10000, 100);
    assert.equal(card.kind, "permission");
    assert.equal(card.session, h.bot.session);
    assert.equal(card.posted, true);
    assert.ok(card.title.includes("Harbor Notes") && card.title.includes("Foreman"), card.title);
    assert.ok(card.message.includes("harbor-notes"), card.message);
    assert.deepEqual(card.choices.map(choice => choice.answer), ["once", "always", "reject"]);
    assert.equal(card.folder.path, path.join(h.claude.env.HOME, "Projects"), "the suggested folder is filled in");
    await holding;
    // It needs the user, on the bot's row, in the counts and in the bell. (A bot's conversation counts
    // on its bot's row, never among the sessions.)
    const bot = async () => (await ask("GET", "kuvo/bots")).json.bots.find(row => row.id === h.bot.id).now;
    const now = await until(async () => { const now = await bot(); return now.asking === 1 && now; },
      "The question never counted as needing the user.", 20000, 100);
    assert.equal(now.state, "needsYou");
    const counts = (await ask("GET", "kuvo/setup/waiting/counts")).json;
    assert.deepEqual([counts.bots, counts.sessions], [1, 0]);
    const notices = async () => (await ask("GET", "kuvo/notices")).json.notices.filter(row => row.notice.data.request === card.id);
    await until(async () => (await notices()).length === 1, "The question never reached the bell.", 20000, 100);
    // A folder that isn't there is said, and the question stays.
    const missing = await answer(card, { answer: "once", folder: path.join(h.claude.env.HOME, "nowhere") });
    assert.equal(missing.status, 400, missing.text);
    assert.equal((await cards())[0].id, card.id);
    const picked = path.join(h.claude.env.HOME, "Work");
    fs.mkdirSync(picked);
    assert.equal((await answer(card, { answer: "once", folder: picked })).status, 200);
    await heard("Harbor Notes");
    assert.ok(fs.existsSync(path.join(picked, "harbor-notes")));
    await landed("Project Harbor Notes", /^Made at ~\/Work\/harbor-notes on .+\.$/, "project");
    assert.equal((await ask("GET", "kuvo/work/settings")).json.projectsFolder, picked);
    assert.deepEqual(await cards(), []);
    await until(async () => (await bot()).asking === 0, "The answered question still counted.", 20000, 100);
    await until(async () => (await notices()).length === 0, "The answered question stayed in the bell.", 20000, 100);
    assert.equal((await answer(card, { answer: "once" })).status, 404, "answered once");
  });

  test("the bot isn't held while the question waits, and hears the answer after a restart", async () => {
    await asked({ name: "Lagoon" });
    const card = await until(async () => (await cards())[0], "The question never showed.", 10000, 100);
    assert.equal(card.folder, undefined, "the folder was picked before");
    await h.claude.stop();
    h.listener = await h.claude.start();
    const after = await until(async () => (await cards())[0], "The question was lost in the restart.", 20000, 100);
    assert.equal(after.id, card.id);
    assert.equal((await answer(after, { answer: "always" })).status, 200);
    await heard("Lagoon");
    assert.ok(fs.existsSync(path.join(h.claude.env.HOME, "Work", "lagoon")));
    // Always: the next is made without asking.
    await asked({ name: "Delta" });
    assert.ok(fs.existsSync(path.join(h.claude.env.HOME, "Work", "delta")));
    assert.deepEqual(await cards(), []);
  });

  test("a no is told to the bot, and nothing is made", async () => {
    await asked({ name: "Cloned", clone: "https://example.com/pond.git" });
    const card = await until(async () => (await cards())[0], "The question never showed.", 10000, 100);
    assert.ok(card.message.includes("https://example.com/pond.git"), card.message);
    assert.equal((await answer(card, { answer: "reject" })).status, 200);
    await heard("no to cloning");
    await landed("Project Cloned", /^Not made\.$/);
    assert.ok(!fs.existsSync(path.join(h.claude.env.HOME, "Work", "cloned")));
  });
});

// A real start is attached to its running step, survives completion and needs no reply wording.
test("a started session's step names the session and its computer", { timeout: 90000 }, async t => {
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const lab=await computer("Lab");
  const botFolder=path.join(lab.home,"bots","bot_foreman");
  const dir=path.join(botFolder,"workspace");
  fs.mkdirSync(dir,{recursive:true});
  lab.agents.seed("ses_lead",{directory:dir,title:"Foreman"});
  write(path.join(botFolder,"bot.json"),JSON.stringify({kuvo:1,id:"bot_foreman",name:"Foreman",model:{providerID:"antigravity",id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
  for(const [file,value] of [["directory",dir],["session","ses_lead"],["via","bridge"],["MEMORY.md",""]]) write(path.join(botFolder,file),value);
  const record=await lab.start().ready();
  const ask=lab.connect(record);
  const args={chat:true,title:'Fix the "profile" form',task:"Fix the form",wake:"none"};
  await lab.agents.holdTurn("ses_lead",{name:"start_session",args});
  const call={session:"ses_lead",name:"start_session",arguments:args,operation:"start-for-form"};
  const started=await ask("POST","kuvo/agent-tools",call);
  assert.equal(started.status,200,started.text);
  assert.equal(started.json.isError,false,started.text);
  const key=(await ask("GET","kuvo/setup")).json.you.key;
  const child=fs.readdirSync(path.join(lab.home,"agents/sessions")).map(id=>{
    try { return JSON.parse(fs.readFileSync(path.join(lab.home,"agents/sessions",id,"session.json"))); }
    catch(error) { if(error.code==="ENOENT")return null; throw error; }
  }).find(row=>row?.title===args.title);
  assert.ok(child,started.text);
  await lab.agents.finishTurn("ses_lead");
  const rows=await lab.agents.rows(record,"ses_lead");
  const step=rows.flatMap(row=>row.content??[]).find(step=>step.name==="kuvo_start_session");
  assert.equal(step.state.status,"completed");
  const identity={session:child.id,title:args.title,computer:{id:key,name:"Lab"}};
  assert.deepEqual(step.startedSession,identity);

  // An old receipt retried while another identical step runs must not mark that step.
  await lab.agents.holdTurn("ses_lead",{name:"start_session",args});
  assert.deepEqual((await ask("POST","kuvo/agent-tools",call)).json,started.json);
  const again=await lab.agents.rows(record,"ses_lead");
  const calls=again.flatMap(row=>row.content??[]).filter(step=>step.name==="kuvo_start_session");
  assert.equal(calls.length,2);
  assert.deepEqual(calls[0].startedSession,identity);
  assert.equal(calls[1].startedSession,undefined);
  await lab.agents.finishTurn("ses_lead");

  // A start without a requested title names the actual child, also on a textless step.
  const untitled={chat:true,task:"Start without a title",wake:"none"};
  await lab.agents.holdTurn("ses_lead",{name:"start_session",args:untitled});
  const made=await ask("POST","kuvo/agent-tools",{session:"ses_lead",name:"start_session",arguments:untitled,operation:"start-untitled"});
  assert.equal(made.status,200,made.text);
  assert.equal(made.json.isError,false,made.text);
  const id=/\(address (ses_\w+)\)/.exec(made.json.text)[1];
  const header=JSON.parse(fs.readFileSync(path.join(lab.home,"agents/sessions",id,"session.json")));
  await lab.agents.finishTurn("ses_lead");
  const all=await lab.agents.rows(record,"ses_lead");
  const final=all.flatMap(row=>row.content??[]).filter(step=>step.name==="kuvo_start_session").at(-1);
  assert.deepEqual(final.startedSession,{session:id,title:header.title??"New Session",computer:{id:key,name:"Lab"}});
});

// A successful start on another computer has the same step shape, with that computer's key.
test("a started session's step names the other computer where the session was made",{timeout:120000},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer,leases}=await bench(t,{agents:true});
  const studio=await computer("Studio"),lab=await computer("Lab");
  studio.agents.seed("ses_lead",{directory:studio.home,title:"Foreman"});
  const studioRecord=await studio.start().ready(),ask=studio.connect(studioRecord);
  const setup=await ask("GET","kuvo/setup");
  const invite=await ask("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Studio never claimed its lease.");
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  const project=path.join(lab.home,"..","project");
  fs.mkdirSync(project,{recursive:true});
  write(path.join(lab.home,"box","projects.json"),JSON.stringify({projects:[{directory:project,name:"Project"}]}));
  const record=await lab.start().ready(),there=lab.connect(record);
  const key=(await there("GET","kuvo/setup")).json.you.key;
  let last;
  await until(async()=>{
    last=await ask("POST","kuvo/agent-tools",{session:"ses_lead",name:"list_projects",arguments:{computer:"Lab"}});
    return !last.json?.isError&&last.json?.text?.includes("Project:");
  },()=>`Lab's projects never came: ${JSON.stringify(last?.json)}`,60000,500);
  const args={computer:"Lab",project:"Project",title:"Remote task",task:"Work there.",wake:"none"};
  await studio.agents.holdTurn("ses_lead",{name:"start_session",args});
  const started=await ask("POST","kuvo/agent-tools",{session:"ses_lead",name:"start_session",arguments:args});
  assert.equal(started.status,200,started.text);
  assert.equal(started.json.isError,false,started.text);
  const child=fs.readdirSync(path.join(lab.home,"agents/sessions")).map(id=>{
    try { return JSON.parse(fs.readFileSync(path.join(lab.home,"agents/sessions",id,"session.json"))); }
    catch(error) { if(error.code==="ENOENT")return null; throw error; }
  }).find(row=>row?.title===args.title);
  assert.ok(child,started.text);
  await studio.agents.finishTurn("ses_lead");
  const rows=await studio.agents.rows(studioRecord,"ses_lead");
  const step=rows.flatMap(row=>row.content??[]).find(step=>step.name==="kuvo_start_session");
  assert.deepEqual(step.startedSession,{session:child.id,title:args.title,computer:{id:key,name:"Lab"}});
});

// Older stored steps lack a structured mark: the box can still identify a start from its
// canonical answer. The client never has to read those words.
test("an older stored start step names its started session",{timeout:60000},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const lab=await computer("Lab");
  lab.agents.seed("ses_child",{directory:lab.home,title:'Fix the "profile" form'});
  lab.agents.seed("ses_lead",{directory:lab.home,title:"Foreman",messages:[
    {type:"assistant",id:"msg_start",time:{created:1,completed:2},content:[
      {type:"tool",id:"call_start",name:"kuvo-browser_start_session",state:{status:"completed",input:{task:"Fix the form"},content:[{type:"text",text:'Started "Fix the "profile" form" (address ses_child). It\'s on it now.'}]}},
      {type:"tool",id:"call_failed",name:"kuvo-browser_start_session",state:{status:"error",input:{task:"Try again"},error:"Not started."}}
    ]}
  ]});
  const record=await lab.start().ready();
  const key=(await lab.connect(record)("GET","kuvo/setup")).json.you.key;
  const rows=await lab.agents.rows(record,"ses_lead");
  const steps=rows.find(row=>row.id==="msg_start").content;
  assert.deepEqual(steps[0].startedSession,{session:"ses_child",title:'Fix the "profile" form',computer:{id:key,name:"Lab"}});
  assert.equal(steps[1].startedSession,undefined);
});

// The news message id is tied to the actual pending ask, not to the latest news of that session.
test("waiting question news and answered session steps are exact on both computers", { timeout: 180000 }, async t => {
  const {bench}=await import("./bench.mjs");
  const {computer,leases}=await bench(t,{agents:true});
  const lab=await computer("Lab"), studio=await computer("Studio");
  const botFolder=path.join(lab.home,"bots","bot_foreman");
  const dir=path.join(botFolder,"workspace");
  fs.mkdirSync(dir,{recursive:true});
  lab.agents.seed("ses_foreman",{directory:dir,title:"Foreman"});
  write(path.join(botFolder,"bot.json"),JSON.stringify({kuvo:1,id:"bot_foreman",name:"Foreman",model:{providerID:"antigravity",id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
  for(const [file,value] of [["directory",dir],["session","ses_foreman"],["via","bridge"],["MEMORY.md",""]]) write(path.join(botFolder,file),value);
  // A bot at work on its direct session's question has it. The session leading another child
  // hears its question too, and ends its turn without an answer: that one is the user's.
  const by = { bot: "bot_foreman", name: "Foreman" };
  for (const id of ["ses_lead", "ses_direct"]) {
    lab.agents.seed(id, {directory:lab.home,title:id,metadata:{kuvo:{startedBy:"ses_foreman",by,line:["ses_foreman"],wake:["asks"],depth:1}}});
  }
  lab.agents.seed("ses_child",{directory:lab.home,title:"Child",metadata:{kuvo:{startedBy:"ses_lead",by,line:["ses_foreman","ses_lead"],wake:["asks"],depth:2}}});
  const record=await lab.start().ready(), ask=lab.connect(record);
  const setup=await ask("GET","kuvo/setup");
  const key=setup.json.you.key;
  const invite=await ask("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Lab never claimed its lease.");
  const joined=await studio.join(invite.json.code); assert.equal(joined.code,0,joined.log);
  const studioRecord=await studio.start().ready(), there=studio.connect(studioRecord);
  lab.agents.script("Ask the bot", [
    asksWhich("direct", "Which size?", ["Small", "Large"]),
  ]);
  lab.agents.script("[Session asks] \"ses_direct\"", [{ until: "foreman-is-done" }]);
  const direct = await ask("POST","kuvo/agents/api/session/ses_direct/prompt",{id:"msg_direct",text:"Ask the bot"},headers);
  assert.equal(direct.status, 200, direct.text);
  await until(async () => lab.agents.kept("ses_foreman").some(row =>
    row.metadata?.kuvo?.note?.sessions?.includes("ses_direct") && row.text.startsWith("[Session asks]")),
    "The bot never heard its session's question.", 30000);
  const activity=async (call,route="kuvo/work/background/ses_lead",session="ses_child")=>{
    const reply=await call("GET",route);
    assert.equal(reply.status,200,reply.text);
    assert.equal(offShape("GET",route,reply),null);
    return reply.json.activity?.sessions?.find(row=>row.session===session);
  };
  const news=async question=>(await lab.agents.rows(record,"ses_lead")).find(row=>row.metadata?.kuvo?.news?.some(card=>card.session==="ses_child"&&card.status==="asks")&&row.text?.includes(question));
  let prior;
  for(const number of [1,2]){
    const question="Which color "+number+"?";
    const prompt="Ask question "+number;
    lab.agents.script(prompt,[
      asksWhich("q"+number, question, ["Red", "Blue"]),
    ]);
    // Subscribe before the ask so the first asking change cannot go unheard.
    const streams = await Promise.all([record, studioRecord].map(record =>
      openLine(record, "", "kuvo/work/background/ses_lead/events", {}, 30000)));
    for (const stream of streams) t.after(() => stream.close());
    const frames = streams.map(stream => {
      assert.equal(stream.status,200);
      return stream.frames();
    });
    for (const frame of frames) {
      const initial = await frame.next();
      assert.equal(initial.done,false);
      assert.ok(!initial.value.activity?.sessions?.some(row=>row.session==="ses_child"&&row.state==="asking"));
    }
    const sent=await ask("POST","kuvo/agents/api/session/ses_child/prompt",{id:"msg_child"+number,text:prompt},{"x-kuvo-from":"app"});
    assert.equal(sent.status,200,sent.text);
    const pending=await until(async()=>(await ask("GET","kuvo/sessions/ses_child/asks")).json?.asks?.[0],"Child never asked.");
    const firstAsking = async frame => {
      for (;;) {
        const change = await frame.next();
        assert.equal(change.done,false,"Child never showed as asking");
        const row = change.value.activity?.sessions?.find(row=>row.session==="ses_child"&&row.state==="asking");
        if (!row) continue;
        // The heading over the lead's sessions, as the box words it: whole, and for a narrow card.
        assert.deepEqual(change.value.activity.words, [{ text: "1 waiting on you", short: "1 waiting", attention: true }]);
        return row;
      }
    };
    const [before, remoteBefore] = await Promise.all(frames.map(firstAsking));
    for (const stream of streams) stream.close();
    for (const row of [before, remoteBefore]) {
      assert.match(row.asking?.messageID ?? "", /^msg_/, "The first asking row must name its news message");
      assert.equal(row.provider, "antigravity", "The owning computer supplies the resolved provider on both streams");
      if(prior) assert.notEqual(row.asking.messageID,prior,"the old question must not reopen");
    }
    const message=await until(()=>news(question),"The question's news never reached the lead.",30000);
    for (const call of [ask, there]) {
      const counts = await until(async () => {
        const read = await call("GET", "kuvo/setup/waiting/counts", undefined, headers);
        return read.json?.sessions === 1 && read.json;
      }, "The waiting session never appeared on the sidebar.", 20000);
      assert.equal(counts.dock, 1);
      const bot = (await call("GET","kuvo/work/background/ses_foreman")).json.activity;
      assert.deepEqual(bot.sessions.filter(row => row.state === "asking").map(row => row.session), ["ses_child"]);
    }
    for (const computer of [record, studioRecord]) {
      const line = await openLine(computer, "", "kuvo/setup/sessions/list/events", headers, 30000);
      try {
        const { value: list } = await line.frames().next();
        assert.deepEqual(list.needsYou.map(row => row.session), ["ses_child"]);
        assert.ok(list.sessions.ses_child.asked > 0);
        assert.equal(list.sessions.ses_direct.asked, undefined);
        assert.equal(list.sessions.ses_foreman.asked, undefined);
      } finally { line.close(); }
    }
    assert.notEqual(message.id,prior);
    assert.equal(before.asking.messageID,message.id);
    assert.equal(remoteBefore.asking.messageID,message.id);
    await t.test("question "+number+" has the exact news message locally",async()=>{
      await until(async()=> (await activity(ask))?.asking?.messageID===message.id,"Local Activity did not name "+message.id,10000);
    });
    await t.test("question "+number+" has the exact news message in bot work",async()=>{
      await until(async()=> (await activity(ask,"kuvo/work?bot=bot_foreman"))?.asking?.messageID===message.id,"Bot work did not name "+message.id,10000);
    });
    await t.test("question "+number+" has the exact news message on the peer",async()=>{
      await until(async()=> (await activity(there))?.asking?.messageID===message.id,"Peer Activity did not name "+message.id,10000);
    });
    if (number === 2) {
      // An older release kept only the fact that it told this ask, not the news ID.
      // It won't tell it again after migration, so it must remain visible without a link.
      const { askNews, askNewsPending, ...told } = savedTold(lab.home).sessions.ses_child;
      putWork(lab.home, "told", "sessions", "ses_child", told);
      // (Nothing tells a running Kuvo of that; this has it look again.)
      const stopped = path.join(lab.home, "run/work/stopped.json");
      write(stopped, fs.existsSync(stopped) ? fs.readFileSync(stopped, "utf8") : "{}");
      for (const call of [ask,there]) await until(async()=> {
        const row = await activity(call);
        return row?.state === "asking" && row.asking === undefined;
      }, "An already-told question from an older release disappeared.", 10000);
    }
    const args={session:"ses_child",ask:pending.id,answer:"Blue",reason:"Chosen"};
    await lab.agents.holdTurn("ses_lead",{name:"answer_ask",args});
    await t.test("bot work says since when its session is at work, turn "+number,async()=>{
      await until(async()=>{
        const row=await activity(ask,"kuvo/work?bot=bot_foreman","ses_lead");
        return row?.state==="working" && row.since>0;
      },"Bot work never listed the lead at work with its time.",10000);
    });
    const answer=await ask("POST","kuvo/agent-tools",{name:"answer_ask",session:"ses_lead",arguments:args,operation:"answer-"+number});
    assert.equal(answer.status,200,answer.text);
    assert.equal(answer.json.isError,false,answer.text);
    await lab.agents.finishTurn("ses_lead");
    const steps=(await lab.agents.rows(record,"ses_lead")).flatMap(row=>row.content??[]).filter(step=>step.name==="kuvo_answer_ask");
    await t.test("answer by address "+number+" names the target",()=>{
      assert.deepEqual(steps.at(-1).answeredSession,{session:"ses_child",title:"Child",computer:{id:key,name:"Lab"}});
    });
    for(const call of [ask,there]) await until(async()=>{const row=await activity(call);return !row?.asking&&row?.state!=="asking";},"Answered question stayed pending.");
    prior=message.id;
  }
});

test("a remote answer step names the computer that answered", { timeout: 120000 }, async t => {
  const {bench}=await import("./bench.mjs");
  const {computer,leases}=await bench(t,{agents:true});
  const studio=await computer("Studio"),lab=await computer("Lab");
  studio.agents.seed("ses_lead",{directory:studio.home,title:"Foreman"});
  const record=await studio.start().ready(), ask=studio.connect(record);
  const setup=await ask("GET","kuvo/setup");
  const invite=await ask("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Studio never claimed its lease.");
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  lab.agents.seed("ses_child",{directory:lab.home,title:"Child",metadata:{kuvo:{startedBy:"ses_lead",line:["ses_lead"],depth:1}}});
  write(path.join(lab.home,"run","work","homes.json"),JSON.stringify({ses_lead:{key:setup.json.you.key,at:Date.now()}}));
  const there=lab.connect(await lab.start().ready());
  const key=(await there("GET","kuvo/setup")).json.you.key;
  for(const [number,target] of [[1,"ses_child"],[2,"Child"]]){
    await t.test("answer remotely by "+target,async()=>{
      const prompt="Ask remotely "+number;
      lab.agents.script(prompt,[asksWhich("q"+number, "Which color?", ["Red", "Blue"])]);
      const sent=await there("POST","kuvo/agents/api/session/ses_child/prompt",{id:"msg_remoteask"+number,text:prompt},{"x-kuvo-from":"app"});
      assert.equal(sent.status,200,sent.text);
      const pending=await until(async()=>(await there("GET","kuvo/sessions/ses_child/asks")).json?.asks?.[0],"Child never asked.");
      await until(async()=>{const answer=await ask("POST","kuvo/agent-tools",{name:"list_sessions",session:"ses_lead",arguments:{}});return answer.json?.text?.includes("ses_child");},"The remote child was never listed.",60000);
      const args={session:target,ask:pending.id,answer:"Blue",reason:"Chosen"};
      await studio.agents.holdTurn("ses_lead",{name:"answer_ask",args});
      const answer=await ask("POST","kuvo/agent-tools",{name:"answer_ask",session:"ses_lead",arguments:args});
      assert.equal(answer.status,200,answer.text);assert.equal(answer.json.isError,false,answer.text);
      await studio.agents.finishTurn("ses_lead");
      await until(async()=>!(await there("GET","kuvo/sessions/ses_child/asks")).json?.asks?.length,"The remote child still waits.");
      const steps=(await studio.agents.rows(record,"ses_lead")).flatMap(row=>row.content??[]).filter(step=>step.name==="kuvo_answer_ask");
      assert.deepEqual(steps.at(-1).answeredSession,{session:"ses_child",title:"Child",computer:{id:key,name:"Lab"}});
    });
  }
});

test("a starting bot's remote answer clears only its question from the bell on both computers", { timeout: 120000 }, async t => {
  const { bench } = await import("./bench.mjs");
  const { computer, leases } = await bench(t, { agents: true });
  // The scenario seeds one update notice below. Keep background version
  // discovery away from the public registry, or new releases add one
  // notice per computer and make the exact bell count depend on today's npm.
  const offlineRegistry = () => ({ KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" });
  const studio = await computer("Studio", undefined, offlineRegistry), lab = await computer("Lab", undefined, offlineRegistry);
  const bot = path.join(studio.home, "bots", "bot_foreman");
  const directory = path.join(bot, "workspace");
  fs.mkdirSync(directory, { recursive: true });
  studio.agents.seed("ses_lead", { directory, title: "Foreman" });
  write(path.join(bot, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_foreman", name: "Foreman", model: { providerID: "antigravity", id: "acp-test" }, created: "2026-10-22T08:00:00Z" }));
  for (const [file, value] of [["directory", directory], ["session", "ses_lead"], ["via", "bridge"], ["MEMORY.md", ""]]) write(path.join(bot, file), value);
  const record = await studio.start().ready(), ask = studio.connect(record);
  const setup = await ask("GET", "kuvo/setup");
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio never claimed its lease.");
  const joined = await lab.join(invite.json.code); assert.equal(joined.code, 0, joined.log);
  for (const id of ["ses_child", "ses_other"]) {
    lab.agents.seed(id, { directory: lab.home, title: id, metadata: { kuvo: {
      startedBy: "ses_lead", by: { bot: "bot_foreman", name: "Foreman" }, line: ["ses_lead"], depth: 1,
    } } });
  }
  write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: setup.json.you.key, at: Date.now() } }));
  // An unrelated retained update must survive the answer.
  write(path.join(lab.home, "agents", "update-notices.json"), JSON.stringify({
    versions: { codex: "1.0.0" },
    notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex", kind: "available",
      version: "2.0.0", from: "1.0.0", at: Date.now(), provider: "codex-cli", updates: true }],
  }));
  const labResident = lab.start(), labRecord = await labResident.ready(), there = lab.connect(labRecord);
  const streams = await Promise.all([record, labRecord].map(r => openLine(r, "", "kuvo/setup/notices/events", headers, 60000)));
  for (const stream of streams) t.after(() => stream.close());
  const frames = streams.map(stream => stream.frames());
  const next = async (frame, predicate) => {
    for (;;) {
      const change = await frame.next();
      assert.equal(change.done, false, "Notice line ended before the expected state.");
      if (predicate(change.value)) return change.value;
    }
  };
  const requests = [];
  for (const [id, question] of [["ses_child", "Which color?"], ["ses_other", "Which shape?"]]) {
    const prompt = "Ask " + id;
    lab.agents.script(prompt, [asksWhich("q", question, ["Red", "Blue"])]);
    const sent = await there("POST", `kuvo/agents/api/session/${id}/prompt`, { id: "msg_" + id, text: prompt }, headers);
    assert.equal(sent.status, 200, sent.text);
    requests.push(await until(async () => (await there("GET", `kuvo/sessions/${id}/asks`)).json?.asks?.[0], id + " never asked."));
  }
  const [first, second] = requests;
  const has = (frame, id) => frame.notices.some(row => row.notice.data?.request === id);
  const update = frame => frame.notices.some(row => row.notice.data?.notice === "codex-available-2.0.0");
  const before = await Promise.all(frames.map(frame => next(frame, data => has(data, first.id) && has(data, second.id) && update(data))));
  const rowId = before[0].notices.find(row => row.notice.data?.request === first.id).id;
  const marked = await ask("POST", "kuvo/setup/notices/seen", { ids: [rowId] }, headers);
  assert.equal(marked.status, 200, marked.text);
  const seen = await Promise.all(frames.map(frame => next(frame, data => data.notices.some(row => row.id === rowId && row.notice.data?.seen === "1"))));
  await until(async () => (await ask("POST", "kuvo/agent-tools", { name: "list_sessions", session: "ses_lead", arguments: {} })).json?.text?.includes("ses_child"), "The remote child was never listed.", 60000);
  const args = { session: "ses_child", ask: first.id, answer: "Blue", reason: "Chosen" };
  await studio.agents.holdTurn("ses_lead", { name: "answer_ask", args });
  const answered = await ask("POST", "kuvo/agent-tools", { name: "answer_ask", session: "ses_lead", arguments: args });
  assert.equal(answered.status, 200, answered.text);
  assert.equal(answered.json.isError, false, answered.text);
  await studio.agents.finishTurn("ses_lead");
  await until(async () => !(await there("GET", "kuvo/sessions/ses_child/asks")).json?.asks?.length, "Child still waits.");
  // Check the owner's current feed first; the old code retains this question even after reply.
  await until(async () => !has((await there("GET", "kuvo/notices", undefined, headers)).json, first.id),
    "The answered question remained in its owner's bell.", 5000, 100);
  const after = await Promise.all(frames.map(frame => next(frame, data => !has(data, first.id) && has(data, second.id) && update(data))));
  const count = frame => frame.notices.filter(row => row.notice.data?.bell !== "0").length;
  for (const frame of [...before, ...seen, ...after]) {
    assert.equal(frame.bellCount, count(frame), JSON.stringify(frame));
    assert.equal(frame.unseenCount, frame.notices.filter(row => row.notice.data?.bell !== "0" && row.notice.data?.seen !== "1").length);
  }
  for (const frame of seen) {
    assert.equal(frame.bellCount, 3, JSON.stringify(frame));
    assert.equal(frame.unseenCount, 2);
  }
  for (const frame of after) assert.equal(frame.bellCount, 2); // the other question and update

  // Answer the second question as the user, rather than the lead. Same lifetime, same feed.
  const form = (await there("GET", "kuvo/agents/api/session/ses_other/form", undefined, headers)).json.data[0];
  const reply = await there("POST", `kuvo/agents/api/session/ses_other/form/${encodeURIComponent(form.id)}/reply`, { answer: { [form.fields[0].key]: form.fields[0].options[0].value } }, headers);
  assert.equal(reply.status, 200, reply.text);
  const ended = await Promise.all(frames.map(frame => next(frame, data => !has(data, second.id) && update(data))));
  for (const frame of ended) assert.equal(frame.bellCount, count(frame));
  for (const stream of streams) stream.close();
  // The old question's history is still on disk; restarting the owner cannot revive it.
  await labResident.stop();
  const restarted = lab.connect(await lab.start().ready());
  const history = (await restarted("GET", "kuvo/notices", undefined, headers)).json;
  assert.ok(!has(history, first.id) && !has(history, second.id));
  assert.ok(update(history));
});

test("an answer step resolves a session name", { timeout: 90000 }, async t => {
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const lab=await computer("Lab");
  lab.agents.seed("ses_lead",{directory:lab.home,title:"Foreman"});
  lab.agents.seed("ses_child",{directory:lab.home,title:"Child",metadata:{kuvo:{startedBy:"ses_lead",line:["ses_lead"],depth:1}}});
  const record=await lab.start().ready(),ask=lab.connect(record);
  const key=(await ask("GET","kuvo/setup")).json.you.key;
  lab.agents.script("Ask by name",[asksWhich("q1", "Which color?", ["Red", "Blue"])]);
  const sent=await ask("POST","kuvo/agents/api/session/ses_child/prompt",{id:"msg_namedask",text:"Ask by name"},{"x-kuvo-from":"app"});
  assert.equal(sent.status,200,sent.text);
  const pending=await until(async()=>(await ask("GET","kuvo/sessions/ses_child/asks")).json?.asks?.[0],"Child never asked.");
  const args={session:"Child",ask:pending.id,answer:"Blue",reason:"Chosen"};
  await lab.agents.holdTurn("ses_lead",{name:"answer_ask",args});
  const call={name:"answer_ask",session:"ses_lead",arguments:args,operation:"named-answer"};
  const answer=await ask("POST","kuvo/agent-tools",call);
  assert.equal(answer.status,200,answer.text);assert.equal(answer.json.isError,false,answer.text);
  await lab.agents.finishTurn("ses_lead");
  const rows=()=>lab.agents.rows(record,"ses_lead");
  const steps=async()=>(await rows()).flatMap(row=>row.content??[]).filter(step=>step.name==="kuvo_answer_ask");
  assert.deepEqual((await steps()).at(-1).answeredSession,{session:"ses_child",title:"Child",computer:{id:key,name:"Lab"}});
  // A retry belongs to the original step, not an identical call now running.
  await lab.agents.holdTurn("ses_lead",{name:"answer_ask",args});
  assert.deepEqual((await ask("POST","kuvo/agent-tools",call)).json,answer.json);
  assert.equal((await steps()).at(-1).answeredSession,undefined);
  await lab.agents.finishTurn("ses_lead");
});

test("a late answer step recovers its exact identity without guessing the title", { timeout: 90000 }, async t => {
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const lab=await computer("Lab");
  lab.agents.seed("ses_lead",{directory:lab.home,title:"Foreman"});
  lab.agents.seed("ses_child",{directory:lab.home,title:"Child",metadata:{kuvo:{startedBy:"ses_lead",line:["ses_lead"],depth:1}}});
  const record=await lab.start().ready(),ask=lab.connect(record);
  const key=(await ask("GET","kuvo/setup")).json.you.key;
  lab.agents.script("Ask for delayed tool",[asksWhich("q1", "Which color?", ["Red", "Blue"])]);
  const sent=await ask("POST","kuvo/agents/api/session/ses_child/prompt",{id:"msg_delayedask",text:"Ask for delayed tool"},{"x-kuvo-from":"app"});
  assert.equal(sent.status,200,sent.text);
  const pending=await until(async()=>(await ask("GET","kuvo/sessions/ses_child/asks")).json?.asks?.[0],"Child never asked.");
  const args={session:"ses_child",ask:pending.id,answer:"Blue",reason:"Chosen"};
  const answer=await ask("POST","kuvo/agent-tools",{name:"answer_ask",session:"ses_lead",arguments:args});
  assert.equal(answer.status,200,answer.text);assert.equal(answer.json.isError,false,answer.text);
  // Some native transcripts show the tool only after the result is returned.
  lab.agents.script("Record delayed answer step",[
    {update:{sessionUpdate:"tool_call",toolCallId:"late",kind:"other",title:"mcp__kuvo__answer_ask",status:"in_progress",rawInput:args}},
    {update:{sessionUpdate:"tool_call_update",toolCallId:"late",status:"completed",content:[{type:"content",content:{type:"text",text:answer.json.text}}]}},
  ]);
  const projected=await ask("POST","kuvo/agents/api/session/ses_lead/prompt",{id:"msg_projectlate",text:"Record delayed answer step"},{"x-kuvo-from":"app"});
  assert.equal(projected.status,200,projected.text);
  const step=await until(async()=>(await lab.agents.rows(record,"ses_lead")).flatMap(row=>row.content??[]).find(step=>step.name==="kuvo_answer_ask"&&step.state.status==="completed"),"The late tool step did not appear.");
  assert.deepEqual(step.answeredSession,{session:"ses_child",title:"Child",computer:{id:key,name:"Lab"}});
});

// Run past the resident's automatic queue releases. The durable line supplies the
// receipt IDs even when two finished sessions were folded into a single report.
function idleLead(verdict, window = 45000) {
  const h = botHarness({ KUVO_TEST_ROUTINE_GATHER_MS: String(window) }, verdict);
  const now = () => Math.floor(Date.now() / 1000);
  h.schedule = (seconds = 0) => {
    const wake = (now() + seconds) + (seconds ? "-Later1" : "-Sched1");
    setWakes(h.claude.home, h.bot.id, { wakes: { [wake]: wake } });
    return wake;
  };
  h.watch = (id, check) => {
    // The prior check saw a change. This round confirms it.
    setWakes(h.claude.home, h.bot.id, { watches: { [id]: { check, note: id, next: now() - 1, reading: { last: "2/before", seen: now() - 125 } } } });
  };
  h.editAndWatch = async () => {
    const file = path.join(h.claude.home, "result.txt"), check = `cat '${file}'`;
    write(file, "edited\n");
    h.claude.script("Edit", [
      ...streams("$UUID", [{ type: "tool_use", id: "write", name: "Write", input: { file_path: file, content: "edited\n" } }]),
      toolResult("write", "written"),
      ...streams("$UUID", [{ type: "tool_use", id: "check", name: "Bash", input: { command: check } }]),
      toolResult("check", "edited", { structured: { stdout: "edited", stderr: "", interrupted: false } }),
      say("Done"), result(["$UUID"]),
    ]);
    await h.claude.prompt(h.bot.session, "Edit");
    await h.turns(2);
    h.watch("Self01", check);
  };
  h.pending = () => savedLine(h.claude.home, h.bot.session);
  h.waiting = (ready, turns = 1) => until(async () => {
    const line = h.pending();
    const users = h.claude.kept(h.bot.session).filter(row => row.type === "user");
    assert.equal(users.length, turns, `Premature turn: ${JSON.stringify(users.map(row => [row.id, row.text?.slice(0, 300), row.metadata?.kuvo]))}`);
    assert.ok(line.every(item => !item.sendNow), "Automatic queue release forced Send Now");
    return ready(line) && line;
  }, () => JSON.stringify(h.pending()), 35000, 150);
  h.ended = count => until(() => {
    const rows = h.claude.kept(h.bot.session);
    return rows.filter(row => row.type === "idle").length >= count && rows;
  }, () => `Turn ${count} never ended: ${JSON.stringify(h.claude.kept(h.bot.session).slice(-4))}\n${h.claude.log()}`, 65000, 100);
  h.turns = async count => (await h.ended(count)).filter(row => row.type === "user");
  return h;
}

describe("idle lead gathering across a restart", () => {
  const h = idleLead("WAKE");
  test("three watches and a schedule survive a crash in one turn", { timeout: 120000 }, async () => {
    for (const n of [1, 2, 3]) h.watch("Watch" + n, "echo " + n);
    h.schedule();
    const line = await h.waiting(items => items.filter(i => i.metadata.kuvo.wake).length === 4);
    const ids = line.map(i => i.id).sort();
    await h.claude.crash();
    // On restart the resident arms a monotonic timer for the time left on the first wake.
    // The wall clock can move back before the turn is written. Time the request for the
    // verdict that lets this batch start, on the same monotonic clock in both processes.
    const first = Math.min(...line.map(i => i.metadata.kuvo.routineAt));
    const due = process.hrtime.bigint() + BigInt(first - Date.now()) * 1_000_000n;
    h.listener = await h.claude.start();
    await h.ended(2);
    const check = h.claude.heard().find(m => m.atNs && line.every(i => m.prompt.includes(i.text)));
    assert.ok(check, "The four wakes never reached the routine check together");
    assert.ok(BigInt(check.atNs) >= due, "The batch started before the first wake was due");
    await h.claude.stop();
    h.listener = await h.claude.start();
    await h.claude.prompt(h.bot.session, "Continue", { id: "msg_continueLead" });
    const turns = await h.turns(3);
    assert.equal(turns.length, 3);
    assert.equal(turns[2].id, "msg_continueLead");
    const batch = turns[1];
    assert.ok(Number.isSafeInteger(batch.time.created) && batch.time.created > 0);
    assert.equal(batch.metadata.kuvo.routineApproved, true);
    assert.deepEqual([batch.id, ...batch.metadata.kuvo.routineAliases].sort(), ids);
    assert.deepEqual(h.pending(), []);
  });
});

// A finished session's row is in the bot's chat as soon as it's sent, so its turn starts then: a
// wake-up gathering there (its time still 45 s off) shows that no window was waited out.
describe("idle lead session reports", () => {
  const h = idleLead("WAKE");
  // (Longer than the window, so a report that waits for it fails on its time, not on this.)
  const reports = (turns, session) => turns.filter(row => row.text?.includes(`(address ${session})`));
  test("a finished session starts the idle bot's turn at once, with the news that was gathering", { timeout: 120000 }, async () => {
    h.schedule();
    const [wake] = await h.waiting(line => line.length === 1);
    const worker = await h.start("Build", [say("Built."), result(["$UUID"])]);
    const turns = await h.turns(2);
    assert.ok(turns[1].time.created < wake.metadata.kuvo.routineAt, "The report waited out the gathering window");
    assert.deepEqual(turns[1].metadata.kuvo.note?.sessions, [worker]);
    assert.deepEqual(turns[1].metadata.kuvo.routineAliases, [wake.id]);
    assert.equal(reports(turns, worker).length, 1);
    assert.deepEqual(h.pending(), []);
  });

  test("one that finishes during the bot's turn is read right after it, once, across a crash", { timeout: 120000 }, async () => {
    h.claude.script("Stay busy", [say("Busy."), { until: "lead-free" }, say("Free."), result(["$UUID"])]);
    await h.claude.prompt(h.bot.session, "Stay busy");
    const worker = await h.start("Check", [say("Checked."), result(["$UUID"])]);
    await until(() => h.pending().some(i => i.metadata?.kuvo?.note?.sessions?.includes(worker)), "The report never waited for the turn", 30000);
    // A wake-up that joins while the bot works still has its window ahead of it as the turn ends.
    h.schedule();
    const wake = await until(() => h.pending().find(i => i.metadata?.kuvo?.wake), "The wake-up never waited", 30000);
    h.claude.go("lead-free");
    const turns = await h.turns(4);
    assert.equal(reports(turns, worker).length, 1);
    assert.equal(reports(turns.slice(3), worker).length, 1);
    assert.ok(turns[3].time.created < wake.metadata.kuvo.routineAt, "The report waited out the gathering window");
    await h.claude.crash();
    h.listener = await h.claude.start();
    await h.claude.prompt(h.bot.session, "Continue", { id: "msg_afterReport" });
    const after = await h.turns(5);
    assert.equal(after[4].id, "msg_afterReport");
    assert.equal(reports(after, worker).length, 1);
    assert.deepEqual(h.pending(), []);
  });
});

describe("idle lead priorities", () => {
  const h = idleLead("WAKE");
  test("a queued user message, failure, question, Wake Up Now and Send Now bypass gathering", async () => {
    h.schedule();
    const [wake] = await h.waiting(line => line.length === 1);
    const session = h.bot.session;
    await h.claude.prompt(session, "Continue", { id: "msg_userLead", delivery: "queue" });
    assert.equal((await h.turns(2))[1].id, "msg_userLead");
    const failed = await h.start("Fail", [say("Starting"), result(["$UUID"], "error_during_execution", { errors: ["failed"] })]);
    assert.deepEqual((await h.turns(3))[2].metadata.kuvo.note?.sessions, [failed]);
    const questions = [{ question: "Which one?", header: "Pick", options: [{ label: "A" }, { label: "B" }] }];
    // Ask only for questions here. The bot leaves this one unanswered, so
    // both its first delivery and the reminder must get ahead of the schedule.
    const asking = await h.start("Ask", [canUse("pick", "AskUserQuestion", { questions }, "toolu_pick"), { reply: "pick" }, result(["$UUID"])], { wake: "asks" });
    const [question, reminder] = (await h.turns(5)).slice(3);
    assert.deepEqual(question.metadata.kuvo.note?.sessions, [asking]);
    assert.match(question.text, /Which one\?/);
    assert.equal(reminder.text, question.text);
    const now = await h.ask("POST", `kuvo/wakes/${session}/now`, { wake: h.schedule(3600) });
    assert.equal(now.status, 200, now.text);
    const manual = (await h.turns(6))[5];
    assert.ok(manual.metadata.kuvo.wake);
    assert.notEqual(manual.id, wake.id);
    assert.deepEqual(h.pending().map(i => i.id), [wake.id]);
    const sent = await h.ask("POST", `kuvo/sessions/${session}/queue/${wake.id}/now`);
    assert.equal(sent.status, 200, sent.text);
    assert.equal((await h.turns(7))[6].id, wake.id);
    assert.ok(Date.now() < wake.metadata.kuvo.routineAt);
  });
});

describe("idle lead self-edits", () => {
  const h = idleLead("DEFER", 15000);
  test("a known watch result and news deferred by the small pass ride the next prompt", async () => {
    await h.editAndWatch();
    h.schedule();
    await h.waiting(line => line.length === 2 && line.filter(i => i.metadata.kuvo.routineDeferred).length === 1, 2);
    const deferred = await h.waiting(line => line.length === 2 && line.every(i => i.metadata.kuvo.routineDeferred), 2);
    await h.claude.prompt(h.bot.session, "Continue", { id: "msg_afterEdit" });
    const turns = await h.turns(3);
    assert.equal(turns.length, 3);
    assert.equal(turns[2].id, "msg_afterEdit");
    assert.deepEqual(turns[2].metadata.kuvo.routineAliases.sort(), deferred.map(i => i.id).sort());
  });
});

describe("idle lead deferral deadline", () => {
  const h = idleLead("DEFER", 3000);
  test("a deferred schedule survives a crash and runs once without another prompt", async () => {
    h.schedule();
    const [wake] = await h.waiting(line => line[0]?.metadata.kuvo.routineDeferred);
    await h.claude.crash();
    h.listener = await h.claude.start();
    const turns = await h.turns(2);
    assert.deepEqual(turns.slice(1).map(row => row.id), [wake.id]);
    assert.ok(turns[1].time.created >= wake.metadata.kuvo.routineDeferredUntil);
    assert.deepEqual(h.pending(), []);
  });
});

describe("idle lead routine resume", () => {
  const h = idleLead("WAKE", 12000);
  test("Resume releases a known watch and schedule together after Stop", async () => {
    await h.editAndWatch();
    h.schedule();
    const pending = await h.waiting(line => line.length === 2, 2);
    const watch = pending.find(i => i.metadata.kuvo.routineDeferred);
    const wake = pending.find(i => !i.metadata.kuvo.routineDeferred);
    const route = "kuvo/sessions/" + h.bot.session;
    const stopped = await h.ask("POST", route + "/stop", { items: [watch.id, wake.id] });
    assert.deepEqual(stopped.json.held, [watch.id, wake.id]);
    const resumed = await h.ask("POST", route + "/queue/resume", {});
    assert.equal(resumed.json.paused, false);
    const turns = await h.turns(3);
    assert.deepEqual(turns.slice(2).map(row => row.id), [wake.id]);
    assert.deepEqual(turns[2].metadata.kuvo.routineAliases, [watch.id]);
    assert.ok(turns[2].time.created >= wake.metadata.kuvo.routineAt);
    assert.deepEqual(h.pending(), []);
  });
});

describe("choosing among a session's open asks", () => {
  const h = botHarness();
  test("no id refuses two, then answers the one left", async () => {
    h.claude.script("[Session asks]…", [{ until: "both-answered" }, result(["$UUID"])]);
    const question = name => canUse(name, "AskUserQuestion", { questions: [
      { question: name + "?", header: name, options: [{ label: "Yes" }, { label: "No" }] },
    ] }, "toolu_" + name);
    const session = await h.start("Two decisions", [question("Publish"), question("Print"),
      { reply: "Publish" }, { reply: "Print" }, result(["$UUID"])]);
    const cards = async () => (await h.ask("GET", `kuvo/sessions/${session}/asks`)).json.asks;
    await until(async () => (await cards()).length === 2, "The two questions never appeared.", 15000);
    const args = { session, answer: "No", reason: "Draft" };
    const ambiguous = await h.tool("answer_ask", args);
    assert.ok(ambiguous.isError);
    assert.equal((await cards()).length, 2);
    const ids = [...ambiguous.text.matchAll(/\(ask (\w{3,8})\)/g)].map(match => match[1]);
    assert.equal(new Set(ids).size, 2, ambiguous.text);
    const listed = await h.tool("list_sessions", { search: session });
    for (const id of ids) assert.ok(listed.text.includes(`(ask ${id})`), listed.text);
    assert.equal((await h.tool("answer_ask", { ...args, ask: ids[0] })).isError, false);
    await until(async () => (await cards()).length === 1, "One should still be open.");
    assert.equal((await h.tool("answer_ask", args)).isError, false);
    h.claude.go("both-answered");
  });
});
