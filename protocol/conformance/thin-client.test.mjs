// A client with no rules of its own (thin-client.mjs) does every feature a user has through the
// box's routes alone (#741): the box decides, a client draws. Each test drives one feature as a user
// would, and checks that every word the client shows and every step it takes came from the box.
// What the client can't do without deciding something itself is a test.todo naming the Work Queue
// item that moves it to the box: that's logic still living in the app.
//
// Real: the box under test (KUVO_BOX_BIN) in a private home, its routes and its line. Stand-ins:
// Codex (codex.mjs, scripted per prompt), the relay and the npm registry. One computer; the cross-computer cases
// are in two-boxes and the app's two_computers.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { until, write } from "./adapter.mjs";
import { scriptedCodex } from "./codex.mjs";
import { registry } from "./stand-ins/npm-registry.mjs";
import { draw, thinClient } from "./thin-client.mjs";

/** Writes this test's place in the shared background file under its lock, clearing the lock after. */
async function saveBackground(home, place) {
  const work = path.join(home, "run", "work");
  const background = path.join(work, "background.json");
  fs.mkdirSync(work, { recursive: true });
  const lock = path.join(work, ".background.lock");
  await until(() => {
    try { fs.mkdirSync(lock); return true; }
    catch (error) { if (error.code !== "EEXIST") throw error; return false; }
  }, "the background writer lock", 3000, 20);
  try {
    const places = fs.existsSync(background) ? JSON.parse(fs.readFileSync(background, "utf8")) : {};
    places.fixture = place;
    write(`${background}.stage`, JSON.stringify(places));
    fs.renameSync(`${background}.stage`, background);
  } finally {
    fs.rmSync(lock, { recursive: true, force: true });
  }
}

const item = (method, value) => [method, { item: value }];
const words = (id, text) => item("item/completed", { type: "agentMessage", id, text });
const botWords = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
/** Whether the conversation, as drawn, shows these words: yours, or one of the agent's blocks. */
const says = (open, text) => draw.conversation(open).some(row => Array.isArray(row.words) ? row.words.includes(text) : row.words === text);

/**
 * What the user picks for a row it can use (as drawn: `can`, and an action's words to confirm),
 * from what the row itself offers: another of its choices, the switch turned over, words where it
 * takes words, its list's Add filled in as its form suggests.
 */
function pickChange(row, folder) {
  const drawn = draw.settingsRow(row);
  const fill = form => Object.fromEntries(form.fields.flatMap(field =>
    ["text", "lines"].includes(field.kind) ? [[field.id, field.placeholder || field.title]]
      : field.kind === "secret" ? [[field.id, "Made up for this list"]]
      : field.kind === "choice" ? [[field.id, field.value ?? field.choices[0].id]] : []));
  // (An action that asks first: the user reads the box's words for it, and goes on.)
  const usable = at => drawn.actions[at]?.can && (!drawn.actions[at].confirm || Object.values(drawn.actions[at].confirm).every(Boolean));
  // (A list's Add goes by its own state; a control by its row's.)
  if (row.kind === "list") return row.add?.form && usable(drawn.actions.length - 1) && { action: row.add, values: fill(row.add.form) };
  switch (drawn.can && row.kind) {
    case "choice": return { value: row.choices.find(choice => choice.id !== row.value).id };
    case "switch": return { value: !row.value };
    case "text": return { value: row.id.startsWith("compaction-") ? "550" : `${row.value}thin` };
    case "folder": return { value: folder };
  }
}

