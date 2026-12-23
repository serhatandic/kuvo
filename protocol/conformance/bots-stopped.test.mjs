// When a bot shows it stopped (PROTOCOL.md, "What a bot is doing now"; #5678): only for its own
// conversation, whose last turn stopped on an error or a limit and that hasn't run since. A
// session it started that failed shows on that session's row and leaves the bot idle; at work, a
// retry too, beats stopped; and a turn that ran again leaves it stopped no longer, read or not.
// Real: the resident, a bot made through it, its coding agent's turns and the session list.
// Claude Code's stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { provider as claude, result, scriptedClaude, streams } from "./claude.mjs";

const headers = { "x-kuvo-from": "app" };
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
const said = text => streams("$UUID", [{ type: "text", text }]);

test("a bot shows it stopped only where its own conversation did, never while it's at work", { timeout: 240000 }, async () => {
  const harness = await scriptedClaude({});
  try {
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    let listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const model = { providerID: claude, id: "opus" };
    await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === claude && each.id === "opus"),
      "Claude Code's model was never offered.", 45000, 250);
    const made = await ask("POST", "kuvo/bots", { name: "Scout", model, request: "bots-stopped-request" });
    assert.equal(made.status, 201, made.text);
    const { bot } = made.json;
    const own = bot.session;
    const now = async () => (await ask("GET", "kuvo/bots")).json?.bots?.find(each => each.id === bot.id)?.now;
    const facts = async id => (await ask("GET", "kuvo/sessions/list")).json?.sessions?.[id];
    const told = async () => JSON.stringify({ now: await now(), own: await facts(own), work: await facts(work) });
    const becomes = async (wanted, why, ms = 30000) => {
      let last;
      await until(async () => { last = await now(); return last && wanted(last); }, () => `${why}: ${JSON.stringify(last)} ${harness.log().slice(-2000)}`, ms, 100);
      return last;
    };
    const atWork = state => state === "working" || state === "thinking";
    const seen = async () => assert.equal((await ask("POST", `kuvo/bots/${bot.id}/seen`, {})).status, 200);
    await harness.idles(own, 1, "It never greeted you.");
    await until(async () => !atWork((await now())?.state), "The greeting never finished.");
    await seen();
    await becomes(now => now.state === "idle", "Seen greeting left the bot done");

    // A session it started, kept for it (`bot`), stops on an error: its row says so, the bot doesn't.
    const work = "ses_scoutWork";
    await harness.stop();
    const folder = path.join(harness.home, "projects", "scout-work");
    fs.mkdirSync(folder, { recursive: true });
    harness.seed(work, { directory: folder, metadata: { kuvo: { bot: bot.id } } });
    listener = await harness.start();
    harness.script("Break the build", [...said("Trying."), result(["$UUID"], "error_during_execution", { errors: ["Something broke."] })]);
    await harness.prompt(work, "Break the build");
    await harness.idles(work, 1);
    const failed = await until(async () => {
      const row = await facts(work);
      return row?.blocked === "error" && row;
    }, async () => `Its row never said it stopped: ${await told()}`, 30000, 100);
    // A failed child turn is not news for its bot (04eff74da4). Its own row
    // must still show it stopped, without making the bot stopped or done.
    const unread = await becomes(now => now.state === "idle" && now.finished >= failed.updated, "A failed child made the bot stopped or done");
    assert.equal(unread.blocked, undefined, JSON.stringify(unread));
    await seen();
    await becomes(now => now.state === "idle", "Seen, it stayed");

    // Its own conversation stops on an error: stopped, until it runs again.
    harness.script("Break it", [...said("Trying."), result(["$UUID"], "error_during_execution", { errors: ["Something broke."] })]);
    await harness.prompt(own, "Break it");
    await harness.idles(own, 2);
    const stopped = await becomes(now => now.state === "blocked", "Its own conversation stopped and it didn't say so");
    assert.equal(stopped.blockedBy, "error", JSON.stringify(stopped));
    const row = (await ask("GET", "kuvo/bots")).json.bots.find(each => each.id === bot.id);
    assert.deepEqual([row.line?.words, row.mark], ["Stopped on an error", { kind: "blocked", words: "Blocked" }], JSON.stringify(row));

    // It runs again: at work while it runs, and stopped no longer once its turn ends well, read or not.
    harness.script("Go on", [...said("On it."), { until: "go-on" }, ...said("Done."), result(["$UUID"])]);
    await harness.prompt(own, "Go on");
    try {
      await becomes(now => atWork(now.state), "Running again, it still said");
    } finally {
      harness.go("go-on");
    }
    await harness.idles(own, 3);
    const after = await becomes(now => now.state === "done", "Its turn ended well and it didn't show done");
    assert.equal(after.blocked, undefined, JSON.stringify(after));
    await seen();
    await becomes(now => now.state === "idle", "Seen after it ran again, it stayed");

    // Its own conversation retrying a while (an overloaded model): its row says what blocks it, but
    // the bot is at work.
    const retry = attempt => ({ type: "system", subtype: "api_retry", attempt, max_retries: 10, error_status: 529, error: "overloaded" });
    harness.script("Keep trying", [retry(1), retry(2), { until: "retry-ends" }, ...said("Through."), result(["$UUID"])]);
    await harness.prompt(own, "Keep trying");
    try {
      await until(async () => (await facts(own))?.blocked === "error", async () => `Its row never said it was retrying: ${await told()}`, 30000, 100);
      const retrying = await now();
      assert.ok(atWork(retrying.state), `Retrying, it said ${JSON.stringify(retrying)}`);
    } finally {
      harness.go("retry-ends");
    }
    await harness.idles(own, 4);
    await seen();
    await becomes(now => now.state === "idle", "Seen after its retry, it stayed");

    // A limit stops it: it says so.
    const limited = { type: "rate_limit_event", rate_limit_info: { status: "rejected", rateLimitType: "five_hour", resetsAt: Math.floor(Date.now() / 1000) + 3600 } };
    harness.script("Use it up", [...said("Starting."), limited, result(["$UUID"], "error_during_execution")]);
    await harness.prompt(own, "Use it up");
    await harness.idles(own, 5);
    const limit = await becomes(now => now.state === "blocked", "A limit stopped it and it didn't say so");
    assert.equal(limit.blockedBy, "limit", JSON.stringify(limit));
  } catch (error) {
    throw new Error([error.message, harness.log()].join("\n"), { cause: error });
  } finally {
    await harness.close();
  }
});

