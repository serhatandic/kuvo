// A coding-agent conversation as the app reads and changes it outside its turns: which have a run
// under way (`kuvo/agents/api/session/active`), one with its context and where it's summarized
// (`kuvo/agents/api/session/:id`), and its model (`POST …/:id/model`). Real: each box and its
// sessions. Stand-in: Codex.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { askFirst, scriptedClaude, streams, result, texts } from "./claude.mjs";
import { agentsOn, providers, scriptedAcp } from "./acp.mjs";
import { provider, scriptedCodex } from "./codex.mjs";

const headers = { "x-kuvo-from": "app" };
const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;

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

test("which conversations have a run under way: one while its turn runs, not once it's over", { skip, timeout: 60000 }, () =>
  withCodex((codex) => {
    codex.script("keep working", [{ until: "turn-go" }, ["item/completed", { item: { type: "agentMessage", id: "a1", text: "Done." } }]]);
    codex.seed("ses_active");
    codex.seed("ses_resting");
  }, async (codex, ask) => {
    await codex.prompt("ses_active", "keep working");
    const busy = await until(async () => {
      const answer = await ask("GET", "kuvo/agents/api/session/active");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data.ses_active && answer.json;
    }, "Its run was never said to be under way.");
    assert.deepEqual(busy, { data: { ses_active: { type: "busy" } } });
    const switching = await ask("GET", "kuvo/agents/api/session/active?release-switch=1");
    assert.deepEqual(switching.json, { data: { ses_active: { type: "busy" } }, engineTurns: [] });
    codex.go("turn-go");
    await codex.idles("ses_active");
    await until(async () => {
      const answer = await ask("GET", "kuvo/agents/api/session/active");
      return Object.keys(answer.json.data).length === 0;
    }, "Its run was still said to be under way.");
  }));

test("a conversation as clients read it: itself, where it's summarized, and as saved with context=0; one that isn't here is refused", { skip, timeout: 60000 }, () =>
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

test("a conversation's model: from its next turn, said once in its conversation, the same one changes nothing, and what isn't a model is refused", { skip, timeout: 60000 }, () =>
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

test("a conversation on its agent's own model: the box says its model, name and level, and a new pick once it's made", { skip, timeout: 60000 }, () =>
  withCodex((codex) => codex.seed("ses_own"), async (codex, ask) => {
    const said = async (wanted) => until(async () => {
      const answer = await ask("GET", "kuvo/sessions/models?sessions=ses_own");
      assert.equal(answer.status, 200, answer.text);
      const state = answer.json.sessions.ses_own;
      return state?.model?.variant === wanted && state;
    }, () => `Its model was never said (wanted level ${wanted}).`, 20000, 200);
    assert.deepEqual(await said(undefined), { model: { providerID: provider, id: "gpt-test" }, name: "GPT Test", runs: true, ...(!boxBinary().typescript && { effectiveEffort: "default" }) });
    const picked = { providerID: provider, id: "gpt-test", variant: "high" };
    assert.equal((await ask("POST", "kuvo/agents/api/session/ses_own/model", { model: picked })).status, 200);
    assert.deepEqual(await said("high"), { model: picked, name: "GPT Test", runs: true });
  }));

test("a coding agent's subagent runs on what its agent gives it: the model it ran on, else the one asked for, else its own, with none to choose", { skip, timeout: 60000 }, () =>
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
      ses_ran: { model: { providerID: provider, id: "claude-haiku-5-5" }, name: "Haiku 5.5", runs: true, fixed: true },
      ses_asked: { model: { providerID: provider, id: "claude-sonnet-5-5" }, name: "Sonnet 5.5 (requested)", runs: true, fixed: true },
      ses_plain: { model: { providerID: provider, id: "gpt-test" }, name: "GPT Test", runs: true, fixed: true },
    });
  }));

