// A bot's job changes only in a turn its user wrote in, and their answer on a question card is such
// words, whichever agent the bot runs on: the box records every card's answer in one place. An answer
// another agent gave (`answer_ask`) is not. Real boxes, each with a scripted stand-in agent.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { boxBinary, isolatedEnv, keptRows, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { providers, scriptedAcp, seedAcpSession } from "./acp.mjs";
import { answerSessionAsk, canUse, headers, provider as claudeProvider, result, scriptedClaude, sessionAsks, stopFixtureHolders, stopPids, transcript } from "./claude.mjs";
import { provider as codexProvider, scriptedCodex } from "./codex.mjs";
import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

const QUESTION = "Which builds should I watch?", OPTIONS = ["Nightly", "Release"];
const options = OPTIONS.map(label => ({ label }));
const route = id => `kuvo/agents/api/session/${id}`;

/**
 * Each agent: its `provider` and `model`, and `open()`, a computer it's scripted on, not started yet.
 * There `asks(id)` has it ask its question in a turn that then ends, and `holds()` keeps the turn the
 * answer begins under way until `ends()`.
 */
const scriptedAsk = (open, steps) => async () => {
  const box = await open();
  let turns = 0;
  return {
    home: box.home, start: () => box.start(), close: () => box.close(), log: () => box.log(),
    asks: async id => {
      box.script(`Ask ${id}`, steps(id));
      await box.prompt(id, `Ask ${id}`);
    },
    holds: () => box.script(QUESTION, [{ until: `answered-${++turns}` }, ...(box.lastly ?? [])]),
    ends: () => box.go(`answered-${turns}`),
  };
};
const acp = (name, asks) => ({
  provider: providers[name], model: "acp-test",
  open: scriptedAsk(() => scriptedAcp({ names: [name] }), id => [{ ask: asks(id) }]),
});
const AGENTS = {
  "Claude Code": {
    provider: claudeProvider, model: "opus",
    open: scriptedAsk(async () => Object.assign(await scriptedClaude(), { lastly: [result(["$UUID"])] }), id => [
      canUse(`q-${id}`, "AskUserQuestion", { questions: [{ question: QUESTION, header: "Builds", options }] }, `toolu_${id}`),
      { reply: `q-${id}` }, result(["$UUID"]),
    ]),
  },
  Codex: {
    provider: codexProvider, model: "gpt-test",
    open: scriptedAsk(() => scriptedCodex(), id => [
      ["item/completed", { item: { type: "agentMessage", id: `q-${id}`, text: QUESTION, delivery: "async", questions: [{ title: QUESTION, options: OPTIONS }] } }],
    ]),
  },
  Antigravity: acp("agy", id => ["session/request_permission", {
    toolCall: { toolCallId: `interaction_${id}`, title: QUESTION }, options: OPTIONS.map(name => ({ optionId: name, kind: "allow_once", name })),
  }]),
  OpenCode: { provider: "opencode-agent", model: "default", open: openCode },
};

