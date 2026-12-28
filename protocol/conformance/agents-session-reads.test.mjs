// A coding-agent conversation as the app reads and changes it outside its turns: which have a run
// under way (`kuvo/agents/api/session/active`), one with its context and where it's summarized
// (`kuvo/agents/api/session/:id`), and its model (`POST …/:id/model`). Real: the box and its
// sessions. Stand-in: Codex.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { openLine, readJSON, request, until, write } from "./adapter.mjs";
import { askFirst, scriptedClaude, streams, result, texts } from "./claude.mjs";
import { agentsOn, providers, scriptedAcp } from "./acp.mjs";
import { provider, scriptedCodex } from "./codex.mjs";

const headers = { "x-kuvo-from": "app" };

async function withCodex(prepare, check) {
  const codex = await scriptedCodex();
  try {
    prepare(codex);
    await codex.start();
    const ask = async (method, route, body) => request(codex.listener, method, route, body, headers, 30000);
    await check(codex, ask);
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
}

test("which conversations have a run under way: one while its turn runs, not once it's over", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.script("keep working", [{ until: "turn-go" }, ["item/completed", { item: { type: "agentMessage", id: "a1", text: "Done." } }]]);
    codex.seed("ses_active");
    codex.seed("ses_resting");
  }, async (codex, ask) => {
    const turn = "msg_active_turn";
    await codex.prompt("ses_active", "keep working", { id: turn });
    // The running set and the activity listener see the start independently.
    // Check the turn on first sight, then wait for its line while Codex is held.
    const checkBusy = (reply, extra = {}) => {
      const { activity, ...run } = reply.data.ses_active;
      assert.deepEqual({ ...reply, data: { ...reply.data, ses_active: run } },
        { data: { ses_active: { type: "busy", turn } }, ...extra });
      return activity;
    };
    const checkActivity = activity => {
      assert.equal(activity.phase, "thinking");
      assert.equal(activity.mark, "think");
      assert.ok(typeof activity.title === "string" && activity.title.length > 0);
      assert.ok(Number.isSafeInteger(activity.order) && activity.order > 0);
      assert.equal(activity.steps, 0);
      const { line } = activity;
      assert.equal(line.step, "thinking");
      assert.equal(line.running, false);
      assert.equal(line.nods, 0);
      assert.ok(["start", "think"].includes(line.look));
      assert.ok(Number.isSafeInteger(line.elapsed) && line.elapsed >= 0);
      assert.equal(activity.elapsed, line.elapsed);
    };
    const activity = await until(async () => {
      const answer = await ask("GET", "kuvo/agents/api/session/active");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data.ses_active && checkBusy(answer.json);
    }, "Its active turn never showed what it was doing.");
    checkActivity(activity);
    const switching = await ask("GET", "kuvo/agents/api/session/active?release-switch=1");
    assert.equal(switching.status, 200, switching.text);
    checkActivity(checkBusy(switching.json, { engineTurns: [] }));
    codex.go("turn-go");
    await codex.idles("ses_active");
    await until(async () => {
      const answer = await ask("GET", "kuvo/agents/api/session/active");
      return Object.keys(answer.json.data).length === 0;
    }, "Its run was still said to be under way.");
  }));

test("a conversation as clients read it: itself, where it's summarized, and as saved with context=0; one that isn't here is refused", { timeout: 60000 }, () =>
  withCodex((codex) => codex.seed("ses_read"), async (codex, ask) => {
    const read = await ask("GET", "kuvo/agents/api/session/ses_read");
    assert.equal(read.status, 200, read.text);
    assert.equal(read.json.data.id, "ses_read");
    assert.deepEqual(read.json.data.model, { providerID: provider, id: "gpt-test" });
    assert.ok(read.json.data.summarize, JSON.stringify(read.json.data));
    const saved = await ask("GET", "kuvo/agents/api/session/ses_read?context=0");
    assert.equal(saved.status, 200, saved.text);
    assert.equal(saved.json.data.id, "ses_read");
    const missing = await ask("GET", "kuvo/agents/api/session/ses_nowhere");
    assert.equal(missing.status, 404, missing.text);
    assert.equal(typeof missing.json.message, "string");
  }));

test("a conversation's model: from its next turn, said once in its conversation, the same one changes nothing, and what isn't a model is refused", { timeout: 60000 }, () =>
  withCodex((codex) => codex.seed("ses_model"), async (codex, ask) => {
    const route = "kuvo/agents/api/session/ses_model/model";
    const picked = { providerID: provider, id: "gpt-other", variant: "high" };
    const chosen = await ask("POST", route, { model: picked });
    assert.equal(chosen.status, 200, chosen.text);
    assert.deepEqual(chosen.json, {});
    const read = await ask("GET", "kuvo/agents/api/session/ses_model?context=0");
    assert.deepEqual(read.json.data.model, picked);
    assert.equal(read.json.data.metadata?.kuvoAgent, "codex");
    // The same again: nothing more.
    assert.equal((await ask("POST", route, { model: picked })).status, 200);
    const switched = (await codex.rows("ses_model")).filter((row) => row.type === "model-switched");
    assert.equal(switched.length, 1, JSON.stringify(switched));
    assert.deepEqual([switched[0].model, switched[0].previous], [picked, { providerID: provider, id: "gpt-test" }]);

    const notModel = await ask("POST", route, { model: { providerID: provider } });
    assert.deepEqual([notModel.status, notModel.json?.message], [400, "That isn't a model."]);
    const missing = await ask("POST", "kuvo/agents/api/session/ses_nowhere/model", { model: picked });
    assert.equal(missing.status, 404, missing.text);
  }));

