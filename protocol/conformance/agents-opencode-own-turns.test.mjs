// Turns OpenCode begins by itself: a command it left running ends after the turn that started it,
// and OpenCode goes on with nothing sent to it. The conversation follows that run as any other
// turn, also once its thread was let go, and what's sent next goes once.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";
import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

const binary = boxBinary();
const skip = process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";

async function scripted(check, extra = {}, model = {providerID: "opencode-agent", id: "default"}, settings = {}) {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, {recursive: true});
  const log = path.join(root, "heard.jsonl");
  const env = {...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", ...extra};
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, {mode: 0o755});
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), JSON.stringify(settings));
  const heard = kind => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [])
    .filter(row => !kind || row.kind === kind);
  const server = () => JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
  const relay = await localRelay();
  let box;
  try {
    box = startBox({binary, home, env, relay});
    const listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, {"x-kuvo-from": "app"}, 45000);
    const started = await call("POST", "kuvo/sessions", {folder: work, model, approval: "askFirst"});
    assert.equal(started.status, 200, started.text);
    const session = started.json.info?.id ?? started.json.id;
    const route = `kuvo/sessions/${session}`;
    const said = async () => `${JSON.stringify(await rows())}\n${JSON.stringify(heard())}\n${box.log()}`;
    const rows = async () => (await call("GET", `kuvo/agents/api/session/${session}/message?order=asc`)).json?.data ?? [];
    const working = async () => Boolean((await call("GET", "kuvo/agents/api/session/active")).json?.data?.[session]);
    const waits = async (ready, what, timeout = 30000) => {
      try { return await until(ready, what, timeout); } catch (error) { throw new Error(`${error.message}\n${await said()}`, {cause: error}); }
    };
    const send = async (id, delivery = "steer") => {
      const sent = await call("POST", route + "/send", {id, words: `The words of ${id}.`, delivery});
      assert.equal(sent.status, 200, sent.text);
    };
    const ended = count => waits(async () => {
      const all = await rows();
      return all.filter(row => row.type === "idle").length === count && !(await working()) && all;
    }, `The conversation did not end ${count} turns.`);
    const asks = async () => (await call("GET", route + "/asks")).json?.asks ?? [];
    // What OpenCode itself does, with no word from the box.
    const native = async (at, body) => {
      const done = await fetch(`http://127.0.0.1:${server().port}/api/session${at}`, {
        method: "POST", headers: {"content-type": "application/json"}, body: JSON.stringify(body ?? {}),
      });
      assert.equal(done.status, 200);
      return done.json();
    };
    const own = () => heard("created").find(row => row.session === session)?.session ?? heard("created")[0].session;
    await check({call, route, home, session, log, heard, rows, working, waits, send, ended, asks, native,
      shell: (what, body, id = own()) => native(`/${id}/fixture-shell-${what}`, body)});
  } finally {
    let pid;
    try { pid = server().pid; } catch {}
    await box?.stop();
    if (pid) await stopPids([pid]);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, {recursive: true, force: true});
  }
}

const byItself = rows => rows.filter(row => row.metadata?.source === "agent");
const outcomes = rows => rows.filter(row => row.type === "idle").map(row => row.outcome);
const prompts = (heard, id) => heard("prompt").filter(row => row.id === id).length;