test("a coding agent's subagent runs with the approval of the conversation that started it: said as that one's, and changed there", { skip, timeout: 60000 }, () =>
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

test("the box's notes in a conversation come with their cards: a lead's sessions' news, one a session, and a wake-up's summary and note", { skip, timeout: 60000 }, () =>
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

test("archiving a bot's work session, and bringing it back, changes the bot's work for its clients", { skip, timeout: 60000 }, () =>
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

test("an account added, renamed or removed is told on the agents' feed, for every client to read its accounts and models again", { skip, timeout: 60000 }, () =>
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

test("a conversation's changes reach a client following the agents' feed on the line: its model, its mode, and an approval asked and answered", { skip, timeout: 60000 }, () =>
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

test("a new agent is told what came before, but its next message is just the user's words", { skip, timeout: 60000 }, () =>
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

test("a missing native conversation starts over with its transcript, not just the next question", { skip, timeout: 60000 }, () =>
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

test("returning to an earlier agent tells it only what happened since its last turn", { skip, timeout: 60000 }, () =>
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
  ...[["Grok", "grok", providers.grok], ["Antigravity", "agy", providers.agy]].map(([name, cli, provider]) => [
    name, () => scriptedAcp({ names: [cli], grok: cli === "grok", agy: cli === "agy" }),
    (agent, id) => agent.seed(id, provider),
    (agent) => agent.sent("session/prompt").map((line) =>
      line.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")),
  ]),
]) {
  test(`${name} receives the previous agent's history once`, { skip, timeout: 60000 }, async () => {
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

test("a legacy transcript supplies its last conversation activity, not a later model choice", { skip, timeout: 60000 }, () =>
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

test("Branch from a user message copies only earlier rows and gives the copy its own model conversation", {skip,timeout:60000},async()=>{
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

test("A model switch leaves its synthetic carry-on note for the next turn, not the old agent", {skip,timeout:120000}, async()=>{
  const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const session="ses_midSwitch";const route=(suffix,body)=>request(codex.listener,"POST",codex.route(session)+suffix,body,headers,45000);
  try{
    codex.seed(session);
    codex.script("Start the lexer",[[ "item/agentMessage/delta",{itemId:"started",delta:"I prepared the grammar."}],{untilTold:true}]);
    grok.script("Finish with another approach",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"I finished the lexer."}}}]);
    await codex.start();await codex.prompt(session,"Start the lexer");
    await until(async()=>(await codex.rows(session)).some(row=>row.type==="assistant"&&JSON.stringify(row).includes("prepared the grammar")),()=>codex.log(),20000);
    const selected=await route("/model",{model:{providerID:providers.grok,id:"acp-test"}});assert.equal(selected.status,200,selected.text);
    const note=await route("/synthetic",{text:"Finish with another approach",description:"Going on with Grok"});assert.equal(note.status,200,note.text);
    assert.equal(codex.sent("turn/steer").length,0);
    assert.equal(codex.sent("turn/interrupt").length,0);
    const line=await request(codex.listener,"GET",codex.route(session)+"/inbox",undefined,headers);
    assert.equal(line.status,200,line.text);
    assert.match(line.text,/Finish with another approach/);
    const stopped=await route("/interrupt?resume=true",{});assert.equal(stopped.status,200,stopped.text);
    const heard=await until(()=>grok.prompts().at(-1),()=>codex.log(),20000);
    assert.match(heard,/I prepared the grammar/);assert.match(heard,/Start the lexer/);assert.match(heard,/Finish with another approach/);
    const rows=await codex.idles(session,2);
    assert.equal(rows.filter(row=>row.type==="user").length,1);
    assert.equal(rows.filter(row=>row.type==="synthetic"&&row.description==="Going on with Grok").length,1);
    assert.equal(rows.at(-1).outcome,"succeeded");
  }catch(error){throw new Error(error.message+"\n"+codex.log()+"\n"+JSON.stringify(codex.heard().slice(-8)),{cause:error});}finally{await codex.close();}
});

test("Custom Auto carries the same message to the next maker at a provider limit, then returns when it resets", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const session="ses_autoCarry", folder=path.join(codex.home,"agents/sessions",session), autoFile=path.join(codex.home,"agents/auto.json");
  try{
    codex.seed(session);const header=path.join(folder,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
    write(autoFile,JSON.stringify({lists:[{id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:provider,modelID:"gpt-other"},{providerID:providers.grok,modelID:"acp-test"}]}],limits:[]}));
    const limited={message:"You've hit your usage limit.",codexErrorInfo:"usageLimitExceeded"};
    codex.script("Build the parser now",[["item/completed",{item:{type:"agentMessage",id:"partial",text:"I prepared the lexer."}}],["error",{error:limited,willRetry:false}],{end:{status:"failed",error:limited}}]);
    grok.script("Build the parser now",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Finished the parser."}}}]);
    await codex.start();await codex.prompt(session,"Build the parser now");
    const first=await codex.idles(session);assert.equal(first.at(-1).outcome,"succeeded",JSON.stringify(first));
    assert.equal(codex.sent("turn/start").length,1,"The provider's held second model must not run");
    assert.equal(grok.prompts().length,1);assert.match(grok.prompts()[0],/I prepared the lexer\./);assert.match(grok.prompts()[0],/Build the parser now/);
    assert.deepEqual(first.filter(row=>row.type==="user").map(row=>row.text.split("\n")[0]),["Build the parser now"]);assert.equal(first.filter(row=>row.type==="idle").length,1);
    assert.ok(first.some(row=>row.type==="assistant"&&row.model.providerID===provider));assert.ok(first.some(row=>row.type==="assistant"&&row.model.providerID===providers.grok));
    assert.match(first.filter(row=>row.type==="synthetic").map(row=>row.text).join("\n"),/usage limit.*Going on with/i);
    const saved=readJSON(autoFile);assert.ok(saved.limits.some(limit=>limit.key===provider&&limit.scope==="provider"&&limit.until>Date.now()));
    await codex.prompt(session,"Check the finished parser");await codex.idles(session,2);assert.equal(codex.sent("turn/start").length,1);assert.equal(grok.prompts().length,2);
    await codex.stop();write(autoFile,JSON.stringify({...readJSON(autoFile),limits:saved.limits.map(limit=>({...limit,until:1}))}));
    codex.script("Explain the result",[["item/completed",{item:{type:"agentMessage",id:"back",text:"Back on Codex."}}]]);
    await codex.start();await codex.prompt(session,"Explain the result");const last=await codex.idles(session,3);
    assert.equal(codex.sent("turn/start").length,2);assert.match(codex.sent("turn/start").at(-1).params.input[0].text,/Finished the parser\./);
    assert.match(last.filter(row=>row.type==="synthetic").map(row=>row.text).join("\n"),/Back on.*limit has reset/i);
    assert.equal(readJSON(header).model.providerID,"auto");assert.equal(last.filter(row=>row.type==="user").length,3);
  }catch(error){throw new Error(error.message+"\n"+codex.log()+"\n"+JSON.stringify(codex.heard().slice(-8)),{cause:error});}finally{await codex.close();}
});

test("Custom Auto creation refuses an empty list and a fully held list records one failed turn with its first reset", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();
  const file=path.join(codex.home,"agents/auto.json");
  const list={id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:provider,modelID:"gpt-other"}]};
  const soon=Date.now()+3600000,later=soon+3600000;
  const held=[{key:provider+"/gpt-test",until:soon,scope:"model",known:true},{key:provider+"/gpt-other",until:later,scope:"model",known:true},{key:"unrelated",until:soon-5000,scope:"provider",known:true}];
  try{
    write(file,JSON.stringify({lists:[{...list,entries:[]}],limits:[]}));
    await codex.start();
    const make=()=>request(codex.listener,"POST","kuvo/sessions",{title:"Custom fallback work",chat:true,approval:"askFirst",model:{providerID:"auto",id:"work"}},headers,45000);
    const refused=await make();
    assert.equal(refused.status,502,refused.text);assert.match(refused.text,/Custom Auto.*empty/i);
    await codex.stop();write(file,JSON.stringify({lists:[list],limits:held}));await codex.start();
    const made=await make();assert.equal(made.status,200,made.text);
    const id=made.json.session;
    await codex.prompt(id,"Do the work.");
    const rows=await codex.idles(id);
    assert.equal(rows.at(-1).outcome,"failed");
    assert.match(rows.at(-1).error.message,/Every model in your Custom Auto list is at a usage limit/);
    assert.deepEqual(rows.at(-1).error.limit,{scope:"model",resetsAt:soon});
    assert.equal(rows.filter(row=>row.type==="user").length,1);
    assert.equal(codex.sent("turn/start").length,0);
    await codex.stop();await codex.start();
    assert.equal((await codex.rows(id)).filter(row=>row.type==="user").length,1);
    await codex.prompt(id,"Try again.");
    const last=await codex.idles(id,2);
    assert.equal(last.filter(row=>row.type==="user").length,2);
    assert.deepEqual(last.at(-1).error.limit,{scope:"model",resetsAt:soon});
    assert.equal(codex.sent("turn/start").length,0);
  }finally{await codex.close();}
});

test("Custom Auto retries the next model of the same agent on the same native thread after an accepted prompt, with or without partial work", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();
  const autos=path.join(codex.home,"agents/auto.json");
  const list={id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:provider,modelID:"gpt-other"}]};
  const limited={message:"Too many requests.",codexErrorInfo:"rateLimitExceeded"};
  try{
    for(const partial of [false,true]){
      const id=partial?"ses_autoPartial":"ses_autoUnseen",words=partial?"Work with a partial result":"Work before any result";
      codex.seed(id);const header=path.join(codex.home,"agents/sessions",id,"session.json");
      write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
      write(autos,JSON.stringify({lists:[list],limits:[]}));
      const gate=partial?"limit-with-work":"limit-before-work";
      const before=partial?[["item/completed",{item:{type:"agentMessage",id:"partial",text:"I built the lexer."}}]]:[];
      codex.script(words,[...before,{until:gate},["error",{error:limited,willRetry:false}],{end:{status:"failed",error:limited}}]);
      const done=[["item/completed",{item:{type:"agentMessage",id:"finished",text:"The next model finished."}}]];
      codex.script("Carry on with my last message",done);
      await codex.start();const previous=codex.sent("turn/start").length;
      await codex.prompt(id,words);
      await until(()=>codex.sent("turn/start").length===previous+1,()=>codex.log());
      codex.script(words,done);codex.go(gate);
      const rows=await codex.idles(id);
      assert.equal(rows.at(-1).outcome,"succeeded",JSON.stringify(rows));
      const starts=codex.sent("turn/start").slice(previous);
      assert.deepEqual(starts.map(each=>each.params.model),["gpt-test","gpt-other"]);
      const actual=starts[1].params.input[0].text;
      assert.match(actual,/Carry on with my last message/);assert.doesNotMatch(actual,new RegExp(words));
      assert.equal(starts[0].params.threadId,starts[1].params.threadId);
      const hold=readJSON(autos).limits.find(each=>each.key===provider+"/gpt-test");
      assert.equal(hold.scope,"model");assert.ok(hold.until>Date.now()&&hold.until-Date.now()<4*60000);
      assert.equal(rows.filter(row=>row.type==="user").length,1);
      assert.equal(rows.filter(row=>row.type==="idle").length,1);
      await codex.stop();
    }
  }finally{await codex.close();}
});

test("Custom Auto retries an unaccepted user message on the next model, but Stop never advances the list", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();
  const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const file=path.join(codex.home,"agents/auto.json");
  const list={id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:provider,modelID:"gpt-other"},{providerID:providers.grok,modelID:"acp-test"}]};
  const seed=id=>{
    codex.seed(id);const header=path.join(codex.home,"agents/sessions",id,"session.json");
    write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
  };
  try{
    seed("ses_autoRefused");seed("ses_autoStop");
    write(file,JSON.stringify({lists:[list],limits:[]}));
    write(path.join(codex.env.HOME,"codex-turn-refusals.json"),JSON.stringify({"gpt-test":"Unknown model gone"}));
    await codex.start();
    await codex.prompt("ses_autoRefused","Build after the refusal.");
    const rows=await codex.idles("ses_autoRefused");
    assert.equal(rows.at(-1).outcome,"succeeded",JSON.stringify(rows));
    assert.equal(rows.filter(row=>row.type==="idle").length,1);
    assert.equal(rows.filter(row=>row.type==="user").length,1);
    assert.match(rows.filter(row=>row.type==="synthetic").map(row=>row.text).join("\n"),/stopped:.*Unknown model gone.*Going on with/i);
    const starts=codex.sent("turn/start");
    assert.deepEqual(starts.map(each=>each.params.model),["gpt-test","gpt-other"]);
    assert.match(starts[1].params.input[0].text,/Build after the refusal\./);
    assert.doesNotMatch(starts[1].params.input[0].text,/Carry on with my last message/);
    assert.equal(grok.prompts().length,0);
    write(path.join(codex.env.HOME,"codex-turn-refusals.json"),"{}");
    codex.script("Wait for stop",[["item/completed",{item:{type:"agentMessage",id:"waiting",text:"Working now."}}],"stop"]);
    await codex.prompt("ses_autoStop","Wait for stop");await until(async()=> (await codex.rows("ses_autoStop")).some(row=>row.type==="assistant"),()=>codex.log());
    await codex.interrupt("ses_autoStop");
    const stopped=await codex.idles("ses_autoStop");
    assert.equal(stopped.at(-1).outcome,"interrupted");
    assert.equal(codex.sent("turn/start").length,starts.length+1);
    assert.equal(grok.prompts().length,0);
  }finally{await codex.close();}
});