test("a conversation on its agent's own model: the box says its model, name and level, and a new pick once it's made", { timeout: 60000 }, () =>
  withCodex((codex) => codex.seed("ses_own"), async (codex, ask) => {
    const said = async (wanted) => until(async () => {
      const answer = await ask("GET", "kuvo/sessions/models?sessions=ses_own");
      assert.equal(answer.status, 200, answer.text);
      const state = answer.json.sessions.ses_own;
      return state?.model?.variant === wanted && state;
    }, () => `Its model was never said (wanted level ${wanted}).`, 20000, 200);
    assert.deepEqual(await said(undefined), { model: { providerID: provider, id: "gpt-test" }, name: "GPT Test", runs: true, effectiveEffort: "default", provider: "codex" });
    const picked = { providerID: provider, id: "gpt-test", variant: "high" };
    assert.equal((await ask("POST", "kuvo/agents/api/session/ses_own/model", { model: picked })).status, 200);
    assert.deepEqual(await said("high"), { model: picked, name: "GPT Test", runs: true, provider: "codex" });
  }));

test("a saved retired model choice opens on an ordinary model and can send again", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_old_list");
    const file = path.join(codex.home, "agents/sessions/ses_old_list/session.json");
    write(file, JSON.stringify({
      ...readJSON(file), model: { providerID: "auto", id: "gone" },
      metadata: { kuvoAgent: "auto" },
    }));
    codex.script("continue", [["item/completed", { item: { type: "agentMessage", id: "a1", text: "Done." } }]]);
  }, async (codex, ask) => {
    const read = await ask("GET", "kuvo/agents/api/session/ses_old_list");
    assert.equal(read.status, 200, read.text);
    assert.deepEqual(read.json.data.model, { providerID: provider, id: "gpt-test" });
    assert.equal(read.json.data.metadata.kuvoAgent, "codex");
    const ready = await ask("GET", "kuvo/sessions/models?sessions=ses_old_list");
    assert.equal(ready.status, 200, ready.text);
    assert.equal(ready.json.sessions.ses_old_list?.runs, true);
    await codex.prompt("ses_old_list", "continue");
    await codex.idles("ses_old_list");
    assert.deepEqual(readJSON(path.join(codex.home, "agents/sessions/ses_old_list/session.json")).model, read.json.data.model);
  }));

test("a coding agent's subagent runs on what its agent gives it: the model it ran on, else the one asked for, else its own, with none to choose", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_parent");
    const child = (id, kuvo) => {
      codex.seed(id, kuvo ? { metadata: { kuvo } } : undefined);
      const file = path.join(codex.home, "agents/sessions", id, "session.json");
      write(file, JSON.stringify({ ...readJSON(file), parentID: "ses_parent" }));
    };
    child("ses_ran", { ranOn: " claude-haiku-5-5 ", requestedModel: "gpt-test" });
    child("ses_asked", { requestedModel: "claude-sonnet-5-5" });
    child("ses_plain");
  }, async (codex, ask) => {
    const answer = await until(async () => {
      const answer = await ask("GET", "kuvo/sessions/models?sessions=ses_ran,ses_asked,ses_plain");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.sessions.ses_plain && answer.json.sessions;
    }, "The subagents' models were never said.", 20000, 200);
    assert.deepEqual(answer, {
      ses_ran: { model: { providerID: provider, id: "claude-haiku-5-5" }, name: "Haiku 5.5", runs: true, fixed: true, provider: "claude" },
      ses_asked: { model: { providerID: provider, id: "claude-sonnet-5-5" }, name: "Sonnet 5.5 (requested)", runs: true, fixed: true, provider: "claude" },
      ses_plain: { model: { providerID: provider, id: "gpt-test" }, name: "GPT Test", runs: true, fixed: true, provider: "codex" },
    });
  }));

test("a coding agent's subagent runs with the approval of the conversation that started it: said as that one's, and changed there", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_lead");
    codex.seed("ses_helper");
    const file = path.join(codex.home, "agents/sessions/ses_helper/session.json");
    write(file, JSON.stringify({ ...readJSON(file), parentID: "ses_lead" }));
  }, async (_codex, ask) => {
    const set = await ask("PUT", "kuvo/sessions/ses_lead/approval", { approval: "acceptEdits" });
    assert.equal(set.status, 200, set.text);
    const lead = await ask("GET", "kuvo/sessions/ses_lead/approval");
    assert.equal(lead.json.parent, undefined);
    const helper = await ask("GET", "kuvo/sessions/ses_helper/approval");
    assert.equal(helper.status, 200, helper.text);
    assert.deepEqual(helper.json, { ...lead.json, parent: "ses_lead" });
    assert.equal(helper.json.approval, "acceptEdits");
    const refused = await ask("PUT", "kuvo/sessions/ses_helper/approval", { approval: "askFirst" });
    assert.deepEqual([refused.status, refused.json?.message], [400, "A subagent runs with the approval of the conversation that started it: change it there."]);
    assert.equal((await ask("GET", "kuvo/sessions/ses_lead/approval")).json.approval, "acceptEdits");
  }));