for (const wake of [true, false]) {
  test(`OpenCode Go weekly limit holds a ${wake ? "wake-up until a model change" : "user message until reset"}`, {skip, timeout: 90000}, async () => {
    const model = {providerID: "opencode-go", id: "deepseek-v4.1-flash"};
    await scripted(async ({call, route, session, log, heard, waits, send, ended}) => {
      const queue = async () => (await call("GET", route + "/queue?items=1")).json;
      write(log + ".failure", JSON.stringify({
        type: "provider.go-limit",
        message: wake ? "OpenCode Go weekly usage limit reached. Switch to a free model, or turn on Extra Usage on the Go page in OpenCode Console to keep going." : "Allowance exhausted.",
        response: {body: JSON.stringify({name: "GoUsageLimitError", limitName: "weekly"})},
        ...(wake ? {} : {status: 402, retryAfterMs: 5000}),
      }));
      if (wake) {
        const path = `kuvo/wakes/${session}`;
        assert.equal((await call("POST", path, {due: Math.floor(Date.now() / 1000) + 3600, note: "Check the build."})).status, 200);
        const [scheduled] = (await call("GET", path)).json.wakes;
        assert.equal((await call("POST", path + "/now", {wake: scheduled.id})).status, 200);
      } else {
        await send("msg_work");
      }
      const rows = await ended(1);
      const idle = rows.find(row => row.type === "idle");
      assert.equal(idle.metadata?.kuvo?.limit?.scope, "plan", JSON.stringify(idle));
      const held = await waits(async () => {
        const state = await queue();
        return state.paused && state.limit;
      }, "The queue did not keep the limit.");
      assert.equal(held.scope, "plan");
      const [original] = heard("prompt");
      assert.equal(heard("prompt").length, 1);
      if (wake) {
        const picked = await call("POST", `kuvo/agents/api/session/${session}/model`, {model: {...model, id: "other"}});
        assert.equal(picked.status, 200, picked.text);
      } else {
        assert.equal(held.goesOn, "reset");
        assert.equal(held.resetsAt, idle.metadata.kuvo.limit.resetsAt);
        assert.ok(held.resetsAt > Date.now());
        await send("msg_next");
        const waiting = await waits(async () => {
          const {items} = await queue();
          return items.length && items;
        }, "The next message did not wait.");
        assert.deepEqual(waiting.map(item => item.id), ["msg_next"]);
        assert.equal(heard("prompt").length, 1);
      }
      assert.deepEqual(outcomes(await ended(2)), ["failed", "succeeded"]);
      assert.equal(prompts(heard, original.id), 1);
      assert.equal(heard("prompt").length, 2);
      const retained = heard("prompt")[1].context.filter(row => row.type === "user");
      assert.deepEqual(retained.map(row => row.id), [original.id]);
      if (!wake) assert.equal(prompts(heard, "msg_next"), 1);
      await waits(async () => (await queue()).paused === false, "The queue stayed paused.");
    }, {}, model);
  });
}

test("OpenCode receives tool decisions and web search consent on their original requests", {skip, timeout: 90000}, async () => {
  const actions = ["websearch", "new_tool"];
  // (In Settings: the box makes a conversation's own rules from those again whenever it starts.)
  const permissions = actions.map(action => ({action, resource: "*", effect: "ask"}));
  await scripted(async ({call, route, session, heard, waits, send, ended, asks, shell}) => {
    await send("msg_first");
    let turns = 1;
    await ended(turns);
    const answer = async (kind, body) => {
      const ask = await waits(async () => (await asks())[0], "No ask.");
      assert.equal(ask.kind, kind);
      assert.equal(ask.session, session);
      if (kind === "permission") {
        const choices = ask.choices.map(choice => choice.answer);
        for (const key of ["once", "always", "reject"]) assert.ok(choices.includes(key), key);
      }
      const result = await call("POST", `${route}/asks/${encodeURIComponent(ask.id)}`, body);
      assert.equal(result.status, 200, result.text);
      assert.equal(outcomes(await ended(++turns)).at(-1), "succeeded");
      assert.deepEqual(await asks(), []);
    };
    for (const action of actions) {
      const id = "per_" + action, decision = action === "websearch" ? "once" : "reject";
      await shell("ended", {report: "msg_" + action, ask: id, words: "Done.",
        permission: {action, resources: ["query"], save: ["*"], metadata: {query: "query"}}});
      await answer("permission", {answer: decision});
      assert.deepEqual(heard("permission").at(-1), {kind: "permission", id, decision});
    }
    const form = {id: "frm_search", title: "Web Search", metadata: {kind: "websearch.provider"},
      fields: [{key: "choice", type: "string", required: true, custom: false,
        options: ["allow", "choose", "disable"].map(value => ({value, label: value}))}]};
    await shell("ended", {report: "msg_consent", form, words: "Done."});
    await answer("permission", {answer: "always"});
    await shell("ended", {report: "msg_unknown", words: "Done.", form: {id: "frm_other", fields: []}});
    await answer("other", {dismiss: true});
    assert.deepEqual(heard("form"), [
      {kind: "form", method: "POST", op: "form/frm_search/reply", body: {answer: {choice: "allow"}}},
      {kind: "form", method: "DELETE", op: "form/frm_other", body: {}},
    ]);
  }, {}, undefined, {permissions});
});