test("Custom Auto summarizes on the maker that actually ran last, and an explicit turn clears the session's remembered limits", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const id="ses_autoCompact",folder=path.join(codex.home,"agents/sessions",id),file=path.join(codex.home,"agents/auto.json");
  const list={id:"work",name:"Work",entries:[{providerID:providers.grok,modelID:"acp-test"},{providerID:provider,modelID:"gpt-test"}]};
  try{
    codex.seed(id);const header=path.join(folder,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
    write(file,JSON.stringify({lists:[list],limits:[{key:providers.grok,scope:"provider",known:true,until:Date.now()+3600000}]}));
    codex.script("Build", [["item/completed",{item:{type:"agentMessage",id:"last-maker",text:"Codex did the work."}}]]);
    await codex.start();await codex.prompt(id,"Build");
    const rows=await codex.idles(id);assert.equal(rows.at(-1).outcome,"succeeded");assert.match(texts(rows).join(""),/Codex did the work/);
    assert.equal(grok.prompts().length,0);
    const compact=await codex.compact(id);assert.equal(compact.status,200,compact.text);
    await until(()=>codex.sent("thread/compact/start").length===1,"The last native thread was not asked to summarize.");
    await codex.idles(id,2);
    assert.equal(grok.prompts().length,0);
    assert.equal(codex.sent("thread/compact/start")[0].params.threadId,codex.sent("turn/start")[0].params.threadId);
    assert.equal(readJSON(header).model.providerID,"auto");
    const meta=path.join(folder,"agent.json");
    assert.ok(readJSON(meta).autoHeld?.length,"The comparison needs the remembered list limit.");
    const selected=await request(codex.listener,"POST",codex.route(id)+"/model",{model:{providerID:provider,id:"gpt-test"}},headers);assert.equal(selected.status,200,selected.text);
    await codex.prompt(id,"Explicit message");await codex.idles(id,3);
    assert.equal(readJSON(meta).autoHeld,undefined);
  }finally{await codex.close();}
});