test("the box's notes in a conversation come with their cards: a lead's sessions' news, one a session, and a wake-up's summary and note", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_cards");
    const news = "[Session finished] \"Parser\" in app (address ses_one), after 3 min:\nAll done.\n(Still serving: localhost:3000)\n\n" +
      "[Session failed] \"\" in app (address ses_two) stopped: out of memory. Read it with read_conversation, then decide.\n\n" +
      "[Session asks] \"Docs\" in app (address ses_three) asks: Which branch? (ask frm_1). Answer with answer_ask.";
    write(path.join(codex.home, "agents/sessions/ses_cards/messages.json"), JSON.stringify([
      { type: "user", id: "msg_news", time: { created: 1 }, text: news, metadata: { kuvo: { note: { from: "Its sessions", line: "3 updates from its sessions" } } } },
      { type: "user", id: "msg_wake", time: { created: 2 }, text: "[Wake-up] **Check** the build v1.2 now. Then more.", metadata: { kuvo: { wake: { summary: "Check the build" } } } },
      { type: "user", id: "msg_old_wake", time: { created: 3 }, text: "[Wake-up] Look again at the queue! Soon." },
      { type: "user", id: "msg_plain", time: { created: 4 }, text: "[Session finished] \"Not a note\" but my own words" },
    ]));
  }, async (_codex, ask) => {
    const page = await ask("GET", "kuvo/agents/api/session/ses_cards/message");
    assert.equal(page.status, 200, page.text);
    const kuvo = Object.fromEntries(page.json.data.map((row) => [row.id, row.metadata?.kuvo]));
    assert.deepEqual(kuvo.msg_news.news, [
      { session: "ses_one", title: "Parser", status: "finished", said: "All done." },
      { session: "ses_two", title: "New Session", status: "stopped", said: "Stopped: out of memory." },
      { session: "ses_three", title: "Docs", status: "asks", said: "Which branch?" },
    ]);
    assert.deepEqual(kuvo.msg_wake.wake, { summary: "Check the build", note: "**Check** the build v1.2 now. Then more." });
    assert.deepEqual(kuvo.msg_old_wake.wake, { summary: "Look again at the queue!", note: "Look again at the queue! Soon." });
    assert.equal(kuvo.msg_plain?.news, undefined);
  }));

test("archiving a bot's work session, and bringing it back, changes the bot's work for its clients", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_botWork", { metadata: { kuvo: { by: { bot: "bot_scout", name: "Scout" } } } });
  }, async (codex, ask) => {
    const work = await openLine(codex.listener, "", "kuvo/work/events", headers, 50000);
    try {
      const frames = work.frames();
      const changedAt = async () => {
        for (;;) {
          const { value, done } = await frames.next();
          assert.equal(done, false, "The work feed ended.");
          if (value?.changed && "bot_scout" in value.changed) return value.changed.bot_scout;
        }
      };
      // (The feed says where it stands at once; never changed yet, none.)
      let last = (await frames.next()).value?.changed?.bot_scout ?? 0;
      for (const archived of [true, false]) {
        const done = await ask("POST", "kuvo/sessions/ses_botWork/archive", { archived });
        assert.equal(done.status, 200, done.text);
        const before = last;
        last = await until(async () => { const at = await changedAt(); return at > before && at; }, `Its work never changed (archived: ${archived}).`, 20000, 0);
      }
    } finally {
      work.close();
    }
  }));

test("a bot's command reaches Activity and its live line without separate background notices on the append transcript", { timeout: 60000 }, () =>
  withCodex(codex => {
    codex.seed("ses_botCommand", { metadata: { kuvo: { bot: "bot_scout" } } });
    const item = { type: "commandExecution", id: "cmd", command: "ls" };
    codex.script("Look around", [
      ["item/started", { item }], { until: "command-done" },
      ["item/completed", { item: { ...item, status: "completed", exitCode: 0, aggregatedOutput: "src" } }],
    ]);
  }, async (codex, ask) => {
    const session = "ses_botCommand";
    const legacy = "kuvo/agents/api/event", ordinary = legacy + "?session=" + session;
    const watch = Buffer.from(JSON.stringify({
      legacy, ordinary, transcript: ordinary + "&changes=append", activity: `kuvo/work/background/${session}/events`,
    })).toString("base64url");
    const line = await openLine(codex.listener, "?watch=" + watch, "kuvo/line", headers, 50000);
    const frames = line.frames();
    const seen = { legacy: [], ordinary: [], transcript: [], activity: [] };
    const allHear = type => ["legacy", "ordinary", "transcript"].every(key => seen[key].some(e => e.type === type));
    const through = async ready => {
      while (!ready()) {
        const { value, done } = await frames.next();
        assert.equal(done, false);
        if (value.d) seen[value.t].push(value.d);
      }
    };
    try {
      await through(() => allHear("server.connected") && seen.activity.length);
      await codex.prompt(session, "Look around");
      await through(() => seen.activity.some(page => page.commands.some(c => c.command === "ls"))
        && seen.transcript.some(e => e.type === "session.activity.updated" && e.data.activity?.phase === "running"));
      codex.go("command-done");
      await codex.idles(session);
      // All three subscriptions see this later event on the same feed.
      const added = await ask("POST", "kuvo/agents/api/kuvo/accounts", { agent: "codex", label: "Work" });
      assert.equal(added.status, 200, added.text);
      await through(() => allHear("integration.updated") && !seen.activity.at(-1).commands.length);
      assert.ok(seen.transcript.some(e => e.type === "session.tool.success" && e.data.tool?.state.status === "completed"));
      const notices = key => seen[key].filter(e => e.type === "session.background.updated" && e.data.sessionID === session);
      assert.ok(notices("legacy").length);
      assert.ok(notices("ordinary").length);
      assert.equal(notices("transcript").length, 0);
    } finally {
      line.close();
    }
  }));