test("an ended command's turn shows with its ask and its tool, and the wake after it goes once", {skip, timeout: 90000}, async () => {
  await scripted(async ({call, route, heard, rows, working, waits, send, ended, asks, native, shell}) => {
    await send("msg_first");
    await ended(1);
    // Neither a command still running nor another session's ended one begins a turn here.
    await shell("running");
    const other = (await native("", {location: {directory: "/elsewhere"}})).data.id;
    await shell("ended", {report: "msg_elsewhere", words: "Another program's answer."}, other);
    assert.equal(await working(), false, "A running command showed as a turn.");

    await shell("ended", {report: "msg_ended", ask: "per_own", words: "The build passed."});
    const [ask] = await waits(async () => {
      const open = await asks();
      return open.length && open;
    }, "Its request never reached the conversation.");
    assert.match(JSON.stringify(ask), /touch built\.txt/);
    assert.equal(await working(), true);
    // A wake that comes meanwhile waits for the turn's end.
    await send("msg_wake", "queue");
    assert.equal(prompts(heard, "msg_wake"), 0);
    const answered = await call("POST", `${route}/asks/${encodeURIComponent(ask.id)}`, {answer: "once"});
    assert.ok(answered.status < 300, answered.text);

    const done = await ended(3);
    assert.deepEqual(outcomes(done), ["succeeded", "succeeded", "succeeded"]);
    assert.deepEqual(heard("permission"), [{kind: "permission", id: "per_own", decision: "once"}]);
    assert.equal(byItself(done).length, 1, JSON.stringify(done));
    const tool = done.flatMap(row => row.content ?? []).find(part => part.type === "tool" && part.id === "call_own");
    assert.equal(tool?.state?.status, "completed", JSON.stringify(done));
    const told = done.findIndex(row => JSON.stringify(row).includes("The build passed."));
    assert.ok(told >= 0 && told < done.findIndex(row => row.id === "msg_wake"), JSON.stringify(done));

    // The same report told again begins nothing.
    await shell("ended", {report: "msg_ended"});
    await send("msg_last");
    const all = await ended(4);
    assert.equal(byItself(all).length, 1);
    assert.ok(!JSON.stringify(all).includes("Another program's answer."));
    for (const id of ["msg_first", "msg_wake", "msg_last"]) {
      assert.equal(prompts(heard, id), 1, id);
      assert.equal(all.filter(row => row.id === id).length, 1, id);
    }
    assert.deepEqual(heard("interrupt"), [], "Something was stopped.");
    assert.deepEqual(await asks(), []);
    assert.equal((await rows()).length, all.length);
  });
});

test("an ended command's turn shows after the conversation was let go", {skip, timeout: 90000}, async () => {
  await scripted(async ({log, heard, waits, send, ended, native, shell}) => {
    await send("msg_first");
    await ended(1);
    // Another session keeps OpenCode running. Only once no conversation holds its server does the
    // box ask, again and again, whether anything on it still works.
    const other = (await native("", {location: {directory: "/elsewhere"}})).data.id;
    await native(`/${other}/fixture-busy`);
    write(log + ".active-reads", "");
    await waits(() => heard("active-read").length >= 2, "The quiet conversation was never let go.", 45000);

    await shell("ended", {report: "msg_ended", words: "The build passed."});
    const done = await ended(2);
    assert.equal(byItself(done).length, 1, JSON.stringify(done));
    assert.ok(JSON.stringify(done).includes("The build passed."));
    await send("msg_wake");
    const all = await ended(3);
    assert.equal(prompts(heard, "msg_wake"), 1);
    assert.equal(all.filter(row => row.id === "msg_wake").length, 1);
    assert.deepEqual(outcomes(all), ["succeeded", "succeeded", "succeeded"]);
    assert.deepEqual(heard("interrupt"), []);
  }, {KUVO_TEST_AGENT_IDLE_MS: "1500"});
});