test("Custom Auto skips a signed-out account, but retries an ordinary failure next time", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex({signedIn:false});const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const file=path.join(codex.home,"agents/auto.json"),id="ses_autoSignedOut";
  const list={id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:providers.grok,modelID:"acp-test"}]};
  try{
    codex.seed(id);const header=path.join(codex.home,"agents/sessions",id,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
    write(file,JSON.stringify({lists:[list],limits:[]}));grok.script("First request",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"The signed-in agent answered."}}}]);
    await codex.start();await codex.prompt(id,"First request");const first=await codex.idles(id);
    assert.equal(first.at(-1).outcome,"succeeded");assert.equal(codex.sent("turn/start").length,0);assert.equal(grok.prompts().length,1);
    assert.equal(readJSON(file).limits.length,0);
    // The only available agent has an ordinary failure. It must not be held as quota-limited.
    grok.script("Ordinary failure",[{error:{code:-32602,message:"The requested model isn't available for this call."}}]);
    await codex.prompt(id,"Ordinary failure");const failed=await codex.idles(id,2);assert.equal(failed.at(-1).outcome,"failed");
    assert.equal(readJSON(file).limits.length,0);assert.equal(grok.prompts().length,2);
    const recovered=[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"It worked now."}}}];
    grok.script("Ordinary failure",recovered);grok.script("Try again",recovered);
    await codex.prompt(id,"Try again");const last=await codex.idles(id,3);assert.equal(last.at(-1).outcome,"succeeded",JSON.stringify(last.at(-1)));assert.equal(grok.prompts().length,3);assert.match(grok.prompts().at(-1),/Try again/);
    assert.equal(codex.sent("turn/start").length,0);
  }finally{await codex.close();}
});