test("a direct conversation and the model picker hear none of three other agents' work", { timeout: 90000 }, () =>
  withCodex(codex => {
    for (let i = 0; i < 4; i++) {
      codex.seed(`ses_scope${i}`);
      codex.script(`write ${i}`, [["item/completed", { item: { type: "agentMessage", id: "answer", text: String(i).repeat(16000) } }]]);
    }
  }, async (codex, ask) => {
    const route = "kuvo/agents/api/event";
    const watch = Buffer.from(JSON.stringify({
      legacy: route, transcript: route + "?session=ses_scope0&changes=append", picker: route + "?models=1",
    })).toString("base64url");
    const line = await openLine(codex.listener, "?watch=" + watch, "kuvo/line", headers, 80000);
    const frames = line.frames();
    const seen = { legacy: [], transcript: [], picker: [] };
    const through = async kind => {
      const waiting = new Set(Object.keys(seen));
      while (waiting.size) {
        const { value, done } = await frames.next();
        assert.equal(done, false);
        if (!value.d) continue;
        if (value.d.type === kind) waiting.delete(value.t);
        if (value.d.data?.sessionID) seen[value.t].push(value.d);
      }
    };
    try {
      await through("server.connected");
      for (let i = 0; i < 4; i++) {
        await codex.prompt(`ses_scope${i}`, `write ${i}`);
        await codex.idles(`ses_scope${i}`);
      }
      // Every subscriber hears the account change after the turns.
      const added = await ask("POST", "kuvo/agents/api/kuvo/accounts", { agent: "codex", label: "Work" });
      assert.equal(added.status, 200, added.text);
      await through("integration.updated");
      const ends = topic => seen[topic].filter(event => event.type === "session.text.ended").map(event => event.data);
      assert.deepEqual(ends("legacy").map(data => data.text), [0,1,2,3].map(i => String(i).repeat(16000)));
      assert.equal(ends("transcript").length, 1);
      assert.equal(typeof ends("transcript")[0].textCheck, "string");
      assert.equal(ends("transcript")[0].text, undefined);
      const unrelated = topic => seen[topic].filter(event => event.data.sessionID !== "ses_scope0")
        .reduce((bytes, event) => bytes + Buffer.byteLength(JSON.stringify(event)), 0);
      console.log("Other conversations, event bytes", unrelated("legacy"), unrelated("transcript"), unrelated("picker"));
      assert.equal(unrelated("transcript"), 0);
      assert.equal(seen.picker.length, 0);
    } finally {
      line.close();
    }
  }));

test("an account added, renamed or removed is told on the agents' feed, for every client to read its accounts and models again", { timeout: 60000 }, () =>
  withCodex(() => {}, async (codex, ask) => {
    const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
    const line = await openLine(codex.listener, "?watch=" + watch, "kuvo/line", {}, 50000);
    try {
      const frames = line.frames();
      const seen = [];
      const next = async (wanted, what) => {
        for (;;) {
          const { value: frame, done } = await frames.next();
          assert.equal(done, false, `The line ended waiting for ${what}: ${JSON.stringify(seen)}`);
          if (frame?.t !== "agents" || !frame.d?.type) continue;
          seen.push(frame.d.type);
          if (wanted(frame.d)) return frame.d;
        }
      };
      await next((event) => event.type === "server.connected", "the feed");
      const added = await ask("POST", "kuvo/agents/api/kuvo/accounts", { agent: "codex", label: "Work" });
      assert.equal(added.status, 200, added.text);
      const id = added.json.data.providerID;
      const told = (what) => next((event) => event.type === "integration.updated" && event.data?.integrationID === id, what);
      await told("the account added");
      assert.equal((await ask("PATCH", `kuvo/agents/api/kuvo/accounts/${encodeURIComponent(id)}`, { label: "Home" })).status, 200);
      await told("the account renamed");
      assert.equal((await ask("DELETE", `kuvo/agents/api/kuvo/accounts/${encodeURIComponent(id)}`)).status, 200);
      await told("the account removed");
      await next((event) => event.type === "model.updated", "its models gone");
    } finally {
      line.close();
    }
  }));

test("a conversation's changes reach a client following the agents' feed on the line: its model, its mode, and an approval asked and answered", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_told", { permissions: askFirst });
    codex.script("ask first", [{ ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "make" }] }]);
  }, async (codex, ask) => {
    const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
    const line = await openLine(codex.listener, "?watch=" + watch);
    try {
      const frames = line.frames();
      const seen = [];
      const next = async (wanted, what) => {
        for (;;) {
          const { value: frame, done } = await frames.next().catch((error) => {
            throw new Error("Waiting for " + what + ": " + JSON.stringify(seen), { cause: error });
          });
          assert.equal(done, false, "The line ended waiting for " + what);
          if (frame?.t !== "agents" || !frame.d?.type) continue;
          seen.push(frame.d.type);
          if (wanted(frame.d)) return frame.d;
        }
      };
      await next((event) => event.type === "server.connected", "the feed");
      const picked = { providerID: provider, id: "gpt-other" };
      assert.equal((await ask("POST", "kuvo/agents/api/session/ses_told/model", { model: picked })).status, 200);
      const model = await next((event) => event.type === "session.model.selected", "the model");
      assert.deepEqual(model.data, { sessionID: "ses_told", model: picked, previous: { providerID: provider, id: "gpt-test" } });
      assert.equal(typeof model.location?.directory, "string");
      assert.equal((await ask("POST", "kuvo/agents/api/session/ses_told/agent", { agent: "reviewer" })).status, 200);
      const mode = await next((event) => event.type === "session.agent.selected", "the mode");
      assert.deepEqual([mode.data.sessionID, mode.data.agent], ["ses_told", "reviewer"]);

      await codex.prompt("ses_told", "ask first");
      const asked = await next((event) => event.type === "permission.asked", "the approval");
      assert.equal(asked.data.sessionID, "ses_told");
      const replied = await ask("POST", `kuvo/agents/api/session/ses_told/permission/${encodeURIComponent(asked.data.id)}/reply`, { decision: "once" });
      assert.ok(replied.status < 300, replied.text);
      const answered = await next((event) => event.type === "permission.replied", "its answer");
      assert.deepEqual(answered.data, { sessionID: "ses_told", requestID: asked.data.id });
    } finally {
      line.close();
    }
  }));