test("Stop ends an ended command's turn and the next one, until the next wake", {skip, timeout: 90000}, async () => {
  await scripted(async ({call, route, heard, waits, send, ended, asks, shell}) => {
    const stopped = () => heard("interrupt").filter(row => row.wasActive).length;
    await send("msg_first");
    await ended(1);
    await shell("ended", {report: "msg_ended", ask: "per_own", words: "Never said."});
    await waits(async () => (await asks()).length, "Its request never reached the conversation.");
    const stop = await call("POST", route + "/stop", {});
    assert.ok(stop.status < 300, stop.text);
    assert.deepEqual(outcomes(await ended(2)), ["succeeded", "interrupted"]);
    assert.equal(stopped(), 1);
    assert.deepEqual(await asks(), []);
    assert.deepEqual(heard("permission"), [], "Stop answered its request.");

    // Stopped by you, the conversation stays so: a command that ends later begins nothing.
    await shell("ended", {report: "msg_later", hold: true});
    await waits(() => stopped() === 2, "A turn nobody sees went on.");
    const quiet = await ended(2);
    assert.equal(byItself(quiet).length, 1, JSON.stringify(quiet));

    await send("msg_wake");
    await ended(3);
    assert.equal(prompts(heard, "msg_wake"), 1);
    await shell("ended", {report: "msg_again", words: "The build passed."});
    const all = await ended(4);
    assert.deepEqual(outcomes(all), ["succeeded", "interrupted", "succeeded", "succeeded"]);
    assert.equal(byItself(all).length, 2);
    assert.equal(all.filter(row => row.id === "msg_wake").length, 1);
    assert.ok(JSON.stringify(all).includes("The build passed."));
    assert.equal(stopped(), 2);
  });
});

// A turn left under way (`.hold`) that leaves a command running, then ends.
async function leavesACommand({log, heard, waits, send, ended, native, shell, session}) {
  write(log + ".hold", "");
  await send("msg_first");
  await waits(() => heard("prompt").length === 1, "The first message never arrived.");
  await shell("left", {});
  await native(`/${session}/fixture-end`, {words: "It runs."});
  await ended(1);
}

test("a run whose first step comes late after its command's end stays the only one, and asks", {skip, timeout: 90000}, async () => {
  await scripted(async context => {
    const {call, route, heard, waits, ended, asks, shell} = context;
    await leavesACommand(context);
    // OpenCode goes on at once, and its model takes a while to begin.
    await shell("ended", {report: "msg_ended", ask: "per_late", words: "The build passed.", delay: 3000});
    const [ask] = await waits(async () => {
      const open = await asks();
      return open.length && open;
    }, "Its request never reached the conversation.", 15000);
    const answered = await call("POST", `${route}/asks/${encodeURIComponent(ask.id)}`, {answer: "once"});
    assert.ok(answered.status < 300, answered.text);
    const done = await ended(2);
    assert.deepEqual(heard("permission"), [{kind: "permission", id: "per_late", decision: "once"}]);
    assert.equal(byItself(done).length, 1, JSON.stringify(done));
    assert.equal(heard("prompt").length, 1, "Kuvo began a second run for the same command.");
    assert.ok(JSON.stringify(done).includes("The build passed."));
  });
});

