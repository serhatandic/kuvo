// A conversation whose coding agent reaches its usage limit (#5631): the limit is a state of the
// conversation, not words; what's sent meanwhile waits, the person's own messages as another
// agent's, in the order they came, and goes by itself once the limit resets, each once, also after
// Kuvo restarts. One can be taken back, or sent now (after a change of model, say); a conversation
// whose folder is gone, or whose messages waited over a week, gets none of them by itself. What
// failed at a limit is never sent again at once, though the limit says it reset (#5749), and a
// queue an older Kuvo kept, its messages weeks old, sends none of them by itself.
//
// Real: the resident, the coding agents' turns, the queue, the letters between conversations and
// a restart of the box. Stand-ins: Claude Code, Codex and Antigravity (the scripted programs of
// `claude.mjs`, `codex.mjs` and `acp.mjs`), each saying its limit its own way. Grok, Cursor and
// OpenCode reach the same queue through the same `session.execution.failed` limit, read by the
// same classifier (`kuvo_engine::queue::limit`); their own limit words are covered in their files.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import { headers, provider as claudeProvider, result, scriptedClaude, streams } from "./claude.mjs";
import { provider as codexProvider, scriptedCodex } from "./codex.mjs";
import { providers as acpProviders, scriptedAcp } from "./acp.mjs";

/** Each coding agent: its box, how a session is seeded, and its turn that reaches its limit,
 * partway through, saying it resets `seconds` from now. */
const agents = {
  "Claude Code": {
    provider: claudeProvider,
    make: () => scriptedClaude(),
    seed: (box, id, directory) => box.seed(id, { directory }),
    limited: seconds => [
      ...streams("$UUID", [{ type: "text", text: "Reading the notes." }]),
      { type: "rate_limit_event", rate_limit_info: { status: "rejected", rateLimitType: "five_hour", resetsAt: String(Math.floor(Date.now() / 1000) + seconds), utilization: 1 } },
      result(["$UUID"], "error_during_execution"),
    ],
    // (Its limit, with no word of when it resets.)
    limitedNow: () => [
      ...streams("$UUID", [{ type: "text", text: "Reading the notes." }]),
      result(["$UUID"], "error_during_execution", { result: "Claude AI usage limit reached", errors: ["Claude AI usage limit reached"] }),
    ],
    // (Its limit, saying it reset a minute before the turn stopped: what it last read of its window.)
    limitedPast: () => [
      ...streams("$UUID", [{ type: "text", text: "Reading the notes." }]),
      { type: "rate_limit_event", rate_limit_info: { status: "rejected", rateLimitType: "five_hour", resetsAt: String(Math.floor(Date.now() / 1000) - 60), utilization: 1 } },
      result(["$UUID"], "error_during_execution"),
    ],
  },
  Codex: {
    provider: codexProvider,
    make: () => scriptedCodex(),
    seed: (box, id, directory) => box.seed(id, { directory }),
    limited: seconds => {
      const error = { message: `You've hit your usage limit. Try again in ${seconds} seconds.`, codexErrorInfo: "usageLimitExceeded" };
      return [
        ["item/completed", { item: { type: "agentMessage", id: "said1", text: "Reading the notes." } }],
        ["account/rateLimits/updated", { rateLimits: { limitId: "codex", primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: Math.floor(Date.now() / 1000) + seconds } } }],
        ["error", { error, willRetry: false }],
        { end: { status: "failed", error } },
      ];
    },
    limitedNow: () => {
      const error = { message: "You've hit your usage limit.", codexErrorInfo: "usageLimitExceeded" };
      return [["error", { error, willRetry: false }], { end: { status: "failed", error } }];
    },
    limitedPast: () => {
      const error = { message: "You've hit your usage limit.", codexErrorInfo: "usageLimitExceeded" };
      return [
        ["account/rateLimits/updated", { rateLimits: { limitId: "codex", primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: Math.floor(Date.now() / 1000) - 60 } } }],
        ["error", { error, willRetry: false }],
        { end: { status: "failed", error } },
      ];
    },
  },
  Antigravity: {
    provider: acpProviders.agy,
    make: () => scriptedAcp({ names: ["agy"], grok: false }),
    seed: (box, id, directory) => box.seed(id, acpProviders.agy, { directory }),
    // (As in the picture of #5631: a step, then its notice of the limit as its words.)
    limited: seconds => {
      const words = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
      return [
        words("Reading the notes."),
        { update: { sessionUpdate: "tool_call", toolCallId: "r1", kind: "read", title: "Read notes.txt", status: "completed" } },
        words(`Usage Limit Reached. You have reached your current quota for this period. Your limit will reset in ${seconds} seconds.`),
      ];
    },
    limitedNow: () => [{ end: "rate_limit" }],
    // (No `limitedPast`: it says its reset only as a time from now, never one gone by.)
  },
};