test("a new agent is told what came before, but its next message is just the user's words", { timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.seed("ses_carried");
    write(path.join(codex.home, "agents/sessions/ses_carried/messages.json"), JSON.stringify([
      { type: "user", id: "msg_old", time: { created: 1 }, text: "Please explain the parser." },
      { type: "assistant", id: "msg_reply", time: { created: 2, completed: 3 }, agent: "build", model: { providerID: "claude-code", id: "haiku" }, content: [
        { type: "text", id: "part_old", text: "The parser reads a token." },
        { type: "tool", id: "call_old", name: "edit", state: { status: "completed", input: { path: "src/parser.ts" }, content: [] } },
      ] },
      { type: "idle", id: "msg_idle", outcome: "succeeded", time: { created: 4 } },
    ]));
  }, async (codex) => {
    await codex.prompt("ses_carried", "What about the lexer?");
    await codex.idles("ses_carried", 2);
    const words = (sent) => sent.params.input[0].text.split("\n\n<from-phone>")[0];
    const first = words(codex.sent("turn/start")[0]);
    assert.match(first, /This conversation began with another agent/);
    assert.match(first, /Please explain the parser\./);
    assert.match(first, /The parser reads a token\./);
    assert.match(first, /\[File change\]\nsrc\/parser\.ts/);
    assert.ok(first.indexOf("The parser reads a token.") < first.indexOf("src/parser.ts"));
    assert.ok(first.endsWith("User message:\nWhat about the lexer?"), first);
    const rows = await codex.rows("ses_carried");
    assert.equal(rows.filter((row) => row.type === "user").at(-1).text.split("\n\n<from-phone>")[0], "What about the lexer?");
    await codex.prompt("ses_carried", "And its output?");
    await codex.idles("ses_carried", 3);
    const next = words(codex.sent("turn/start")[1]);
    assert.equal(next, "And its output?");
  }));

test("a missing native conversation starts over with its transcript, not just the next question", { timeout: 60000 }, () =>
  withCodex((codex) => {
    const native = "0199a000-0000-7000-8000-000000000001";
    codex.seed("ses_missing_native", { state: { codexThread: native } });
    const folder = path.join(codex.home, "agents/sessions/ses_missing_native");
    write(path.join(folder, "agent.json"), JSON.stringify({
      threads: { [provider]: { state: { codexThread: native }, seen: "msg_idle" } },
    }));
    write(path.join(folder, "messages.json"), JSON.stringify([
      { type: "user", id: "msg_old", time: { created: 1 }, text: "Remember the first question." },
      { type: "assistant", id: "msg_answer", time: { created: 2, completed: 3 }, agent: "build", model: { providerID: provider, id: "gpt-test" }, content: [
        { type: "text", id: "part_answer", text: "Here is the first answer." },
      ] },
      { type: "idle", id: "msg_idle", outcome: "succeeded", time: { created: 4 } },
    ]));
    write(path.join(codex.root, "codex-gone.json"), JSON.stringify([native]));
  }, async (codex) => {
    await codex.prompt("ses_missing_native", "Continue from there.");
    await codex.idles("ses_missing_native", 2);
    const prompt = codex.sent("turn/start")[0].params.input[0].text;
    assert.match(prompt, /Remember the first question\./);
    assert.match(prompt, /Here is the first answer\./);
    assert.match(prompt, /User message:\nContinue from there\./);
    assert.equal(codex.sent("thread/start").length, 1);
  }));

test("returning to an earlier agent tells it only what happened since its last turn", { timeout: 60000 }, () =>
  withCodex((codex) => {
    const native = "0199a000-0000-7000-8000-000000000003";
    codex.seed("ses_back");
    const folder = path.join(codex.home, "agents/sessions/ses_back");
    write(path.join(folder, "agent.json"), JSON.stringify({
      threads: { [provider]: { state: { codexThread: native }, seen: "msg_seen" } },
    }));
    const reply = (id, maker, model, text, created) => ({
      type: "assistant", id, time: { created, completed: created }, agent: "build",
      model: { providerID: maker, id: model }, content: [{ type: "text", id: id + "_part", text }],
    });
    write(path.join(folder, "messages.json"), JSON.stringify([
      { type: "user", id: "msg_first", time: { created: 1 }, text: "First question, already seen." },
      reply("msg_first_answer", provider, "gpt-test", "First answer, already seen.", 2),
      { type: "idle", id: "msg_seen", outcome: "succeeded", time: { created: 3 } },
      { type: "user", id: "msg_second", time: { created: 4 }, text: "New work for the other agent." },
      reply("msg_second_answer", "claude-code", "haiku", "Unseen answer.", 5),
      { type: "idle", id: "msg_second_done", outcome: "succeeded", time: { created: 6 } },
    ]));
  }, async (codex) => {
    await codex.prompt("ses_back", "Check the new work.");
    await codex.idles("ses_back", 3);
    const prompt = codex.sent("turn/start")[0].params.input[0].text;
    assert.doesNotMatch(prompt, /already seen/);
    assert.match(prompt, /New work for the other agent\./);
    assert.match(prompt, /Unseen answer\./);
    assert.match(prompt, /User message:\nCheck the new work\./);
    assert.equal(codex.sent("thread/start").length, 0);
    assert.equal(codex.sent("thread/resume").length, 1);
  }));

