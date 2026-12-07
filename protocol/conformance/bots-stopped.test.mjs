// When a bot shows it stopped (PROTOCOL.md, "What a bot is doing now"; #5678): only for its own
// conversation, whose last turn stopped on an error or a limit and that hasn't run since. A
// session it started that failed shows on that session's row and leaves the bot done; at work, a
// retry too, beats stopped; and a turn that ran again leaves it stopped no longer, read or not.
// Real: the resident, a bot made through it, its coding agent's turns and the session list.
// Claude Code's stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { request, until, write } from "./adapter.mjs";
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
    await until(async () => (await facts(work))?.blocked === "error", async () => `Its row never said it stopped: ${await told()}`, 30000, 100);
    const unread = await becomes(now => now.state === "done", "A session it started that failed made it stopped, not done");
    assert.equal(unread.blocked, undefined, JSON.stringify(unread));
    await seen();
    await becomes(now => now.state === "idle", "Seen, it stayed");

    // Its own conversation stops on an error: stopped, until it runs again.
    harness.script("Break it", [...said("Trying."), result(["$UUID"], "error_during_execution", { errors: ["Something broke."] })]);
    await harness.prompt(own, "Break it");
    await harness.idles(own, 2);
    const stopped = await becomes(now => now.state === "blocked", "Its own conversation stopped and it didn't say so");
    assert.equal(stopped.blockedBy, "error", JSON.stringify(stopped));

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