test("an ask a feed gap hid is shown once, however often it's read, and its answer gets there", {skip, timeout: 90000}, async () => {
  await scripted(async ({call, route, log, session, heard, waits, send, ended, asks, rows, native}) => {
    // Seeing the same card (or none) before the new feed has caught up proves nothing.
    // OpenCode sends these words only when Kuvo reads the permission again on that feed.
    const readAgain = async words => {
      await native(`/${session}/fixture-drop-feed`, {ask: "per_hidden", words});
      await waits(async () => JSON.stringify(await rows()).includes(words),
        `The conversation never caught up after the gap: ${words}`, 4000);
    };
    write(log + ".hold", "");
    await send("msg_first");
    await waits(() => heard("prompt").length === 1, "The first message never arrived.");
    await native(`/${session}/fixture-ask`, {ask: "per_hidden", gap: true, stale: true, failures: 2});
    const first = await waits(async () => {
      const open = await asks();
      return open.length && open;
    }, "The hidden request never reached the conversation.", 15000);
    assert.equal(first.length, 1);
    // Read again after another gap, it's still the one card.
    await readAgain("Still waiting for permission.");
    assert.deepEqual((await asks()).map(ask => ask.id), [first[0].id]);
    const answered = await call("POST", `${route}/asks/${encodeURIComponent(first[0].id)}`, {answer: "once"});
    assert.ok(answered.status < 300, answered.text);
    await waits(() => heard("permission").length, "Its answer never got there.");
    // OpenCode still lists it as it's read once more: it's answered, and stays so.
    await readAgain("The answer arrived.");
    assert.deepEqual(await asks(), []);
    assert.deepEqual(heard("permission-failed").map(row => row.decision), ["once", "once"]);
    assert.deepEqual(heard("permission"), [{kind: "permission", id: "per_hidden", decision: "once"}]);
    await native(`/${session}/fixture-end`, {words: "Done."});
    await ended(1);
  });
});

test("the person's Send Now stops a turn under way, and the message goes next", {skip, timeout: 90000}, async () => {
  await scripted(async ({call, route, log, heard, waits, native, session, send, ended}) => {
    write(log + ".hold", "");
    await send("msg_long");
    await waits(() => prompts(heard, "msg_long") === 1, "The first message never arrived.");
    await send("msg_waits", "queue");
    await send("msg_now", "now");
    await waits(() => prompts(heard, "msg_now") === 1, "The message never reached it.", 10000);
    assert.equal(heard("interrupt").filter(row => row.wasActive).length, 1);
    await native(`/${session}/fixture-end`, {words: "Did that."});
    await waits(() => prompts(heard, "msg_waits") === 1, "What waited never went.");
    await native(`/${session}/fixture-end`, {words: "And that."});
    const rows = await ended(3);
    assert.deepEqual(rows.filter(row => row.type === "idle").map(row => [row.outcome, row.reason]),
      [["interrupted", "superseded"], ["succeeded", undefined], ["succeeded", undefined]]);
    assert.deepEqual(["msg_long", "msg_now", "msg_waits"].map(id => prompts(heard, id)), [1, 1, 1]);
    assert.equal((await call("GET", route + "/queue?items=1")).json.paused, false);
  });
});

test("a message behind a run nobody follows shows what that run asks, and none of what it does", {skip, timeout: 90000}, async () => {
  await scripted(async context => {
    const {call, route, heard, rows, waits, send, ended, asks, shell} = context;
    await leavesACommand(context);
    // The feed breaks as the run begins, so no turn of Kuvo's follows it.
    await shell("ended", {report: "msg_ended", ask: "per_older", words: "The older run's words.", gap: true});
    await send("msg_next", "now");
    const [ask] = await waits(async () => {
      const open = await asks();
      return open.length && open;
    }, "The older run's request never reached the conversation.", 15000);
    // Longer than an unstarted message is waited for: the card stays while it waits for you.
    await new Promise(resolve => setTimeout(resolve, 5000));
    assert.deepEqual((await asks()).map(each => each.id), [ask.id]);
    assert.deepEqual(heard("interrupt"), []);
    const answered = await call("POST", `${route}/asks/${encodeURIComponent(ask.id)}`, {answer: "reject"});
    assert.ok(answered.status < 300, answered.text);
    await waits(() => heard("permission").length, "Its answer never got there.");
    await waits(async () => JSON.stringify(await rows()).includes("Answered."), "The message behind it never ran.");
    const done = await waits(async () => {
      const all = await rows();
      return all.at(-1)?.type === "idle" && all;
    }, "Its turn never ended.");
    assert.deepEqual(heard("permission"), [{kind: "permission", id: "per_older", decision: "reject"}]);
    assert.equal(prompts(heard, "msg_next"), 1);
    assert.ok(!JSON.stringify(done).includes("The older run's words."), JSON.stringify(done));
    assert.ok(outcomes(done).every(outcome => outcome === "succeeded"), JSON.stringify(outcomes(done)));
    assert.deepEqual(await asks(), []);
  }, {KUVO_TEST_TURN_START_MS: "3000"});
});