// The shared history cursor is used by the other resident adapters too. The stand-ins
// answer with no tools; we check the words actually received, not their canned replies.
for (const [name, make, seed, prompts] of [
  ["Claude Code", scriptedClaude,
    (agent, id) => agent.seed(id),
    (agent) => agent.heard().filter((line) => line.type === "user").map((line) =>
      line.message.content.filter((part) => part.type === "text").map((part) => part.text).join("\n"))],
  ...[["Antigravity", "agy", providers.agy]].map(([name, cli, provider]) => [
    name, () => scriptedAcp({ names: [cli] }),
    (agent, id) => agent.seed(id, provider),
    (agent) => agent.sent("session/prompt").map((line) =>
      line.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")),
  ]),
]) {
  test(`${name} receives the previous agent's history once`, { timeout: 60000 }, async () => {
    const agent = await make();
    const id = "ses_carried";
    try {
      seed(agent, id);
      write(path.join(agent.home, "agents/sessions", id, "messages.json"), JSON.stringify([
        { type: "user", id: "msg_old", time: { created: 1 }, text: "Earlier project question." },
        { type: "assistant", id: "msg_reply", time: { created: 2, completed: 3 }, agent: "build", model: { providerID: provider, id: "gpt-test" }, content: [
          { type: "text", id: "part_old", text: "Earlier project answer." },
        ] },
        { type: "idle", id: "msg_idle", outcome: "succeeded", time: { created: 4 } },
      ]));
      await agent.start();
      await agent.prompt(id, "What is next?");
      await agent.idles(id, 2);
      const first = prompts(agent).find((text) => text.includes("What is next?"));
      assert.match(first, /Earlier project question\./);
      assert.match(first, /Earlier project answer\./);
      assert.match(first, /User message:\nWhat is next\?/);
      await agent.stop();
      await agent.start();
      await agent.prompt(id, "And then?");
      await agent.idles(id, 3);
      const next = prompts(agent).find((text) => text.includes("And then?"));
      assert.ok(next, JSON.stringify(prompts(agent)));
      assert.doesNotMatch(next, /Earlier project question|User message:/);
    } catch (error) {
      throw new Error([error.message, agent.log()].join("\n"), { cause: error });
    } finally {
      await agent.close();
    }
  });
}

test("a legacy transcript supplies its last conversation activity, not a later model choice", { timeout: 60000 }, () =>
  withCodex(codex => {
    codex.seed("ses_legacy_activity");
    write(path.join(codex.home, "agents/sessions/ses_legacy_activity/messages.json"), JSON.stringify([
      { type: "user", id: "msg_legacy_old", time: { created: 2 }, text: "Check the parser" },
      { type: "assistant", id: "msg_legacy_answer", time: { created: 3, completed: 4 }, agent: "build", model: { providerID: provider, id: "gpt-test" }, content: [{ type: "text", id: "part_legacy", text: 'A quoted \\"} {\\\\" note. ' + 'x'.repeat(70000) }] },
      { type: "idle", id: "msg_legacy_idle", time: { created: 5 }, outcome: "succeeded" },
      { type: "model-switched", id: "msg_legacy_model", time: { created: 90 }, model: { providerID: provider, id: "gpt-mini" }, previous: { providerID: provider, id: "gpt-test" } },
    ]));
  }, async (_codex, ask) => {
    const response = await ask("GET", "kuvo/agents/api/session/ses_legacy_activity?context=0");
    assert.equal(response.status, 200, response.text);
    assert.equal(response.json.data.time.activity, 5);
  }));

test("Branch from a user message copies only earlier rows and gives the copy its own model conversation", {timeout:60000},async()=>{
  const codex=await scriptedCodex(), id="ses_branchSource";
  try{
    codex.seed(id,{metadata:{"kuvo.pinned":true,"kuvo.archived":true,kuvo:{startedBy:"ses_earlier",beside:"ses_old",chat:codex.home,kept:"yes"}}});
    const folder=path.join(codex.home,"agents/sessions",id);
    write(path.join(folder,"messages.json"),JSON.stringify([{type:"user",id:"msg_before",time:{created:1},text:"Explain the parser."},{type:"assistant",id:"msg_beforeReply",time:{created:2,completed:3},agent:"build",model:{providerID:provider,id:"gpt-test"},content:[{type:"text",id:"part_before",text:"Reads a token."}]},{type:"idle",id:"msg_beforeIdle",time:{created:4},outcome:"succeeded"},{type:"user",id:"msg_branchHere",time:{created:5},text:"Try a different lexer."},{type:"assistant",id:"msg_afterReply",time:{created:6,completed:7},agent:"build",model:{providerID:provider,id:"gpt-test"},content:[{type:"text",id:"part_after",text:"Later words."}]}]));
    const child="ses_branchChild";codex.seed(child);const childFile=path.join(codex.home,"agents/sessions",child,"session.json");const childHeader=readJSON(childFile);write(childFile,JSON.stringify({...childHeader,parentID:id}));
    await codex.start();const before=await codex.rows(id);
    const branch=(session,body)=>request(codex.listener,"POST",`kuvo/agents/api/kuvo/branch/${session}`,body,headers);
    assert.equal((await branch(child,{before:"msg_before"})).status,409);
    assert.equal((await branch(id,{before:"msg_missing"})).status,404);
    assert.equal((await branch(id,{})).status,400);
    const made=await branch(id,{before:"msg_branchHere"});assert.equal(made.status,200,made.text);const copy=made.json.data;
    assert.notEqual(copy.id,id);assert.equal(copy.metadata.kuvo.branchedFrom,id);assert.equal(copy.metadata.kuvo.kept,"yes");assert.equal(copy.metadata.kuvo.startedBy,undefined);assert.equal(copy.metadata.kuvo.beside,undefined);assert.equal(copy.metadata["kuvo.pinned"],undefined);assert.equal(copy.metadata["kuvo.archived"],undefined);
    const history=await codex.rows(copy.id);assert.deepEqual(history.map(row=>row.id),["msg_before","msg_beforeReply","msg_beforeIdle"]);assert.equal(history[0].time.usageSession,id);
    assert.deepEqual(await codex.rows(id),before);
    codex.script("Another direction",[["item/completed",{item:{type:"agentMessage",id:"branchReply",text:"Different answer."}}]]);
    await codex.prompt(copy.id,"Another direction");await codex.idles(copy.id,2);
    const sent=codex.sent("turn/start").find(row=>row.params.input[0].text.includes("Another direction"));assert.match(sent.params.input[0].text,/Explain the parser\./);assert.doesNotMatch(sent.params.input[0].text,/Later words|Try a different lexer/);
  }finally{await codex.close();}
});

test("A model switch leaves its synthetic carry-on note for the next turn, not the old agent", {timeout:120000}, async()=>{
  const codex=await scriptedCodex();const agy=agentsOn(codex.home,codex.env);Object.assign(codex.env,agy.env);
  const session="ses_midSwitch";const route=(suffix,body)=>request(codex.listener,"POST",codex.route(session)+suffix,body,headers,45000);
  try{
    codex.seed(session);
    codex.script("Start the lexer",[[ "item/agentMessage/delta",{itemId:"started",delta:"I prepared the grammar."}],{untilTold:true}]);
    agy.script("Finish with another approach",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"I finished the lexer."}}}]);
    await codex.start();await codex.prompt(session,"Start the lexer");
    await until(async()=>(await codex.rows(session)).some(row=>row.type==="assistant"&&JSON.stringify(row).includes("prepared the grammar")),()=>codex.log(),20000);
    const selected=await route("/model",{model:{providerID:providers.agy,id:"acp-test"}});assert.equal(selected.status,200,selected.text);
    const note=await route("/synthetic",{text:"Finish with another approach",description:"Going on with Antigravity"});assert.equal(note.status,200,note.text);
    assert.equal(codex.sent("turn/steer").length,0);
    assert.equal(codex.sent("turn/interrupt").length,0);
    const line=await request(codex.listener,"GET",codex.route(session)+"/inbox",undefined,headers);
    assert.equal(line.status,200,line.text);
    assert.match(line.text,/Finish with another approach/);
    const stopped=await route("/interrupt?resume=true",{});assert.equal(stopped.status,200,stopped.text);
    const heard=await until(()=>agy.prompts().at(-1),()=>codex.log(),20000);
    assert.match(heard,/I prepared the grammar/);assert.match(heard,/Start the lexer/);assert.match(heard,/Finish with another approach/);
    const rows=await codex.idles(session,2);
    assert.equal(rows.filter(row=>row.type==="user").length,1);
    assert.equal(rows.filter(row=>row.type==="synthetic"&&row.description==="Going on with Antigravity").length,1);
    assert.equal(rows.at(-1).outcome,"succeeded");
  }catch(error){throw new Error(error.message+"\n"+codex.log()+"\n"+JSON.stringify(codex.heard().slice(-8)),{cause:error});}finally{await codex.close();}
});