test("Custom Auto folds a resolved alias without retrying a held model at another effort, while preserving its saved alias",{skip,timeout:120000},async()=>{
  const claude=await scriptedClaude({stands:"sonnet"});const grok=agentsOn(claude.home,claude.env);Object.assign(claude.env,grok.env);
  const file=path.join(claude.home,"agents/auto.json"),id="ses_autoAlias",warm="ses_autoAliasWarm",maker="claude-code";
  const list={id:"work",name:"Work",entries:[{providerID:maker,modelID:"sonnet"},{providerID:maker,modelID:"default"},{providerID:maker,modelID:"default",variant:"high"},{providerID:providers.grok,modelID:"acp-test"}]};
  try{
    claude.seed(warm,{model:"default"});claude.seed(id,{model:"default"});const header=path.join(claude.home,"agents/sessions",id,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
    write(file,JSON.stringify({lists:[list],limits:[]}));
    claude.script("Warm the catalog",[...streams("$UUID",[{type:"text",text:"Warm."}]),result(["$UUID"])]);
    await claude.start();await claude.prompt(warm,"Warm the catalog");await claude.idles(warm);
    const route="kuvo/agents/api/kuvo/auto",get=()=>request(claude.listener,"GET",route,undefined,headers,45000);
    const displayed=(await get()).json.data.lists.find(each=>each.id==="work");
    assert.deepEqual(displayed.entries.map(each=>[each.providerID,each.modelID,each.variant??""]),[[maker,"sonnet",""],[maker,"sonnet","high"],[providers.grok,"acp-test",""]]);
    const save=await request(claude.listener,"PUT",route+"/work",{revision:displayed.revision,entries:displayed.entries},headers,45000);
    assert.equal(save.status,200,save.text);assert.equal(readJSON(file).lists[0].entries.find(each=>each.variant==="high").modelID,"default");
    const resetsAt=Math.floor(Date.now()/1000)+3600;
    claude.script("Try the aliases",[...streams("$UUID",[{type:"text",text:"Started it."}]),{type:"rate_limit_event",rate_limit_info:{status:"rejected",rateLimitType:"seven_day_sonnet",resetsAt}},result(["$UUID"],"error_during_execution")]);
    grok.script("Try the aliases",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Finished."}}}]);
    await claude.prompt(id,"Try the aliases");const final=await claude.idles(id);assert.equal(final.at(-1).outcome,"succeeded",JSON.stringify(final));
    assert.equal(claude.heard().filter(line=>line.type==="user"&&JSON.stringify(line.message).includes("Try the aliases")).length,1);
    assert.equal(grok.prompts().length,1);assert.match(grok.prompts()[0],/Started it\./);
    const hold=readJSON(file).limits.find(each=>each.key===maker+"/sonnet");assert.equal(hold.scope,"model");assert.equal(hold.until,resetsAt*1000);
    assert.match(final.filter(row=>row.type==="synthetic").map(row=>row.text).join("\n"),/Sonnet 5\.5.*reached this model's limit.*Going on with/i);
  }finally{await claude.close();}
});

test("Custom Auto records every actual limit and the first known reset after exhausting an interleaved list",{skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
  const id="ses_autoAllHit",file=path.join(codex.home,"agents/auto.json"),header=path.join(codex.home,"agents/sessions",id,"session.json");
  const list={id:"work",name:"Work",entries:[{providerID:providers.grok,modelID:"acp-test"},{providerID:provider,modelID:"gpt-test"},{providerID:providers.grok,modelID:"acp-other"},{providerID:provider,modelID:"gpt-other"}]};
  try{
    codex.seed(id);write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));write(file,JSON.stringify({lists:[list],limits:[{key:"unrelated",scope:"provider",known:true,until:Date.now()+10000}]}));
    grok.script("Attempt the job",[{error:{code:-32602,message:"Usage limit exceeded. Try again in 3h 20m."}}]);
    const error={message:"Too many requests.",codexErrorInfo:"rateLimitExceeded"};
    const limited=[["error",{error,willRetry:false}],{end:{status:"failed",error}}];
    codex.script("Attempt the job",limited);codex.script("Carry on with my last message",limited);
    await codex.start();const begun=Date.now();await codex.prompt(id,"Attempt the job");const rows=await codex.idles(id);
    assert.equal(rows.at(-1).outcome,"failed");assert.match(rows.at(-1).error.message,/No other model in your Custom Auto list can run now.*At a usage limit: Grok until/i);
    assert.equal(rows.filter(row=>row.type==="user").length,1);assert.equal(rows.filter(row=>row.type==="idle").length,1);assert.equal(rows.filter(row=>row.type==="synthetic").length,3);
    assert.equal(grok.prompts().length,1);assert.deepEqual(codex.sent("turn/start").map(each=>each.params.model),["gpt-test","gpt-other"]);
    const limits=readJSON(file).limits;const providerHold=limits.find(each=>each.key===providers.grok);assert.equal(providerHold.scope,"provider");assert.equal(providerHold.known,true);assert.ok(providerHold.until>=begun+12000000&&providerHold.until<=Date.now()+12000000);
    assert.deepEqual(rows.at(-1).error.limit,{scope:"model",resetsAt:providerHold.until});
    assert.equal(limits.filter(each=>each.key.startsWith(provider+"/")).length,2);
    await codex.stop();await codex.start();await codex.prompt(id,"One more time");const second=await codex.idles(id,2);
    assert.deepEqual(second.at(-1).error.limit,rows.at(-1).error.limit);assert.equal(grok.prompts().length,1);assert.equal(codex.sent("turn/start").length,2);
  }finally{await codex.close();}
});


test("Custom Auto runs the fourth model with three held, then the second when it resets, not the still-held first",{skip,timeout:120000},async()=>{
 const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);
 const id="ses_autoSecondReset",folder=path.join(codex.home,"agents/sessions",id),file=path.join(codex.home,"agents/auto.json");
 const entries=[{providerID:provider,modelID:"gpt-test"},{providerID:provider,modelID:"gpt-other"},{providerID:providers.grok,modelID:"acp-test"},{providerID:providers.grok,modelID:"acp-fast"}];
 const limits=entries.slice(0,3).map(entry=>({key:entry.providerID+"/"+entry.modelID,scope:"model",known:true,until:Date.now()+3600000}));
 try{
  codex.seed(id);const header=path.join(folder,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
  write(file,JSON.stringify({lists:[{id:"work",name:"Work",entries}],limits}));
  await codex.start();await codex.prompt(id,"Work from the fourth model");await codex.idles(id);
  assert.equal(grok.prompts().length,1);assert.equal(codex.sent("turn/start").length,0);
  await codex.stop();const saved=readJSON(file);write(file,JSON.stringify({...saved,limits:saved.limits.map(limit=>limit.key===limits[1].key?{...limit,until:1}:limit)}));
  await codex.start();await codex.prompt(id,"Continue on the next available model");const rows=await codex.idles(id,2);
  assert.deepEqual(codex.sent("turn/start").map(row=>row.params.model),["gpt-other"]);assert.equal(grok.prompts().length,1);
  assert.match(rows.filter(row=>row.type==="synthetic").at(-1).text,/Back on.*gpt-other.*limit has reset/i);
  // Explicitly choosing a maker clears the previous Auto-held session marks.
  await codex.stop();write(file,JSON.stringify({...readJSON(file),limits:[]}));await codex.start();
  const select=async model=>{const r=await request(codex.listener,"POST",codex.route(id)+"/model",{model},headers);assert.equal(r.status,200,r.text);};
  await select({providerID:provider,id:"gpt-test"});await codex.prompt(id,"Explicit choice");await codex.idles(id,3);
  await select({providerID:"auto",id:"work"});await codex.prompt(id,"Choose automatically again");const final=await codex.idles(id,4);
  assert.deepEqual(codex.sent("turn/start").map(row=>row.params.model),["gpt-other","gpt-test","gpt-test"]);
  assert.equal(final.filter(row=>row.type==="synthetic"&&row.text.startsWith("Back on ")).length,1);
 }finally{await codex.close();}
});

test("an earlier maker can carry on by itself without claiming messages it never saw",{skip,timeout:120000},async()=>{
 const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);const id="ses_ownMissedHistory";
 try{
  grok.seed(id);const words=text=>({update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}});
  grok.script("For Grok",[words("Grok did the first part."),{own:{until:"own-after-other",steps:[words("A background task finished."),{ext:["_x.ai/session/prompt_complete",{promptId:"task-completed-own-missed",stopReason:"end_turn"}]}]}}]);
  codex.script("For Codex",[["item/completed",{item:{type:"agentMessage",id:"other-part",text:"Codex did the intervening part."}}]]);
  await codex.start();await codex.prompt(id,"For Grok");await codex.idles(id,1);
  const choose=async(providerID,model)=>{const r=await request(codex.listener,"POST",codex.route(id)+"/model",{model:{providerID,id:model}},headers);assert.equal(r.status,200,r.text);};
  await choose(provider,"gpt-test");await codex.prompt(id,"For Codex");await codex.idles(id,2);
  grok.go("own-after-other");const own=await codex.idles(id,3);assert.equal(own.at(-1).outcome,"succeeded");assert.match(texts(own).join(""),/A background task finished/);assert.equal(codex.saved(id).model.providerID,provider);
  await choose(providers.grok,"acp-test");grok.script("Back to Grok",[words("Grok did the last part.")]);await codex.prompt(id,"Back to Grok");const final=await codex.idles(id,4);
  assert.equal(final.at(-1).outcome,"succeeded");const sent=grok.prompts().at(-1);assert.match(sent,/For Codex/);assert.match(sent,/Codex did the intervening part/);assert.match(sent,/Back to Grok/);assert.doesNotMatch(sent,/For Grok\n/);
 }finally{await codex.close();}
});