async function openCode() {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), log = path.join(root, "heard.jsonl");
  privateHome(home);
  const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1" };
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  const standIn = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  write(openCodeProgram(root, home), `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(standIn)} ${quote(log)} "$@"\n`, { mode: 0o755 });
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  const relay = await localRelay();
  const server = () => JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
  const heard = kind => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [])
    .filter(Boolean).map(line => JSON.parse(line)).filter(row => row.kind === kind).map(row => row.session);
  const created = () => heard("created");
  // (Its own conversation of each of ours, and whether its turn is held.)
  const own = {};
  let box, listener, held, prompts;
  const native = async (id, what, body) => {
    const done = await fetch(`http://127.0.0.1:${server().port}/api/session/${id}/${what}`, {
      method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body),
    });
    assert.equal(done.status, 200);
  };
  return {
    home, log: () => box?.log() ?? "",
    start: async () => {
      box = startBox({ binary: boxBinary(), home, env, relay });
      return listener = await box.ready();
    },
    asks: async id => {
      const before = created();
      const sent = await request(listener, "POST", route(id) + "/prompt", { id: `msg_${id.slice(4)}Ask`, text: "Ask" }, headers, 45000);
      assert.equal(sent.status, 200, sent.text);
      await until(async () => (await transcript(listener, route(id))).some(row => row.type === "idle"), "OpenCode never answered.", 30000);
      own[id] = created().find(each => !before.includes(each));
      await native(own[id], "fixture-shell-ended", { report: `msg_${id.slice(4)}Report`, words: "Asked.", form: {
        id: `frm_${id}`, title: "Builds", metadata: { kind: "question" },
        fields: [{ key: "q0", type: "string", title: "Builds", description: QUESTION, required: true, custom: true, options: OPTIONS.map(value => ({ value, label: value })) }],
      } });
    },
    holds: id => { held = id; prompts = heard("prompt").length; write(log + ".hold", ""); },
    ends: async () => {
      const at = own[held] ?? await until(() => heard("prompt")[prompts], "OpenCode never got the message.", 30000);
      fs.unlinkSync(log + ".hold");
      await native(at, "fixture-end", { words: "Done." });
    },
    close: async () => {
      let pid;
      try { pid = server().pid; } catch {}
      await box?.stop();
      if (pid) await stopPids([pid]);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    },
  };
}

/** A bot on this agent, its conversation begun by `ses_lead`, which may answer what it asks. */
function bot(home, id, { provider, model }) {
  const folder = path.join(home, "bots", `bot_${id}`), directory = path.join(folder, "workspace"), session = `ses_${id}`;
  fs.mkdirSync(directory, { recursive: true });
  seedAcpSession(home, session, provider, { directory, model, title: id, metadata: { kuvo: { startedBy: "ses_lead", line: ["ses_lead"], wake: [], depth: 1 } } });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: `bot_${id}`, name: id, model: { providerID: provider, id: model }, created: "2026-10-22T08:00:00Z" }));
  for (const [file, text] of [["session", session], ["via", "bridge"], ["directory", directory], ["MEMORY.md", ""]]) write(path.join(folder, file), text);
  return session;
}

for (const [name, agent] of Object.entries(AGENTS)) {
  const skip = name === "OpenCode" && process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";
  test(`a bot on ${name} may change its job once you answer its card, and not when another agent does`, { skip, timeout: 120000 }, async () => {
    const box = await agent.open();
    try {
      write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
      seedAcpSession(box.home, "ses_lead", agent.provider, { model: agent.model, title: "Lead" });
      const bots = { you: bot(box.home, "yours", agent), lead: bot(box.home, "theirs", agent) };
      const listener = await box.start();
      const tool = async (tool, args, session) => {
        const answer = await request(listener, "POST", "kuvo/agent-tools", { name: tool, arguments: args, session }, headers, 45000);
        assert.equal(answer.status, 200, answer.text);
        return answer.json;
      };
      for (const by of ["lead", "you"]) {
        const session = bots[by];
        await box.asks(session);
        const card = await until(async () => (await sessionAsks(listener, session)).find(ask => ask.kind === "question"), "Its question's card never showed.", 30000);
        const ended = await until(async () => {
          const rows = keptRows(box.home, session);
          const active = (await request(listener, "GET", "kuvo/agents/api/session/active", undefined, headers)).json?.data?.[session];
          return rows.at(-1)?.type === "idle" && !active && rows.length;
        }, "The turn it asked in never ended.", 30000);
        await box.holds(session);
        if (by === "you") await answerSessionAsk(listener, session, card.id, { answers: { [card.questions[0].key]: "Nightly" } });
        else {
          const answered = await tool("answer_ask", { session, ask: card.id, reason: "They always do", answer: "Nightly" }, "ses_lead");
          assert.equal(answered.isError, false, answered.text);
        }
        // The turn its answer began, and nothing else.
        const turn = await until(async () => {
          const rows = keptRows(box.home, session).slice(ended);
          return rows.some(row => row.metadata?.kuvo?.questionAnswer) && rows;
        }, "Its answer never reached the bot.", 30000);
        assert.ok(!turn.some(row => row.type === "idle"), JSON.stringify(turn));
        assert.equal(turn.filter(row => row.type === "user").length, 1, JSON.stringify(turn));
        const job = await tool("set_job", { summary: "Watch the nightly builds", details: "Tell the user when one fails." }, session);
        assert.equal(job.isError, by === "lead", `${by}: ${job.text}`);
        if (by === "lead") assert.match(job.text, /^Only the user can change your job/);
        await box.ends();
        await until(() => keptRows(box.home, session).at(-1)?.type === "idle", "The answer's turn never ended.", 30000);
      }
    } catch (error) {
      throw new Error(`${error.message}\n${box.log()}`, { cause: error });
    } finally {
      await box.close();
    }
  });
}