test("a maker you stopped is not told its own stopped turn as missed history",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_carryOwnStop";
 try{
  codex.seed(id);codex.script("Wait here",[["item/completed",{item:{type:"agentMessage",id:"partial",text:"I began."}}],{until:"continue-after-stop"}]);
  await codex.start();await codex.prompt(id,"Wait here");await until(async()=>(await codex.rows(id)).some(row=>row.content?.some(part=>part.text==="I began.")),"No partial answer.");
  await codex.interrupt(id);const stopped=await codex.idles(id);assert.equal(stopped.at(-1).outcome,"interrupted");
  await codex.prompt(id,"Continue now");await codex.idles(id,2);
  const text=codex.sent("turn/start").at(-1).params.input[0].text.split("\n\n<from-phone>")[0];assert.equal(text,"Continue now");
 }finally{await codex.close();}
});


test("Claude Code is told a steered message it never got to on the next turn",{timeout:90000},async()=>{
 const claude=await scriptedClaude();const id="ses_carryMissedSteer";
 try{
  claude.seed(id,{model:"default"});
  claude.script("First task",[...streams("$UUID",[{type:"text",text:"The first part."}]),{wait:"user"},{wait:"interrupt"},result(["$UUID"],"error_during_execution")]);
  await claude.start();await claude.prompt(id,"First task");
  await until(async()=>texts(await claude.rows(id)).some(text=>text.includes("The first part.")),"No first part.");
  const heard=text=>claude.heard().filter(row=>row.type==="user"&&JSON.stringify(row.message.content).includes(text));
  await claude.prompt(id,"The missed one",{delivery:"steer"});await until(()=>heard("The missed one").length===1,"Claude didn't get the steer bytes.");
  await claude.interrupt(id);await claude.idles(id);
  claude.script("Go on now",[...streams("$UUID",[{type:"text",text:"I can go on."}]),result(["$UUID"])]);
  await claude.prompt(id,"Go on now");await claude.idles(id,2);
  const next=heard("Go on now").at(-1);assert.ok(next);const text=next.message.content.findLast(part=>part.type==="text").text;
  assert.match(text,/The missed one/);assert.match(text,/Go on now/);assert.notEqual(next.pid,heard("First task")[0].pid);
 }finally{await claude.close();}
});