const day = 24 * 3_600_000;
/** A queue as Kuvo Code beta.62 kept one (#5749): not paused, no stop kept, a limit it went on
 * from days ago, and two messages from another agent that waited weeks. (Made-up words.) */
const keptQueue = (now, rows) => ({ paused: false, held: [], resumedLimitAt: now - 5 * day, formatVersion: 1,
  waiting: rows.map(([id, text, at]) => ({ id, text, from: "The lead", at })) });

for (const [name, agent] of Object.entries(agents)) {
  describe(`${name} at its usage limit`, () => {
    let box;
    const folders = {};
    const starter = "ses_limitLead";
    before(async () => {
      box = await agent.make();
      for (const id of [starter, "ses_limitHolds", "ses_limitAlone", "ses_limitTaken", "ses_limitGone", "ses_limitOld", "ses_limitAgain", "ses_limitKept", "ses_limitPast"]) {
        folders[id] = path.join(box.home, "projects", id);
        write(path.join(folders[id], "notes.txt"), "line one\n");
        agent.seed(box, id, folders[id]);
      }
      // (As someone who updates from beta.62 may have it.)
      const now = Date.now();
      const kept = [["msg_keptFirst", "From the lead: finish the drafts.", now - 18 * day], ["msg_keptSecond", "From the lead: one more for the icons.", now - 18 * day + 3_600_000]];
      write(path.join(box.home, "run", "queues.json"), JSON.stringify({ ses_limitKept: keptQueue(now, kept) }));
      for (const [id, text] of kept) write(path.join(box.home, "run", "waiting", `${id}.json`), JSON.stringify({ id, text, delivery: "queue", formatVersion: 1 }));
      box.script("From the lead: finish the drafts.", agent.limitedNow());
      await box.start();
    });
    after(async () => box?.close());

    const queue = async id => {
      const answer = await request(box.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    const send = async (id, message, words) => {
      const answer = await request(box.listener, "POST", `kuvo/sessions/${id}/send`, { id: message, words, delivery: "steer" }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    const letter = async (id, text) => {
      const answer = await request(box.listener, "POST", "kuvo/agent-tools",
        { name: "send_message", session: starter, arguments: { to: id, text, delivery: "now" } }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    /** Its queue once it lists `count` waiting messages (a first read can say what was before). */
    const listing = (id, count) => until(async () => { const shown = await queue(id); return shown.items?.length === count && shown; },
      () => `It never listed ${count} waiting.\n${box.log()}`, 20000, 50);
    const told = async (id, words) => (await box.rows(id)).filter(row => row.type === "user" && (row.text ?? "").includes(words)).length;
    /** Its turn reaches its limit partway; the queue says so as a state. */
    const limit = async (id, seconds) => {
      box.script(`Work on ${id}`, agent.limited(seconds));
      assert.equal((await request(box.listener, "POST", `kuvo/sessions/${id}/send`, { id: `msg_${id.slice(4)}Work`, words: `Work on ${id}`, delivery: "steer" }, headers, 45000)).status, 200);
      await box.idles(id, 1, "Its turn never ended at the limit.");
      return until(async () => { const shown = await queue(id); return shown.limit && shown; }, () => `It never stopped at the limit.\n${box.log()}`, 20000, 50);
    };

    test("what's sent while it's at its limit waits, through a restart, and goes once each in order when it resets", { timeout: 120000 }, async () => {
      const id = "ses_limitHolds";
      const stopped = await limit(id, 25);
      assert.equal(stopped.paused, true);
      assert.equal(stopped.limit.goesOn, "reset", JSON.stringify(stopped.limit));
      assert.ok(stopped.limit.resetsAt > Date.now(), JSON.stringify(stopped.limit));
      assert.match(stopped.line, /resets at/, "Older apps still read its line");
      // Its words, as the app puts them in place: it goes on at its reset, in so long.
      assert.equal(stopped.limit.said.title, "Usage limit");
      assert.match(stopped.limit.said.status, /^Goes on (at|tomorrow at) \d\d:\d\d$/);
      assert.match(stopped.limit.said.row, /^goes on (at|tomorrow at) \d\d:\d\d$/);
      assert.match(stopped.limit.said.countdown, /^in \d+m$/);
      // The person writes as they always do (Enter steers), another agent writes, the person again.
      assert.deepEqual(await send(id, "msg_limitFirst", "First, the tests."), { waits: true, line: stopped.line });
      await letter(id, "Second, from another agent.");
      assert.deepEqual(await send(id, "msg_limitThird", "Third, the docs."), { waits: true, line: stopped.line });
      const held = await listing(id, 3);
      assert.deepEqual(held.items.map(item => item.words), ["First, the tests.", "Second, from another agent.", "Third, the docs."]);
      // (Another agent's says who it's from; the person's says nothing.)
      assert.deepEqual(held.items.map(item => [typeof item.from, item.fromSession ?? null]), [["object", null], ["string", starter], ["object", null]]);
      assert.deepEqual(held.items.map(item => item.shownIn), ["composer", "composer", "composer"]);
      assert.deepEqual(held.items.map(item => item.actions.idle.go.title), ["Send Now", "Send Now", "Send Now"]);
      for (const words of ["First, the tests.", "Second, from another agent.", "Third, the docs."]) assert.equal(await told(id, words), 0, `${words} went before the reset`);
      await box.stop();
      await box.start();
      assert.deepEqual((await listing(id, 3)).items.map(item => item.words), ["First, the tests.", "Second, from another agent.", "Third, the docs."]);
      // The reset: each goes, once, in the order it came.
      await until(async () => await told(id, "Third, the docs.") === 1 && !(await queue(id)).paused, () => `What waited never went.\n${box.log()}`, 60000, 200);
      await box.idles(id, 4, "The last of them never ended.");
      const rows = await box.rows(id);
      const users = rows.filter(row => row.type === "user").map(row => row.text);
      const at = words => users.findIndex(text => text.includes(words));
      assert.ok(at("First, the tests.") < at("Second, from another agent.") && at("Second, from another agent.") < at("Third, the docs."), JSON.stringify(users));
      for (const words of ["First, the tests.", "Second, from another agent.", "Third, the docs."]) assert.equal(await told(id, words), 1, words);
      // Its limit was one stop, not one per message.
      assert.equal(rows.filter(row => row.type === "idle" && row.outcome === "failed").length, 1);
      const left = await listing(id, 0);
      assert.deepEqual([left.paused, left.limit], [false, undefined]);
    });

    test("with nothing waiting, it goes on by itself when the limit resets", { timeout: 90000 }, async () => {
      const id = "ses_limitAlone";
      await limit(id, 15);
      assert.equal((await queue(id)).items.length, 0);
      // (A turn of its own after the reset: the box told it to go on, and nothing you'd see.)
      await box.idles(id, 2, "It never went on after the reset.");
      const rows = await box.rows(id);
      assert.equal(rows.filter(row => row.type === "idle" && row.outcome === "failed").length, 1);
      assert.equal((await queue(id)).paused, false);
    });

    test("one taken back never goes, and another goes at once after the model changed", { timeout: 90000 }, async () => {
      const id = "ses_limitTaken";
      const stopped = await limit(id, 3600);
      await send(id, "msg_takenBack", "Never mind this one.");
      await send(id, "msg_goesNow", "Go on with this one.");
      const removed = await request(box.listener, "DELETE", `kuvo/sessions/${id}/queue/msg_takenBack`, undefined, headers, 20000);
      assert.equal(removed.status, 200, removed.text);
      assert.deepEqual((await listing(id, 1)).items.map(item => item.id), ["msg_goesNow"]);
      const changed = await request(box.listener, "POST", `kuvo/agents/api/session/${id}/model`, { model: { providerID: agent.provider, id: "other-model" } }, headers, 20000);
      assert.equal(changed.status, 200, changed.text);
      if (stopped.limit.scope === "model") {
        // (A model's own limit: another model isn't held by it, and what waited goes by itself.)
        await until(async () => await told(id, "Go on with this one.") === 1, () => `The model's change never let it go.\n${box.log()}`, 30000, 100);
      } else {
        // (The plan's limit holds every model of it: the person sends it now.)
        assert.equal((await queue(id)).paused, true);
        const now = await request(box.listener, "POST", `kuvo/sessions/${id}/queue/msg_goesNow/now`, {}, headers, 20000);
        assert.equal(now.status, 200, now.text);
        await until(async () => await told(id, "Go on with this one.") === 1, () => `Send Now never sent it.\n${box.log()}`, 30000, 100);
      }
      await box.idles(id, 2);
      assert.equal(await told(id, "Never mind this one."), 0);
      assert.equal(await told(id, "Go on with this one."), 1);
    });

    test("what waited isn't sent into a conversation whose folder is gone, nor after a week, but waits for the person", { timeout: 120000 }, async () => {
      const gone = "ses_limitGone", old = "ses_limitOld";
      await Promise.all([limit(gone, 20), limit(old, 20)]);
      await send(gone, "msg_intoGone", "Into the gone folder.");
      await send(old, "msg_weekOld", "From last week.");
      fs.rmSync(folders[gone], { recursive: true, force: true });
      // (A week went by: as its saved queue says, while Kuvo was stopped.)
      await box.stop();
      const file = path.join(box.home, "run", "queues.json");
      const saved = readJSON(file);
      saved[old].waiting[0].at = Date.now() - 8 * 24 * 3_600_000;
      write(file, JSON.stringify(saved));
      await box.start();
      for (const [id, reason] of [[gone, "folder"], [old, "old"]]) {
        const waits = await until(async () => { const shown = await queue(id); return shown.waitsForYou && shown.items?.length === 1 && shown; }, () => `${id} never waited for the person.\n${box.log()}`, 60000, 200);
        assert.equal(waits.waitsForYou.reason, reason);
        assert.equal(waits.paused, true);
        assert.equal(waits.limit, undefined);
        assert.equal(waits.items.length, 1);
        assert.equal(typeof waits.line, "string");
        assert.deepEqual([waits.waitsForYou.said.status, waits.waitsForYou.said.row], ["Waits for you", "waits for you"]);
        assert.match(waits.waitsForYou.said.note, /Send or remove them\.$/);
      }
      assert.equal(await told(gone, "Into the gone folder."), 0);
      assert.equal(await told(old, "From last week."), 0);
      // The person sends it anyway: it goes.
      const now = await request(box.listener, "POST", `kuvo/sessions/${old}/queue/msg_weekOld/now`, {}, headers, 20000);
      assert.equal(now.status, 200, now.text);
      await until(async () => await told(old, "From last week.") === 1, "Send Now never sent the week-old message.", 30000, 100);
    });

    /** No sooner than a quarter of an hour after it stopped does anything go by itself, or it
     * waits for you: what its queue says of how it goes on. */
    const waitsAWhile = shown => {
      const limit = shown.limit;
      assert.ok(limit, JSON.stringify(shown));
      if (limit.goesOn === "you") return;
      const at = limit.resetsAt ?? limit.checkAt;
      assert.ok(at - limit.since >= 15 * 60_000, `It goes on ${Math.round((at - limit.since) / 1000)} s after it stopped: ${JSON.stringify(limit)}`);
    };

    test("what failed at its limit isn't sent again at once, though the limit said it resets at once", { timeout: 90000 }, async () => {
      const id = "ses_limitAgain";
      // (Held long enough to see it held and send to it, however slow the turn: a reset seconds
      // away could pass before either, and it goes on at once then, as it should.)
      const firstStop = await limit(id, 15);
      const first = firstStop.limit;
      box.script("Try the tests again.", agent.limited(2));
      assert.deepEqual(await send(id, "msg_againTests", "Try the tests again."), { waits: true, line: firstStop.line });
      // The reset passes: it goes, once, and ends at the limit again.
      await until(async () => await told(id, "Try the tests again.") === 1, () => `It never went at the reset.\n${box.log()}`, 30000, 100);
      await box.idles(id, 2, "Its try never ended.");
      const again = await until(async () => { const shown = await queue(id); return shown.limit?.since > first.since && shown; },
        () => `It never stopped at the limit again.\n${box.log()}`, 20000, 50);
      waitsAWhile(again);
      assert.equal(await told(id, "Try the tests again."), 1);
      assert.equal((await box.rows(id)).filter(row => row.type === "idle" && row.outcome === "failed").length, 2);
    });

    // The reset it says may have gone by as its turn stops (an old reading of its window, or a
    // slow turn): it isn't tried at once, which would most often end at the limit again. Its row
    // says when it tries instead, a time still to come, and what's sent meanwhile waits for it.
    test("a limit whose reset had gone by as it stopped says when it tries instead, and what's sent waits for it", { timeout: 60000, skip: !agent.limitedPast && "it says its reset only as a time from now" }, async () => {
      const id = "ses_limitPast";
      box.script(`Work on ${id}`, agent.limitedPast());
      assert.equal((await request(box.listener, "POST", `kuvo/sessions/${id}/send`, { id: "msg_limitPastWork", words: `Work on ${id}`, delivery: "steer" }, headers, 45000)).status, 200);
      await box.idles(id, 1, "Its turn never ended at the limit.");
      const held = await until(async () => { const shown = await queue(id); return shown.limit && shown; }, () => `It never stopped at the limit.\n${box.log()}`, 20000, 50);
      waitsAWhile(held);
      assert.ok((held.limit.resetsAt ?? held.limit.checkAt ?? Infinity) > Date.now(), JSON.stringify(held.limit));
      // Usage can supply a future reset between the first read and the send.
      // The same stop must still hold the message, even if its next check changed.
      const sent = await send(id, "msg_pastCarryOn", "Carry on with the notes.");
      assert.equal(sent.waits, true);
      const waiting = await listing(id, 1);
      assert.equal(waiting.paused, true);
      waitsAWhile(waiting);
      assert.equal(waiting.limit.since, held.limit.since);
      assert.deepEqual(waiting.items.map(item => item.id), ["msg_pastCarryOn"]);
      assert.equal(waiting.items[0].words, "Carry on with the notes.");
      assert.equal(await told(id, "Carry on with the notes."), 0);
    });

    test("a queue an older Kuvo kept, its messages weeks old, sends none by itself, and one sent at the limit isn't sent again", { timeout: 90000 }, async () => {
      const id = "ses_limitKept";
      const waits = await until(async () => { const shown = await queue(id); return shown.waitsForYou && shown.items?.length === 2 && shown; },
        () => `It never waited for the person.\n${box.log()}`, 30000, 100);
      assert.equal(waits.waitsForYou.reason, "old");
      assert.equal(waits.paused, true);
      assert.deepEqual(waits.items.map(item => item.words), ["From the lead: finish the drafts.", "From the lead: one more for the icons."]);
      assert.equal(await told(id, "From the lead"), 0);
      // The person sends the first: it goes once, and stops at the limit, which isn't tried at once.
      const now = await request(box.listener, "POST", `kuvo/sessions/${id}/queue/msg_keptFirst/now`, {}, headers, 20000);
      assert.equal(now.status, 200, now.text);
      await box.idles(id, 1, "The one sent never ended.");
      const held = await until(async () => { const shown = await queue(id); return shown.limit && shown.items?.length === 1 && shown; }, () => `It never stopped at the limit.\n${box.log()}`, 20000, 50);
      waitsAWhile(held);
      assert.deepEqual(held.items.map(item => item.words), ["From the lead: one more for the icons."]);
      assert.equal(await told(id, "From the lead: finish the drafts."), 1);
      assert.equal(await told(id, "From the lead: one more for the icons."), 0);
    });
  });
}

// #5779: agy ends a turn at a Gemini limit without saying when it resets (`rate_limit`, as on the
// Mac mini). Its own local server says it: the quota of each group of models, and which models a
// group counts ("Models within this group: …"). Kuvo reads it while agy still runs, holds what's
// sent until that reset, says so, and sends it by itself then. Nothing goes to Google's cloud.
describe("Antigravity at a Gemini limit it doesn't put a time to", () => {
  const http = { server: undefined, methods: [], cloud: [] };
  let box, reset;
  const id = "ses_limitGemini";
  before(async () => {
    const { createServer } = await import("node:http");
    const iso = at => new Date(at).toISOString();
    reset = Date.now() + 40_000;
    // (agy's language server, on loopback with its CSRF token: what it answers, as on the Mac mini.)
    http.server = createServer((req, res) => {
      const method = req.url.split("/").at(-1);
      http.methods.push(method);
      assert.equal(req.headers["x-codeium-csrf-token"], "fixture-csrf");
      assert.equal(req.headers.authorization, undefined);
      const groups = [
        { displayName: "Gemini Models", description: "Models within this group: ACP Test, Orchestrator (Neon)",
          buckets: [{ bucketId: "gemini-weekly", window: "weekly", remainingFraction: 0, resetTime: iso(reset) },
                    { bucketId: "gemini-5h", window: "5h", remainingFraction: 1, resetTime: iso(Date.now() + 5 * 3_600_000) }] },
        { displayName: "Claude and GPT models", description: "Models within this group: Claude Fixture",
          buckets: [{ bucketId: "3p-weekly", window: "weekly", remainingFraction: .9, resetTime: iso(Date.now() + 6 * day) },
                    { bucketId: "3p-5h", window: "5h", remainingFraction: 1, resetTime: iso(Date.now() + 5 * 3_600_000) }] },
      ];
      const configs = [["ACP Test (High)", "acp-test-high", 0], ["ACP Test", "acp-test", 0], ["Orchestrator (Neon)", "orchestrator-neon", 0], ["Claude Fixture (High)", "acp-claude-high", .9]]
        .map(([label, modelId, remainingFraction]) => ({ label, modelId, quotaInfo: { remainingFraction, resetTime: iso(reset) } }));
      const answer = method === "RetrieveUserQuotaSummary" ? { response: { groups } }
        : method === "GetUserStatus" ? { userStatus: { userTier: { name: "Google AI Pro" }, cascadeModelConfigData: { clientModelConfigs: configs } } } : {};
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(answer));
    });
    await new Promise(resolve => http.server.listen(0, "127.0.0.1", resolve));
    const cloud = (await import("node:http")).createServer((req, res) => { http.cloud.push(req.url); res.writeHead(500); res.end("{}"); });
    await new Promise(resolve => cloud.listen(0, "127.0.0.1", resolve));
    http.cloudServer = cloud;
    box = await scriptedAcp({ names: ["agy"], grok: false, env: root => ({
      KUVO_TEST_ANTIGRAVITY_LIMITS: "1",
      KUVO_TEST_AG_PROC_ROOT: path.join(root, "fixture-proc"),
      KUVO_TEST_USAGE_BASE: `http://127.0.0.1:${cloud.address().port}/`,
    }) });
    // (agy's running language server for Kuvo's Antigravity home, as `/proc` shows it.)
    const profile = path.join(box.home, "agents", "antigravity", "profile");
    const proc = path.join(box.root, "fixture-proc", "4242");
    write(path.join(proc, "cmdline"), "/bin/language_server\0--csrf_token\0fixture-csrf\0");
    write(path.join(proc, "environ"), `GEMINI_HOME=${profile}\0`);
    fs.mkdirSync(path.join(proc, "fd"), { recursive: true });
    fs.symlinkSync("socket:[4242]", path.join(proc, "fd", "5"));
    const line = (port, inode) => `0: 0100007F:${port.toString(16).padStart(4, "0")} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 ${inode}\n`;
    write(path.join(proc, "net", "tcp"), "sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n" + line(http.server.address().port, 4242));
    const folder = path.join(box.home, "projects", id);
    write(path.join(folder, "notes.txt"), "line one\n");
    box.seed(id, acpProviders.agy, { directory: folder });
    await box.start();
  });
  after(async () => {
    await box?.close();
    http.server?.close();
    http.server?.closeAllConnections();
    http.cloudServer?.close();
  });

  test("holds what's sent until the reset agy's own server names for its model, says when, and sends it then", { timeout: 120000 }, async () => {
    const queue = async () => {
      const answer = await request(box.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers, 20000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    box.script(`Work on ${id}`, [{ end: "rate_limit" }]);
    assert.equal((await request(box.listener, "POST", `kuvo/sessions/${id}/send`, { id: "msg_geminiWork", words: `Work on ${id}`, delivery: "steer" }, headers, 45000)).status, 200);
    await box.idles(id, 1, "Its turn never ended at the limit.");
    // Its stop goes on at the reset agy's server named for the Gemini group, which counts its model.
    let last;
    const stopped = await until(async () => { last = await queue(); return last.limit?.goesOn === "reset" && last; },
      () => `It never knew the reset: ${JSON.stringify(last?.limit)}\n${box.log()}`, 30000, 100);
    assert.equal(stopped.limit.scope, "model");
    assert.equal(Math.floor(stopped.limit.resetsAt / 1000), Math.floor(reset / 1000), JSON.stringify(stopped.limit));
    assert.match(stopped.limit.said.status, /^Goes on (at|tomorrow at) \d\d:\d\d$/);
    assert.match(stopped.limit.said.countdown, /^in \d+m$/);
    assert.ok(http.methods.includes("RetrieveUserQuotaSummary") && http.methods.includes("GetUserStatus"), http.methods.join());
    // What's sent meanwhile waits, and goes by itself at the reset, not before.
    const answer = await request(box.listener, "POST", `kuvo/sessions/${id}/send`, { id: "msg_geminiNext", words: "Then the docs.", delivery: "steer" }, headers, 45000);
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json, { waits: true, line: stopped.line });
    const told = async () => (await box.rows(id)).filter(row => row.type === "user" && (row.text ?? "").includes("Then the docs.")).length;
    await until(async () => await told() === 1, () => `What waited never went.\n${box.log()}`, 90000, 200);
    assert.ok(Date.now() >= reset, "It went before the reset");
    assert.deepEqual(http.cloud, [], "Nothing went to Google's cloud");
  });
});