for (const [name, agent] of Object.entries(AGENTS)) {
  const skip = name === "OpenCode" && process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";
  test(`a bot on ${name} has its job back once you go back to before it changed it`, { skip, timeout: 120000 }, async () => {
    const box = await agent.open();
    try {
      write(path.join(box.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
      const session = bot(box.home, "yours", agent);
      const listener = await box.start();
      const ask = (method, path, body) => request(listener, method, path, body, headers, 45000);
      const job = async () => (await ask("GET", "kuvo/bots")).json.bots.find(each => each.id === "bot_yours").jobDetails;
      const told = () => JSON.parse(fs.readFileSync(path.join(box.home, "agents/sessions", session, "agent.json"), "utf8")).kuvoInstructions["kuvo.bot"];
      const ended = () => until(async () => {
        const active = (await ask("GET", "kuvo/agents/api/session/active")).json?.data?.[session];
        return !active && keptRows(box.home, session).at(-1)?.type === "idle";
      }, "The turn never ended.", 30000);
      const JOB = "Watch the nightly builds.";
      assert.equal((await ask("PATCH", "kuvo/bots/bot_yours", { jobDetails: JOB })).status, 200);
      // A turn of yours in which it adds to its job.
      const adds = async (id, line) => {
        await box.holds(session);
        const sent = await ask("POST", route(session) + "/prompt", { id, text: QUESTION });
        assert.equal(sent.status, 200, sent.text);
        await until(() => keptRows(box.home, session).some(row => row.id === id), "Your message never reached it.", 30000);
        const said = await ask("POST", "kuvo/agent-tools", { name: "set_job", arguments: { add: line }, session });
        assert.equal(said.json.isError, false, said.text);
        await box.ends();
        await ended();
        assert.equal(await job(), `${JOB}\n\n${line}`);
      };
      await adds("msg_adds", "Never on Fridays.");
      const undo = await ask("POST", route(session) + "/revert/stage", { messageID: "msg_adds" });
      assert.equal(undo.status, 200, undo.text);
      assert.equal(await job(), JOB);
      assert.equal((await ask("DELETE", route(session) + "/revert")).status, 200);
      assert.equal(await job(), `${JOB}\n\nNever on Fridays.`);
      assert.equal((await ask("POST", route(session) + "/revert/stage", { messageID: "msg_adds" })).status, 200);
      // Your next message makes that final, and it's told the job it has.
      await adds("msg_next", "Never on Mondays.");
      assert.ok(told().includes(JOB) && !told().includes("Fridays"));
      await box.holds(session);
      const edited = await ask("POST", route(session) + "/edit-resend", { messageID: "msg_next", id: "msg_edited", text: QUESTION });
      assert.equal(edited.status, 200, edited.text);
      assert.equal(await job(), JOB);
      assert.ok(!told().includes("Mondays"));
      await box.ends();
      await ended();
    } catch (error) {
      throw new Error(`${error.message}\n${box.log()}`, { cause: error });
    } finally {
      await box.close();
    }
  });
}