test("a native run whose process broke is handed the missed history on its next conversation",{timeout:90000},async()=>{
 const claude=await scriptedClaude();const id="ses_brokenRunCarry";
 try{
  claude.seed(id,{model:"default"});claude.script("First broken request",[{stderr:"the fixture process died\n",exit:1}]);
  await claude.start();await claude.prompt(id,"First broken request");const rows=await claude.idles(id);
  assert.notEqual(rows.at(-1).outcome,"succeeded");
  claude.script("After the break",[...streams("$UUID",[{type:"text",text:"Working again."}]),result(["$UUID"])]);
  await claude.prompt(id,"After the break");await claude.idles(id,2);
  const heard=claude.heard().filter(row=>row.type==="user");const next=heard.findLast(row=>JSON.stringify(row.message.content).includes("After the break"));assert.ok(next);
  const text=next.message.content.findLast(part=>part.type==="text").text;assert.match(text,/First broken request/);assert.match(text,/After the break/);assert.notEqual(next.pid,heard[0].pid);
 }finally{await claude.close();}
});

test("an explicitly selected model that refused the first message passes that message to the next model",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_explicitModelRefusal";
 try{
  codex.seed(id);write(path.join(codex.env.HOME,"codex-turn-refusals.json"),JSON.stringify({"gpt-test":"Cannot use this model"}));
  await codex.start();await codex.prompt(id,"Please build the first fixture");const first=await codex.idles(id);assert.notEqual(first.at(-1).outcome,"succeeded");
  const r=await request(codex.listener,"POST",codex.route(id)+"/model",{model:{providerID:provider,id:"gpt-other"}},headers);assert.equal(r.status,200,r.text);
  await codex.prompt(id,"Try it again please");const final=await codex.idles(id,2);assert.equal(final.at(-1).outcome,"succeeded");
  const text=codex.sent("turn/start").at(-1).params.input[0].text;assert.match(text,/Please build the first fixture/);assert.match(text,/Try it again please/);
 }finally{await codex.close();}
});

// The reported effort is separate from the picked variant: leaving it to the agent should not
// silently turn the default into an explicit choice on the next turn.
for (const [maker, make, seed, expected] of [
  ["Codex", scriptedCodex, (f, id) => {
    f.seed(id);
    write(path.join(f.root, "codex-models.json"), JSON.stringify([[{
      id: "gpt-test", model: "gpt-test", displayName: "GPT Test", isDefault: true,
      supportedReasoningEfforts: [{ reasoningEffort: "low" }, { reasoningEffort: "high" }],
      defaultReasoningEffort: "low",
    }]]));
  }, "low"],
  ["Codex with a thread-specific default", scriptedCodex, (f, id) => {
    f.seed(id);
    write(path.join(f.root, "codex-models.json"), JSON.stringify([[{
      id: "gpt-test", model: "gpt-test", displayName: "GPT Test", isDefault: true,
      supportedReasoningEfforts: [{ reasoningEffort: "low" }, { reasoningEffort: "high" }],
      defaultReasoningEffort: "low",
    }]]));
    write(path.join(f.root, "codex-thread-effort.json"), JSON.stringify({model: "gpt-test", reasoningEffort: "high"}));
  }, "high"],
  ["Claude Code", scriptedClaude, (f, id) => f.seed(id), "default"],
  ["Antigravity", () => scriptedAcp(), (f, id) => f.seed(id, providers.agy), "high"],
  ["Antigravity on a model other than its initial one", () => scriptedAcp(), (f, id) => {
    f.seed(id, providers.agy, {model: "acp-fast"});
    write(path.join(f.root, "agy-model-defaults.json"), JSON.stringify({"acp-fast": "low"}));
  }, "low"],
  ["Cursor", async () => (await import("./cursor.mjs")).scriptedCursor(), (f, id) => f.seed(id), "high"],
]) {
  test(`the default thinking level is reported for ${maker} without selecting it`, { timeout: 90000 }, async () => {
    const f = await make();
    const id = "ses_defaultEffort";
    try {
      seed(f, id);
      await f.start();
      await f.prompt(id, "Use the agent's own thinking level.");
      const rows = await f.idles(id);
      assert.equal(rows.at(-1).outcome, "succeeded", JSON.stringify(rows));
      const state = await until(async () => {
        const answer = await request(f.listener, "GET", `kuvo/sessions/models?sessions=${id}`, undefined, headers, 45000);
        assert.equal(answer.status, 200, answer.text);
        return answer.json.sessions[id];
      }, () => f.log());
      assert.equal(state.model.variant, undefined, "the user's choice remains implicit");
      assert.equal(state.effectiveEffort, expected);
    } finally {
      await f.close();
    }
  });
}