test("Send Now leaves a first message still in OpenCode's inbox to OpenCode", {skip, timeout: 90000}, async () => {
  await scripted(async ({log, heard, waits, send}) => {
    write(log + ".start-stall", "");
    await send("msg_stalled");
    await waits(() => heard("start-stalled").length, "OpenCode didn't admit the first message.");
    await send("msg_now", "now");
    const next = await waits(() => heard("prompt").find(row => row.id === "msg_now"), "The next message never arrived.");
    assert.equal(prompts(heard, "msg_stalled"), 1);
    assert.deepEqual(heard("take-back"), []);
    assert.ok(!next.text.includes("The words of msg_stalled."), next.text);
  });
});

test("Stop during a retry leaves a receipted first message in OpenCode's inbox", {skip, timeout: 90000}, async () => {
  await scripted(async ({log, heard, waits, send, call, route, rows, ended}) => {
    await send("msg_before");
    await ended(1);
    write(log + ".start-stall", "");
    write(log + ".exit-after-admitting", "");
    await send("msg_stalled");
    await waits(async () => (await rows()).some(row => row.metadata?.kuvo?.nativeAttempt),
      "The lost OpenCode process didn't lead to a retry.");
    const stop = await call("POST", route + "/stop", {});
    assert.equal(stop.status, 200, stop.text);
    await ended(2);
    await send("msg_next");
    const next = await waits(() => heard("prompt").find(row => row.id === "msg_next"), "The next message never arrived.");
    assert.equal(prompts(heard, "msg_stalled"), 1);
    assert.deepEqual(heard("take-back"), []);
    assert.ok(!next.text.includes("The words of msg_stalled."), next.text);
  }, {KUVO_TEST_RETRY_MS: "60000"});
});

test("Losing only the first POST response doesn't repeat an accepted OpenCode request", {skip, timeout: 60000}, async () => {
  await scripted(async ({send, ended, heard, call, route}) => {
    await send("msg_lostresponse");
    const first = await ended(1);
    assert.equal(first.find(row => row.type === "idle").outcome, "succeeded");
    assert.deepEqual((await call("GET", route + "/queue?items=1")).json.items ?? [], []);
    await send("msg_next");
    await ended(2);
    assert.equal(heard("prompt").filter(row => row.text.includes("The words of msg_lostresponse.")).length, 1);
  });
});

test("A lost POST without a receipt stays unconfirmed until Send Again", {skip, timeout: 60000}, async () => {
  await scripted(async ({send, ended, heard, call, route, log, waits}) => {
    await send("msg_noreceipt");
    await ended(1);
    const waiting = async () => (await call("GET", route + "/queue?items=1")).json.items ?? [];
    await waits(async () => (await waiting()).some(item => item.id === "msg_noreceipt" && /not confirmed/.test(item.deliveryLine)),
      "The unconfirmed message did not stay in the queue.", 6000);
    await send("msg_other");
    await ended(2);
    const count = () => heard("prompt").filter(row => row.text.includes("The words of msg_noreceipt.")).length;
    assert.equal(count(), 1);
    write(log + ".allow", "yes");
    const again = await call("POST", route + "/queue/msg_noreceipt/now", {});
    assert.equal(again.status, 200, again.text);
    await waits(async () => count() === 2 && !(await waiting()).length, "Send Again didn't settle the start.");
  });
});