// Your other computer shows the bot as its own computer says it (`elsewhere` in `kuvo/bots`): a
// session it started that failed doesn't make it stopped there either, and at work beats stopped,
// even where its own computer is from before that (Kuvo Code beta.61, as KUVO_LEAD_BIN): Studio runs
// KUVO_LEAD_BIN (this build by default), Lab this build.
const leadFile = process.env.KUVO_LEAD_BIN || process.env.KUVO_BOX_BIN;
const lead = fs.existsSync(leadFile ?? "") ? boxBinary(leadFile) : null;
const leadIsThis = !process.env.KUVO_LEAD_BIN || process.env.KUVO_LEAD_BIN === process.env.KUVO_BOX_BIN;

test("another computer shows a bot as stopped only as its own computer does, and at work first", { timeout: 180000, skip: !lead && "no box to run" }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio", lead);
  const lab = await computer("Lab");
  const id = "bot_far1", own = "ses_botfar1", work = "ses_farWork";
  const folder = path.join(studio.home, "bots", id);
  const at = "2026-10-01T09:00:00Z";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name: "Far", job: "Reads the news", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), own);
  write(path.join(folder, "MEMORY.md"), "# Far's memory\n");
  studio.agents.seed(own, { title: "Far", directory: folder });
  const project = path.join(studio.home, "projects", "far-work");
  fs.mkdirSync(project, { recursive: true });
  studio.agents.seed(work, { title: "Far's work", directory: project, metadata: { kuvo: { bot: id } } });
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, headers);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const ask = lab.connect(await lab.start().ready());
  const seen = {};
  const here = async () => (seen.here = (await main("GET", "kuvo/bots", undefined, headers)).json?.bots?.find(each => each.id === id)?.now);
  const listed = async () => (await ask("GET", "kuvo/bots", undefined, headers)).json?.elsewhere?.find(each => each.id === id);
  const there = async () => (seen.there = (await listed())?.now);
  const told = why => () => `${why}: ${JSON.stringify(seen)}`;
  await until(there, told("Lab never listed Far"), 90000, 250);
  const said = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
  const send = (session, words) => main("POST", `kuvo/sessions/${session}/send`, { id: `msg_${words.replace(/\W/g, "")}`, words, delivery: "steer" }, headers);

  // A session it started fails: its row says so, and the bot is idle, here and there (a failed
  // child turn is not news for its bot).
  studio.agents.script("Break the build", [said("Trying."), { error: { code: -32603, message: "Something broke." } }]);
  assert.equal((await send(work, "Break the build")).status, 200);
  await until(async () => (seen.row = (await main("GET", "kuvo/sessions/list", undefined, headers)).json?.sessions?.[work])?.blocked === "error", told("Its row never said it stopped"), 30000, 100);
  if (leadIsThis) {
    const idleAfterFailure = now => now?.state === "idle" && now.finished >= seen.row.updated;
    await until(async () => idleAfterFailure(await here()), told("Studio didn't show Far idle"), 30000, 100);
    await until(async () => idleAfterFailure(await there()), told("Lab didn't show Far idle"), 60000, 250);
  }

  // Only that session at work: one at work, here and there, and the bot itself rests. (A box from
  // before that says the session's work as the bot's.)
  studio.agents.script("Fix the build", [said("On it."), { until: "work-goes-on" }, said("Fixed.")]);
  assert.equal((await send(work, "Fix the build")).status, 200);
  try {
    const one = now => now?.working === 1 && (!leadIsThis || now.state === "idle");
    await until(async () => one(await here()), told("Studio didn't show Far resting with one at work"), 30000, 100);
    await until(async () => one(await there()), told("Lab didn't show Far resting with one at work"), 60000, 250);
    const row = await listed();
    assert.deepEqual([row.line?.words, row.mark], ["1 at work · Studio", { kind: "atWork", words: "At work" }], JSON.stringify(row));
  } finally {
    studio.agents.go("work-goes-on");
  }
  await until(async () => (await here())?.working === 0 && (await there())?.working === 0, told("Its session's work never ended"), 60000, 250);

  // Its own conversation at work: at work here and there, whatever Studio's box ranks first.
  studio.agents.script("Keep at it", [said("On it."), { until: "far-goes-on" }, said("Done.")]);
  assert.equal((await send(own, "Keep at it")).status, 200);
  const atWork = now => ["working", "thinking"].includes(now?.state);
  try {
    if (leadIsThis) await until(async () => atWork(await here()), told("Studio didn't show Far at work"), 30000, 100);
    await until(async () => atWork(await there()), told("Lab didn't show Far at work"), 60000, 250);
    const row = await listed();
    assert.deepEqual([row.line?.words, row.mark], ["1 at work · Studio", { kind: "atWork", words: "At work" }], JSON.stringify(row));
  } finally {
    studio.agents.go("far-goes-on");
  }
});