describe("a client with no rules of its own", () => {
  let codex, client, folder, line, npm, reset;
  // What the client follows on the line, as the app does: the lists, and the agents' feed.
  const topics = {
    sessions: "kuvo/setup/sessions/list/events",
    waiting: "kuvo/setup/waiting/counts/events",
    runsOn: "kuvo/setup/runs-on/events",
    bell: "kuvo/setup/notices/events",
    // (The bell as a device that shows what needs you nowhere follows it, by its own setting.)
    bellNoAsks: "kuvo/setup/notices/events?hide=needsYou",
    agents: "kuvo/agents/api/event",
  };
  const seen = name => line.state[name];

  before(async () => {
    codex = await scriptedCodex({});
    // The bell needs one available update, independent of the public registry.
    npm = await registry("2.0.0");
    codex.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    folder = path.join(codex.root, "work");
    write(path.join(folder, "notes.txt"), "Notes.\n");
    write(path.join(codex.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: folder }] }));
    write(path.join(codex.home, "bin", "bot-words.json"), fs.readFileSync(botWords));
    write(path.join(codex.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    reset = Math.floor(Date.now() / 1000) + 3 * 86400;
    write(path.join(codex.root, ".codex", "codex-limits.json"), JSON.stringify({
      rateLimits: { primary: { usedPercent: 40, windowDurationMins: 300, resetsAt: reset - 2 * 86400 },
        secondary: { usedPercent: 85, windowDurationMins: 10080, resetsAt: reset } },
    }));
    client = thinClient(await codex.start());
    line = await client.follow(topics);
    // (This computer can start work once Runs On says so: its catalog read.)
    await until(() => seen("runsOn")?.computers?.some(each => each.here && !each.pending),
      () => `Runs On never had this computer ready: ${JSON.stringify(seen("runsOn"))}`, 45000);
  });
  after(async () => {
    await line?.close();
    await codex?.close();
    await npm?.close();
  });

  /** Starts a conversation in the project, as Runs On and the project list offer it. */
  const start = async (fields = {}) => {
    const here = seen("runsOn").computers.find(each => each.here);
    const started = await client.start({ computer: here.id, folder, ...fields });
    assert.equal(started.status, 200, started.text);
    return started.json.session;
  };
  /**
   * The conversation as the box opens it, read again each time the agents' feed says something,
   * until it shows what the user waits for.
   */
  const opened = async (session, wanted, what) => {
    const deadline = Date.now() + 30000;
    for (;;) {
      // (Listening before the read, so nothing said meanwhile is missed.)
      const told = line.next("agents");
      const open = await client.open(session);
      if (open.status === 200 && wanted(open.json)) return open.json;
      let late;
      const timer = new Promise(resolve => { late = setTimeout(resolve, Math.max(0, deadline - Date.now()), "late"); });
      const woke = await Promise.race([told, timer]).finally(() => clearTimeout(late));
      if (woke === "late") throw new Error(`The conversation never showed ${what}: ${open.text}`);
    }
  };
  const turnEnded = (session, outcome = "succeeded") =>
    opened(session, open => open.running === false && open.data[0]?.type === "idle" && open.data[0].outcome === outcome,
      `its turn ending (${outcome})`);
  const send = async (session, id, text, delivery) => {
    const sent = await client.send(session, { id, words: text, ...(delivery ? { delivery } : {}) });
    assert.equal(sent.status, 200, sent.text);
    return sent.json;
  };
  const queued = (session, wanted, what) => until(async () => {
    const queue = await client.queue(session);
    return queue.status === 200 && wanted(queue.json) && queue.json;
  }, `The queue never showed ${what}.`, 30000, 50);

  test("lists the projects, starts a conversation there, sends a message and follows its turn to the end", { timeout: 90000 }, async () => {
    const projects = await client.projects();
    assert.equal(projects.status, 200, projects.text);
    assert.deepEqual(projects.json.projects.map(each => each.directory), [folder]);
    codex.script("Hello there", [words("w1", "Hello from Codex.")]);
    const session = await start({ title: "First" });
    // With a comment on a line: the agent reads it as a block, and you see your words.
    const sent = await client.send(session, { id: "msg_thinFirst", words: "Hello there",
      comments: [{ file: "notes.txt", line: 1, side: "new", snippet: "Notes.", text: "Look here" }] });
    assert.equal(sent.status, 200, sent.text);
    const open = await turnEnded(session);
    assert.match(open.data.find(row => row.type === "user").text, /<review-comments>/);
    // Drawn from the page in the box's order, newest first: the turn's end, the agent's words, yours.
    const shown = draw.conversation(open);
    assert.deepEqual(shown.map(row => [row.type, row.words ?? row.outcome]),
      [["idle", "succeeded"], ["assistant", ["Hello from Codex."]], ["user", "Hello there"]]);
    // The sidebar lists it under its project, as the box files it.
    await until(() => seen("sessions")?.projects?.[folder]?.shown?.includes(session),
      () => `The sidebar never listed it: ${JSON.stringify(seen("sessions")?.projects)}`);
    assert.equal(seen("sessions").sessions[session].kind, "project");
  });

  test("offers Steer, Send Now or Send on each waiting message as the box says, and its refusals in the box's words", { timeout: 90000 }, async () => {
    const session = await start();
    const before = codex.heard().length;
    codex.script("Hold on", [
      { names: true }, words("h1", "Working on it."),
      { untilTold: true }, { reads: true }, { untilTold: true }]);
    await send(session, "msg_thinHold", "Hold on");
    const { running } = await opened(session, open => open.running === true, "its turn running");
    await send(session, "msg_thinQueued", "After this one", "queue");
    const waiting = await queued(session, queue => queue.items?.some(each => each.id === "msg_thinQueued"), "the queued message");
    // Drawn over the composer, with what the box offers on it while the turn runs.
    const [row] = draw.queue(waiting, running).items;
    assert.deepEqual([row.words, row.shownIn], ["After this one", "composer"]);
    assert.ok(row.offered.go.title.length > 0 && row.offered.menu.every(action => action.title.length > 0), JSON.stringify(row.offered));
    const edit = row.offered.menu.find(action => action.id === "edit");
    // Its main action, as the box offers it (Steer): the box takes it into the running turn, and
    // it leaves the queue.
    const steered = await client.queueAction(session, row.offered.go, row.id);
    assert.equal(steered.status, 200, steered.text);
    await queued(session, queue => !queue.items?.some(each => each.id === "msg_thinQueued"), "the steered message gone");
    await until(() => codex.sent("turn/steer").some(each => JSON.stringify(each).includes("After this one")),
      "Codex never heard the steered message.");
    // Send Now, from its menu: one more waits, and goes now.
    await send(session, "msg_thinNow", "Do this now", "queue");
    const more = await queued(session, queue => queue.items?.some(each => each.id === "msg_thinNow"), "the second queued message");
    const next = draw.queue(more, running).items.find(each => each.id === "msg_thinNow");
    const now = await client.queueAction(session, next.offered.menu.find(action => action.id === "now"), next.id);
    assert.equal(now.status, 200, now.text);
    await queued(session, queue => queue.items && !queue.items.some(each => each.id === "msg_thinNow"), "the message sent now gone");
    const open = await turnEnded(session);
    const turns = codex.heard().slice(before).map(row => row.message).filter(call => call?.method?.startsWith("turn/"));
    assert.deepEqual(turns.map(call => call.method), ["turn/start", "turn/steer", "turn/interrupt", "turn/start"]);
    assert.match(JSON.stringify(turns[1].params.input), /After this one/);
    assert.deepEqual(turns.filter(call => JSON.stringify(call.params).includes("Do this now")), [turns[3]]);
    assert.deepEqual(open.data.filter(row => row.type === "idle").map(row => row.outcome), ["succeeded", "interrupted"]);
    assert.deepEqual(open.data.filter(row => row.type === "user").map(row => row.id), ["msg_thinNow", "msg_thinQueued", "msg_thinHold"]);
    assert.ok(says(open, "Do this now"));
    // Edit, as it was offered, once it's gone to the agent: the box says no, in its words.
    const late = await client.queueAction(session, edit, "msg_thinQueued");
    assert.equal(late.status, 404, late.text);
    assert.ok(draw.refusal(late)?.length > 0, late.text);
  });

  test("offers what's done with a message on its way before its box lists it, as the box says", { timeout: 90000 }, async () => {
    // Read before anything is sent, as a client reads it first: nothing is asked as a message goes.
    const info = await client.info();
    assert.equal(info.status, 200, info.text);
    const session = await start();
    codex.script("Hold for the offer", [
      { names: true }, words("o1", "Working on it."), { untilTold: true }, { reads: true },
      { until: "thin-offer-go" }, words("o2", "Finished.")]);
    await send(session, "msg_thinOfferHold", "Hold for the offer");
    const { running } = await opened(session, open => open.running === true, "its turn running");
    const sending = draw.sending(info.json, running);
    await send(session, "msg_thinOffered", "As first written", "queue");
    const waiting = await queued(session, queue => queue.items?.some(each => each.id === "msg_thinOffered"), "the queued message");
    // Its row comes once, where it was drawn, and offers what was offered on its way.
    const rows = draw.queue(waiting, running).items;
    assert.deepEqual(rows.map(row => row.id), ["msg_thinOffered"]);
    assert.deepEqual({ shownIn: rows[0].shownIn, offered: rows[0].offered }, sending);
    // Edit, as offered on its way: opened, and its message is held while the edit is open.
    const edit = await client.queueAction(session, sending.offered.menu.find(action => action.id === "edit"), "msg_thinOffered");
    assert.equal(edit.status, 200, edit.text);
    // Saving the change puts it in its place, and it goes once, as changed.
    const saved = await client.saveEdit(session, edit.json, "As changed");
    assert.equal(saved.status, 200, saved.text);
    const steered = await client.queueAction(session, sending.offered.go, "msg_thinOffered");
    assert.equal(steered.status, 200, steered.text);
    await queued(session, queue => !queue.items?.some(each => each.id === "msg_thinOffered"), "the steered message gone");
    // A change saved from the revision it opened at, once the agent has it, says what to do with it.
    const late = await client.saveEdit(session, edit.json, "As changed again");
    assert.equal(late.status, 404, late.text);
    assert.ok(draw.unsaved(late)?.length > draw.refusal(late).length, late.text);
    codex.go("thin-offer-go");
    await turnEnded(session);
    assert.equal(codex.sent("turn/steer").filter(each => JSON.stringify(each).includes("As changed")).length, 1);
    // What's said of an answer the box never heard, for when it can't be asked.
    assert.ok(draw.unanswered(info.json)?.length > 0, info.text);
  });

  test("stops a turn: the turn ends stopped, and the queue is held as the box says", { timeout: 90000 }, async () => {
    const session = await start();
    codex.script("Keep going", [item("item/started", { type: "commandExecution", id: "c1", command: "sleep 100" }), "stop"]);
    await send(session, "msg_thinLong", "Keep going");
    await opened(session, open => open.running === true, "its turn running");
    await send(session, "msg_thinAfterStop", "Then this", "queue");
    await queued(session, queue => queue.items?.some(each => each.id === "msg_thinAfterStop"), "the queued message");
    const stopped = await client.stop(session);
    assert.equal(stopped.status, 200, stopped.text);
    // The turn's end, in the box's words.
    const end = draw.conversation(await turnEnded(session, "interrupted"))[0];
    assert.deepEqual([end.line, end.tone], ["Stopped", "quiet"]);
    // Held, as the box says over the queue while nothing runs, with what it offers.
    const held = draw.queue(await queued(session, queue => queue.paused === true, "the queue held"), false);
    assert.equal(held.bar.line, "Queue paused");
    assert.deepEqual(held.items.map(each => each.id), ["msg_thinAfterStop"]);
    // Its Resume sends what was held.
    codex.script("Then this", [words("r1", "Resumed.")]);
    assert.equal((await client.queueAction(session, held.bar.go)).status, 200);
    await opened(session, open => says(open, "Resumed."), "the held message answered");
  });

  test("words a turn's end, a running turn and a group of tool steps from the box alone", { timeout: 90000 }, async () => {
    const session = await start();
    const ran = (id, command) => [
      item("item/started", { type: "commandExecution", id, command }),
      item("item/completed", { type: "commandExecution", id, command, status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
    ];
    codex.script("Look around", [...ran("g1", "ls"), ...ran("g2", "pwd"), words("g3", "Looked."), { until: "thin-words-go" }]);
    await send(session, "msg_thinWords", "Look around");
    // While it runs: its row's words, as the box says them.
    const running = await opened(session, open => open.running === true && says(open, "Looked."), "its turn running with its words");
    assert.ok(draw.working(running)?.length > 0, JSON.stringify(running.workingTitle));
    // The two commands it ran before its words: one group, counted by the box.
    const groups = draw.conversation(running).flatMap(row => row.groups ?? []);
    assert.deepEqual(groups.map(group => group.line), ["Ran 2 commands"]);
    codex.go("thin-words-go");
    // Its end: a finished turn, which the box says nothing of (a stopped one's words are below);
    // nothing runs, so no working row.
    const ended = await turnEnded(session);
    const end = draw.conversation(ended)[0];
    assert.deepEqual([end.type, end.line], ["idle", null]);
    assert.equal(draw.working(ended), undefined);
  });

  test("says what a running turn is doing, read or heard, in the box's words, and nothing once it ends", { timeout: 90000 }, async () => {
    const session = await start();
    codex.script("Check it", [
      item("item/started", { type: "commandExecution", id: "l1", command: "ls" }), { until: "thin-line-command" },
      item("item/completed", { type: "commandExecution", id: "l1", command: "ls", status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
      { until: "thin-line-end" }, words("l2", "Checked."),
    ]);
    const heard = [];
    const stop = line.listen("agents", event => {
      if (event?.type === "session.activity.updated" && event.data.sessionID === session) heard.push(event.data.activity);
    });
    try {
      await send(session, "msg_thinLine", "Check it");
      const running = await opened(session, open => open.activity?.phase === "running", "the command its turn runs");
      assert.equal(draw.working(running), "Looking through the files");
      const { step, elapsed, ...line } = running.activity.line;
      assert.ok(step && elapsed >= 0, JSON.stringify(running.activity));
      assert.deepEqual(line, { verb: "Looking", object: "through the files", running: true, look: "work", nods: 0, timed: "{}", from: 10000 });
      assert.equal(running.activity.mark, "look");
      assert.equal(running.activity.steps, 0);
      assert.ok(running.activity.elapsed >= 0);
      const told = await until(() => heard.find(each => each?.phase === "running"), "The command was never heard.");
      assert.deepEqual([told.title, told.mark], ["Looking through the files", "look"]);
      // Done: the same step's words in the past, one nod, and the step counted.
      codex.go("thin-line-command");
      const next = await until(() => heard.find(each => each?.steps === 1 && each.phase !== "running"), () => `Nothing followed it: ${JSON.stringify(heard)}`);
      assert.ok(next.order > told.order);
      assert.deepEqual([next.title, next.line.step, next.line.running, next.line.nods], ["Looked through the files", step, false, 1]);
      assert.ok(heard.every((each, at) => at === 0 || !each || !heard[at - 1] || each.order > heard[at - 1].order), JSON.stringify(heard));
    } finally {
      stop();
      codex.go("thin-line-command");
      codex.go("thin-line-end");
    }
    const ended = await turnEnded(session);
    assert.equal(ended.activity, undefined);
    assert.equal(draw.working(ended), undefined);
  });

  test("draws a group of tool steps cut by a page, and steps heard as they go, as the box groups and counts them", { timeout: 90000 }, async () => {
    const session = await start();
    // Each command is thought about first, so each is on a row of its own.
    const ran = id => [
      item("item/completed", { type: "reasoning", id: `${id}-why`, summary: [`Thinking about ${id}.`] }),
      item("item/started", { type: "commandExecution", id, command: `ls ${id}` }),
      item("item/completed", { type: "commandExecution", id, command: `ls ${id}`, status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
    ];
    codex.script("Look everywhere", [
      ...["p1", "p2", "p3", "p4"].flatMap(ran), { until: "thin-more-steps" },
      ...ran("p5"), { until: "thin-said" },
      words("p6", "Looked everywhere."), ...ran("p7"), ...ran("p8"), { until: "thin-looked" },
    ]);
    /** The newest page of two rows once its group is `line`, and every earlier one, as drawn: the rows with steps, oldest first. */
    const pages = async line => {
      let page = await (async () => {
        const deadline = Date.now() + 30000;
        for (;;) {
          const open = await client.open(session, 2);
          assert.equal(open.status, 200, open.text);
          if (draw.conversation(open.json)[0]?.groups?.at(-1)?.line === line) return open.json;
          assert.ok(Date.now() < deadline, `The newest page never said “${line}”: ${open.text}`);
          await new Promise(resolve => setTimeout(resolve, 50));
        }
      })();
      const read = [page];
      while (page.cursor.next) {
        const answer = await client.earlier(session, page, 2);
        assert.equal(answer.status, 200, answer.text);
        read.push(page = answer.json);
      }
      return read.flatMap(page => page.data.map((row, at) => ({ id: row.id, ...draw.conversation(page)[at] })))
        .filter(row => row.groups).reverse();
    };
    const groupsOf = rows => rows.flatMap(row => row.groups);
    const heard = [];
    const stop = line.listen("agents", event => {
      if (event?.type === "session.tool.success" && event.data.sessionID === session) heard.push(draw.liveStep(event));
    });
    try {
      await send(session, "msg_thinPages", "Look everywhere");
      // Four commands over more than one page: each page says the same group, counted whole.
      const four = await pages("Ran 4 commands");
      assert.equal(four.length, 4, JSON.stringify(four));
      const key = four[0].groups[0].key;
      assert.equal(key, four[0].id);
      for (const group of groupsOf(four)) {
        assert.deepEqual([group.key, group.line, group.partial], [key, "Ran 4 commands", undefined], JSON.stringify(four));
      }
      // One more, heard before any page with it is read: in that group already, and the page says the same.
      codex.go("thin-more-steps");
      const live = await until(() => heard.find(step => !four.some(row => row.id === step.row)), "The next command was never heard.");
      assert.deepEqual(live.groups?.map(group => [group.key, group.line]), [[key, "Ran 5 commands"]], JSON.stringify(live));
      const five = await pages("Ran 5 commands");
      assert.equal(new Set(five.map(row => row.id)).size, 5, JSON.stringify(five));
      assert.deepEqual([five.at(-1).id, five.at(-1).groups], [live.row, live.groups]);
      assert.ok(groupsOf(five).every(group => group.key === key && group.line === "Ran 5 commands"), JSON.stringify(five));
      // After its words, a group of its own; the one before them stays as it was.
      codex.go("thin-said");
      const both = groupsOf(await pages("Ran 2 commands"));
      assert.deepEqual([...new Set(both.map(group => group.line))], ["Ran 5 commands", "Ran 2 commands"], JSON.stringify(both));
      assert.equal(new Set(both.map(group => group.key)).size, 2, JSON.stringify(both));
      assert.equal(both[0].key, key);
    } finally {
      stop();
      codex.go("thin-more-steps");
      codex.go("thin-said");
      codex.go("thin-looked");
    }
    await turnEnded(session);
  });

  test("sees a permission ask on its card and answers it with Return, as the box marks its keys", { timeout: 90000 }, async () => {
    const session = await start({ approval: "askFirst" });
    codex.script("Run the tests", [
      item("item/started", { type: "commandExecution", id: "c1", command: "npm test" }),
      { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "npm test", reason: "It runs the tests." }] },
      item("item/completed", { type: "commandExecution", id: "c1", command: "npm test", status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
      words("p1", "Tests pass."),
    ]);
    await send(session, "msg_thinAsk", "Run the tests");
    let asked;
    const card = await until(async () => (asked = await client.asks(session)).json?.asks?.[0],
      () => `No ask was shown: ${asked?.status} ${asked?.text}`, 30000, 50);
    const shown = draw.ask(card);
    assert.equal(shown.kind, "permission");
    assert.ok(shown.title.length > 0 && shown.choices.every(choice => choice.title.length > 0), JSON.stringify(card));
    // While it asks, the sidebar's counts say a session waits on you; the bell lists the ask, but
    // not for a device that hides what needs you.
    await until(() => seen("waiting")?.sessions === 1, () => `The waiting count never said 1: ${JSON.stringify(seen("waiting"))}`);
    const asking = rows => rows?.some(row => row.session === session);
    await until(() => asking(seen("bell")?.bell) && seen("bellNoAsks")?.bell && !asking(seen("bellNoAsks").bell)
      && seen("bellNoAsks").bellCount === seen("bell").bellCount - 1,
      () => `The bells never differed by the ask: ${JSON.stringify([seen("bell")?.bell, seen("bellNoAsks")?.bell])}`);
    // Escape would tell it what to do instead; the user presses Return, and the client sends the
    // choice the box marks Return with, as the card has it.
    assert.equal(draw.keyChoice(card, "escape")?.title, "Something Else…", JSON.stringify(card.keys));
    const enter = draw.keyChoice(card, "return");
    assert.equal(enter?.answer, "once", JSON.stringify(card.keys));
    const answered = await client.answer(session, card.id, draw.answerOf(enter));
    assert.equal(answered.status, 200, answered.text);
    assert.deepEqual((await codex.answeredFor("c1")).result, { decision: "accept" });
    await turnEnded(session);
    await until(() => seen("waiting")?.sessions === 0, () => `The waiting count stayed: ${JSON.stringify(seen("waiting"))}`);
  });

  test("reads the sidebar's lists: what's at work, and what needs you", { timeout: 90000 }, async () => {
    const session = await start();
    codex.script("Busy work", [words("b1", "On it."), { until: "thin-busy-go" }, words("b2", "Done.")]);
    await send(session, "msg_thinBusy", "Busy work");
    // At work: the box's own list, and its count. (Once what the other features left has settled,
    // this one alone.)
    let atWork;
    const busy = await until(async () => {
      atWork = (await client.atWork()).json;
      return atWork?.sessions?.length === 1 && atWork.sessions[0].id === session && atWork;
    }, () => `The session never showed at work alone: ${JSON.stringify(atWork)}`, 30000, 50);
    assert.equal(busy.working, 1, JSON.stringify(busy));
    assert.equal(busy.computers.find(each => each.here).working, 1);
    codex.go("thin-busy-go");
    await turnEnded(session);
    // Once it's done: off the box's at-work list, and nothing needs you, by the box's counts.
    await until(async () => !(await client.atWork()).json.sessions.some(each => each.id === session), "It stayed at work.");
    const counts = await client.waitingCounts();
    assert.equal(counts.status, 200, counts.text);
    assert.deepEqual([counts.json.sessions, counts.json.dock], [0, 0]);
    // Unread: the box's own list of conversations with a turn you haven't seen.
    await until(() => seen("sessions")?.unreadSessions?.some(each => each.session === session),
      "The finished turn was never listed unread.");
  });

  test("lists the accounts, and reads the usage cards", { timeout: 90000 }, async () => {
    const catalog = await client.catalog();
    assert.equal(catalog.status, 200, catalog.text);
    const codexRow = catalog.json.agents.find(each => each.id === "codex-cli");
    assert.ok(codexRow, JSON.stringify(catalog.json.agents.map(each => each.id)));
    const shown = draw.account(codexRow);
    assert.ok(shown.lines.some(line => line.includes("you@example.test")), JSON.stringify(shown));
    assert.ok(shown.actions.every(action => action.length > 0));
    // Usage: Refresh, and once Codex has been read its card says what to show.
    const refreshed = await client.refreshLimits();
    assert.equal(refreshed.status, 200, refreshed.text);
    const limits = await until(async () => {
      const data = (await client.limits()).json?.data;
      return data?.rows?.find(each => each.service === "codex")?.card?.lines?.length && data;
    }, async () => `Codex's card never filled in: ${JSON.stringify((await client.limits()).json?.data?.rows)}`, 45000, 250);
    const drawn = draw.usageCard(limits.rows.find(each => each.service === "codex").card);
    assert.equal(drawn.title, "Codex · Pro · you@example.test");
    // Each reset in the box's words, in its time zone (UTC here): the day and time, within a week.
    const said = at => {
      const [, day, time] = /^(\w{3}), .* (\d\d:\d\d):\d\d GMT$/.exec(new Date(at * 1000).toUTCString());
      return `${day} ${time}`;
    };
    const [five, week] = [said(reset - 2 * 86400), said(reset)];
    assert.deepEqual(drawn.lines.map(each => [each.title, each.words]),
      [["5-hour", `60% left · resets ${five}`], ["Weekly", `15% left · resets ${week}`]]);
    // The badge counts down to the same reset that the line gives as a date.
    assert.equal(drawn.lines[1].resets, "2d 23h");
    // When to read them again: the box says when the first of its words changes.
    assert.ok(limits.wordsChangeAt > Date.now() - 60000, String(limits.wordsChangeAt));
  });

  test("lists the computers, and reads this computer's page and what's updated", { timeout: 60000 }, async () => {
    const computers = await client.computers();
    assert.equal(computers.status, 200, computers.text);
    const [here] = computers.json.computers;
    const row = draw.computer(here);
    assert.ok(row.name.length > 0 && row.title.length > 0 && row.working.length > 0, JSON.stringify(row));
    // Its page: the box describes it as a Settings page.
    const section = (await client.settings()).json.sections.find(each => each.tab === "overview");
    const page = await client.settingsPage(section.id);
    assert.equal(page.status, 200, page.text);
    const drawn = page => page.json.groups.flatMap(group => group.rows).map(draw.settingsRow);
    assert.ok(page.json.title.length > 0);
    assert.ok(drawn(page).length > 0);
    // How its Kuvo is updated is on the page of every computer's updates.
    const updates = await client.settingsPage("updates");
    assert.equal(updates.status, 200, updates.text);
    const kuvo = drawn(updates).find(each => each.kind === "status" && each.title.endsWith(" doesn’t get updates"));
    assert.equal(kuvo?.line, "Kuvo updates automatically only in its usual folder on this computer.", updates.text);
  });

  test("says where the setup's update stands, each computer's status and who can become main, in the box's words", { timeout: 60000 }, async () => {
    const { json } = await client.computers();
    const row = draw.standing(json.computers.find(each => each.here));
    assert.match(row.line, /^Connected · the (Mac|PC|computer) you’re on$/);
    assert.ok(row.status.tone === "quiet" ? row.status.words === undefined : row.status.words?.length > 0, JSON.stringify(row.status));
    // It has all this client draws, and it's alone: not older, and no one to hand the role to.
    assert.deepEqual([row.older, row.makeMain], [undefined, undefined]);
    const update = draw.setupUpdate(json);
    if (update) assert.ok(update.title.startsWith("Kuvo") || update.title.startsWith("Updating to Kuvo"), JSON.stringify(update));
    else assert.equal(json.setupUpdate.state, "unknown");
  });

  test("adds a Work Queue item with a file, updates it and lists it", { timeout: 60000 }, async () => {
    const fields = {
      title: "Write the thin client", body: "See the notes.",
      files: [{ name: "notes.txt", uri: `data:text/plain;base64,${Buffer.from("The notes.\n").toString("base64")}` }],
    };
    const added = await client.addItem("thin-client-add", fields);
    assert.equal(added.status, 200, added.text);
    const { id, number } = added.json.item;
    // The same operation id gets the same answer.
    assert.equal((await client.addItem("thin-client-add", fields)).json.item.id, id);
    const read = await client.item(id);
    assert.equal(read.status, 200, read.text);
    assert.deepEqual(read.json.item.files.map(file => file.name), ["notes.txt"]);
    assert.equal((await client.itemFile(id, "notes.txt")).text, "The notes.\n");
    const updated = await client.updateItem("thin-client-update", id, { status: "in-progress" });
    assert.equal(updated.status, 200, updated.text);
    const list = await client.workQueue("owner=all&counts=1");
    assert.equal(list.status, 200, list.text);
    const listed = list.json.items.find(each => each.id === id);
    assert.equal(listed.number, number);
    assert.equal(listed.status, "in-progress");
  });

  test("shows a Work Queue item's history, its empty lists and its count from the box", { timeout: 60000 }, async () => {
    const added = await client.addItem("thin-client-history", { title: "Look at the build", status: "needs-you" });
    assert.equal(added.status, 200, added.text);
    const { id } = added.json.item;
    // The count, as the box keeps it: this Needs you item is new until the Work Queue's opened.
    const counted = async () => draw.workQueue((await client.workQueue("owner=all&counts=1")).json).badge;
    assert.ok(await counted() >= 1);
    const opened = await client.seenWorkQueue();
    assert.equal(opened.status, 200, opened.text);
    assert.equal(await counted(), 0);
    // A change, and a comment: its history says both in the box's words, in order.
    assert.equal((await client.updateItem("thin-client-history-move", id, { status: "in-progress" })).status, 200);
    assert.equal((await client.updateItem("thin-client-history-note", id, { comment: { text: "On it." } })).status, 200);
    const item = (await client.item(id)).json.item;
    const history = draw.history(item);
    assert.equal(history[0].words, "You created it", JSON.stringify(history));
    assert.ok(history.some(entry => entry.words === "You moved it from Needs you to In progress"), JSON.stringify(history));
    assert.ok(history.some(entry => entry.comment === "On it."), JSON.stringify(history));
    assert.equal(draw.finish(item), "Mark Done");
    // A list narrowed to nothing says so in the box's words.
    const none = (await client.workQueue("owner=all&counts=1&q=zzzz-nothing")).json;
    assert.equal(none.items.length, 0);
    assert.equal(draw.workQueue(none).empty, "Nothing matches “zzzz-nothing”.");
  });

  test("lists the bots, opens one and sends it a message", { timeout: 120000 }, async () => {
    const offered = await until(async () => (await client.offeredModels()).json?.models?.find(each => each.providerID === "codex-cli"),
      "Codex's models were never offered.", 45000, 250);
    const made = await client.makeBot("thin-client-bot", { name: "Scout", model: { providerID: offered.providerID, id: offered.id } });
    assert.equal(made.status, 201, made.text);
    const bots = await client.bots();
    const bot = bots.json.bots.find(each => each.id === made.json.bot.id);
    assert.equal(draw.bot(bot).name, "Scout");
    // Open it: its conversation, where it greets you first.
    await opened(bot.session, open => open.running === false && open.data.some(row => row.type === "idle"), "its greeting");
    codex.script("Check the build", [words("s1", "The build is green.")]);
    await send(bot.session, "msg_thinBot", "Check the build");
    await opened(bot.session, open => says(open, "The build is green."), "its answer");
  });

  test("says what a bot is doing, its mark, its model and why a change was refused, from the box", { timeout: 120000 }, async () => {
    const offered = await until(async () => (await client.offeredModels()).json?.models?.find(each => each.providerID === "codex-cli"),
      "Codex's models were never offered.", 45000, 250);
    const made = await client.makeBot("thin-client-marks", { name: "Marks", model: { providerID: offered.providerID, id: offered.id } });
    assert.equal(made.status, 201, made.text);
    const { id, session } = made.json.bot;
    await opened(session, open => open.running === false && open.data.some(row => row.type === "idle"), "its greeting");
    let drawn;
    const shows = (wanted, what) => until(async () => {
      drawn = draw.bot((await client.bots()).json.bots.find(each => each.id === id));
      return Object.entries(wanted).every(([key, value]) => drawn[key] === value);
    }, () => `The bot never showed ${what}: ${JSON.stringify(drawn)}`, 30000, 100);
    codex.script("Watch the build", [words("k1", "Watching."), { until: "thin-marks-go" }, words("k2", "It passed.")]);
    await send(session, "msg_thinMarks", "Watch the build");
    try {
      await shows({ line: "1 at work", mark: "At work" }, "it was at work");
    } finally {
      codex.go("thin-marks-go");
    }
    await shows({ line: "Last active just now", mark: "New reply" }, "its new reply");
    await shows({ model: offered.efforts?.length ? `${offered.name} · Default` : offered.name }, "its model");
    const refused = await client.makeBot("thin-client-nameless", { name: " " });
    assert.deepEqual([refused.status, refused.json], [400, { message: "A bot needs a name.", reason: "explained" }]);
  });

  test("reads the bell's number and its dot as the box counts them", { timeout: 60000 }, async () => {
    // (Codex's update is bell news; each turn's news is for system notifications alone.)
    const bell = await until(() => seen("bell")?.bellCount && seen("bell"), "The update never reached the bell.");
    const { count, unseen } = draw.bell(bell);
    assert.deepEqual({ count, unseen }, { count: 1, unseen: 1 });
  });

  test("lists the bell's rows as the box lists them, each worded, without filtering the feed", { timeout: 60000 }, async () => {
    const bell = await until(() => seen("bell")?.bell && seen("bell"), "The bell never listed its rows.");
    const drawn = draw.bell(bell);
    // As many rows as the box counts, none of them a turn's news (those are in its notices alone).
    assert.equal(drawn.rows.length, drawn.count);
    assert.ok(bell.notices.length > drawn.rows.length, JSON.stringify(bell.notices.map(row => row.id)));
    const [update] = drawn.rows;
    assert.ok(update.title.length > 0 && update.detail.length > 0, JSON.stringify(update));
    assert.equal(update.seen, false);
    assert.equal(update.opens.computer, bell.origins[0].computer.id);
    // (The same notice the feed carries for system notifications: one list for each.)
    assert.ok(bell.notices.some(row => row.id === update.id), JSON.stringify(update));
  });

  test("sends once under its own id with no retries of its own: the box takes it once, and nothing waits in its outbox (#5196)", { timeout: 90000 }, async () => {
    const session = await start();
    codex.script("Just once", [words("o1", "Heard you.")]);
    await send(session, "msg_thinOnce", "Just once");
    await turnEnded(session);
    // Offered again under the same id (as the app does only when its box never answered): taken once.
    await send(session, "msg_thinOnce", "Just once");
    const outbox = await client.outbox(session);
    assert.equal(outbox.status, 200, outbox.text);
    assert.deepEqual(outbox.json.items ?? [], []);
    const open = await client.open(session);
    assert.equal(draw.conversation(open.json).filter(row => row.type === "user").length, 1, open.text);
    assert.equal(codex.sent("turn/start").filter(each => JSON.stringify(each.params.input).includes("Just once")).length, 1);
  });

  test("draws a conversation's Activity from its one feed as the box sends it, its dot as the box says (#5196)", { timeout: 90000 }, async () => {
    const session = await start();
    codex.script("Serve the site", [
      item("item/started", { type: "commandExecution", id: "thin-dev", command: "npm run dev" }),
      { terminals: [{ processId: "p-thin-dev", itemId: "thin-dev", command: "npm run dev" }] },
      words("d1", "It's up."),
    ]);
    await send(session, "msg_thinServe", "Serve the site");
    await turnEnded(session);
    // Its turn is over and what it left running goes on: the one feed says it, and the dot with it.
    const drawn = await until(async () => {
      const feed = await client.activity(session);
      assert.equal(feed.status, 200, feed.text);
      return feed.json.commands.length === 1 && draw.activity(feed.json);
    }, "What it left running never showed in its Activity.");
    assert.deepEqual(drawn, { dot: true, sessions: [], processes: ["npm run dev"], finished: [] });
  });

  test("marks what's at work in the sidebar and a conversation's dot from the box's one rule (#5606)", { timeout: 90000 }, async () => {
    const session = await start();
    const thread = "thin-child-thread";
    const call = { type: "collabAgentToolCall", id: "thin-spawn", tool: "spawnAgent", prompt: "Watch the build", receiverThreadIds: [thread], status: "inProgress" };
    codex.script("Delegate the build", [
      ["item/started", { item: call }],
      { spawn: thread },
      ["turn/started", { threadId: thread, turn: { id: "thin-child-turn" } }],
      ["item/completed", { threadId: thread, turnId: "thin-child-turn", item: { type: "agentMessage", id: "c1", text: "Watching." } }],
      { until: "thin-child-leaves" },
      // The subagent's turn ends, a command it left running going on; its lead's turn goes on.
      ["turn/completed", { threadId: thread, turn: { id: "thin-child-turn", status: "completed" } }],
      ["item/completed", { item: { ...call, status: "completed" } }],
      { until: "thin-lead-ends" },
      words("l1", "Started it."),
    ]);
    await send(session, "msg_thinDelegate", "Delegate the build");
    const child = await until(() => seen("sessions")?.sessions?.[session]?.subagents?.[0],
      () => `The sidebar never listed its subagent: ${JSON.stringify(seen("sessions")?.sessions?.[session])}`);
    /** The sidebar's line, the Subagents tab and the Activity dot, each as the box says it. */
    const marks = async () => {
      const [tab, feed] = await Promise.all([client.subagents(session), client.activity(session)]);
      assert.equal(tab.status, 200, tab.text);
      assert.equal(feed.status, 200, feed.text);
      return {
        line: draw.subagentLine(seen("sessions").sessions[child]), tab: draw.subagentsTab(tab.json), dot: draw.activity(feed.json).dot,
        words: { sessions: draw.counts(feed.json.activity.words).line, subagents: draw.counts(tab.json.words).line, row: draw.counts(tab.json.rowWords).line },
      };
    };
    const agree = async (wanted, what) => {
      let last;
      await until(async () => {
        last = await marks();
        return last.line.atWork === wanted.line && JSON.stringify(last.tab.active) === JSON.stringify(wanted.tab) && last.dot === wanted.dot;
      }, () => `The sidebar, the Subagents tab and the dot never agreed on ${what}: ${JSON.stringify(last)}`);
      return last;
    };
    // At work under its lead's turn: its line spins, the tab has it at work, and the dot shows.
    const atWork = await agree({ line: true, tab: [child], dot: true }, "the subagent at work");
    // Its Activity's headings and row in the box's words: a subagent is counted in its own section.
    assert.deepEqual(atWork.words, { sessions: "", subagents: "1 at work", row: "1 at work" });
    // Only holding a command it left running: still `running`, and at work nowhere. (Codex lists
    // only its lead's terminals, so the command is filed as an agent files one it left running.)
    await saveBackground(codex.home, { folders: [], sessions: {
      [child]: { commands: [{ id: "thin-watch", command: "npm run watch", started: Date.now(), folder }], subagents: [], tasks: [] },
    } });
    codex.go("thin-child-leaves");
    await until(() => seen("sessions").sessions[child]?.running === true && seen("sessions").sessions[child]?.atWork === false,
      () => `The subagent never showed only holding its command: ${JSON.stringify(seen("sessions").sessions[child])}`);
    await agree({ line: false, tab: [], dot: false }, "the subagent only holding a command");
    codex.go("thin-lead-ends");
    await turnEnded(session);
  });

  // What a client still can't do without deciding it itself: logic still living in the app, each
  // with the Work Queue item that moves it to the box.
  for (const [what, item] of [
    ["draws Settings › Accounts, Models and Usage from kuvo/settings, every word the box's", "#5620"],
    ["shows a model row's \"Model · Level\" as the box words it", "#5278"],
  ]) test.todo(`${what} (${item})`);
});
test("draws a line of counts as the box words it, shorter where it's narrow, and makes up none", () => {
  const pieces = [{ text: "1 waiting on you", short: "1 waiting", attention: true }, { text: " · 3 at work" }];
  assert.deepEqual(draw.counts(pieces), { line: "1 waiting on you · 3 at work", attention: ["1 waiting on you"] });
  assert.deepEqual(draw.counts(pieces, true), { line: "1 waiting · 3 at work", attention: ["1 waiting"] });
  assert.deepEqual(draw.counts([{ text: "24 done" }], true), { line: "24 done", attention: [] });
  // None at work, and a box from before that says nothing of it.
  for (const none of [[], undefined]) assert.deepEqual(draw.counts(none), { line: "", attention: [] });
});
// (Its own box: its lists hold only what this test puts there.)
test("names an untitled conversation and a project, and draws Chats and Pinned as the box cuts them", { timeout: 120000 }, async t => {
  const codex = await scriptedCodex({});
  t.after(() => codex.close());
  const folder = path.join(codex.root, "work"), notes = path.join(codex.root, "notes");
  for (const each of [folder, notes]) fs.mkdirSync(each, { recursive: true });
  // A project nobody named, with a pinned conversation; and six chats, one fewer than is cut.
  write(path.join(codex.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: folder }] }));
  const chat = n => `ses_thinChat${n}`;
  for (let n = 1; n <= 6; n++) codex.seed(chat(n), { directory: notes, title: `Chat ${n}`, activity: n * 1000 });
  codex.seed("ses_thinWork", { directory: folder, title: "In the project", activity: 2500, metadata: { "kuvo.pinned": true } });
  const client = thinClient(await codex.start());
  const line = await client.follow({ sessions: "kuvo/setup/sessions/list/events", runsOn: "kuvo/setup/runs-on/events" });
  t.after(() => line.close());
  /** The sidebar, drawn from the box's last word on it, once it shows what the user waits for. */
  const sidebar = async (wanted, what) => {
    const list = await until(() => line.state.sessions?.chats && wanted(line.state.sessions) && line.state.sessions,
      () => `The sidebar never showed ${what}: ${JSON.stringify(line.state.sessions)}`, 45000);
    return { list, chats: draw.list(list.chats, list.sessions), pinned: draw.list(list.pinned, list.sessions) };
  };
  const six = ["Chat 6", "Chat 5", "Chat 4", "Chat 3", "Chat 2", "Chat 1"];

  // Just six: all of them, and nothing more to show.
  const first = await sidebar(list => list.chats.total === 6 && list.pinned.total === 1, "what's there");
  assert.deepEqual(first.chats, { rows: six, total: 6, more: undefined });
  assert.deepEqual(first.pinned, { rows: ["In the project"], total: 1, more: undefined });
  // The project is called what its folder is, wherever it's listed.
  assert.deepEqual(draw.project(first.list.projects[folder]), { name: "work" });
  assert.deepEqual((await client.projects()).json.projects.map(draw.project), [{ name: "work" }]);

  // A seventh, started without a title: the box says what to call it, and one is left to show.
  const here = (await until(() => line.state.runsOn?.computers?.some(each => each.here && !each.pending) && line.state.runsOn,
    () => `Runs On never had this computer ready: ${JSON.stringify(line.state.runsOn)}`, 45000)).computers.find(each => each.here);
  const started = await client.start({ computer: here.computer.id, chat: true });
  assert.equal(started.status, 200, started.text);
  const untitled = started.json.session;
  const seven = await sidebar(list => list.chats.total === 7, "the new one");
  assert.deepEqual(seven.chats, { rows: ["New Session", ...six.slice(0, 5)], total: 7, more: 1 });
  assert.equal(seven.list.sessions[untitled].title, undefined, "its own title is still none, for someone or itself to give");
  const all = await client.showMore("chats", seven.list.chats.more.cursor);
  assert.equal(all.status, 200, all.text);
  assert.deepEqual(draw.list({ ...all.json, shown: all.json.sessions }, seven.list.sessions),
    { rows: ["New Session", ...six], total: 7, more: undefined });
  // (A cursor the box never gave is refused in its words.)
  const refused = await client.showMore("chats", "x1");
  assert.equal(refused.status, 400);
  assert.ok(draw.refusal(refused).length > 0);

  // Pinned, the oldest comes first in Chats and is in Pinned in its place there.
  assert.equal((await client.pin(chat(1), true)).status, 200);
  const pinned = await sidebar(list => list.pinned.total === 2, "the pinned one");
  assert.deepEqual(pinned.chats, { rows: ["Chat 1", "New Session", ...six.slice(0, 4)], total: 7, more: 1 });
  assert.deepEqual(pinned.pinned.rows, ["In the project", "Chat 1"]);

  // Named, it's called that; archived, it leaves, and nothing more is left to show.
  assert.equal((await client.rename(untitled, "Holiday plans")).status, 200);
  const named = await sidebar(list => list.sessions[untitled]?.title !== undefined, "its new name");
  assert.equal(named.chats.rows[1], "Holiday plans");
  assert.equal((await client.archive(untitled, true)).status, 200);
  const last = await sidebar(list => list.chats.total === 6, "it archived");
  assert.deepEqual(last.chats, { rows: ["Chat 1", ...six.slice(0, 5)], total: 6, more: undefined });
});

// (Its own box: what it changes stays out of the other features' way.)
test("draws every Settings page by kind and changes one control of each kind from the page alone", { timeout: 120000 }, async t => {
  const codex = await scriptedCodex({});
  t.after(() => codex.close());
  const folder = path.join(codex.root, "worktrees");
  fs.mkdirSync(folder, { recursive: true });
  const client = thinClient(await codex.start());
  const page = async section => {
    const answer = await client.settingsPage(section);
    assert.equal(answer.status, 200, `${section}: ${answer.text}`);
    return answer.json;
  };
  const rowOf = (shown, id) => shown.groups.flatMap(group => group.rows).find(row => row.id === id);
  const index = await client.settings();
  assert.equal(index.status, 200, index.text);
  const kinds = new Map();
  for (const section of index.json.sections) {
    assert.ok(section.title.length > 0, JSON.stringify(section));
    // Every row is drawn by its kind, every word from the box.
    for (const group of (await page(section.id)).groups) {
      for (const row of group.rows) {
        const drawn = draw.settingsRow(row);
        const program = group.rows[0];
        const underProgram = row.value?.layout === "signIn" && program.value?.layout === "program"
          && group.id === `agent-${program.value.id}` && draw.settingsRow(program).title;
        // (What a page adds stands at its head, as the button alone.)
        const pageAction = row.value?.layout === "pageAction" && row.actions.length > 0 && row.actions.every(action => action.title);
        assert.ok(drawn.title || group.title || underProgram || pageAction, `${section.id}/${row.id} has no title to draw`);
        if (!kinds.has(row.kind)) kinds.set(row.kind, []);
        kinds.get(row.kind).push({ section: section.id, row });
      }
    }
  }
  assert.deepEqual([...kinds.keys()].filter(kind => !draw.kinds.includes(kind)), [], "a kind the client can't draw");
  // One control of each kind changed, the new value taken from what the row offers, and the box's
  // page then shows it.
  const changed = [];
  for (const [kind, rows] of kinds) {
    const offered = rows.map(each => ({ ...each, change: pickChange(each.row, folder) })).find(each => each.change);
    if (!offered) continue;
    const { section, row, change } = offered;
    const answer = change.action
      ? await client.act(section, row, change.action, change.values)
      : await client.change(section, row, change.value);
    assert.equal(answer.status, 200, `${kind} ${section}/${row.id}: ${answer.text}`);
    if (kind === "list") {
      const listed = await until(async () => rowOf(await page(section), row.id).items.length === row.items.length + 1 && rowOf(await page(section), row.id),
        `${section}/${row.id} never listed what was added`);
      assert.ok(draw.settingsRow(listed).words.includes(change.values.name), JSON.stringify(listed));
    } else {
      assert.deepEqual(rowOf(answer.json, row.id).value, change.value, `${section}/${row.id} didn't take the new value`);
    }
    changed.push(kind);
  }
  assert.deepEqual(changed.sort(), ["choice", "folder", "list", "switch", "text"]);
  // Storage measures on its own when opened.
  const measured = await until(async () => {
    const used = rowOf(await page("storage"), "used");
    return used?.parts?.some(part => part.id === "kuvo") && used;
  }, "Storage was never measured");
  assert.equal(measured.kind, "meter");
  assert.ok(measured.parts.every(part => part.title.length > 0 && part.words.length > 0), JSON.stringify(measured));
  // Settings offers separate summary limits. Changing one leaves the other alone.
  const before = await page("conversations");
  const compaction = rowOf(before, "compaction-sessions");
  assert.equal(compaction.value, "400");
  const chosen = await client.change("conversations", compaction, "600");
  assert.equal(rowOf(chosen.json, "compaction-sessions").value, "600", chosen.text);
  const saved = await page("conversations");
  assert.equal(rowOf(saved, "compaction-sessions").value, "600");
  assert.equal(rowOf(saved, "compaction-bots").value, rowOf(before, "compaction-bots").value);
});