test("a maker you stopped is not told its own stopped turn as missed history",{skip,timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_carryOwnStop";
 try{
  codex.seed(id);codex.script("Wait here",[["item/completed",{item:{type:"agentMessage",id:"partial",text:"I began."}}],{until:"continue-after-stop"}]);
  await codex.start();await codex.prompt(id,"Wait here");await until(async()=>(await codex.rows(id)).some(row=>row.content?.some(part=>part.text==="I began.")),"No partial answer.");
  await codex.interrupt(id);const stopped=await codex.idles(id);assert.equal(stopped.at(-1).outcome,"interrupted");
  await codex.prompt(id,"Continue now");await codex.idles(id,2);
  const text=codex.sent("turn/start").at(-1).params.input[0].text.split("\n\n<from-phone>")[0];assert.equal(text,"Continue now");
 }finally{await codex.close();}
});


test("Claude Code is told a steered message it never got to on the next turn",{skip,timeout:90000},async()=>{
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


test("a native run whose process broke is handed the missed history on its next conversation",{skip,timeout:90000},async()=>{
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

for(const maker of ["Antigravity","Cursor"])test(`Custom Auto runs ${maker}'s own selected model without changing the conversation model`,{skip,timeout:120000},async()=>{
 const isCursor=maker==="Cursor";const native=isCursor?"cursor":providers.agy;const desired=isCursor?"composer-2":"acp-test";
 const fixture=isCursor?await (await import("./cursor.mjs")).scriptedCursor():await scriptedAcp({names:["agy"]});const id="ses_autoMaker"+maker;
 try{
  if(isCursor)fixture.seed(id,{model:desired});else fixture.seed(id,native,{model:desired});
  const header=path.join(fixture.home,"agents/sessions",id,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
  write(path.join(fixture.home,"agents/auto.json"),JSON.stringify({lists:[{id:"work",name:"Work",entries:[{providerID:native,modelID:desired}]}],limits:[]}));
  if(isCursor)fixture.script("Choose this model",{steps:[{type:"text-delta",text:"Used the model."}]});else fixture.script("Choose this model",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Used the model."}}}]);
  await fixture.start();await fixture.prompt(id,"Choose this model");const rows=await fixture.idles(id);assert.equal(rows.at(-1).outcome,"succeeded",JSON.stringify(rows));
  assert.match(texts(rows).join(""),/Used the model/);assert.equal(rows.filter(row=>row.type==="user").length,1);assert.equal(rows.find(row=>row.type==="assistant").model.providerID,native);
  assert.deepEqual(readJSON(header).model,{providerID:"auto",id:"work"});
 }finally{await fixture.close();}
});

test("an ACP model that refused a message gets the original instructions with the next Auto model",{skip,timeout:120000},async()=>{
 const acp=await scriptedAcp({names:["grok"],agy:false});const id="ses_autoAcpRefusal",folder=path.join(acp.home,"agents/sessions",id);
 try{
  acp.seed(id,providers.grok);const header=path.join(folder,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
  write(path.join(folder,"agent.json"),JSON.stringify({kuvoInstructions:{worktree:"Keep the work in this fixture's worktree."}}));
  write(path.join(acp.home,"agents/auto.json"),JSON.stringify({lists:[{id:"work",name:"Work",entries:[{providerID:providers.grok,modelID:"acp-test"},{providerID:providers.grok,modelID:"acp-fast"}]}],limits:[]}));
  acp.script("Build the fixture",[{until:"refuse-first"},{error:{code:-32602,message:"Cannot use this model"}}]);
  await acp.start();await acp.prompt(id,"Build the fixture");await until(()=>acp.sent("session/prompt").length===1,()=>acp.log());
  acp.script("Build the fixture",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Built on the next model."}}}]);acp.go("refuse-first");
  const rows=await acp.idles(id);assert.equal(rows.at(-1).outcome,"succeeded",JSON.stringify(rows));assert.match(texts(rows).join(""),/Built on the next model/);
  const sent=acp.sent("session/prompt");assert.equal(sent.length,2);for(const prompt of sent){const text=prompt.params.prompt.filter(part=>part.type==="text").map(part=>part.text).join("\n");assert.match(text,/Keep the work in this fixture's worktree/);assert.match(text,/Build the fixture/);}
  assert.equal(rows.filter(row=>row.type==="user").length,1);
 }finally{await acp.close();}
});

test("an explicitly selected model that refused the first message passes that message to the next model",{skip,timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_explicitModelRefusal";
 try{
  codex.seed(id);write(path.join(codex.env.HOME,"codex-turn-refusals.json"),JSON.stringify({"gpt-test":"Cannot use this model"}));
  await codex.start();await codex.prompt(id,"Please build the first fixture");const first=await codex.idles(id);assert.notEqual(first.at(-1).outcome,"succeeded");
  const r=await request(codex.listener,"POST",codex.route(id)+"/model",{model:{providerID:provider,id:"gpt-other"}},headers);assert.equal(r.status,200,r.text);
  await codex.prompt(id,"Try it again please");const final=await codex.idles(id,2);assert.equal(final.at(-1).outcome,"succeeded");
  const text=codex.sent("turn/start").at(-1).params.input[0].text;assert.match(text,/Please build the first fixture/);assert.match(text,/Try it again please/);
 }finally{await codex.close();}
});

test("Custom Auto passes a maker whose native process refuses initialization to the next maker",{skip,timeout:120000},async()=>{
 const codex=await scriptedCodex();const grok=agentsOn(codex.home,codex.env);Object.assign(codex.env,grok.env);const id="ses_autoStartRefused";
 try{
  codex.seed(id);const header=path.join(codex.home,"agents/sessions",id,"session.json");write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"work"}}));
  write(path.join(codex.home,"agents/auto.json"),JSON.stringify({lists:[{id:"work",name:"Work",entries:[{providerID:provider,modelID:"gpt-test"},{providerID:providers.grok,modelID:"acp-test"}]}],limits:[]}));
  write(path.join(codex.root,"codex-refuses-initialize"),"");grok.script("Try the available maker",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"The other maker did it."}}}]);
  await codex.start();await codex.prompt(id,"Try the available maker");const rows=await codex.idles(id);
  assert.equal(rows.at(-1).outcome,"succeeded",JSON.stringify(rows));assert.match(texts(rows).join(""),/The other maker did it/);
  assert.ok(codex.sent("initialize").length>=1);assert.equal(codex.sent("turn/start").length,0);assert.equal(grok.prompts().length,1);assert.equal(rows.filter(row=>row.type==="user").length,1);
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
  ["Grok", () => scriptedAcp({names: ["grok"], agy: false}), (f, id) => f.seed(id, providers.grok), "high"],
  ["Grok whose model doesn't mark a default", () => scriptedAcp({names: ["grok"], agy: false}), (f, id) => {
    f.seed(id, providers.grok);
    write(path.join(f.root, "acp-models.json"), JSON.stringify([{modelId: "acp-test", name: "ACP Test"}]));
  }, "high"],
  ["Antigravity", () => scriptedAcp({names: ["agy"], grok: false}), (f, id) => f.seed(id, providers.agy), "high"],
  ["Antigravity on a model other than its initial one", () => scriptedAcp({names: ["agy"], grok: false}), (f, id) => {
    f.seed(id, providers.agy, {model: "acp-fast"});
    write(path.join(f.root, "agy-model-defaults.json"), JSON.stringify({"acp-fast": "low"}));
  }, "low"],
  ["Cursor", async () => (await import("./cursor.mjs")).scriptedCursor(), (f, id) => f.seed(id), "high"],
]) {
  test(`the default thinking level is reported for ${maker} without selecting it`, { timeout: 90000, skip: boxBinary().typescript }, async () => {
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
