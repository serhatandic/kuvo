// Codex through each resident, on a scripted `codex app-server` (codex.test.ts): its account,
// signing in, its models, and its turns.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import fs from "node:fs";
import {
  boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, queueReady, releasedStart, request, scratch, toldHeader, until, withoutPersonLine, write, yourInstructions,
} from "./adapter.mjs";
import {
  answerSessionAsk, assertCommandCard, assertMatch, assertPreservedParentTranscript, askFirst, idles, sessionAsks, keptListener, steps, stopFixtureHolders, stopPids, texts, toolCalls,
  transcript, twoReleases,
} from "./claude.mjs";
import { provider, scriptedCodex, seedCodexAuth, seedCodexSession, standInCodex } from "./codex.mjs";
import { setWakes } from "./wakes.mjs";
import { savedLine } from "./line.mjs";
import { choose, save } from "./settings-store.mjs";
import { undoNoted } from "./undo-store.mjs";

const headers = { "x-kuvo-from": "app" };
const picker = "kuvo/models/offered?refresh=1";
const oauth = `kuvo/agents/api/integration/${provider}/connect/oauth`;

const offered = async (listener) => {
  const answer = await request(listener, "GET", picker, undefined, headers, 45000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.models.filter((model) => model.providerID === provider);
};

/** A resident of its own for one case. */
async function withCodex(fixture, check, prepare = () => {}) {
  const codex = await scriptedCodex(fixture);
  try {
    prepare(codex);
    await codex.start();
    await check(codex);
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
}

describe("Codex's account and models", () => {
  test("opening the app reads the signed-in account and cached models without starting Codex", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      const answer = await request(codex.listener, "GET", "kuvo/models/offered", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      const accounts = await request(codex.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
      assert.equal(accounts.status, 200, accounts.text);
      const row = accounts.json.data.find(row => row.id === provider);
      assert.equal(row.metadata.account, "Codex · Plan not checked · you@example.test");
      assert.equal(codex.heard().filter(line => line.argv).length, 0, "Reading the catalog started the app-server");
      assert.deepEqual(answer.json.models.filter(model => model.providerID === provider).map(model => model.id), ["gpt-test"]);
      // A picker asks to look again each time it opens: that starts nothing either, and Codex's cache stays.
      assert.deepEqual((await offered(codex.listener)).map(model => model.id), ["gpt-test"]);
      assert.equal(codex.heard().filter(line => line.argv).length, 0, "Opening a picker started the app-server");
      assert.ok(fs.existsSync(path.join(codex.root, ".codex", "models_cache.json")), "Opening a picker removed Codex's cache");
    }, codex => {
      write(path.join(codex.root, ".codex", "models_cache.json"), JSON.stringify({models:[{slug:"gpt-test",display_name:"GPT Test",visibility:"list",priority:0}]}));
    });
  });

  const passive = "kuvo/models/offered";
  const listed = async (listener, route) => {
    const answer = await request(listener, "GET", route, undefined, headers, 45000);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const ids = (answer) => answer.models.filter((model) => model.providerID === provider).map((model) => model.id);
  const launches = (codex) => codex.heard().filter((line) => line.argv).length;

  test("a fresh sign-in with no list kept anywhere lists Codex's models, with one app-server for every ask", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      // Two pickers at once, then each again.
      const asked = await Promise.all([passive, picker].map((route) => listed(codex.listener, route)));
      for (const route of [passive, picker]) asked.push(await listed(codex.listener, route));
      for (const answer of asked) assert.deepEqual(ids(answer), ["gpt-test", "gpt-mini"]);
      assert.equal(launches(codex), 1);
    });
  });

  test("a model list that was never kept and a Codex that won't start leave the picker answering, and it lists once Codex starts", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      // The fresh setup's welcome bot may already have tried to choose a model
      // before the resident published its routes. Count the picker asks from here.
      assert.equal((await request(codex.listener, "GET", "kuvo/info", undefined, headers)).status, 200);
      const before = launches(codex);
      for (const asks of [1, 2]) {
        const answer = await listed(codex.listener, picker);
        assert.deepEqual(ids(answer), []);
        assert.deepEqual(answer.unavailable, [{ id: provider }]);
        assert.equal(launches(codex), before + asks, "One start for each ask");
      }
      fs.rmSync(path.join(codex.root, "codex-refuses-initialize"));
      assert.deepEqual(ids(await listed(codex.listener, passive)), ["gpt-test", "gpt-mini"]);
      assert.equal(launches(codex), before + 3, "One more start recovers the list");
    }, (codex) => write(path.join(codex.root, "codex-refuses-initialize"), ""));
  });

  test("a temporary model-list failure drops the old list and confirms a new list on retry", { timeout: 60000 }, async () => {
    await withCodex({}, async codex => {
      assert.deepEqual(ids(await listed(codex.listener, passive)), ["gpt-test", "gpt-mini"]);
      const gate = path.join(codex.root, "codex-refuses-models");
      // Its own cache may still contain the previous list after the app-server has stopped.
      write(path.join(codex.root, ".codex", "models_cache.json"), JSON.stringify({
        models: [{slug: "old-native-model", display_name: "Old native model", visibility: "list"}],
      }));
      write(gate, "");
      const unknown = await listed(codex.listener, picker);
      assert.deepEqual(ids(unknown), []);
      assert.deepEqual(unknown.unavailable, [{id: provider}]);
      assert.equal(unknown.note, "Loading models…");
      assert.deepEqual(ids(await listed(codex.listener, passive)), [], "A passive read must not revive the old list");
      await codex.stop();
      await codex.start();
      assert.deepEqual(ids(await listed(codex.listener, passive)), [], "A restart must not revive the native cache");
      fs.rmSync(gate);
      assert.deepEqual(ids(await listed(codex.listener, passive)), ["gpt-test", "gpt-mini"]);
    });
  });

  // A real turn is what starts the app-server. The picker then reads its catalog.
  const modelSession = "ses_codex_catalog";
  const startForModels = async codex => {
    await codex.prompt(modelSession, "List models.");
    await codex.idles(modelSession);
  };
  const seedModelSession = codex => codex.seed(modelSession, { directory: codex.root });

  test("its models as it lists them: its default first, with its speeds, and one it hides from its picker", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      await startForModels(codex);
      const cache = path.join(codex.root, ".codex", "models_cache.json");
      write(cache, "{}");
      const models = await offered(codex.listener);
      assert.ok(fs.existsSync(cache), "Opening a picker removed Codex's cache");
      // (One it hides from its picker is listed too, as Codex still runs it.)
      assert.deepEqual(models.map((model) => model.id), ["gpt-test", "gpt-mini"]);
      assertMatch(models[0], { name: "GPT Test" });
      assert.deepEqual(models[0].speeds?.map((speed) => speed.id), ["priority"]);
      // Asked with the ones it hides, which it still runs.
      assert.ok(codex.sent("model/list").every((message) => message.params.includeHidden === true));
      const [started] = codex.heard().filter((line) => line.argv);
      assert.deepEqual(started.argv.slice(0, 1), ["app-server"]);
      assert.ok(started.argv.includes("plugins.computer-use@openai-bundled.enabled=false"), JSON.stringify(started.argv));
      assert.equal(started.env.originator, "kuvo-code");
    }, seedModelSession);
  });

  test("the definitive catalog survives a restart without starting another app-server", { timeout:60000 }, async () => {
    await withCodex({}, async codex => {
      await startForModels(codex);
      const before = await offered(codex.listener);
      const launched = codex.heard().filter(line=>line.argv).length;
      await codex.stop();
      await stopFixtureHolders(codex.home);
      await codex.start();
      const after = await offered(codex.listener);
      assert.deepEqual(after, before);
      assert.equal(codex.heard().filter(line=>line.argv).length, launched);
    }, seedModelSession);
  });

  test("a model list in pages is read whole, in Codex's order with its default first", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      write(path.join(codex.root, "codex-models.json"), JSON.stringify([
        [{ id: "gpt-a", model: "gpt-a", displayName: "GPT A" }],
        [{ id: "gpt-b", model: "gpt-b", displayName: "GPT B", isDefault: true }, { id: "gpt-c", model: "gpt-c", displayName: "GPT C" }],
      ]));
      await startForModels(codex);
      const models = await offered(codex.listener);
      assert.deepEqual(models.map((model) => model.id).sort(), ["gpt-a", "gpt-b", "gpt-c"]);
      assert.equal(codex.sent("model/list").filter((message) => message.params.cursor === "1").length >= 1, true);
    }, seedModelSession);
  });

  test("a model gone from its list is named as it was listed, not by its id", { timeout: 60000 }, async () => {
    const id = "ses_codex_gone_model";
    await withCodex({}, async (codex) => {
      await startForModels(codex);
      const model = async () => {
        const answer = await request(codex.listener, "GET", `kuvo/sessions/models?sessions=${id}`, undefined, headers);
        assert.equal(answer.status, 200, answer.text);
        return answer.json.sessions[id];
      };
      assertMatch(await model(), { name: "GPT Mini", runs: true });
      write(path.join(codex.root, "codex-models.json"), JSON.stringify([[{ id: "gpt-test", model: "gpt-test", displayName: "GPT Test", isDefault: true }]]));
      await until(async () => !(await offered(codex.listener)).some((each) => each.id === "gpt-mini"), "GPT Mini was still listed.");
      const gone = await model();
      assertMatch(gone, { runs: false, missing: "gone" });
      assert.match(gone.refusal, /^GPT Mini is no longer among .*: choose another model\.$/, gone.refusal);
    }, (codex) => {
      seedModelSession(codex);
      codex.seed(id, { directory: codex.root, model: "gpt-mini" });
    });
  });

  test("a signed-out Codex offers no models", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      assert.deepEqual(await offered(codex.listener), []);
      assert.equal(launches(codex), 0, "A signed-out Codex was started to list");
    });
  });

  test("ChatGPT signs it in on its page, and its models are offered then", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      const started = await request(codex.listener, "POST", oauth, { methodID: "chatgpt" }, headers, 20000);
      assert.equal(started.status, 200, started.text);
      const { attemptID, url, mode, instructions } = started.json.data;
      assert.equal(url, "https://auth.example.test/codex");
      assert.equal(mode, "auto");
      assert.equal(instructions, "Finish signing in with ChatGPT in your browser.");
      assert.deepEqual(codex.sent("account/login/start").map((message) => message.params.type), ["chatgpt"]);
      codex.go("codex-login-complete");
      await until(async () => {
        const checked = await request(codex.listener, "GET", `${oauth}/${attemptID}`, undefined, headers);
        return checked.json?.data?.status === "complete";
      }, "The Codex sign-in never finished.");
      assert.ok((await offered(codex.listener)).some((model) => model.id === "gpt-test"));
    });
  });

  test("an OpenAI API key signs it in", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      const answer = await request(codex.listener, "POST", `kuvo/agents/api/integration/${provider}/connect/key`, { key: "sk-fixture" }, headers, 20000);
      assert.ok(answer.status < 300, answer.text);
      assertMatch(codex.sent("account/login/start")[0].params, { type: "apiKey", apiKey: "sk-fixture" });
      assert.ok((await offered(codex.listener)).some((model) => model.id === "gpt-test"));
    });
  });

  test("an OpenAI API key given up while Codex starts never reaches it", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      const act = body => request(codex.listener, "POST", `kuvo/sign-in/action?integration=${provider}&agents=1`, body, headers, 20000);
      const waits = path.join(codex.root, "codex-never-initializes");
      write(waits, "");
      const adding = act({ action: "addKey", key: "sk-fixture", attempt: "key_1" });
      await until(() => launches(codex) > 0, "Codex never started.");
      const cancelled = await act({ action: "cancel", attempt: "key_1" });
      assert.equal(cancelled.status, 200, cancelled.text);
      assert.ok((await adding).status >= 400);
      fs.unlinkSync(waits);
      const next = await act({ action: "addKey", key: "sk-next", attempt: "key_2" });
      assert.equal(next.status, 200, next.text);
      assert.deepEqual(codex.sent("account/login/start").map((message) => message.params.apiKey), ["sk-next"]);
    });
  });

  // A sign-in that doesn't go is never said as a computer that can't be reached (503): what it
  // can't be asked says which agent, and its program failing is the sign-in's failure.
  test("sign-in refusals name the agent, and a program that fails isn't an unreachable computer", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      const call = (method, route, body) => request(codex.listener, method, route, body, headers, 20000);
      const unknown = await call("POST", "kuvo/agents/api/integration/codex-cli@0000ffff/connect/key", { key: "sk-fixture" });
      assert.equal(unknown.status, 404, unknown.text);
      assert.equal(unknown.json.message, "No agent codex-cli@0000ffff.");
      const keyless = await call("POST", "kuvo/agents/api/integration/claude-code/connect/key", { key: "sk-fixture" });
      assert.equal(keyless.status, 400, keyless.text);
      assert.equal(keyless.json.message, "Claude Code doesn't take a key here.");
      write(path.join(codex.root, "codex-refuses-initialize"), "");
      const started = await call("POST", oauth, { methodID: "chatgpt" });
      assert.equal(started.status, 502, started.text);
      assert.equal(started.json.message, "The sign-in couldn’t continue. Try again.");
      const key = await call("POST", `kuvo/agents/api/integration/${provider}/connect/key`, { key: "sk-fixture" });
      assert.equal(key.status, 500, key.text);
      assert.ok(key.json.message, key.text);
    });
  });

  // Signed in or out in a terminal (`codex login`, `codex logout`): the box sees it without a
  // restart, well inside the half minute it keeps an answer, and without a picker asking again.
  const account = async (listener) => {
    const rows = await request(listener, "GET", "kuvo/agents/api/integration", undefined, headers);
    assert.equal(rows.status, 200, rows.text);
    return rows.json.data.find((row) => row.id === provider)?.metadata.account;
  };
  const seen = (check, why) => until(check, why, 8000, 100);

  test("signed in outside Kuvo: the account and its models are there without restarting", { timeout: 60000 }, async () => {
    await withCodex({ signedIn: false }, async (codex) => {
      assert.equal(await account(codex.listener), undefined);
      assert.deepEqual(ids(await listed(codex.listener, passive)), []);
      seedCodexAuth(path.join(codex.root, ".codex"), { type: "chatgpt", email: "you@example.test", planType: "pro" });
      await seen(async () => await account(codex.listener) === "Codex · Plan not checked · you@example.test", "The sign-in made outside Kuvo wasn't seen.");
      await seen(async () => ids(await listed(codex.listener, passive)).includes("gpt-test"), "Its models weren't offered after the sign-in made outside Kuvo.");
    });
  });

  test("signed out outside Kuvo: it's seen as signed out, and offers no models", { timeout: 60000 }, async () => {
    await withCodex({}, async (codex) => {
      assert.equal(await account(codex.listener), "Codex · Plan not checked · you@example.test");
      for (const file of ["auth.json", "fixture-auth.json"]) fs.rmSync(path.join(codex.root, ".codex", file));
      await seen(async () => await account(codex.listener) === undefined, "The sign-out made outside Kuvo wasn't seen.");
      await seen(async () => ids(await listed(codex.listener, passive)).length === 0, "It still offered models once signed out.");
    });
  });

  test("another sign-in outside Kuvo while it works: the turn ends on its app-server, and the next starts a new one", { timeout: 60000 }, async () => {
    const id = "ses_codex_outside_001";
    await withCodex({}, async (codex) => {
      codex.script("hold on", [{ until: "codex-turn-go" }, item("item/completed", { type: "agentMessage", id: "a1", text: "Done on the first." })]);
      await codex.prompt(id, "hold on");
      const first = (await until(() => codex.heard().find((line) => line.message?.method === "turn/start"), "The turn never started.")).pid;
      assert.equal(await account(codex.listener), "Codex · Plan not checked · you@example.test");
      seedCodexAuth(path.join(codex.root, ".codex"), { type: "chatgpt", email: "other@example.test", planType: "plus" });
      await seen(async () => await account(codex.listener) === "Codex · Plan not checked · other@example.test", "The new sign-in wasn't seen.");
      assert.equal((await codex.rows(id)).filter((row) => row.type === "idle").length, 0, "The turn ended when the sign-in changed.");
      process.kill(first, 0);
      codex.go("codex-turn-go");
      const rows = await codex.idles(id);
      assert.ok(texts(rows).some((text) => text.includes("Done on the first.")), JSON.stringify(rows.slice(-4)));
      await codex.prompt(id, "next one");
      await codex.idles(id, 2);
      const starts = codex.heard().filter((line) => line.message?.method === "turn/start").map((line) => line.pid);
      assert.deepEqual(starts.length, 2);
      assert.notEqual(starts[1], first, "The next turn ran on the app-server started with the old sign-in.");
    }, (codex) => {
      write(path.join(codex.root, "projects", id, ".keep"), "");
      codex.seed(id, { directory: path.join(codex.root, "projects", id) });
    });
  });
});

/** One resident for a describe's cases, with sessions seeded before it starts. */
function resident(fixture = {}) {
  const pool = { plain: [], ask: [], kept: [], started: [], botWork: [] };
  const box = {};
  before(async () => {
    box.codex = await scriptedCodex(fixture);
    for (const [kind, permissions] of [["plain"], ["ask", askFirst]]) {
      for (let index = 1; index <= 36; index++) {
        const id = `ses_codex_${kind}_${String(index).padStart(3, "0")}`;
        const folder = path.join(box.codex.home, "projects", id);
        write(path.join(folder, ".keep"), "");
        box.codex.seed(id, { directory: folder, permissions });
        pool[kind].push({ id, folder });
      }
    }
    // One whose Codex thread is kept in its slot, beside another agent's.
    const id = "ses_codex_kept_001";
    const folder = path.join(box.codex.home, "projects", id);
    write(path.join(folder, ".keep"), "");
    box.codex.seed(id, { directory: folder });
    write(path.join(box.codex.home, "agents/sessions", id, "agent.json"), JSON.stringify({
      threads: {
        [provider]: { state: { codexThread: "0199a000-0000-7000-8000-000000000042" } },
        "claude-code": { state: { claudeSession: "6f1c2a4e-8b3d-4c5a-9e7f-0a1b2c3d4e5f" } },
      },
    }));
    pool.kept.push({ id, folder });
    // Ones another conversation started (its work), and ones a bot's started (Mira's, whose own is
    // a Codex conversation too).
    box.lead = pool.plain.pop().id;
    box.bot = "bot_codexmira";
    const bot = pool.plain.pop().id;
    write(path.join(box.codex.home, "bots", box.bot, "bot.json"), JSON.stringify({ kuvo: 1, id: box.bot, name: "Mira" }));
    write(path.join(box.codex.home, "bots", box.bot, "session"), bot);
    write(path.join(box.codex.home, "bots", box.bot, "via"), "bridge");
    for (let index = 1; index <= 4; index++) {
      const id = `ses_codex_started_${String(index).padStart(3, "0")}`;
      const folder = path.join(box.codex.home, "projects", id);
      write(path.join(folder, ".keep"), "");
      const by = index > 2 ? { startedBy: bot, by: { bot: box.bot, name: "Mira" } } : { startedBy: box.lead };
      box.codex.seed(id, { directory: folder, metadata: { kuvo: { ...by, wakes: ["finished"] } } });
      pool[index > 2 ? "botWork" : "started"].push({ id, folder });
    }
    await box.codex.start();
  });
  after(async () => box.codex?.close());
  box.next = ({ ask = false, kept = false, started = false, botWork = false } = {}) => {
    const session = pool[botWork ? "botWork" : started ? "started" : kept ? "kept" : ask ? "ask" : "plain"].shift();
    assert.ok(session, "Seed more sessions.");
    return session;
  };
  box.begin = async (steps, options, session = box.next(options)) => {
    const text = `go ${session.id}`;
    box.codex.script(text, steps);
    await box.codex.prompt(session.id, text);
    return session;
  };
  return box;
}

const item = (method, value) => [method, { item: value }];
const id_of = (words) => words.replace(/\W+/g, "-");

for (const beforeAck of [true, false]) test(`a pending Codex question survives a restart ${beforeAck ? "before" : "after"} routine news is acknowledged`, { timeout: 60000 }, async () => {
  const id = "ses_waitingForColour";
  await withCodex({}, async codex => {
    codex.script("Choose a colour", [
      item("item/completed", { type: "agentMessage", id: "colour", text: "Waiting.", questions: [{ title: "Which colour?", options: ["Blue", "Red"] }] }),
    ]);
    await codex.prompt(id, "Choose a colour");
    const form = await until(async () => (await codex.forms(id))[0], "No question.");
    const news = "[Session finished] Build succeeded";
    if (beforeAck) codex.script(news, [{ ackAfterFile: "ack-report" }]);
    await codex.prompt(id, news, {
      delivery: "queue", metadata: { kuvo: { routineAt: Date.now(), note: { sessions: ["ses_build"] } } },
    });
    const reported = () => codex.sent("turn/start").filter(m => withoutPersonLine(m.params.input[0].text) === news);
    const recorded = async () => (await codex.rows(id)).some(row => row.type === "user" && row.text === news);
    await until(() => reported().length, "Report didn't arrive.", 15000);
    if (!beforeAck) await until(recorded, "Report was not recorded.", 15000);
    await codex.crash();
    if (beforeAck) codex.go("ack-report");
    await codex.start();
    await until(async () => (await codex.forms(id)).some(card => card.id === form.id), "Question didn't return.", 15000);
    await until(recorded, "The accepted report wasn't recovered.", 15000);
    assert.equal((await codex.replyForm(id, form.id, { q0: "Red" })).status, 200);
    await until(async () => (await codex.rows(id)).some(row => row.type === "user" && row.text === "Which colour?\nRed"), "Missing card answer.");
    const rows = await codex.rows(id);
    assert.equal(rows.filter(row => row.type === "user" && row.text === "Which colour?\nRed").length, 1);
    assert.equal(reported().length, 1);
  }, codex => codex.seed(id));
});

describe("Codex as its own installer lays it out", { skip: process.platform === "win32" && "Its installer's links are Unix's." }, () => {
  // 11-29: Kuvo ran a copy of `bin/codex` alone, and every command failed for want of the
  // `codex-code-mode-host` beside it.
  test("a message gets its answer, run with every program its package has beside it, and again after a restart", { timeout: 90000 }, async () => {
    const id = "ses_codex_packaged_001";
    await withCodex({ packaged: true }, async (codex) => {
      for (const [count, words] of [[1, "First."], [2, "Again."]]) {
        const text = `go ${id} ${count}`;
        codex.script(text, [["item/completed", { item: { type: "agentMessage", id: `m${count}`, text: words } }]]);
        await codex.prompt(id, text);
        const rows = await codex.idles(id, count);
        assert.equal(idles(rows).at(-1).outcome, "succeeded", JSON.stringify(rows.slice(-3)));
        assert.equal(texts(rows).at(-1), words);
        if (count === 1) {
          await codex.stop();
          await codex.start();
        }
      }
      const hosts = codex.heard().filter((line) => "hostFound" in line);
      assert.ok(hosts.length >= 2 && hosts.every((line) => line.hostFound), JSON.stringify(hosts));
    }, (codex) => {
      const folder = path.join(codex.root, "projects", id);
      write(path.join(folder, ".keep"), "");
      codex.seed(id, { directory: folder });
    });
  });
});

// A running turn keeps its confirmed rows in SQLite's WAL. Reopening the
// database or losing the resident must not lose them; the end of a turn can
// checkpoint the accumulated changes rather than every small saved step.
test("confirmed running tool steps survive a resident crash without per-step checkpoints", { timeout: 60000 }, async () => {
  const { DatabaseSync } = await import("node:sqlite");
  const id = "ses_checkpoint_progress";
  const codex = await scriptedCodex();
  try {
    const project = path.join(codex.root, "project");
    fs.mkdirSync(project);
    codex.seed(id, { directory: project });
    const dbPath = path.join(codex.home, "agents/sessions", id, "messages-v1.sqlite");
    const tool = n => item("item/completed", { type: "commandExecution", id: "cmd"+n, command: "echo fixture", status: "completed", exitCode: 0, aggregatedOutput: "step "+n });
    const plan = [];
    for (let n=0; n<5; n++) plan.push({ until: "go"+n }, tool(n));
    plan.push({ until: "end" });
    codex.script("progress", plan);
    await codex.start();
    await codex.prompt(id, "progress");
    await until(() => fs.existsSync(dbPath), "the prompt was not saved");
    const saved = () => {
      let db;
      try {
        db = new DatabaseSync(dbPath, { readOnly: true });
        return db.prepare("SELECT body FROM message ORDER BY position").all().map(row => JSON.parse(row.body));
      } catch { return []; }
      finally { db?.close(); }
    };
    const finished = n => saved().some(row => row.content?.some(part => part.id === "cmd"+n && part.state?.status === "completed"));
    // First save initializes the database, which is published separately.
    codex.go("go0");
    await until(() => finished(0), "first completed tool was not durable");
    const before = fs.readFileSync(dbPath);
    for (let n=1; n<5; n++) {
      codex.go("go"+n);
      await until(() => finished(n), "completed tool was not durable");
    }
    assert.ok(fs.readFileSync(dbPath).equals(before), "each progress write checkpointed the whole changed page set");
    await codex.crash();
    for (let n=0; n<5; n++) assert.ok(finished(n), "lost a confirmed tool step after resident crash");
  } finally { await codex.close(); }
});

// Codex reads the person's shell profile after it got its environment, and OpenCode's installer puts
// its own folder first there. So the PATH is given to Codex again for its commands.
test("Codex's commands find Kuvo's opencode first, which becomes the person's own with the same words, input and end", {
  timeout: 60000, skip: process.platform === "win32",
}, async () => {
  const codex = await scriptedCodex();
  const id = "ses_opencode_from_codex";
  const profileBin = path.join(codex.root, ".opencode/bin");
  const own = version => write(path.join(profileBin, "opencode"),
    `#!/bin/sh\n[ "$1" = --version ] && { echo ${version}; exit; }\n[ "$1" = serve ] && exit 1\nenv > "$HOME/given"\nprintf '<%s>' "$@"; cat; kill -TERM $$\n`, { mode: 0o755 });
  try {
    own("2.6.7");
    codex.env.SHELL = path.join(codex.root, "profile-shell");
    write(codex.env.SHELL, `#!/bin/sh\nexport PATH="${profileBin}:${codex.env.PATH}"\nexec /bin/sh -c "$2"\n`, { mode: 0o755 });
    seedCodexSession(codex.home, id, { directory: codex.root });
    codex.script("opencode", [item("item/completed", { type: "agentMessage", id: "m1", text: "Ready." })]);
    await codex.start();
    await codex.prompt(id, "opencode");
    await codex.idles(id);
    const [started] = codex.sent("thread/start");
    const PATH = started.params.config["shell_environment_policy.set.PATH"];
    assert.equal(PATH.split(":")[0], path.join(codex.home, "run/agents/commands"));
    assert.ok(PATH.split(":").includes(profileBin));
    // (As a released Kuvo starts, with folders of its own.)
    const { OPENCODE_CONFIG_CONTENT, ...released } = releasedStart(codex.home, codex.env);
    const typed = (...args) => {
      const ran = spawnSync("opencode", args, { env: { ...released, OPENCODE_SESSION_ID: id, OPENCODE_CONFIG_DIR: path.join(codex.root, "own-opencode"), PATH }, input: "typed", encoding: "utf8", timeout: 20000 });
      return { out: ran.stdout, signal: ran.signal, status: ran.status, error: ran.stderr };
    };
    assert.deepEqual(typed("run", "fix  it", "$x"), { out: "<--standalone><run><fix  it><$x>typed", signal: "SIGTERM", status: null, error: "" });
    // It has the person's folders, and none of Kuvo's names.
    const given = Object.fromEntries(fs.readFileSync(path.join(codex.root, "given"), "utf8").split("\n").map(line => line.split(/=(.*)/s)));
    assert.deepEqual(Object.keys(given).filter(name => /^KUVO_|^BUN_BE_BUN$|^OPENCODE_(CLIENT|SESSION_ID)$/.test(name)), []);
    assert.equal(given.XDG_DATA_HOME ?? "", released.KUVO_OWN_XDG_DATA_HOME);
    assert.equal(given.XDG_STATE_HOME ?? "", released.KUVO_OWN_XDG_STATE_HOME);
    assert.equal(given.OPENCODE_CONFIG_DIR, path.join(codex.root, "own-opencode"));
    const refused = typed("service", "start");
    assert.equal(refused.status, 1);
    assert.equal(refused.out, "");
    assert.match(refused.error, /^opencode: not run\. [^\n]+\n$/);
    // An older one has no such service and refuses words it doesn't know.
    own("1.19.6");
    assert.equal(typed("run", "x").out, "<run><x>typed");
    fs.rmSync(profileBin, { recursive: true });
    assert.equal(typed("models").status, 127);
  } finally { await codex.close(); }
});

describe("Codex's turns", () => {
  const box = resident();

  test("its thinking and words show once as they stream, a command with what it printed and how it ended, a change with each file's lines, and what it says after them as a step of its own", { timeout: 60000 }, async () => {
    const { id, folder } = await box.begin([
      item("item/started", { type: "reasoning", id: "r1" }),
      ["item/reasoning/summaryTextDelta", { itemId: "r1", delta: "Checking the tests." }],
      item("item/completed", { type: "reasoning", id: "r1", summary: ["Checking the tests."] }),
      item("item/started", { type: "commandExecution", id: "c1", command: "/bin/zsh -lc \"npm test\"", cwd: "/w" }),
      ["item/commandExecution/outputDelta", { itemId: "c1", delta: "3 passed\n" }],
      item("item/completed", { type: "commandExecution", id: "c1", command: "/bin/zsh -lc \"npm test\"", status: "completed", exitCode: 0, aggregatedOutput: "3 passed\n" }),
      item("item/started", { type: "fileChange", id: "f1", changes: [{ path: "a.ts", kind: { type: "update" }, diff: "@@ -1,1 +1,1 @@\n-const a = 1\n+const a = 2\n" }] }),
      item("item/completed", { type: "fileChange", id: "f1", status: "completed", changes: [{ path: "a.ts", kind: { type: "update" }, diff: "@@ -1,1 +1,1 @@\n-const a = 1\n+const a = 2\n" }] }),
      ["thread/tokenUsage/updated", { tokenUsage: { last: { totalTokens: 5000, inputTokens: 4000, cachedInputTokens: 1000, outputTokens: 1000, reasoningOutputTokens: 200 }, modelContextWindow: 272000 } }],
      item("item/started", { type: "agentMessage", id: "m1", text: "" }),
      ["item/agentMessage/delta", { itemId: "m1", delta: "They pass, " }],
      ["item/agentMessage/delta", { itemId: "m1", delta: "and a is 2." }],
      item("item/completed", { type: "agentMessage", id: "m1", text: "They pass, and a is 2." }),
    ]);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    assert.deepEqual(texts(rows), ["They pass, and a is 2."]);
    const reasoning = steps(rows).flatMap((row) => row.content.filter((part) => part.type === "reasoning").map((part) => part.text));
    assert.deepEqual(reasoning, ["Checking the tests."]);
    const [command, change] = toolCalls(rows);
    assertMatch(command, { name: "shell", state: { status: "completed", input: { command: "npm test" }, content: [{ type: "text", text: "3 passed\n" }], metadata: { exit: 0 } } });
    assertMatch(change, { name: "patch", state: { status: "completed", input: { files: ["a.ts"] }, metadata: { files: [{ file: "a.ts", additions: 1, deletions: 1, status: "modified" }] } } });
    // The words after the tools are a step of their own.
    assert.ok(steps(rows).at(-1).content.some((part) => part.type === "text"));
    const [started] = box.codex.sent("thread/start");
    assertMatch(started.params, { cwd: folder, model: "gpt-test" });
    assert.match(started.params.developerInstructions, /request_user_input_async/);
    assert.equal(started.params.config["shell_environment_policy.set.OPENCODE_SESSION_ID"], id);
    const turn = box.codex.sent("turn/start").find((message) => message.params.input[0].text.includes(`go ${id}`));
    assertMatch(turn.params, { model: "gpt-test", summary: "detailed", approvalsReviewer: "user", approvalPolicy: "on-request", sandboxPolicy: { type: "dangerFullAccess" } });
    assert.match(box.codex.agentState(id).codexThread, /^0199a000-/);
  });

  test("its next message goes on in the same thread, resumed", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "First." })]);
    await box.codex.idles(id);
    const thread = box.codex.agentState(id).codexThread;
    box.codex.script(`again ${id}`, [item("item/completed", { type: "agentMessage", id: "m2", text: "Second." })]);
    await box.codex.prompt(id, `again ${id}`);
    const rows = await box.codex.idles(id, 2);
    assert.deepEqual(texts(rows), ["First.", "Second."]);
    const turns = box.codex.sent("turn/start").filter((message) => message.params.threadId === thread);
    assert.equal(turns.length, 2);
    assert.equal(box.codex.agentState(id).codexThread, thread);
  });

  test("a thread kept in its slot is resumed, and the other agent's slot stays", { timeout: 60000 }, async () => {
    const session = box.next({ kept: true });
    await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "Back." })], undefined, session);
    await box.codex.idles(session.id);
    const resumed = box.codex.sent("thread/resume").find((message) => message.params.threadId === "0199a000-0000-7000-8000-000000000042");
    assertMatch(resumed?.params, { excludeTurns: true, cwd: session.folder });
    const saved = await import("node:fs").then((fs) => JSON.parse(fs.readFileSync(path.join(box.codex.home, "agents/sessions", session.id, "agent.json"), "utf8")));
    assert.equal(saved.threads["claude-code"].state.claudeSession, "6f1c2a4e-8b3d-4c5a-9e7f-0a1b2c3d4e5f");
    assert.equal(saved.threads[provider].state.codexThread, "0199a000-0000-7000-8000-000000000042");
  });

  test("a command it asks to run waits for you on its step: Allow Once lets it through; No declines the next", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "commandExecution", id: "c1", command: "npm test" }),
      { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "npm test", reason: "It runs the tests." }] },
      item("item/completed", { type: "commandExecution", id: "c1", command: "npm test", status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
      { ask: ["item/commandExecution/requestApproval", { itemId: "c2", command: "rm -rf build" }] },
    ], { ask: true });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card for the command.");
    assertMatch(card, { action: "shell", resources: ["npm test"], message: "It runs the tests." });
    await box.codex.replyPermission(id, card.id, "once");
    assert.deepEqual((await box.codex.answeredFor("c1")).result, { decision: "accept" });
    const next = await until(async () => (await box.codex.permissions(id)).find((each) => each.resources?.[0] === "rm -rf build"), "No card for the second command.");
    await box.codex.replyPermission(id, next.id, "reject");
    assert.deepEqual((await box.codex.answeredFor("c2")).result, { decision: "decline" });
    await box.codex.idles(id);
  });

  test("Stop: Codex is told to stop the turn it's on, and the session ends stopped", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "commandExecution", id: "c1", command: "sleep 100" }),
      "stop",
    ]);
    await until(() => box.codex.sent("turn/start").some((message) => message.params.input[0].text.includes(`go ${id}`)) && box.codex.heard().some((line) => line.message === undefined), "Codex never started.");
    await until(async () => toolCalls(await box.codex.rows(id)).length === 1, "The command never showed.");
    await box.codex.interrupt(id);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    assert.equal(box.codex.sent("turn/interrupt").length >= 1, true);
    assertMatch(toolCalls(rows)[0], { name: "shell", state: { status: "error" } });
  });

  test("Stop on a command that printed: it keeps the last it showed, with stopped as its state (#5594)", { timeout: 60000 }, async () => {
    const printed = "1 passed\n2 passed\n";
    const { id } = await box.begin([
      item("item/started", { type: "commandExecution", id: "c1", command: "npm test" }),
      ["item/commandExecution/outputDelta", { itemId: "c1", delta: printed }],
      "stop",
    ]);
    await until(async () => toolCalls(await box.codex.rows(id))[0]?.state.metadata?.output === printed, "Its output never showed while it ran.");
    await box.codex.interrupt(id);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    assertMatch(toolCalls(rows)[0], {
      name: "shell",
      state: { status: "error", error: { type: "aborted" }, metadata: { output: printed } },
      failure: { reason: "stopped", error: printed },
    });
  });

  test("a message sent while it works goes into its turn, with its own ID", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ until: "steered-in" }, item("item/completed", { type: "agentMessage", id: "m1", text: "Heard you." })]);
    await until(async () => box.codex.sent("turn/start").some((message) => message.params.input[0].text.includes(`go ${id}`)), "Codex never started.");
    await new Promise((resolve) => setTimeout(resolve, 300));
    const message = `msg_${id.slice(4)}_steered`;
    const answer = await request(box.codex.listener, "POST", box.codex.route(id) + "/prompt", { id: message, text: "also check b", delivery: "steer" }, headers, 20000);
    assert.equal(answer.status, 200, answer.text);
    const steered = await until(() => box.codex.sent("turn/steer").find((each) => each.params.clientUserMessageId === message), "The message never went into its turn.");
    assert.ok(steered.params.input[0].text.startsWith("also check b"), steered.params.input[0].text);
    box.codex.go("steered-in");
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows).length, 1);
  });
});

describe("Codex, more of what it does", () => {
  const box = resident();
  const begun = (id) => until(() => box.codex.sent("turn/start").some((message) => message.params.input[0].text.includes(`go ${id}`)), "Codex never started.");

  test("its reply to you is news, said in its first sentence", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "## Done\nFixed the **login** page. Tests pass too." })]);
    await box.codex.idles(id);
    const told = () => request(box.codex.listener, "GET", "kuvo/notices", undefined, headers, 20000)
      .then((answer) => answer.json?.notices?.find((entry) => entry.notice.thread === id));
    const entry = await until(told, "Its reply was never news.", 20000, 100);
    assertMatch(entry.notice, { title: "Codex fixture", body: "Fixed the login page.", category: "finished", data: { session: id } });
    // (A machine's box tells its news too, for its clients to show: not only a Mac's.)
    assert.equal((await request(box.codex.listener, "GET", "kuvo/notices", undefined, headers, 20000)).json.telling, true);
  });

  test("summarizing when you ask: Codex is asked with its own request, no turn of words, and the row shows it with no reply", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "Hello." })]);
    await box.codex.idles(id);
    const answer = await box.codex.compact(id);
    assert.equal(answer.status, 200, answer.text);
    const rows = await box.codex.idles(id, 2);
    assert.equal(box.codex.sent("thread/compact/start").filter((message) => message.params.threadId === box.codex.agentState(id).codexThread).length, 1);
    const summaries = rows.filter((row) => row.type === "compaction");
    assertMatch(summaries, [{ reason: "manual", status: "completed" }]);
    assert.deepEqual(texts(rows), ["Hello."]);
  });

  test("its usage limit ends the turn as one, for the plan, with what Codex said", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      ["error", { error: { message: "You've hit your usage limit.", codexErrorInfo: "usageLimitExceeded" }, willRetry: false }],
      { end: { status: "failed", error: { message: "You've hit your usage limit.", codexErrorInfo: "usageLimitExceeded" } } },
    ]);
    const rows = await box.codex.idles(id);
    assertMatch(idles(rows)[0], { outcome: "failed" });
    const reason = idles(rows)[0].error ?? idles(rows)[0].reason;
    assertMatch(reason, { type: "limit", message: "You've hit your usage limit.", limit: { scope: "provider" } });
  });

  test("a file it cites as what it made shows as a file in the conversation, one it cites in its words as its path, and no directive shows raw", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      ["item/agentMessage/delta", { itemId: "m1", delta: "Made :codex-file-citation{path=\"/tmp/chart.png\" pur" }],
      ["item/agentMessage/delta", { itemId: "m1", delta: "pose=\"output\"} from :codex-file-citation{path=\"data.csv\"}." }],
      item("item/completed", { type: "agentMessage", id: "m1", text: "" }),
    ]);
    const rows = await box.codex.idles(id);
    assert.equal(texts(rows).join(""), "Made  from `data.csv`.");
    assertMatch(toolCalls(rows), [{ name: "kuvo_show_file", state: { status: "completed", input: { path: "/tmp/chart.png" } } }]);
  });

  test("nothing dropped: an image it looked at, a function's output, and an item kind the box doesn't know", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/completed", { type: "imageView", id: "v1", path: "/tmp/shot.png" }),
      item("item/completed", { type: "functionCallOutput", id: "f1", namespace: "browser", name: "open", output: "Opened." }),
      item("item/started", { type: "futureThing", id: "x1", detail: "new" }),
      item("item/completed", { type: "futureThing", id: "x1", detail: "new", result: "It worked." }),
    ]);
    const rows = await box.codex.idles(id);
    const tools = toolCalls(rows);
    assert.deepEqual(tools.map((tool) => tool.name), ["read", "browser.open", "futureThing"]);
    assertMatch(tools[0].state, { status: "completed", input: { path: "/tmp/shot.png" } });
    assert.ok(tools[0].state.content.some((part) => part.type === "file" && part.mime === "image/png"), JSON.stringify(tools[0].state.content));
    assertMatch(tools[1].state, { status: "completed", content: [{ type: "text", text: "Opened." }] });
    assertMatch(tools[2].state, { status: "completed", input: { detail: "new" }, content: [{ type: "text", text: "It worked." }] });
  });

  test("an image it made shows as a picture, and one it couldn't make for a limit says so", { timeout: 60000 }, async () => {
    const { id, folder } = box.next();
    const saved = path.join(folder, "apple.png");
    fs.writeFileSync(saved, Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64"));
    await box.begin([
      item("item/completed", { type: "imageGeneration", id: "g1", status: "completed", revisedPrompt: "an apple", savedPath: saved }),
      item("item/completed", { type: "imageGeneration", id: "g2", status: "failed", failure: { type: "usageLimitExceeded", limitId: "images", resetsAt: 1900000000 } }),
    ], undefined, { id, folder });
    const rows = await box.codex.idles(id);
    const [made, refused] = toolCalls(rows);
    assertMatch(made, { name: "generate_image", state: { status: "completed", input: { prompt: "an apple" } } });
    assert.ok(made.state.content.some((part) => part.type === "file" && part.mime === "image/png"), JSON.stringify(made.state.content));
    assertMatch(refused, { name: "generate_image", state: { status: "error" } });
    assert.ok(JSON.stringify(refused.state).includes("limit for making images"), JSON.stringify(refused.state));
  });

  test("what Codex says for you to read, and a hook of yours, as notes and a step", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      ["warning", { message: "Your config has an unknown key." }],
      ["model/rerouted", { fromModel: "gpt-test", toModel: "gpt-safe", reason: "highRiskCyberActivity" }],
      ["hook/started", { run: { id: "h1", eventName: "PreToolUse", sourcePath: "/hooks/check.sh" } }],
      ["hook/completed", { run: { id: "h1", eventName: "PreToolUse", status: "completed", entries: [{ kind: "context", text: "checked" }] } }],
      item("item/completed", { type: "agentMessage", id: "m1", text: "Done." }),
    ]);
    const rows = await box.codex.idles(id);
    const notes = rows.filter((row) => row.type === "synthetic").map((row) => row.text);
    assert.deepEqual(notes, ["Your config has an unknown key.", "gpt-safe answered instead of gpt-test (Codex moves security-sensitive work to it)."]);
    assertMatch(toolCalls(rows), [{ name: "hook", state: { status: "completed", input: { description: "PreToolUse hook" }, content: [{ type: "text", text: "checked" }] } }]);
  });

  test("Allow Always lets the same command through for the rest of the session without asking; another command still asks", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "npm test" }] },
      { ask: ["item/commandExecution/requestApproval", { itemId: "c2", command: "npm test" }] },
      { ask: ["item/commandExecution/requestApproval", { itemId: "c3", command: "rm -rf dist" }] },
    ], { ask: true });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card.");
    await box.codex.replyPermission(id, card.id, "always");
    assert.deepEqual((await box.codex.answeredFor("c1")).result, { decision: "accept" });
    // The same command again: answered for you, with no card.
    assert.deepEqual((await box.codex.answeredFor("c2")).result, { decision: "accept" });
    const other = await until(async () => (await box.codex.permissions(id)).find((each) => each.resources?.[0] === "rm -rf dist"), "The other command didn't ask.");
    await box.codex.replyPermission(id, other.id, "reject");
    await box.codex.idles(id);
  });

  test("a question it asks (request_user_input_async) is a card with its choices, and the choice goes into its turn", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/completed", { type: "agentMessage", id: "m1", text: "One thing first.\n\nWhich database?\n- Postgres\n- SQLite", questions: [{ title: "Which database?", options: ["Postgres", "SQLite"] }] }),
      { until: "question-answered" },
      item("item/completed", { type: "agentMessage", id: "m2", text: "SQLite it is." }),
    ]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No card for its question.");
    assertMatch(form.fields[0], { description: "Which database?", options: [{ value: "Postgres" }, { value: "SQLite" }] });
    assert.equal((await box.codex.replyForm(id, form.id, { q0: "SQLite" })).status, 200);
    const steered = await until(() => box.codex.sent("turn/steer").find((message) => message.params.input[0].text === "Which database?\nSQLite"), "Its answer never went into its turn.");
    assert.ok(steered.params.expectedTurnId);
    box.codex.go("question-answered");
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows).length, 1);
    const words = texts(rows).join("\n");
    assert.ok(words.includes("One thing first."));
    assert.ok(!words.includes("Which database?") && !words.includes("Postgres"));
    const cards = rows.flatMap(row => row.metadata?.kuvo?.news ?? []);
    assert.equal(cards.length, 1);
    assert.equal(cards[0].title, "Which database?");
    assert.ok(cards[0].said.includes("SQLite") && !cards[0].said.includes("Postgres"));
    const answer = rows.find(row => row.metadata?.kuvo?.questionAnswer);
    assert.equal(answer.metadata.kuvo.questionAnswer.by, null);
  });

  test("an answer is the person's own message, and another choice later is a new answer that wakes it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      { names: true },
      item("item/completed", { type: "agentMessage", id: "c1", text: "Which cache?\n- Redis\n- Memory", questions: [{ title: "Which cache?", options: ["Redis", "Memory"] }] }),
      { until: "cache-answered" }, { reads: true },
      item("item/completed", { type: "agentMessage", id: "c2", text: "Redis it is." }),
    ]);
    const answer = (ask, body) => request(box.codex.listener, "POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask)}`, body, headers);
    const yours = (rows) => rows.filter((row) => row.metadata?.kuvo?.yourAnswer).map((row) => ({ id: row.id, ...row.metadata.kuvo.yourAnswer }));
    const [ask] = await until(async () => { const asks = await sessionAsks(box.codex.listener, id); return asks.length && asks; }, "No question.");
    const { key } = ask.questions[0];
    assert.equal((await answer(ask.id, { answers: { [key]: "Redis" } })).status, 200);
    // Until the agent reads it, it waits in the chat in the words given.
    await until(async () => {
      const queue = await request(box.codex.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers);
      const [item] = queue.json?.items ?? [];
      return item?.words === "Redis" && item.from === null && item.shownIn === "conversation";
    }, "The answer isn't in the chat.");
    await until(() => box.codex.sent("turn/steer").some((message) => message.params.input[0].text.includes("Which cache?")), "The answer didn't go into its turn.");
    box.codex.go("cache-answered");
    let rows = await box.codex.idles(id);
    const [first] = yours(rows);
    assert.equal(rows.find((row) => row.id === first.id).metadata.kuvo.person, true);
    assertMatch(first, { title: "Which cache?", words: "Redis", change: { id: first.id, questions: [{ key, question: "Which cache?", picked: "Redis", options: [{ value: "Redis" }, { value: "Memory" }] }] } });
    // Where it was asked says so, and which message answers it.
    assert.deepEqual(rows.flatMap((row) => row.metadata?.kuvo?.asked ?? []), [{ line: "Asked: Which cache?", answer: first.id }]);

    // Nothing isn't an answer, and the same choice again says nothing new.
    assert.equal((await answer(first.id, { answers: { [key]: " " } })).status, 400);
    assert.equal((await answer(first.id, { answers: { [key]: "Redis" } })).status, 200);
    assert.equal(yours(await box.codex.rows(id)).length, 1);

    assert.equal((await answer(first.id, { answers: { [key]: "Memory" } })).status, 200);
    const told = await until(() => [...box.codex.sent("turn/start"), ...box.codex.sent("turn/steer")]
      .map((message) => message.params.input[0].text).find((text) => text.startsWith("[Decision changed]") && text.includes("Which cache?")), "It never heard the new answer.");
    assert.ok(told.includes("Memory") && told.includes("Redis"), told);
    rows = await until(async () => { const now = await box.codex.rows(id); return yours(now).length === 2 && now; }, "The new answer isn't in the chat.");
    const [old, changed] = yours(rows);
    assert.equal(old.change, undefined);
    assert.equal(rows.find((row) => row.id === changed.id).metadata.kuvo.person, true);
    assertMatch(changed, { title: "Changed: Which cache?", words: "Memory", change: { questions: [{ picked: "Memory" }] } });
    const late = await answer(first.id, { answers: { [key]: "Memory" } });
    assert.equal(late.status, 409, late.text);
  });

  test("a question the person skips leaves one line in the chat", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/completed", { type: "agentMessage", id: "s1", text: "Which font?\n- Serif\n- Sans", questions: [{ title: "Which font?", options: ["Serif", "Sans"] }] }),
      { until: "font-skipped" },
      item("item/completed", { type: "agentMessage", id: "s2", text: "I'll pick one." }),
    ]);
    const [ask] = await until(async () => { const asks = await sessionAsks(box.codex.listener, id); return asks.length && asks; }, "No question.");
    assert.equal((await request(box.codex.listener, "POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { dismiss: true }, headers)).status, 200);
    box.codex.go("font-skipped");
    const kept = await until(async () => {
      const found = (await box.codex.rows(id)).map((row) => row.metadata?.kuvo?.proposal).filter(Boolean);
      return found.length && found;
    }, "Skipping it left nothing in the chat.");
    assert.equal(kept.length, 1);
    assertMatch(kept[0], { kind: "question", title: "Which font?", words: "Skipped", changes: [] });
  });

  for (const [what, after] of [
    ["thinking", (n) => ["item/reasoning/summaryTextDelta", { itemId: `r-go${n}`, delta: "Thinking it over." }]],
    ["a step", (n) => item("item/started", { type: "commandExecution", id: `c-go${n}`, command: "ls" })],
    ["more words", (n) => item("item/completed", { type: "agentMessage", id: `w-go${n}`, text: "Meanwhile, looking around." })],
  ].map(([what, step], n) => [what, () => step(n)])) {
    test(`${what} after asking doesn't lose the question: its card is up while it works, and the answer goes into its turn`, { timeout: 60000 }, async () => {
      const { id } = await box.begin([
        item("item/completed", { type: "agentMessage", id: `q-${id_of(what)}`, text: "One thing first.", questions: [{ title: "Which language should the README use?", options: ["English", "Turkish"] }] }),
        after(),
        { until: `answered-${id_of(what)}` },
        item("item/completed", { type: "agentMessage", id: `t-${id_of(what)}`, text: "Writing it in Turkish." }),
      ]);
      const form = await until(async () => (await box.codex.forms(id))[0], "No card for its question.");
      assert.equal(form.fields[0].description, "Which language should the README use?");
      assert.equal((await box.codex.rows(id)).filter((row) => row.type === "idle").length, 0);
      assert.equal((await box.codex.replyForm(id, form.id, { [form.fields[0].key]: "Turkish" })).status, 200);
      const thread = () => box.codex.agentState(id)?.codexThread;
      await until(() => box.codex.sent("turn/steer").some((message) => message.params.threadId === thread() && message.params.input[0].text === "Which language should the README use?\nTurkish"), "Its answer never went into its turn.");
      box.codex.go(`answered-${id_of(what)}`);
      const rows = await box.codex.idles(id);
      assert.equal(box.codex.sent("turn/start").filter((message) => message.params.threadId === thread()).length, 1);
      assert.ok(texts(rows).join("\n").includes("Writing it in Turkish."), JSON.stringify(texts(rows)));
    });
  }

  test("a question still open as its turn ends: your answer starts its next turn", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/completed", { type: "agentMessage", id: "m1", text: "Waiting on you.", questions: [{ title: "Go ahead?", options: ["Yes", "No"] }] }),
    ]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No card for its question.");
    await box.codex.idles(id);
    box.codex.script("Go ahead?\nYes", [item("item/completed", { type: "agentMessage", id: "m2", text: "Going ahead." })]);
    assert.equal((await box.codex.replyForm(id, form.id, { q0: "Yes" })).status, 200);
    const rows = await box.codex.idles(id, 2);
    assert.equal(idles(rows).length, 2);
    assert.ok(texts(rows).includes("Going ahead."), JSON.stringify(texts(rows)));
    const thread = box.codex.agentState(id).codexThread;
    assert.deepEqual(box.codex.sent("turn/start").filter((message) => message.params.threadId === thread).map((message) => message.params.input[0].text.split("\n\n")[0]), [`go ${id}`, "Go ahead?\nYes"]);
  });

  test("a routine wake reaches Codex between turns without answering its open question", { timeout: 60000 }, async () => {
    const { id, folder } = await box.begin([
      item("item/completed", { type: "agentMessage", id: "q1", text: "Waiting.", questions: [{ title: "Which colour?", options: ["Blue", "Red"] }] }),
      { until: "finish-before-wake" },
    ]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No question.");
    const wake = "Inspect the unrelated build result";
    const thread = box.codex.agentState(id).codexThread;
    const heard = (method, text = wake) => box.codex.sent(method).filter(m => m.params.threadId === thread && m.params.input[0].text.includes(text));
    const report = "The unrelated tests passed";
    await box.codex.prompt(id, `[Session finished] "Tests" (ses_worker)\n${report}`, {
      delivery: "queue", metadata: { kuvo: { routineAt: Date.now(), note: { sessions: ["ses_worker"] } } },
    });
    setWakes(box.codex.home, id, { wakes: { [Math.floor(Date.now() / 1000) - 5 + "-Build1"]: wake } });
    await until(() => {
      const waits = savedLine(box.codex.home, id);
      return [wake, report].every(text => waits.some(input => input.text.includes(text) && input.metadata.kuvo.routineAt <= Date.now()));
    }, "The wake and report did not both queue.", 15000);
    assert.equal(heard("turn/steer").length, 0);
    assert.equal(heard("turn/start", report).length, 0);
    assert.equal((await box.codex.forms(id))[0]?.id, form.id, "before finishing");
    box.codex.go("finish-before-wake");
    await until(() => heard("turn/start").length, "The pending question stranded the wake.", 10000);
    await until(async () => (await box.codex.rows(id)).some(row => row.type === "user" && row.text.includes(wake)), "Wake wasn't recorded.");
    assert.equal((await box.codex.forms(id))[0]?.id, form.id);
    assert.equal((await box.codex.replyForm(id, form.id, { q0: "Blue" })).status, 200);
    await until(async () => (await box.codex.rows(id)).some(row => row.type === "user" && row.text === "Which colour?\nBlue"), "Missing card answer.");
    const rows = await box.codex.rows(id);
    assert.equal(heard("turn/start").length, 1);
    assert.deepEqual(heard("turn/start", report), heard("turn/start"));
    assert.equal(rows.filter(row => row.type === "user" && row.text.includes(wake)).length, 1);
    assert.equal(rows.filter(row => row.type === "user" && row.text === "Which colour?\nBlue").length, 1);
  });

  test("its form question (request_user_input) is a form whose answers reach it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      { ask: ["item/tool/requestUserInput", { itemId: "q1", questions: [{ id: "db", header: "Database", question: "Which one?", options: [{ label: "Postgres", description: "A server" }, { label: "SQLite" }] }] }] },
    ]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No form.");
    assertMatch(form, { title: "Database" });
    assertMatch(form.fields[0], { key: "db", title: "Database", description: "Which one?", options: [{ value: "Postgres", description: "A server" }, { value: "SQLite" }] });
    await box.codex.idles(id);
    assert.equal((await box.codex.replyForm(id, form.id, { db: "SQLite" })).status, 200);
    await until(() => box.codex.sent("turn/start").some(line => line.params.input.some(part => part.text?.includes("Which one?") && part.text.includes("SQLite"))), "No answer.");
  });

  test("the app's cards: its command and its question are the conversation's asks, and the answers given there reach it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "commandExecution", id: "c9", command: "make" }),
      { ask: ["item/commandExecution/requestApproval", { itemId: "c9", command: "make" }] },
      item("item/completed", { type: "commandExecution", id: "c9", command: "make", status: "completed", exitCode: 0, aggregatedOutput: "ok" }),
      { ask: ["item/tool/requestUserInput", { itemId: "q9", questions: [{ id: "size", header: "Size", question: "Which size?", options: [{ label: "Small" }, { label: "Large" }] }] }] },
    ], { ask: true });
    const card = await until(async () => (await sessionAsks(box.codex.listener, id)).find((ask) => ask.kind === "permission"), "No card for the command.");
    assertCommandCard(card, "make");
    await answerSessionAsk(box.codex.listener, id, card.id, { answer: "once" });
    assert.deepEqual((await box.codex.answeredFor("c9")).result, { decision: "accept" });
    const question = await until(async () => (await sessionAsks(box.codex.listener, id)).find((ask) => ask.kind === "question"), "No card for the question.");
    assertMatch(question.questions[0], { key: "size", question: "Which size?", options: [{ value: "Small" }, { value: "Large" }] });
    await box.codex.idles(id);
    await answerSessionAsk(box.codex.listener, id, question.id, { answers: { size: "Large" } });
    await until(() => box.codex.sent("turn/start").some(line => line.params.input.some(part => part.text?.includes("Which size?") && part.text.includes("Large"))), "The answer never started a new turn.");
    assert.deepEqual(await sessionAsks(box.codex.listener, id), []);
  });

  test("the speed picked for its account goes with each turn: Fast where its model runs at it", { timeout: 60000 }, async () => {
    write(path.join(box.codex.home, "box", "models.json"), JSON.stringify({ speeds: { [provider]: "priority" } }));
    try {
      const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "Fast." })]);
      await box.codex.idles(id);
      const turn = box.codex.sent("turn/start").find((message) => message.params.input[0].text.includes(`go ${id}`));
      assert.equal(turn.params.serviceTier, "priority");
    } finally {
      fs.rmSync(path.join(box.codex.home, "box", "models.json"), { force: true });
    }
  });
});

describe("Codex's cards, modes, context and summaries", () => {
  const box = resident();
  const change = (path, diff) => ({ path, kind: { type: "update" }, diff });
  const asking = (id) => item("item/completed", { type: "agentMessage", id, text: "One question.", questions: [{ title: "Which?", options: ["A", "B"] }] });

  test("a change it asks to make shows its files and their lines on the card: Allow Once makes it, No declines the next", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "fileChange", id: "f1", changes: [change("a.ts", "@@ -1,1 +1,2 @@\n-a\n+b\n+c\n")] }),
      { ask: ["item/fileChange/requestApproval", { itemId: "f1", reason: "To fix it." }] },
      item("item/completed", { type: "fileChange", id: "f1", status: "completed", changes: [change("a.ts", "@@ -1,1 +1,2 @@\n-a\n+b\n+c\n")] }),
      item("item/started", { type: "fileChange", id: "f2", changes: [change("b.ts", "@@ -1,1 +1,1 @@\n-x\n+y\n")] }),
      { ask: ["item/fileChange/requestApproval", { itemId: "f2" }] },
    ], { ask: true });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card for the change.");
    assertMatch(card, { action: "edit", resources: ["a.ts"], message: "To fix it.", metadata: { files: [{ file: "a.ts", additions: 2, deletions: 1 }] } });
    await box.codex.replyPermission(id, card.id, "once");
    assert.deepEqual((await box.codex.answeredFor("f1")).result, { decision: "accept" });
    const next = await until(async () => (await box.codex.permissions(id)).find((each) => each.resources?.[0] === "b.ts"), "No card for the second change.");
    await box.codex.replyPermission(id, next.id, "reject");
    assert.deepEqual((await box.codex.answeredFor("f2")).result, { decision: "decline" });
    await box.codex.idles(id);
  });

  test("Allow Always on a change lets every later change in the session through, to other files too, without asking", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "fileChange", id: "g1", changes: [change("a.ts", "@@ -1 +1 @@\n-a\n+b\n")] }),
      { ask: ["item/fileChange/requestApproval", { itemId: "g1" }] },
      item("item/started", { type: "fileChange", id: "g2", changes: [change("other/c.ts", "@@ -1 +1 @@\n-c\n+d\n")] }),
      { ask: ["item/fileChange/requestApproval", { itemId: "g2" }] },
    ], { ask: true });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card.");
    await box.codex.replyPermission(id, card.id, "always");
    assert.deepEqual((await box.codex.answeredFor("g2")).result, { decision: "accept" });
    await box.codex.idles(id);
  });

  test("a message you type while it works leaves the card open and goes into its turn", { timeout: 60000 }, async () => {
    const { id } = await box.begin([asking("m1"), { until: "typed-answer" }]);
    await until(async () => (await box.codex.forms(id))[0], "No card.");
    const message = `msg_${id.slice(4)}_typed`;
    const answer = await request(box.codex.listener, "POST", box.codex.route(id) + "/prompt", { id: message, text: "Pick B", delivery: "steer" }, headers, 20000);
    assert.equal(answer.status, 200, answer.text);
    await until(() => box.codex.sent("turn/steer").find((each) => each.params.clientUserMessageId === message), "Your words never went into its turn.");
    assert.equal((await box.codex.forms(id)).length, 1);
    box.codex.go("typed-answer");
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
  });

  test("Stop with its card up and it at work: the card stays, and nothing more is sent", { timeout: 60000 }, async () => {
    const { id } = await box.begin([asking("m1"), "stop"]);
    await until(async () => (await box.codex.forms(id))[0], "No card.");
    await box.codex.interrupt(id);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    assert.equal((await box.codex.forms(id)).length, 1);
    const thread = box.codex.agentState(id).codexThread;
    assert.equal(box.codex.sent("turn/steer").filter((each) => each.params.threadId === thread).length, 0);
  });

  test("a failed routine continuation leaves the original question answerable", { timeout: 60000 }, async () => {
    const { id } = await box.begin([asking("q1")]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No question.");
    const news = "[Session finished] Pending build result";
    box.codex.script(news, [{ end: { status: "failed", error: { message: "Routine run failed." } } }]);
    await box.codex.prompt(id, news, {
      delivery: "queue", metadata: { kuvo: { routineAt: Date.now(), note: { sessions: ["ses_build"] } } },
    });
    await until(async () => JSON.stringify(await box.codex.rows(id)).includes("Routine run failed."), "Missing failure.", 15000);
    assert.equal((await box.codex.forms(id))[0]?.id, form.id);
    assert.equal((await box.codex.replyForm(id, form.id, { q0: "B" })).status, 200);
    await until(async () => (await box.codex.rows(id)).some(row => row.type === "user" && row.text === "Which?\nB"), "Missing card answer.");
    const rows = await box.codex.rows(id);
    assert.equal(rows.filter(row => row.type === "user" && row.text === "Which?\nB").length, 1);
  });

  test("its turn fails with its card up: the card stays, and the failure is what you see", { timeout: 60000 }, async () => {
    const { id } = await box.begin([asking("m1"), { end: { status: "failed", error: { message: "The model broke." } } }]);
    const rows = await box.codex.idles(id);
    assertMatch(idles(rows)[0], { outcome: "failed" });
    assert.match(JSON.stringify(idles(rows)[0]), /The model broke\./);
    assert.equal((await box.codex.forms(id)).length, 1);
  });

  test("dismissing the card with its turn over ends the turn there, with nothing sent to Codex", { timeout: 60000 }, async () => {
    const { id } = await box.begin([asking("m1")]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No card.");
    // (Its turn over by then: one at work would hear the card was dismissed.)
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal((await box.codex.dismissForm(id, form.id)).status, 200);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "succeeded");
    const thread = box.codex.agentState(id).codexThread;
    assert.equal(box.codex.sent("turn/start").filter((each) => each.params.threadId === thread).length, 1);
    assert.equal(box.codex.sent("turn/steer").filter((each) => each.params.threadId === thread).length, 0);
  });

  test("Ask First: it asks before commands and changes, and what it runs can write in the project and reach the network", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "Ok." })], { ask: true });
    await box.codex.idles(id);
    const turn = box.codex.sent("turn/start").find((message) => message.params.input[0].text.includes(`go ${id}`));
    assertMatch(turn.params, { approvalPolicy: "untrusted", sandboxPolicy: { type: "workspaceWrite", networkAccess: true }, collaborationMode: { mode: "default" } });
  });

  test("how full it is, as its last request was, against the window Codex says its model has; and what a turn used, each model call once", { timeout: 60000 }, async () => {
    const usage = (input, cached, output, reasoning) => ["thread/tokenUsage/updated", { tokenUsage: { last: { totalTokens: input + output, inputTokens: input, cachedInputTokens: cached, outputTokens: output, reasoningOutputTokens: reasoning }, modelContextWindow: 272000 } }];
    const { id } = await box.begin([
      item("item/completed", { type: "commandExecution", id: "c1", command: "ls", status: "completed", exitCode: 0, aggregatedOutput: "a" }),
      usage(4000, 1000, 1000, 200),
      item("item/completed", { type: "agentMessage", id: "m1", text: "Done." }),
      usage(6000, 5000, 300, 0),
    ]);
    await box.codex.idles(id);
    const saved = await until(() => box.codex.saved(id).tokens?.input === 4000 && box.codex.saved(id), () => "The turn's use was never kept: " + JSON.stringify(box.codex.saved(id).tokens));
    assertMatch(saved.context, { used: 6300, window: 272000 });
    assertMatch(saved.tokens, { input: 4000, output: 1100, reasoning: 200 });
  });

  test("Codex's loaded threads take separate limits on one app-server", {timeout:60000}, async () => {
    const {id: first} = await box.begin([item("item/completed",{type:"agentMessage",id:"m1",text:"First."})]);
    await box.codex.idles(first);
    const {id: chat} = await box.begin([item("item/completed",{type:"agentMessage",id:"m1",text:"First."})]);
    await box.codex.idles(chat);
    const native = id => box.codex.agentState(id).codexThread;
    const firstThread = native(first), chatThread = native(chat);
    const launches = () => box.codex.heard().filter(line=>line.argv).length;
    const before = launches();
    const own = async (id,value) => {
      const answer = await request(box.codex.listener,"PATCH",box.codex.route(id)+"/summarize",{value},headers);
      assert.equal(answer.status,200,answer.text);
    };
    const again = async (id, count) => {
      const text = "continue "+id+" "+count;
      box.codex.script(text,[item("item/completed",{type:"agentMessage",id:"m"+count,text:"Next."})]);
      await box.codex.prompt(id,text);
      await box.codex.idles(id,count);
    };
    await own(first,"175k");
    await own(chat,"225000");
    await again(first,2);
    await again(chat,2);
    const resumed = new Map(box.codex.sent("thread/resume").map(message=>[message.params.threadId,message.params.config.model_auto_compact_token_limit]));
    assert.equal(resumed.get(firstThread),175000);
    assert.equal(resumed.get(chatThread),225000);
    assert.equal(launches(),before,"Changing one thread's limit must not restart the shared app-server");
    assert.ok(box.codex.sent("thread/unsubscribe").some(message=>message.params.threadId===firstThread));
    assert.ok(box.codex.sent("thread/unsubscribe").some(message=>message.params.threadId===chatThread));
  });

  test("changing the automatic summary setting loads the same Codex thread again with the new limit", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "First." })]);
    await box.codex.idles(id);
    const thread = box.codex.agentState(id).codexThread;
    write(path.join(box.codex.home, "box", "conversation-compaction.json"), JSON.stringify("200000"));
    try {
      box.codex.script(`again ${id}`, [item("item/completed", { type: "agentMessage", id: "m2", text: "Second." })]);
      await box.codex.prompt(id, `again ${id}`);
      await box.codex.idles(id, 2);
      const loaded = [...box.codex.sent("thread/start"), ...box.codex.sent("thread/resume")]
        .filter((message) => message.params.threadId === thread || message.params.cwd === box.codex.saved(id).location.directory);
      assert.equal(loaded[0].params.config.model_auto_compact_token_limit, 400000);
      assert.ok(loaded.length > 1);
      // Codex can still be closing the old loaded thread when its resume is first requested.
      for (const message of loaded.slice(1)) {
        assert.equal(message.params.config.model_auto_compact_token_limit, 200000);
        assert.equal(message.params.threadId, thread);
      }
      assert.equal(box.codex.sent("thread/resume").at(-1).params.threadId, thread);
    } finally {
      fs.rmSync(path.join(box.codex.home, "box", "conversation-compaction.json"), { force: true });
    }
  });

  test("a summary it makes by itself shows as it runs, and ends as one finished row, not a note", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      item("item/started", { type: "contextCompaction", id: "cc1" }),
      { until: "auto-summary-done" },
      item("item/completed", { type: "contextCompaction", id: "cc1" }),
      item("item/completed", { type: "agentMessage", id: "m1", text: "Carrying on." }),
    ]);
    await until(async () => (await box.codex.rows(id)).some((row) => row.type === "compaction" && row.status === "running"), "The summary never showed as it ran.");
    box.codex.go("auto-summary-done");
    const rows = await box.codex.idles(id);
    assertMatch(rows.filter((row) => row.type === "compaction"), [{ reason: "auto", status: "completed" }]);
    assert.equal(rows.filter((row) => row.type === "synthetic").length, 0);
  });

  test("one it makes by itself that Stop cuts short isn't left under way", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/started", { type: "contextCompaction", id: "cc1" }), "stop"]);
    await until(async () => (await box.codex.rows(id)).some((row) => row.type === "compaction"), "The summary never showed.");
    await box.codex.interrupt(id);
    const rows = await box.codex.idles(id);
    assert.ok(rows.filter((row) => row.type === "compaction").every((row) => row.status !== "running"), JSON.stringify(rows));
  });

  test("a summary asked during a turn isn't sent until that turn ends: Codex would stop the turn", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ until: "turn-may-end" }, item("item/completed", { type: "agentMessage", id: "m1", text: "Ended." })]);
    await until(() => box.codex.sent("turn/start").some((message) => message.params.input[0].text.includes(`go ${id}`)), "Codex never started.");
    const thread = () => box.codex.agentState(id)?.codexThread;
    await until(() => thread(), "No thread.");
    const answer = await box.codex.compact(id);
    assert.equal(answer.status, 200, answer.text);
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(box.codex.sent("thread/compact/start").filter((message) => message.params.threadId === thread()).length, 0);
    box.codex.go("turn-may-end");
    await box.codex.idles(id, 2);
    assert.equal(box.codex.sent("thread/compact/start").filter((message) => message.params.threadId === thread()).length, 1);
  });

  test("Stop during a summary: its own turn is told to stop, and the row says it didn't", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m-sum", text: "Ready." })]);
    await box.codex.idles(id);
    const thread = box.codex.agentState(id).codexThread;
    write(path.join(box.codex.root, `codex-compact-holds-${thread}`), "");
    const answer = await box.codex.compact(id);
    assert.equal(answer.status, 200, answer.text);
    await until(() => box.codex.sent("thread/compact/start").some((message) => message.params.threadId === thread), "Codex was never asked to summarize.");
    await box.codex.interrupt(id);
    const rows = await box.codex.idles(id, 2);
    assert.deepEqual(box.codex.sent("turn/interrupt").filter((message) => message.params.threadId === thread).map((message) => message.params.turnId), ["c1"]);
    assertMatch(rows.find((row) => row.type === "compaction"), { status: "failed" });
    assert.equal(idles(rows).at(-1).outcome, "interrupted");
  });

  test("its reasoning as it streams starts a reasoning block, and the command after it ends it; a step whose start wasn't told still shows, with an MCP result's pictures and links", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      ["item/reasoning/summaryTextDelta", { itemId: "r1", delta: "Thinking." }],
      item("item/started", { type: "commandExecution", id: "c1", command: "ls" }),
      item("item/completed", { type: "commandExecution", id: "c1", command: "ls", status: "completed", exitCode: 0, aggregatedOutput: "a" }),
      item("item/completed", { type: "mcpToolCall", id: "t1", server: "docs", tool: "look", arguments: { q: "x" }, status: "completed",
        result: { content: [{ type: "text", text: "Found." }, { type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" }, { type: "resource_link", name: "Spec", uri: "https://example.test/spec" }] } }),
    ]);
    const rows = await box.codex.idles(id);
    const [first] = steps(rows);
    assert.deepEqual(first.content.map((part) => part.type), ["reasoning", "tool", "tool"]);
    const mcp = toolCalls(rows).find((tool) => tool.name === "docs_look");
    assertMatch(mcp.state, { status: "completed", input: { q: "x" } });
    assertMatch(mcp.state.content[0], { type: "text", text: "Found.\nSpec: https://example.test/spec" });
    assertMatch(mcp.state.content[1], { type: "file", mime: "image/png" });
  });
});

describe("Commands Codex leaves running in a background terminal", () => {
  const box = resident();
  const command = (id, line) => item("item/started", { type: "commandExecution", id, command: line });
  const work = async (id) => (await box.codex.work()).sessions?.[id];

  test("a terminal it leaves running shows in the bar with what it printed", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      command("bt1", "npm run dev"),
      ["item/commandExecution/outputDelta", { itemId: "bt1", delta: "Listening on :3000\n" }],
      { terminals: [{ processId: "p-bt1", itemId: "bt1", command: "npm run dev" }] },
    ]);
    await box.codex.idles(id);
    // (Listed as its turn ends, before the box says it ended.)
    assertMatch(await work(id), { commands: 1, tasks: 0 });
    // The count is immediate; the individual command row settles for one second
    // so a short command does not flicker in the bar.
    let latest;
    const bar = await until(async () => {
      latest = await box.codex.work(`/${id}`);
      return latest.commands.length === 1 && latest;
    }, () => "The running command never appeared in the bar: " + JSON.stringify(latest));
    assertMatch(bar.commands[0], { command: "npm run dev", agents: true });
    const output = `/${id}/commands/${bar.commands[0].id}/output`;
    assertMatch(await box.codex.work(output), { output: "Listening on :3000", state: "running" });
    assert.equal(box.codex.sent("turn/start").filter((message) => message.params.input[0].text.includes(id)).length, 1);
    // This thread still belongs to the current server. No need to stop the terminal.
    box.codex.script(`next ${id}`, [item("item/completed", { type: "agentMessage", id: "m2", text: "Next." })]);
    await box.codex.prompt(id, `next ${id}`);
    const rows = await box.codex.idles(id, 2);
    assert.equal(texts(rows).at(-1), "Next.");
    assert.equal((await box.codex.work(`/${id}`)).commands[0].id, bar.commands[0].id);
  });

  test("Stop on what it left running ends it, through Codex", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      command("bt3", "npm run dev"),
      { terminals: [{ processId: "p-bt3", itemId: "bt3", command: "npm run dev" }] },
    ]);
    await box.codex.idles(id);
    assertMatch(await work(id), { commands: 1 });
    await box.codex.stopBackground(id);
    await until(async () => !(await work(id)), "What it left running stayed listed.", 20000, 100);
    const thread = box.codex.agentState(id).codexThread;
    // (The box ends each command through Codex.)
    const ended = [...box.codex.sent("thread/backgroundTerminals/terminate"), ...box.codex.sent("thread/backgroundTerminals/clean")];
    assert.ok(ended.some((message) => message.params.threadId === thread), "Codex was never told to end it.");
    assert.equal(box.codex.sent("turn/start").filter((message) => message.params.threadId === thread).length, 1);
  });

  test("what a command it left running printed is read from where it's asked, and Stop on its bar ends it through Codex", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      command("bt4", "npm run watch"),
      ["item/commandExecution/outputDelta", { itemId: "bt4", delta: "watching\nrebuilt\n" }],
      { terminals: [{ processId: "p-bt4", itemId: "bt4", command: "npm run watch" }] },
    ]);
    await box.codex.idles(id);
    const bar = await until(async () => {
      const read = await box.codex.work(`/${id}`);
      return read.commands?.length === 1 && read;
    }, "What it left running was never listed.");
    const shell = `kuvo/agents/api/shell/${encodeURIComponent(bar.commands[0].id)}`;
    const read = async (query) => request(box.codex.listener, "GET", `${shell}/output${query}`, undefined, { "x-kuvo-from": "app" });
    await until(async () => (await read("?limit=1")).json?.data?.size === 17, "What it printed was never there.");
    // (From byte 9 on, 7 at most: the app reads its end this way.)
    assertMatch((await read("?cursor=9&limit=7")).json.data, { output: "rebuilt", cursor: 16, size: 17 });
    assertMatch((await read("")).json.data, { output: "watching\nrebuilt\n", cursor: 17 });
    assert.equal((await request(box.codex.listener, "GET", "kuvo/agents/api/shell/sh_nothing/output", undefined, { "x-kuvo-from": "app" })).status, 404);
    // Stop on its bar: a coding agent's command, stopped through its agent.
    const stopped = await request(box.codex.listener, "POST", `kuvo/shell/${encodeURIComponent(bar.commands[0].id)}/stop`, {}, { "x-kuvo-from": "app" }, 20000);
    assert.equal(stopped.status, 200, stopped.text);
    assert.deepEqual(stopped.json, { stopped: "removed" });
    const thread = box.codex.agentState(id).codexThread;
    await until(() => [...box.codex.sent("thread/backgroundTerminals/terminate"), ...box.codex.sent("thread/backgroundTerminals/clean")]
      .some((message) => message.params.threadId === thread), "Codex was never told to end it.");
    assert.equal((await request(box.codex.listener, "POST", "kuvo/shell/sh_nothing/stop", {}, { "x-kuvo-from": "app" })).status, 404);
  });

  test("a command it waits on in the foreground is listed while it runs, with what it printed, and its Stop stops the turn", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      command("fg1", "npm test"),
      ["item/commandExecution/outputDelta", { itemId: "fg1", delta: "3 passing\n" }],
      "stop",
    ]);
    const bar = await until(async () => {
      const read = await box.codex.work(`/${id}`);
      return read.commands?.length === 1 && read;
    }, "The command it waits on was never listed.");
    assertMatch(bar.commands[0], { command: "npm test", agents: true });
    const output = `/${id}/commands/${bar.commands[0].id}/output`;
    await until(async () => (await box.codex.work(output)).output === "3 passing", "What it printed never showed.");
    // (Counted as at work while it runs, as the session is.)
    assertMatch(await work(id), { commands: 1 });
    const stopped = await request(box.codex.listener, "DELETE", `kuvo/agents/api/shell/${bar.commands[0].id}`, undefined, { "x-kuvo-from": "app" }, 20000);
    assert.equal(stopped.status, 200, stopped.text);
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    const thread = box.codex.agentState(id).codexThread;
    assert.equal(box.codex.sent("turn/interrupt").filter((message) => message.params.threadId === thread).length, 1);
    await until(async () => (await box.codex.work(`/${id}`)).commands.length === 0, "It stayed listed.");
  });

  test("a foreground command that ends leaves the list, what it printed still there to read", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      command("fg2", "npm run build"),
      ["item/commandExecution/outputDelta", { itemId: "fg2", delta: "built in 2s\n" }],
      { until: "fg2-ends" },
      item("item/completed", { type: "commandExecution", id: "fg2", command: "npm run build", status: "completed", exitCode: 0, aggregatedOutput: "built in 2s\n" }),
      item("item/completed", { type: "agentMessage", id: "m-fg2", text: "Built." }),
    ]);
    const bar = await until(async () => {
      const read = await box.codex.work(`/${id}`);
      return read.commands?.length === 1 && read;
    }, "The command it waits on was never listed.");
    box.codex.go("fg2-ends");
    await box.codex.idles(id);
    await until(async () => (await box.codex.work(`/${id}`)).commands.length === 0, "It stayed listed.");
    assertMatch(await box.codex.work(`/${id}/commands/${bar.commands[0].id}/output`), { output: "built in 2s", state: "ended" });
  });

  // Someone's work at work, with a terminal left running: stopping it ends both, through Codex.
  const atWork = async (options = { started: true }) => {
    const { id } = await box.begin([
      command("bt5", "npm run dev"),
      { terminals: [{ processId: "p-bt5", itemId: "bt5", command: "npm run dev" }] },
      "stop",
    ], options);
    await until(async () => toolCalls(await box.codex.rows(id)).length, "Its command never showed.");
    return id;
  };
  const endedThrough = async (id) => {
    const rows = await box.codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
    const thread = box.codex.agentState(id).codexThread;
    const ended = () => [...box.codex.sent("thread/backgroundTerminals/terminate"), ...box.codex.sent("thread/backgroundTerminals/clean")]
      .some((message) => message.params.threadId === thread);
    await until(ended, () => ["Codex was never told to end what it left running.", box.codex.log()].join("\n"));
  };

  test("Stop on a session someone started ends its turn and what it left running", { timeout: 60000 }, async () => {
    const id = await atWork();
    const answer = await request(box.codex.listener, "POST", `kuvo/sessions/${id}/stop`, {}, headers, 20000);
    assert.equal(answer.status, 200, answer.text);
    await endedThrough(id);
  });

  test("Stop All on a bot ends its sessions' turns and what they left running", { timeout: 60000 }, async () => {
    const id = await atWork({ botWork: true });
    const answer = await request(box.codex.listener, "POST", `kuvo/bots/${box.bot}/stop-all`, {}, headers, 30000);
    assert.equal(answer.status, 200, answer.text);
    assertMatch(answer.json, { stopped: 1 });
    await endedThrough(id);
  });

  test("a list that fails isn't taken for none: what it left running is still to be found, and it's listed again until it ends", { timeout: 120000 }, async () => {
    const { id } = await box.begin([
      command("bt2", "npm test"),
      { terminals: [{ processId: "p-bt2", itemId: "bt2", command: "npm test" }], failsUntil: "lists-work", endsWith: "bt2-done" },
    ]);
    await box.codex.idles(id);
    // (A task, until it's known what it left running.)
    assertMatch(await work(id), { commands: 0, tasks: 1 });
    assert.deepEqual((await box.codex.work(`/${id}`)).commands, []);
    box.codex.go("lists-work");
    // Listed again a while later (every 30 s while any runs).
    const listed = await until(async () => {
      const bar = await box.codex.work(`/${id}`);
      return bar.commands?.length === 1 && bar;
    }, "It was never listed again.", 45000, 500);
    assertMatch(listed.commands[0], { command: "npm test" });
    assertMatch(await work(id), { commands: 1, tasks: 0 });
    box.codex.go("bt2-done");
    await until(async () => !(await work(id)), "Its end never showed.", 45000, 500);
    // It wasn't woken for that.
    assert.equal(box.codex.sent("turn/start").filter((message) => message.params.input[0].text.includes(id)).length, 1);
  });
});

test("a reply kept from before its citations were read shows as one does now: the file it made shown, and no directive", { timeout: 60000 }, async () => {
  const id = "ses_codex_cited";
  const pdf = "/w/output/moon.pdf";
  const words = `Created the field note: one page.\n\n:codex-file-citation{path="${pdf}" purpose="output"}\n\nIt follows :codex-file-citation{path="/w/notes.md" purpose="source"}.`;
  await withCodex({}, async (codex) => {
    const rows = await codex.rows(id);
    const reply = rows.find((row) => row.id === "msg_kept");
    assert.deepEqual(reply.content.map((part) => (part.type === "text" ? part.text : `[${part.name} ${part.state.status} ${part.state.input.path}]`)), [
      "Created the field note: one page.\n\n",
      `[kuvo_show_file completed ${pdf}]`,
      "\n\nIt follows `/w/notes.md`.",
    ]);
    // Another agent's words quoting one (Auto went on with Claude Code): words, as they were.
    assert.deepEqual(rows.find((row) => row.id === "msg_quoted").content, [{ type: "text", text: words }]);
    assert.equal(codex.saved(id).title, "Notes on moon.pdf");
  }, (codex) => {
    codex.seed(id, { directory: codex.root });
    const file = path.join(codex.home, "agents/sessions", id, "session.json");
    write(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, "utf8")), title: `Notes on :codex-file-citation{path="${pdf}" purpose="output"}` }));
    const model = (providerID, id) => ({ providerID, id });
    write(path.join(codex.home, "agents/sessions", id, "messages.json"), JSON.stringify([
      { type: "user", id: "msg_asked", time: { created: 1 }, agent: "build", model: model(provider, "gpt-test"), text: "Make the note.", files: [] },
      { type: "assistant", id: "msg_kept", time: { created: 1, completed: 2 }, agent: "build", model: model(provider, "gpt-test"), content: [{ type: "text", text: words }] },
      { type: "assistant", id: "msg_quoted", time: { created: 3, completed: 4 }, agent: "build", model: model("claude-code", "sonnet"), content: [{ type: "text", text: words }] },
    ]));
  });
});

// What another computer reads of a long conversation from its owner (its kept page while this one
// is away): its 40 newest messages, then the 40 before the oldest of those, read a page at a time.
test("a long conversation's owner page is its newest 40 messages, and each page before it", { timeout: 60000 }, async () => {
  const id = "ses_codex_pages";
  const named = n => `msg_${String(n).padStart(4, "0")}`;
  // (Its last turn ended: one that hadn't is closed as the box starts.)
  const rows = Array.from({ length: 1000 }, (_, n) => n === 999
    ? { type: "idle", id: named(n), time: { created: n + 1 }, outcome: "succeeded" }
    : { type: "user", id: named(n), time: { created: n + 1 }, agent: "build", model: { providerID: provider, id: "gpt-test" }, text: `Message ${n}`, files: [] });
  const ids = (from, to) => Array.from({ length: from - to + 1 }, (_, n) => named(from - n));
  await withCodex({}, async (codex) => {
    const read = async (offset) => {
      const answer = await request(codex.listener, "GET", `kuvo/data/owner?kind=conversations&id=${id}${offset ? `&offset=${offset}` : ""}`, undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.owner.local, true, answer.text);
      return answer.json.data;
    };
    const route = `kuvo/data/owner?kind=conversations&id=${id}`;
    await until(async () => (await request(codex.listener, "GET", route, undefined, headers)).status === 200, "This box never said it owns the conversation.", 30000);
    const newest = await read();
    assert.deepEqual(newest.messages.map((row) => row.id), ids(999, 960));
    assert.deepEqual(newest.cursor, { next: named(960) });
    const before = await read(named(960));
    assert.deepEqual(before.messages.map((row) => row.id), ids(959, 920));
    assert.deepEqual(before.cursor, { next: named(920) });
    const first = await read(named(40));
    assert.deepEqual(first.messages.map((row) => row.id), ids(39, 0));
    assert.equal(first.cursor, undefined);
  }, (codex) => {
    codex.seed(id, { directory: codex.root });
    write(path.join(codex.home, "agents/sessions", id, "messages.json"), JSON.stringify(rows));
  });
});

test("a new session starts on this computer's agent for new sessions, at its thinking level; a model named stays as named", { timeout: 60000 }, async () => {
  await withCodex({}, async (codex) => {
    const starting = async (query = "") => {
      const answer = await request(codex.listener, "GET", `kuvo/models/offered${query}`, undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.starting;
    };
    assert.deepEqual(await starting(), { providerID: provider, id: "gpt-test", variant: "xhigh" });
    choose(codex.home, "new-sessions", { thinking: "medium" });
    assert.deepEqual(await starting(), { providerID: provider, id: "gpt-test", variant: "medium" });
    assert.deepEqual(await starting(`?provider=${provider}&model=gpt-test&variant=low`), { providerID: provider, id: "gpt-test", variant: "low" });
  }, (codex) => {
    write(path.join(codex.root, ".codex", "models_cache.json"), JSON.stringify({ models: [{ slug: "gpt-test", display_name: "GPT Test", visibility: "list", priority: 0,
      supported_reasoning_levels: ["low", "medium", "high", "xhigh"].map(effort => ({ effort })) }] }));
    save(codex.home, "new-sessions", { agent: provider, thinking: "highest" });
  });
});

test("your instructions for every session are a new thread's developer instructions", { timeout: 90000 }, async () => {
  const id = "ses_codex_yours";
  await withCodex({}, async (codex) => {
    await codex.prompt(id, "first");
    await codex.idles(id, 1);
    const told = codex.sent("thread/start")[0].params.developerInstructions;
    assert.ok(told.includes(`${toldHeader}\nAnswer in Turkish, always.`), told);
  }, (codex) => {
    codex.seed(id, { directory: codex.root });
    yourInstructions(codex.home, "Answer in Turkish, always.");
  });
});

test("its folder changed: the thread it goes on with is told what changed, once; unchanged, nothing extra", { timeout: 90000 }, async () => {
  const id = "ses_codex_told";
  await withCodex({}, async (codex) => {
    const said = () => codex.sent("turn/start").map((message) => message.params.input[0].text.replace(/\n\n<from-phone>[\s\S]*<\/from-phone>$/, ""));
    const instruct = async (entries) => {
      await codex.stop();
      const file = path.join(codex.home, "agents/sessions", id, "agent.json");
      const agent = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
      agent.kuvoInstructions = { ...agent.kuvoInstructions, ...entries };
      write(file, JSON.stringify(agent));
      await codex.start();
    };
    const send = async (text, turns) => {
      await codex.prompt(id, text);
      await codex.idles(id, turns);
    };
    await instruct({ "kuvo.worktree": "You work in the worktree at /old/place/tree." });
    await send("first", 1);
    // A new thread has them as its developer instructions: no note.
    assert.ok(codex.sent("thread/start")[0].params.developerInstructions.includes("/old/place/tree"));
    assert.deepEqual(said(), ["first"]);
    await instruct({ "kuvo.worktree": "You work in the worktree at /new/place/tree." });
    await send("second", 2);
    // The same thread, loaded again, keeps the ones it started with: what changed goes with the message.
    assert.equal(codex.sent("thread/resume").length, 1);
    const told = said()[1];
    assert.ok(told.includes("You work in the worktree at /new/place/tree."), told);
    assert.match(told, /These earlier parts no longer hold at all, each named by how it starts: “You work in the worktree at \/old\/place\/tree\.”\./);
    assert.ok(told.endsWith("\n\nsecond"), told);
    // Not its asking words, which didn't change.
    assert.ok(!told.includes("request_user_input_async"), told);
    await send("third", 3);
    assert.equal(said()[2], "third");
  }, (codex) => codex.seed(id, { directory: codex.root }));
});

for (const restart of [false, true]) {
  test(`a Codex steer with a lost acknowledgement is reconciled${restart ? " after the resident starts again" : " without another turn"}`, { timeout: 120000 }, async () => {
    const id = restart ? "ses_codex_lostack_r" : "ses_codex_lostack";
    await withCodex({}, async (codex) => {
      const ready = "Ready for a steer.";
      const thread = () => codex.agentState(id)?.codexThread;
      const starts = () => codex.sent("turn/start").filter((message) => message.params.threadId === thread());
      codex.script(`go ${id}`, [{ losesSteerAck: true }, ["item/agentMessage/delta", { itemId: "ready-l", delta: ready }], { untilTold: true }]);
      write(path.join(codex.root, "codex-withhold-history"), "");
      await codex.prompt(id, `go ${id}`);
      await until(async () => texts(await codex.rows(id)).some((text) => text.includes(ready)), "It never got ready.");
      const message = `msg_${id.replace(/^ses_/, "")}_lost`;
      const sent = await request(codex.listener, "POST", codex.route(id) + "/prompt", { id: message, text: "Hold the same course", delivery: "steer" }, headers, 45000);
      assert.equal(sent.status, 200, sent.text);
      await until(() => fs.existsSync(path.join(codex.root, `codex-steered-${thread()}.json`)), "Codex never took it.");
      assert.ok(!(await codex.rows(id)).some((row) => row.id === message), "It shows as sent before it's known.");
      if (restart) {
        await codex.stop();
        await codex.start();
      } else {
        await until(() => codex.sent("thread/read").length, "It was never looked for.", 60000, 200);
        assert.equal(starts().length, 1);
      }
      fs.rmSync(path.join(codex.root, "codex-withhold-history"));
      await until(async () => (await codex.rows(id)).some((row) => row.id === message), "It never showed as taken.", 90000, 200);
      assert.equal((await codex.rows(id)).filter((row) => row.id === message).length, 1);
      assert.equal(codex.sent("turn/steer").length, 1);
      assert.equal(starts().length, 1);
      await codex.prompt(id, "Check the last result");
      await until(() => starts().length === 2, "The next message never started a turn.", 60000);
      assert.ok(!starts()[1].params.input[0].text.includes("Hold the same course"), starts()[1].params.input[0].text);
    }, (codex) => codex.seed(id, { directory: codex.root }));
  });
}

test("its account removed while it works (Settings › Accounts): the turn ends as stopped, without Stop", { timeout: 60000 }, async () => {
  const id = "ses_codex_removed";
  const added = `${provider}@work`;
  await withCodex({}, async (codex) => {
    codex.script(`go ${id}`, [item("item/started", { type: "commandExecution", id: "c-rm", command: "npm run dev" }), "stop"]);
    await codex.prompt(id, `go ${id}`);
    await until(async () => toolCalls(await codex.rows(id)).length === 1, "The command never showed.");
    const removed = await request(codex.listener, "DELETE", `kuvo/agents/api/kuvo/accounts/${encodeURIComponent(added)}`, undefined, headers, 30000);
    assert.equal(removed.status, 200, removed.text);
    const rows = await codex.idles(id);
    assert.equal(idles(rows)[0].outcome, "interrupted");
  }, (codex) => {
    // An added account (its own Codex home, signed in), and a session on it.
    write(path.join(codex.home, "agents", "accounts.json"), JSON.stringify([{ formatVersion: 1 }, { kind: "codex", id: "work", label: "Work" }]));
    seedCodexAuth(path.join(codex.home, "agents", "codex", "accounts", "work"), { type: "chatgpt", email: "work@example.test", planType: "pro" });
    codex.seed(id, { directory: codex.root });
    const file = path.join(codex.home, "agents/sessions", id, "session.json");
    write(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, "utf8")), model: { providerID: added, id: "gpt-test" } }));
  });
});

test("a model whose account you signed out of says so and sends each waiting message in order after restart", { timeout: 60000 }, async () => {
  const id = "ses_codex_signedout";
  await withCodex({}, async (codex) => {
    const queue = async () => {
      const line = await request(codex.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers);
      assert.equal(line.status, 200, line.text);
      return line.json;
    };
    // The computer saw a working account before the person signed out.
    const before = await request(codex.listener, "GET", "kuvo/agents/api/integration", undefined, headers);
    assert.ok(before.json.data.find(row => row.id === provider).metadata.account, before.text);
    const out = await request(codex.listener, "POST", `kuvo/agents/api/integration/${provider}/disconnect`, {}, headers);
    assert.equal(out.status, 200, out.text);
    const messages = [`go ${id}`, "And then?"];
    for (const words of messages) await codex.prompt(id, words);
    const waiting = async () => {
      let line;
      await until(async () => {
        line = await queue();
        return line.needs && line.items?.length === messages.length;
      }, () => "Codex never showed the waiting messages: " + JSON.stringify(line));
      assertMatch(line.needs, {
        account: { id: provider }, side: "agents", first: "signIn", why: "ended",
        words: "Codex is signed out on {computer}. Your message is waiting.",
      });
      assert.deepEqual(line.items.map(item => item.words), messages);
      for (const item of line.items) {
        assert.equal(item.shownIn, "conversation");
        assert.equal(item.deliveryLine, "Waits for a sign-in to Codex.");
      }
      assert.deepEqual(await codex.rows(id), []);
      assert.equal(codex.sent("turn/start").length, 0);
    };
    await waiting();
    await codex.stop();
    await codex.start();
    await waiting();

    const started = await request(codex.listener, "POST", oauth, { methodID: "chatgpt" }, headers, 20000);
    assert.equal(started.status, 200, started.text);
    codex.go("codex-login-complete");
    const rows = await codex.idles(id, messages.length);
    assert.deepEqual(idles(rows).map(row => row.outcome), ["succeeded", "succeeded"]);
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), messages);
    assert.deepEqual(codex.sent("turn/start").map(({ params }) => [params.model, withoutPersonLine(params.input[0].text)]),
      messages.map(text => ["gpt-test", text]));
    const sent = await until(async () => {
      const line = await queue();
      return line.items?.length === 0 && line;
    }, "The messages stayed in the queue after both turns ended.");
    assert.equal(sent.needs, undefined);
    assert.equal(sent.paused, false);
    assert.equal(codex.sent("turn/start").length, messages.length);
  }, (codex) => codex.seed(id, { directory: codex.root }));
});

test("a session whose folder was deleted says so plainly, and Codex isn't asked", { timeout: 60000 }, async () => {
  const id = "ses_codex_folder_gone";
  let folder;
  await withCodex({}, async (codex) => {
    fs.rmSync(folder, { recursive: true, force: true });
    await codex.prompt(id, `go ${id}`);
    const rows = await codex.idles(id);
    assertMatch(idles(rows)[0], { outcome: "failed", error: { type: "folder", message: `This session's folder ${folder} no longer exists. Put the folder back, or start a new session in another folder.` } });
    assert.equal(codex.sent("turn/start").length, 0);
  }, (codex) => {
    folder = path.join(codex.root, "project-gone");
    fs.mkdirSync(folder, { recursive: true });
    codex.seed(id, { directory: folder });
  });
});

test("signed out while it works: Codex is told to sign out, and the turn on it ends as Codex stopped", { timeout: 60000 }, async () => {
  const id = "ses_codex_signout";
  await withCodex({}, async (codex) => {
    codex.script(`go ${id}`, [item("item/started", { type: "commandExecution", id: "c1", command: "sleep 100" }), "stop"]);
    await codex.prompt(id, `go ${id}`);
    await until(async () => toolCalls(await codex.rows(id)).length === 1, "The command never showed.");
    const out = await request(codex.listener, "POST", `kuvo/agents/api/integration/${provider}/disconnect`, {}, headers, 20000);
    assert.ok(out.status < 300, out.text);
    const rows = await codex.idles(id);
    assertMatch(idles(rows)[0], { outcome: "failed", error: { type: "agent", message: "Codex stopped." } });
    assert.ok(codex.heard().some((line) => line.logout), "Codex was never told to sign out.");
  }, (codex) => codex.seed(id, { directory: codex.root }));
});

describe("Codex that won't start", () => {
  const running = (pid) => {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  };
  const started = (codex) => [...new Set(codex.heard().filter((line) => line.message?.method === "initialize").map((line) => line.pid))];

  test("a Codex that turns down being started isn't left running, however often it's tried", { timeout: 60000 }, async () => {
    const id = "ses_codex_refuses";
    await withCodex({}, async (codex) => {
      await codex.prompt(id, "Hello.");
      await codex.idles(id, 1);
      await codex.prompt(id, "Hello again.");
      const rows = await codex.idles(id, 2);
      assert.ok(idles(rows).every((idle) => idle.outcome === "failed"), JSON.stringify(idles(rows)));
      const pids = started(codex);
      assert.ok(pids.length >= 2, `Started ${pids.length} times.`);
      await until(() => !pids.some(running), "A Codex that wouldn't start was left running.");
      assert.equal(codex.sent("turn/start").length, 0);
    }, (codex) => {
      codex.seed(id, { directory: codex.root });
      write(path.join(codex.root, "codex-refuses-initialize"), "");
    });
  });

  test("a Codex stopped while it's still starting (its account signed out) isn't left running", { timeout: 60000 }, async () => {
    const id = "ses_codex_stuck";
    await withCodex({}, async (codex) => {
      await codex.prompt(id, "Hello.");
      const [pid] = await until(() => started(codex).length && started(codex), "Codex was never started.");
      await request(codex.listener, "POST", `kuvo/agents/api/integration/${provider}/disconnect`, {}, headers, 20000);
      // Its start fails as it's stopped, long before the 30 s it's given to answer.
      await until(() => !running(pid), "The Codex stopped while starting was left running.", 5000);
      assert.equal(codex.sent("turn/start").length, 0);
    }, (codex) => {
      codex.seed(id, { directory: codex.root });
      write(path.join(codex.root, "codex-never-initializes"), "");
    });
  });
});

test("an app-server its resident left as it was starting, never initialized, is stopped by the next rather than taken up", { timeout: 60000 }, async () => {
  const id = "ses_codex_orphan";
  await withCodex({}, async (codex) => {
    await codex.prompt(id, "Hello.");
    const started = () => [...new Set(codex.heard().filter((line) => line.message?.method === "initialize").map((line) => line.pid))];
    const [pid] = await until(() => started().length && started(), "Codex was never started.");
    const alive = (each) => { try { process.kill(each, 0); return true; } catch { return false; } };
    // The resident ends outright (as a crash, or Windows ending it), its start under way.
    process.kill(codex.listener.pid, "SIGKILL");
    await until(() => !alive(codex.listener.pid), "The resident didn't end.");
    assert.ok(alive(pid), "Its holder didn't keep the app-server for a next resident.");
    await codex.stop();
    await codex.start();
    await until(() => !alive(pid), "The next resident left the app-server it couldn't use running.", 15000);
  }, (codex) => {
    codex.seed(id, { directory: codex.root });
    write(path.join(codex.root, "codex-never-initializes"), "");
  });
});

describe("What Codex asks, turned down, typed over and told again", () => {
  const box = resident();
  const leftIt = "Leave it for now.";
  /** Its question (request_user_input_async): accepted at once, the turn going on. */
  const asking = (n) => [
    item("item/completed", { type: "functionCall", id: `f-${n}`, name: "request_user_input_async", namespace: null, arguments: "{}" }),
    item("item/completed", { type: "agentMessage", id: `q-${n}`, text: "Which language should the README use?", delivery: "async", questions: [{ title: "Which language should the README use?", options: ["English", "Turkish"] }] }),
  ];
  const answered = (n) => [item("item/completed", { type: "agentMessage", id: `a-${n}`, text: "Writing it in Turkish." })];
  const thread = (id) => box.codex.agentState(id)?.codexThread;
  /** Words as Codex was sent them, without a phone note or the session's name. */
  const words = (id, text) => text.replace(/\n\n<from-phone>[\s\S]*<\/from-phone>$/, "").replace(` ${id}`, "");
  const starts = (id) => box.codex.sent("turn/start").filter((message) => message.params.threadId === thread(id)).map((message) => words(id, message.params.input[0].text));
  const steered = (id) => box.codex.sent("turn/steer").filter((message) => message.params.threadId === thread(id)).map((message) => words(id, message.params.input[0].text));
  const card = (id, count = 1) => until(async () => {
    const forms = await box.codex.forms(id);
    return forms.length === count && forms;
  }, "Its question's card never showed.");
  const turnDown = async (id, form, words = leftIt) => {
    const answer = await request(box.codex.listener, "DELETE", `${box.codex.route(id)}/form/${form}?message=${encodeURIComponent(words)}`, undefined, headers, 20000);
    assert.equal(answer.status, 200, answer.text);
  };

  test("turned down by its box with words: Codex hears them and goes on", { timeout: 60000 }, async () => {
    const session = box.next();
    const { id } = session;
    box.codex.script(`${leftIt} ${id}`, answered("tw1"));
    await box.begin(asking("tw1"), undefined, session);
    const [form] = await card(id);
    await turnDown(id, form.id, `${leftIt} ${id}`);
    await box.codex.idles(id, 1);
    await until(() => starts(id).length === 2, () => JSON.stringify(starts(id)));
    assert.deepEqual(starts(id), ["go", leftIt]);
  });

  test("asking again and again, each turned down by its box with words, its turn ends", { timeout: 60000 }, async () => {
    const session = box.next();
    const { id } = session;
    // (Each turn's question its own item, as Codex's are.)
    const turnedDown = (n) => `${leftIt} (${n})`;
    box.codex.script(`${turnedDown(1)} ${id}`, asking("aa2"));
    box.codex.script(`${turnedDown(2)} ${id}`, asking("aa3"));
    await box.begin(asking("aa1"), undefined, session);
    const replied = new Set();
    await until(async () => {
      if (idles(await box.codex.rows(id)).length === 4) return true;
      for (const form of (await box.codex.forms(id)).filter((form) => !replied.has(form.id))) {
        replied.add(form.id);
        await turnDown(id, form.id, `${turnedDown(replied.size)} ${id}`);
      }
    }, () => "Its turn never ended: " + JSON.stringify(starts(id)), 20000, 50);
    assert.deepEqual(starts(id), ["go", turnedDown(1), turnedDown(2), turnedDown(3)]);
    assert.equal(replied.size, 3);
  });

  test("it's told which tool asks you, as the other is refused outside Plan and a model that reached for it said it couldn't ask", { timeout: 60000 }, async () => {
    const { id } = await box.begin([]);
    await box.codex.idles(id);
    const told = box.codex.sent("thread/start").find((message) => message.params.cwd.endsWith(id)).params.developerInstructions;
    assert.ok(told.includes("request_user_input_async"), told);
    assert.match(told, /new user message/);
  });

  const thinking = (n) => ["item/started", { item: { type: "reasoning", id: `r-${n}`, summary: [], content: [] } }];
  const working = (n) => item("item/started", { type: "commandExecution", id: `c-${n}`, command: "ls" });
  const asleep = async (id, count = 1) => until(async () => toolCalls(await box.codex.rows(id)).filter((tool) => tool.name === "sleep").length >= count, "It never slept.");
  const answer = async (id, value = "Turkish", which = 0) => {
    const forms = await card(id, which + 1).catch(async () => box.codex.forms(id));
    const form = forms[which];
    assert.equal((await box.codex.replyForm(id, form.id, { [form.fields[0].key]: value })).status, 200);
  };
  const languageAnswer = "Which language should the README use?\nTurkish";
  const ends = (id) => box.codex.idles(id, 1, "Its turn never ended: " + JSON.stringify(steered(id)));
  const said = async (id) => texts(await box.codex.rows(id)).join("\n");
  const typed = async (id, text) => {
    const sent = await request(box.codex.listener, "POST", box.codex.route(id) + "/prompt", { id: `msg_${id.replace(/^ses_/, "")}_${Date.now().toString(36)}`, text, delivery: "steer" }, headers, 45000);
    assert.equal(sent.status, 200, sent.text);
  };

  test("asleep for hours after asking: your answer goes into its turn, which ends the sleep, and it goes on", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s1"), thinking("s1"), { sleeps: true }, ...answered("s1")]);
    await asleep(id);
    await answer(id);
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer]);
    assert.deepEqual(starts(id), ["go"]);
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("turned down by its box with words while it sleeps on it: it hears them, the sleep ends and its turn goes on", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s2"), { sleeps: true }, ...answered("s2")]);
    await asleep(id);
    const [form] = await card(id);
    await turnDown(id, form.id);
    await ends(id);
    assert.deepEqual(steered(id), [leftIt]);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("settled before it starts to sleep: the sleep that follows isn't slept, it's told again", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s3"), { untilTold: true }, { sleeps: true }, ...answered("s3")]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 2, JSON.stringify(told));
    assert.equal(told[0], languageAnswer);
    assert.ok(told[1].includes("Turkish"), told[1]);
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("a sleep with no answered question behind it isn't woken", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ sleeps: true }, ...answered("s4")]);
    await asleep(id);
    await typed(id, "carry on");
    await ends(id);
    assert.deepEqual(steered(id), ["carry on"]);
  });

  test("answered while it sleeps, a later sleep of its own isn't woken", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s5"), { sleeps: true }, thinking("s5"), { sleeps: true }, ...answered("s5")]);
    await asleep(id);
    await answer(id);
    await until(async () => steered(id).length === 1 && (await asleep(id, 2)), "It never slept again.");
    await new Promise((resolve) => setTimeout(resolve, 300));
    await typed(id, "carry on");
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer, "carry on"]);
  });

  test("answered before a sleep, one it starts after hearing it and working on isn't woken", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s6"), { untilTold: true }, working("s6"), { sleeps: true }, ...answered("s6")]);
    await answer(id);
    await asleep(id);
    await new Promise((resolve) => setTimeout(resolve, 300));
    await typed(id, "carry on");
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer, "carry on"]);
  });

  test("telling it again as it starts to sleep doesn't go through: it's tried again, and the sleep ends with nobody typing", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s7"), { untilTold: true }, { refusesNext: true }, { sleeps: true }, ...answered("s7")]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 3, JSON.stringify(told));
    assert.equal(told[0], languageAnswer);
    assert.ok(told[1].includes("Turkish"));
    assert.equal(told[2], told[1]);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("an answer turned down while it sleeps: it's tried again, and the sleep ends with nobody typing", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refusesNext: true }, ...asking("s8"), { sleeps: true }, ...answered("s8")]);
    await asleep(id);
    await answer(id);
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer, languageAnswer]);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("Stop while it's trying again to reach a sleep: the turn ends at once, with nothing more sent", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refuses: true }, ...asking("s9"), { sleeps: true }]);
    await asleep(id);
    await answer(id);
    // Observe a retry, not just the first refused write. More retries can
    // legitimately reach the native agent before the Stop request does.
    await until(async () => steered(id).length >= 2 && (await box.codex.forms(id)).length === 0, "Its answer was never tried again.");
    await box.codex.interrupt(id);
    const stopped = await ends(id);
    assert.equal(idles(stopped).at(-1).outcome, "interrupted");
    const messages = () => box.codex.heard().flatMap(line => line.message?.params?.threadId === thread(id) ? [line.message] : []);
    const at = messages().findIndex(message => message.method === "turn/interrupt");
    assert.ok(at >= 0, "Stop never reached Codex");
    assert.ok(steered(id).length >= 2 && steered(id).every(text => text === languageAnswer));
    assert.deepEqual(starts(id), ["go"]);
    // A refused answer is tried every second. Observe past the next deadline
    // with no user message before checking a genuinely new turn.
    const noRetry = "No native message after Stop";
    await assert.rejects(until(() => messages().slice(at + 1).some(message =>
      ["turn/steer", "turn/start"].includes(message.method)), noRetry, 2000), { message: noRetry });
    const after = `After Stop ${id}`;
    box.codex.script(after, answered("s9-after"));
    await box.codex.prompt(id, after);
    await box.codex.idles(id, 2);
    assert.deepEqual(messages().slice(at + 1).filter(message => message.method === "turn/steer"), [], "A retry went after Stop");
    assert.deepEqual(starts(id), ["go", "After Stop"]);
  });

  test("an answer its turn turned down a moment ago goes in as it goes on, and ends the sleep it starts", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refusesNext: true }, ...asking("s10"), { untilTold: true }, working("s10"), { sleeps: true }, ...answered("s10")]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.ok(told.length >= 2 && told.every((text) => text.includes("Turkish")), JSON.stringify(told));
    assert.deepEqual(starts(id), ["go"]);
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("an answer it takes in the breath a sleep starts, its turn ending there: told again and turned down, it isn't sent again in a turn of its own", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("s11"), { takesAsItSleeps: true }]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 2, JSON.stringify(told));
    assert.equal(told[0], languageAnswer);
    assert.ok(told[1].includes("Turkish"));
    assert.deepEqual(starts(id), ["go"]);
  });

  test("an answer turned down as its sleep gives way to another goes into the new one, and ends it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refusesNext: true }, ...asking("s12"), { sleepsAgainOnceRefused: true }, ...answered("s12")]);
    await asleep(id);
    await answer(id);
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer, languageAnswer]);
    assert.deepEqual(starts(id), ["go"]);
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("turned down as a sleep starts, and told again as that sleep gives way to another: the new one is told, and ends", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refusesAsItSleeps: true }, ...asking("s13"), { untilTold: true }, { refusesNext: true }, { sleepsAgainOnceRefused: true }, ...answered("s13")]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 3, JSON.stringify(told));
    assert.equal(told[0], languageAnswer);
    assert.ok(told[1].includes("Turkish"));
    // (The new sleep is told its answer as it was, or again as it was told, as the refusal and the
    // new sleep reach it: either carries it.)
    assert.ok(told[2].includes("Turkish"));
    assert.deepEqual(starts(id), ["go"]);
  });

  test("turned down in the same breath a sleep starts: it's told once more, and no further turn starts for it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refusesAsItSleeps: true }, ...asking("s14"), { untilTold: true }, { sleeps: true }, ...answered("s14")]);
    await answer(id);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 2, JSON.stringify(told));
    assert.ok(told[1].includes("Turkish"));
    assert.deepEqual(starts(id), ["go"]);
  });

  test("what it heard before asking another isn't told again as it sleeps on the new one: that's yours to answer", { timeout: 60000 }, async () => {
    const second = item("item/completed", { type: "agentMessage", id: "q2-s15", text: "Which tone?", delivery: "async", questions: [{ title: "Which tone?", options: ["Plain", "Warm"] }] });
    const { id } = await box.begin([...asking("s15"), { untilTold: true }, second, { sleeps: true }, ...answered("s15")]);
    await answer(id);
    await asleep(id);
    const [form] = await until(async () => {
      const forms = await box.codex.forms(id);
      return forms.length === 1 && forms[0].fields[0].description === "Which tone?" && forms;
    }, "Its second question never showed.");
    assert.equal((await box.codex.replyForm(id, form.id, { [form.fields[0].key]: "Plain" })).status, 200);
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer, "Which tone?\nPlain"]);
  });

  const second = (n) => item("item/completed", { type: "agentMessage", id: `t-${n}`, text: "Which tone?", delivery: "async", questions: [{ title: "Which tone?", options: ["Plain", "Warm"] }] });
  const askedAway = (tag, n) => item("item/completed", { type: "agentMessage", id: `aw-${tag}-${n}`, text: "Which?", delivery: "async", questions: [{ title: `Which ${n}?`, options: ["A", "B"] }] });
  const turnDownUntilEnded = async (id) => {
    const replied = new Set();
    await until(async () => {
      if (idles(await box.codex.rows(id)).length) return true;
      for (const form of (await box.codex.forms(id)).filter((form) => !replied.has(form.id))) {
        replied.add(form.id);
        await turnDown(id, form.id);
      }
    }, () => "Its turn never ended: " + JSON.stringify(steered(id)), 40000, 50);
  };
  const stoppedIt = (id) => box.codex.sent("turn/interrupt").some((message) => message.params.threadId === thread(id));

  test("an answer its turn turns down, as it's ending, isn't lost: its next turn starts with it", { timeout: 60000 }, async () => {
    box.codex.script(languageAnswer + "-e1", answered("e1"));
    const { id } = await box.begin([{ refuses: true }, ...asking("e1"), { untilTold: true }]);
    await answer(id, "Turkish-e1");
    await box.codex.idles(id, 2);
    assert.deepEqual(starts(id), ["go", languageAnswer + "-e1"]);
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("an answer Codex took as its turn ended isn't sent again: it has it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("e2"), { endsAsTold: true }]);
    await answer(id);
    await ends(id);
    assert.deepEqual(steered(id), [languageAnswer]);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("a message you type that Codex takes as its turn ends isn't sent again: it hears it, and acts on it", { timeout: 60000 }, async () => {
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "n-e3", text: "Nearly there." }), { endsAsTold: true }]);
    await until(async () => (await said(id)).includes("Nearly there."), "It never said so.");
    await typed(id, "one more thing");
    await ends(id);
    assert.deepEqual(steered(id), ["one more thing"]);
    assert.deepEqual(starts(id), ["go"]);
  });

  const stillOpen = "\n\n[Still open: question. my_asks lists or withdraws them.]";
  test("two asked in one turn: both cards are up, and each answer goes in", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("e4"), second("e4"), { sleeps: true }, { sleeps: true }, ...answered("e4")]);
    // (Answered as it sleeps on them: one answered before it sleeps is told again as it does.)
    await asleep(id);
    const forms = await card(id, 2);
    for (const form of forms) {
      const value = form.fields[0].description === "Which tone?" ? "Plain" : "Turkish";
      assert.equal((await box.codex.replyForm(id, form.id, { [form.fields[0].key]: value })).status, 200);
    }
    await until(() => steered(id).length >= 2, () => JSON.stringify(steered(id)));
    // The first answer also says that the other question is still open.
    const answers = steered(id).slice(0, 2);
    assert.ok(answers[0].endsWith(stillOpen), answers[0]);
    assert.deepEqual([answers[0].slice(0, -stillOpen.length), answers[1]].sort(), ["Which language should the README use?\nTurkish", "Which tone?\nPlain"]);
    await ends(id);
  });

  test("a typed message leaves both open cards answerable after the turn ends", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("e5"), second("e5"), { sleeps: true }, ...answered("e5")]);
    await asleep(id);
    const forms = await card(id, 2);
    await typed(id, "carry on");
    await ends(id);
    assert.deepEqual((await box.codex.forms(id)).map(form => form.id), forms.map(form => form.id));
    assert.deepEqual(steered(id), ["carry on" + stillOpen]);
    const tone = forms.find(form => form.fields[0].description === "Which tone?");
    assert.equal((await box.codex.replyForm(id, tone.id, { q0: "Warm" })).status, 200);
    await until(() => starts(id).some(text => text.includes("Which tone?") && text.includes("Warm")), "Missing answer");
    assert.equal((await card(id))[0].id, forms.find(form => form.id !== tone.id).id);
  });

  test("dismissed while it sleeps on it: it hears so, rather than sleep for hours", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("e6"), { sleeps: true }, ...answered("e6")]);
    await asleep(id);
    const [form] = await card(id);
    assert.equal((await box.codex.dismissForm(id, form.id)).status, 200);
    await ends(id);
    const told = steered(id);
    assert.equal(told.length, 1, JSON.stringify(told));
    assert.match(told[0], /dismissed/);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("asking again and again in one turn with no work in between, each turned down by its box: its turn is stopped, and ends as finished", { timeout: 90000 }, async () => {
    const rounds = [1, 2, 3, 4, 5, 6, 7, 8].flatMap((n) => [askedAway("e7", n), { untilTold: true }]);
    const { id } = await box.begin([...rounds, "stop"]);
    await turnDownUntilEnded(id);
    assert.ok(steered(id).every((text) => text.includes(leftIt)), JSON.stringify(steered(id)));
    assert.ok(stoppedIt(id), "Its turn wasn't stopped.");
    assert.equal(idles(await box.codex.rows(id))[0].outcome, "succeeded");
  });

  test("a few unmarked questions before it starts, each turned down by its box: its turn goes on to its work", { timeout: 60000 }, async () => {
    const { id } = await box.begin([askedAway("e8", 1), { untilTold: true }, askedAway("e8", 2), { untilTold: true }, askedAway("e8", 3), { untilTold: true }, working("e8"), ...answered("e8")]);
    await turnDownUntilEnded(id);
    assert.ok(!stoppedIt(id), "Its turn was stopped.");
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("however many questions it asks in a long turn, turned down by its box, with work in between: its turn isn't stopped", { timeout: 90000 }, async () => {
    const rounds = [1, 2, 3, 4, 5, 6, 7, 8].flatMap((n) => [askedAway("e9", n), { untilTold: true }, working(`e9-${n}`)]);
    const { id } = await box.begin([...rounds, ...answered("e9")]);
    await turnDownUntilEnded(id);
    assert.ok(!stoppedIt(id), "Its turn was stopped.");
    assert.ok((await said(id)).includes("Writing it in Turkish."));
  });

  test("Stop with its turn over and its card still up: the card stays, and no turn starts", { timeout: 60000 }, async () => {
    const { id } = await box.begin([...asking("e10"), item("item/completed", { type: "agentMessage", id: "w-e10", text: "I'll wait to hear." })]);
    await until(async () => (await said(id)).includes("I'll wait to hear."), "It never said so.");
    await card(id);
    await box.codex.interrupt(id);
    await ends(id);
    assert.equal((await box.codex.forms(id)).length, 1);
    assert.deepEqual(starts(id), ["go"]);
  });

  test("a message you type leaves the question open if Codex refuses the steer", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ refuses: true }, ...asking("rs1"), { sleeps: true }]);
    const [form] = await card(id);
    await until(async () => toolCalls(await box.codex.rows(id)).some((tool) => tool.name === "sleep"), "It never slept.");
    const message = `msg_${id.replace(/^ses_/, "")}_refused`;
    const sent = await request(box.codex.listener, "POST", box.codex.route(id) + "/prompt", { id: message, text: "Turkish", delivery: "steer" }, headers, 45000);
    assert.equal(sent.status, 200, sent.text);
    await until(() => box.codex.sent("turn/steer").some((each) => each.params.clientUserMessageId === message), "It was never steered in.");
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.deepEqual((await box.codex.forms(id)).map((each) => each.id), [form.id]);
    assert.ok(!(await box.codex.rows(id)).some((row) => row.id === message), "The refused message shows as sent.");
    await box.codex.interrupt(id);
    await box.codex.idles(id);
  });
});

describe("Codex in the session's modes, and MCP asks", () => {
  const box = resident();
  const mcpAsk = (item, server, tool) => ({ ask: ["mcpServer/elicitation/request", { itemId: item, serverName: server, message: `Allow the ${server} MCP server to run tool "${tool}"?`, mode: "form", requestedSchema: { type: "object", properties: {} }, _meta: { codex_approval_kind: "mcp_tool_call", tool_name: tool } }] });

  test("Approve All: a command Codex's own rules ask about (rm -f) runs, answered for you with no card", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ ask: ["item/commandExecution/requestApproval", { itemId: "aa1", command: "rm -f build.log" }] }]);
    assert.deepEqual((await box.codex.answeredFor("aa1")).result, { decision: "accept" });
    await box.codex.idles(id);
    assert.deepEqual(await box.codex.permissions(id), []);
  });

  test("Approve All: an MCP tool Codex asks about runs, answered for you with no card", { timeout: 60000 }, async () => {
    const { id } = await box.begin([mcpAsk("aa2", "docs", "search")]);
    assertMatch((await box.codex.answeredFor("aa2")).result, { action: "accept" });
    await box.codex.idles(id);
  });

  test("Ask First: another server's MCP tool asks as a permission card (No declines it); Kuvo's own tools don't ask", { timeout: 60000 }, async () => {
    const { id } = await box.begin([mcpAsk("af1", "kuvo", "show_file"), mcpAsk("af2", "docs", "write_page")], { ask: true });
    assertMatch((await box.codex.answeredFor("af1")).result, { action: "accept" });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card for the other server's tool.");
    assertMatch(card, { action: "docs_write_page" });
    await box.codex.replyPermission(id, card.id, "reject");
    assertMatch((await box.codex.answeredFor("af2")).result, { action: "decline" });
    await box.codex.idles(id);
  });

  test("Ask First: a denied MCP tool declines with null content even when the lead gives a reason", { timeout: 60000 }, async () => {
    const { id } = await box.begin([mcpAsk("reason1", "docs", "write_page")], { ask: true });
    const card = await until(async () => (await box.codex.permissions(id))[0], "No card for the MCP tool.");
    await box.codex.replyPermission(id, card.id, "reject", "Lead: Not now.");
    assert.deepEqual((await box.codex.answeredFor("reason1")).result, { action: "decline", content: null });
    await box.codex.idles(id);
  });

  test("Ask First still asks about an integration call on Kuvo's shared MCP server", { timeout: 60000 }, async () => {
    const { id } = await box.begin([
      mcpAsk("integration-named", "kuvo", "integration_docs__write_page"),
      mcpAsk("integration-generic", "kuvo", "integration_call"),
    ], { ask: true });
    const named = await until(async () => (await box.codex.permissions(id))[0], "No card for the integration's named tool.");
    assertMatch(named, { action: "marketplace-docs_write_page" });
    await box.codex.replyPermission(id, named.id, "reject");
    assertMatch((await box.codex.answeredFor("integration-named")).result, { action: "decline" });
    const generic = await until(async () => (await box.codex.permissions(id)).find(card => card.id !== named.id), "No card for the generic integration call.");
    assertMatch(generic, { action: "kuvo_integration_call" });
    await box.codex.replyPermission(id, generic.id, "reject");
    assertMatch((await box.codex.answeredFor("integration-generic")).result, { action: "decline" });
    await box.codex.idles(id);
  });

  test("session asks send typed MCP form answers only after validation", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", {
      itemId: "ticket", serverName: "tickets", message: "Which ticket?", mode: "form",
      requestedSchema: { type: "object", required: ["number"], properties: {
        number: { type: "integer", title: "Ticket number", description: "From the issue list", minimum: 1 },
        urgent: { type: "boolean", title: "Urgent", default: false },
        team: { type: "string", enum: ["eng", "ops"], enumNames: ["Engineering", "Operations"], default: "ops" },
        note: { type: "string" },
      } },
    }] }]);
    const listener = box.codex.listener;
    const card = await until(async () => (await sessionAsks(listener, id))[0], "No ticket form.");
    assertMatch(card, { kind: "elicitation", mode: "form", server: "tickets", message: "Which ticket?" });
    assertMatch(card.fields[0], { key: "number", type: "integer", title: "Ticket number", description: "From the issue list", required: true });
    assertMatch(card.fields[1], { key: "urgent", type: "boolean", default: false, required: false });
    assertMatch(card.fields[2], { key: "team", type: "enum", default: "ops" });
    assertMatch(card.fields[2].options[0], { value: "eng", label: "Engineering" });
    const invalid = await request(listener, "POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(card.id)}`,
      { answer: "accept", answers: { number: "private-entry" } }, headers);
    assert.equal(invalid.status, 400);
    assert.ok(!invalid.text.includes("private-entry"));
    assert.equal((await sessionAsks(listener, id))[0].id, card.id);
    const answers = { number: 42, urgent: false, team: "eng", note: "Check the logs" };
    await answerSessionAsk(listener, id, card.id, { answer: "accept", answers });
    assert.deepEqual((await box.codex.answeredFor("ticket")).result, { action: "accept", content: answers });
    await box.codex.idles(id);
    assert.ok(!box.codex.log().includes("private-entry"));
    assert.ok(!box.codex.log().includes(answers.note));
  });

  test("session asks return MCP sign-in decisions and keep unsupported forms dismissible", { timeout: 60000 }, async () => {
    const url = "https://tickets.example/sign-in";
    for (const action of ["accept", "decline", "cancel", "close", "dismiss"]) {
      const itemId = `sign-${action}`;
      const params = action === "dismiss"
        ? { mode: "form", requestedSchema: { type: "object", properties: { nested: { type: "object" } } } }
        : action === "close" ? { mode: "form", requestedSchema: { type: "object", properties: {} } }
        : { mode: "url", url, elicitationId: itemId };
      const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", {
        itemId, serverName: "tickets", message: "Sign in to Tickets", ...params,
      }] }]);
      const card = await until(async () => (await sessionAsks(box.codex.listener, id))[0], "No sign-in request.");
      if (action === "dismiss") assertMatch(card, { kind: "other", dismiss: true });
      else if (action === "close") assertMatch(card, { kind: "elicitation", mode: "form", fields: [] });
      else assertMatch(card, { kind: "elicitation", mode: "url", url, message: "Sign in to Tickets" });
      await answerSessionAsk(box.codex.listener, id, card.id, ["dismiss", "close"].includes(action) ? { dismiss: true } : { answer: action });
      assert.deepEqual((await box.codex.answeredFor(itemId)).result, { action: action === "dismiss" ? "decline" : action === "close" ? "cancel" : action });
      await box.codex.idles(id);
    }
  });

  test("masked integration answers reach the server without a replay file", { timeout: 60000 }, async () => {
    for (const itemId of ["private-card", "private-form"]) {
      const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", {
        itemId, serverName: "tickets", message: "token", mode: "form",
        requestedSchema: { type: "object", required: ["token"], properties: { token: { type: "string", format: "password" } } },
      }] }]);
      const card = await until(async () => (await sessionAsks(box.codex.listener, id))[0], itemId);
      const answers = { token: "fixture-private-value" };
      if (itemId === "private-form") {
        assert.equal((await box.codex.replyForm(id, card.id, answers)).status, 200);
      } else {
        await answerSessionAsk(box.codex.listener, id, card.id, { answer: "accept", answers });
      }
      assert.deepEqual((await box.codex.answeredFor(itemId)).result, { action: "accept", content: answers });
      await box.codex.idles(id);
      const folder = path.join(box.codex.home, "agents/sessions", id, "ask-replies");
      assert.deepEqual(fs.existsSync(folder) ? fs.readdirSync(folder) : [], []);
    }
  });

  test("ambiguous integration choices stay dismissible through both routes", { timeout: 60000 }, async () => {
    for (const [itemId, constraint] of [
      ["duplicate", { oneOf: [{ const: "a", title: "A" }, { const: "a", title: "B" }] }],
      ["null", { enum: null }],
    ]) {
      const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", {
        itemId, serverName: "tickets", message: "x", mode: "form",
        requestedSchema: { type: "object", properties: { x: { type: "string", ...constraint } } },
      }] }]);
      const card = await until(async () => (await sessionAsks(box.codex.listener, id))[0], itemId);
      assert.equal(card.kind, "other");
      assert.equal((await box.codex.replyForm(id, card.id, { x: "a" })).status, 400);
      await answerSessionAsk(box.codex.listener, id, card.id, { dismiss: true });
      assert.equal((await box.codex.answeredFor(itemId)).result.action, "decline");
      await box.codex.idles(id);
    }
  });

  test("the native form route keeps an invalid integration answer pending", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", {
      itemId: "typed", serverName: "tickets", message: "number", mode: "form",
      requestedSchema: { type: "object", required: ["x"], properties: { x: { type: "integer", minimum: 1, maximum: 9007199254740992 } } },
    }] }]);
    const [form] = await until(async () => {
      const forms = await box.codex.forms(id);
      return forms.length && forms;
    }, id);
    const path = `kuvo/sessions/${id}/asks/${encodeURIComponent(form.id)}`;
    const invalid = await request(box.codex.listener, "POST", path,
      { answer: "accept", answers: { x: 1.5 } }, headers);
    assert.equal(invalid.status, 400);
    for (const answer of [{ x: 1.5 }, { x: "1.5" }, {}, { x: 0 }, { x: 2, y: false }, { x: "9007199254740993" }]) {
      assert.equal((await box.codex.replyForm(id, form.id, answer)).status, 400);
      assert.equal((await box.codex.forms(id))[0].id, form.id);
    }
    assert.equal((await box.codex.replyForm(id, form.id, { x: "42" })).status, 200);
    assert.deepEqual((await box.codex.answeredFor("typed")).result, { action: "accept", content: { x: 42 } });
    await box.codex.idles(id);
  });

  test("what an MCP server asks is its form, and the answers go back typed as it asked", { timeout: 60000 }, async () => {
    const { id } = await box.begin([{ ask: ["mcpServer/elicitation/request", { itemId: "fm1", serverName: "tickets", message: "Which ticket?", mode: "form",
      requestedSchema: { type: "object", required: ["number"], properties: { number: { type: "integer", title: "Number" }, urgent: { type: "boolean", title: "Urgent" } } } }] }]);
    const form = await until(async () => (await box.codex.forms(id))[0], "No form.");
    assertMatch(form, { title: "tickets asks", metadata: { kind: "mcp-elicitation", server: "tickets" } });
    assertMatch(form.fields[0], { key: "number", title: "Number", description: "Which ticket?", required: true });
    assert.equal((await box.codex.replyForm(id, form.id, { number: "42", urgent: "true" })).status, 200);
    assert.deepEqual((await box.codex.answeredFor("fm1")).result, { action: "accept", content: { number: 42, urgent: true } });
    await box.codex.idles(id);
  });

  test("the speed picked for its account: Standard goes as null, and nothing where none was picked", { timeout: 60000 }, async () => {
    const turnOf = (id) => box.codex.sent("turn/start").find((message) => message.params.input[0].text.includes(`go ${id}`));
    write(path.join(box.codex.home, "box", "models.json"), JSON.stringify({ speeds: { [provider]: null } }));
    try {
      const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m1", text: "Standard." })]);
      await box.codex.idles(id);
      assert.equal(turnOf(id).params.serviceTier, null);
    } finally {
      fs.rmSync(path.join(box.codex.home, "box", "models.json"), { force: true });
    }
    const { id } = await box.begin([item("item/completed", { type: "agentMessage", id: "m2", text: "Its own." })]);
    await box.codex.idles(id);
    assert.equal("serviceTier" in turnOf(id).params, false);
  });
});

/** The holder of the account's Codex app-server. */
function heldCodex(home, child) {
  const folder = path.join(home, "run", "agents", "hold");
  if (!fs.existsSync(folder)) return undefined;
  return fs.readdirSync(folder).filter((name) => /^[a-f\d]{12}\.json$/.test(name)).flatMap((name) => {
    try { return [JSON.parse(fs.readFileSync(path.join(folder, name), "utf8"))]; } catch { return []; }
  }).find((record) => !record.exited && (child === undefined || child === record.child) && record.meta?.provider === provider && record.meta?.kind === "codex");
}

function assertSameHolder(home, initial) {
  const after = heldCodex(home);
  assert.deepEqual([after?.pid, after?.child], [initial.pid, initial.child]);
  assert.ok(after.generation > initial.generation);
}

// Use a Codex that can refuse a step if the hook fails. Beta 103 already
// recorded a fingerprint, but started this very Codex without the hook.
function hookCapableCodex(root) {
  write(path.join(root, "codex-version"), "0.173.0");
  return standInCodex(root);
}

function hasStepHook(start) {
  return start.argv.some(arg => arg.startsWith("hooks.PreToolUse=") && arg.includes("weigh_step") && arg.includes('onFailure="block"'));
}

async function assertHolderAfterTurn(home, initial, root) {
  const started = fs.readFileSync(path.join(root, "codex-heard.jsonl"), "utf8").trim().split("\n").map(JSON.parse).find(line => line.argv);
  assert.equal(started.startedVersion, "0.173.0");
  if (!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) assert.ok(hasStepHook(started));
  if (initial.journalPolicy === 1 && initial.meta.launchSettingsFingerprint && hasStepHook(started)) {
    assertSameHolder(home, initial);
  } else {
    await until(() => !heldCodex(home, initial.child), "The outdated server did not stop after finishing its turn.", 15000);
  }
}

test("a resident safely releases an adopted Codex holder from before launch settings were recorded", { timeout: 60000 }, async () => {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  let holder, resident;
  try {
    privateHome(home);
    const base = isolatedEnv(root);
    const bin = standInCodex(base.HOME);
    const system = process.platform === "win32" ? [path.join(base.SystemRoot, "System32"), path.dirname(binary.file)] : ["/usr/bin:/bin"];
    const env = { ...base, KUVO_TEST_PATH_ONLY: "1", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, ...system].join(path.delimiter) };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const folder = path.join(home, "run", "agents", "hold");
    const worker = path.join(root, "already-initialized.mjs");
    // The holder's welcome (not only its saved record) has the beta.55 shape.
    // A real holder talks to a stand-in for the already initialized app-server.
    write(worker, 'import { createInterface } from "node:readline";\nfor await (const line of createInterface({input:process.stdin})) { const request=JSON.parse(line); if (request.id !== undefined) console.log(JSON.stringify({id:request.id,result:{data:[]}})); }\n');
    holder = boxCommand(binary, home, env, relay, ["hold", folder, "0123456789ab", "jsonrpc"]);
    holder.child.stdin.end(JSON.stringify({ key: "fixture-only-key", spec: {
      command: [process.execPath, worker], cwd: home, bridge: process.pid, orphan: 45000,
      meta: { kind: "codex", provider, initialized: true, compaction: "400000", turns: {} },
    } }));
    const initial = await until(() => heldCodex(home), () => holder.log());
    assert.equal(Object.hasOwn(initial.meta, "signInIdentity"), false);
    resident = boxCommand(binary, home, env, relay, ["serve"]);
    const ready = await until(async () => {
      if (resident.child.exitCode !== null || resident.child.signalCode !== null) {
        throw new Error(`Resident exited adopting the old holder: ${resident.log()}`);
      }
      try {
        const record = JSON.parse(fs.readFileSync(path.join(home, "run", "serve.json"), "utf8"));
        const info = await request(record, "GET", "kuvo/info", undefined, headers, 1000);
        return info.status === 200 && record;
      } catch { return undefined; }
    }, () => resident.log(), 25000);
    assert.equal(ready.pid, resident.child.pid);
    await until(() => resident.log().includes("launch settings changed") && !heldCodex(home),
      () => "The legacy holder was not released. " + resident.log(), 15000);
  } finally {
    await resident?.stop();
    await holder?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

// The resident before the switch may keep settings in files or in the database.
// Let it save the choice in the format the next release will actually inherit.
async function letAgentsUpdate(listener) {
  const route = "kuvo/settings/updates";
  const page = await request(listener, "GET", route, undefined, headers);
  assert.equal(page.status, 200, page.text);
  const choice = page.json.groups.flatMap(group => group.rows).find(row => row.id === "agent-versions");
  assert.ok(choice, "The running release didn't offer a choice of how agents update.");
  assert.equal(choice.value, "asks");
  const changed = await request(listener, "PATCH", route, { row: choice.id, was: choice.revision, value: "itself" }, headers);
  assert.equal(changed.status, 200, changed.text);
}

// Change a real launch argument between residents, without modifying a holder's live metadata.
// A mixed-release run may deliberately use a predecessor without a fingerprint, so its
// matching case is covered by the same-binary run instead.
for (const scenario of ["quiet", "running", "matching"]) test(
  `an adopted Codex server with ${scenario === "matching" ? "matching launch settings stays running" : "different launch settings stops " + (scenario === "quiet" ? "when already quiet" : "after its running turn")}`,
  { timeout: 90000, skip: scenario === "matching" && !!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN }, async () => {
    const binary = boxBinary(), root = scratch(), home = path.join(root, "box"), relay = await localRelay();
    const session = "ses_launch_settings", route = "kuvo/agents/api/session/" + session;
    let keeper; const residents = [];
    try {
      privateHome(home);
      const base = isolatedEnv(root), bin = hookCapableCodex(base.HOME);
      const system = process.platform === "win32" ? [path.join(base.SystemRoot, "System32"), path.dirname(binary.file)] : ["/usr/bin:/bin"];
      const env = { ...base, KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, ...system].join(path.delimiter) };
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      seedCodexSession(home, session, { permissions: askFirst });
      if (scenario === "running") seedCodexSession(home, "ses_parallel", { permissions: askFirst });
      write(path.join(base.HOME, "codex-script.json"), JSON.stringify({
        first: [
          ...(scenario === "running" ? [{ ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "make" }] }] : []),
          item("item/completed", { type: "agentMessage", id: "m1", text: "First finished." }),
        ],
        parallel: [item("item/completed", { type: "agentMessage", id: "mp", text: "Parallel finished." })],
        second: [item("item/completed", { type: "agentMessage", id: "m2", text: "Second finished." })],
      }));
      const { old, next, control } = twoReleases(binary, home, env, relay);
      const heard = () => fs.readFileSync(path.join(base.HOME, "codex-heard.jsonl"), "utf8").split("\n").slice(0, -1).map(JSON.parse);
      const askAt = async listener => (await request(listener, "GET", route + "/permission", undefined, headers)).json?.data?.[0];
      const finished = async (listener, count) => {
        const rows = await transcript(listener, route);
        return idles(rows).length === count && rows;
      };
      try {
        await control(["select", old]);
        keeper = boxCommand(binary, home, env, relay, ["keep"]);
        const first = await keptListener(home, keeper); residents.push(first.pid);
        assert.equal((await request(first, "POST", route + "/prompt", { id: "msg_first", text: "first" }, headers)).status, 200);
        const ask = scenario === "running" ? await until(() => askAt(first), "The first turn never asked.") : null;
        if (!ask) await until(() => finished(first, 1), "The first turn never finished.");
        const initial = await until(() => heldCodex(home), "No original holder.");
        const thread = heard().find(line => line.message?.method === "turn/start").message.params.threadId;
        if (scenario !== "matching") await letAgentsUpdate(first);
        await control(["select", next]);
        const second = await keptListener(home, keeper, first.pid); residents.push(second.pid);
        if (ask) {
          const again = await until(() => askAt(second), "The live turn was not adopted.");
          assert.equal(again.id, ask.id);
          assert.equal(heldCodex(home).child, initial.child, "The live turn must keep its server.");
          // A turn still asking on the old server mustn't let a new conversation
          // start without the current launch settings, including the step hook.
          const other = "kuvo/agents/api/session/ses_parallel";
          const sent = await request(second, "POST", other + "/prompt", { id: "msg_parallel", text: "parallel" }, headers);
          assert.equal(sent.status, 200, sent.text);
          await until(async () => texts(await transcript(second, other)).includes("Parallel finished."), "The parallel turn didn't finish.");
          const parallel = heard().filter(line => line.message?.method === "turn/start").at(-1);
          const launch = heard().find(line => line.pid === parallel.pid && line.argv);
          assert.notEqual(parallel.pid, heard().find(line => line.argv).pid);
          assert.ok(hasStepHook(launch));
          assert.ok(!launch.argv.includes("check_for_update_on_startup=false"));
          assert.equal((await askAt(second)).id, ask.id);
          assert.equal((await request(second, "POST", route + "/permission/" + again.id + "/reply", { decision: "once" }, headers)).status, 200);
          const rows = await until(() => finished(second, 1), "The live turn did not finish.");
          assert.deepEqual(idles(rows).map(row => row.outcome), ["succeeded"]);
          assert.ok(texts(rows).includes("First finished."));
        }
        if (scenario !== "matching") {
          const log = () => fs.readFileSync(path.join(home, "run", "serve.log"), "utf8");
          await until(() => log().includes("launch settings changed") && !heldCodex(home, initial.child),
            () => "The outdated holder was not released because its settings changed. " + log(), 15000);
        } else {
          assert.equal(heldCodex(home).child, initial.child);
          assert.equal(typeof initial.meta.launchSettingsFingerprint, "string");
        }
        assert.equal((await request(second, "POST", route + "/prompt", { id: "msg_second", text: "second" }, headers)).status, 200);
        const rows = await until(() => finished(second, 2), "The next turn did not finish.");
        assert.deepEqual(idles(rows).map(row => row.outcome), ["succeeded", "succeeded"]);
        assert.ok(texts(rows).includes("Second finished."));
        const turns = heard().filter(line => line.message?.method === "turn/start");
        if (ask) {
          assert.equal(turns.length, 3);
          assert.equal(turns[1].pid, turns[2].pid);
          turns.splice(1, 1);
        }
        assert.deepEqual(turns.map(line => line.message.params.threadId), [thread, thread]);
        assert.equal(turns[0].pid === turns[1].pid, scenario === "matching");
        assert.equal(heard().filter(line => line.message?.method === "initialize").length, scenario === "matching" ? 1 : 2);
      } finally { await control(["off"]); }
    } finally {
      await keeper?.stop(); await stopPids(residents); await stopFixtureHolders(home);
      await relay.close(); fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    }
  });

for (const idle of [false, "Stop", "Send Now", "natural exit"]) test(idle ? `the Rust keeper adopts idle Codex background terminals and sends the waiting line after ${idle}` : "the Rust keeper keeps a Codex turn across a release switch: the same app-server finishes it, and what it asked is asked once more and answered once",
  { timeout: 90000 }, async (t) => {
    const binary = boxBinary();
    const root = scratch();
    const home = path.join(root, "box");
    const relay = await localRelay();
    const session = "ses_codex_kept";
    const route = `kuvo/agents/api/session/${session}`;
    let keeper;
    const residents = [];
    try {
      privateHome(home);
      const base = isolatedEnv(root);
      const bin = hookCapableCodex(base.HOME);
      // (On Windows the box's own folder too: a cross build's libunwind.dll is beside it.)
      const system = process.platform === "win32" ? [path.join(base.SystemRoot, "System32"), path.dirname(binary.file)] : ["/usr/bin:/bin"];
      const env = { ...base, KUVO_TEST_PATH_ONLY: "1", KUVO_SANDBOX: "off", KUVO_CODEX_ROOT: base.HOME, PATH: [bin, ...system].join(path.delimiter) };
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      seedCodexSession(home, session, { permissions: askFirst });
      write(path.join(base.HOME, "codex-script.json"), JSON.stringify({ "wait for update": idle ? [
        item("item/started", { type: "commandExecution", id: "bt1", command: "npm run dev" }),
        ["item/commandExecution/outputDelta", { itemId: "bt1", delta: "Listening\n" }],
        { terminals: [{ processId: "p-bt1", itemId: "bt1", command: "npm run dev" }], endsWith: "server-ended" },
      ] : [
        ["item/completed", { item: { type: "agentMessage", id: "m1", text: "Before the switch." } }],
        item("item/started", { type: "commandExecution", id: "before", command: "printf before" }),
        item("item/completed", { type: "commandExecution", id: "before", command: "printf before", status: "completed", exitCode: 0, aggregatedOutput: "before" }),
        item("item/started", { type: "commandExecution", id: "c1", command: "make" }),
        { ask: ["item/commandExecution/requestApproval", { itemId: "c1", command: "make" }] },
        item("item/completed", { type: "commandExecution", id: "c1", command: "make", status: "completed", exitCode: 0, aggregatedOutput: "done" }),
        ["item/completed", { item: { type: "agentMessage", id: "m2", text: "After the switch." } }],
      ] }));
      const { old, next, control } = twoReleases(binary, home, env, relay);
      try {
        await control(["select", old]);
        keeper = boxCommand(binary, home, env, relay, ["keep"]);
        const first = await keptListener(home, keeper);
        residents.push(first.pid);
        const started = await request(first, "POST", route + "/prompt", { id: "msg_codex_kept", text: "wait for update" }, headers);
        assert.equal(started.status, 200, started.text);
        if (idle) {
          const bar = async record => (await request(record, "GET", `kuvo/work/background/${session}`, undefined, headers)).json;
          await until(async () => (await transcript(first, route)).at(-1)?.outcome === "succeeded", "the first turn should finish");
          const [command] = (await until(async () => { const value = await bar(first); return value?.commands?.length && value; }, "terminal should be listed")).commands;
          const initial = await until(() => { const record = heldCodex(home); return record && Object.keys(record.meta.turns ?? {}).length === 0 && record; }, "holder should have no active turn");
          await letAgentsUpdate(first);
          await control(["select", next]);
          const second = await keptListener(home, keeper, first.pid);
          residents.push(second.pid);
          const [restored] = (await until(async () => { const value = await bar(second); return value?.commands?.length && value; }, "idle terminal should be adopted", 10000)).commands;
          assert.deepEqual([restored.id, restored.started, restored.command], [command.id, command.started, command.command]);
          const output = await request(second, "GET", `kuvo/work/background/${session}/commands/${restored.id}/output`, undefined, headers);
          assert.equal(output.json.output, "Listening");
          const after = heldCodex(home);
          assert.deepEqual([after.pid, after.child, after.generation], [initial.pid, initial.child, initial.generation + 1]);
          // The old thread owns this terminal. A new turn must neither run with
          // yesterday's settings nor detach the terminal by taking the thread away.
          const sendMessage = (id, words) => idle === "Stop"
            ? request(second, "POST", route + "/prompt", { id, text: words }, headers)
            : request(second, "POST", `kuvo/sessions/${session}/send`, { id, words, delivery: "steer" }, headers);
          const sent = await sendMessage("msg_whileBusy", "continue");
          assert.equal(sent.status, 200, sent.text);
          const queue = `kuvo/sessions/${session}/queue`;
          const waiting = async () => (await request(second, "GET", queue + "?items=1&stops=1", undefined, headers)).json.items;
          await until(async () => {
            const [row] = await waiting() ?? [];
            return row?.actions.idle.line?.includes("npm run dev") && row;
          }, "The waiting message should name the command Codex left running.");
          const nextMessage = await sendMessage("msg_second", "then check");
          assert.equal(nextMessage.status, 200, nextMessage.text);
          const items = await until(async () => {
            const items = await waiting();
            return items?.length === 2 && items;
          }, "Both messages should be visible in the waiting line.");
          assert.deepEqual(items.map(row => row.id), ["msg_whileBusy", "msg_second"]);
          for (const item of items) {
            assert.equal(item.shownIn, "composer");
            for (const offer of Object.values(item.actions)) {
              assert.equal(offer.go.id, "now");
              assert.match(offer.go.title, /stop.*send now/i);
              assert.ok(offer.go.stop.endsWith(":" + command.id));
              assert.equal(offer.menu.find(action => action.id === "now").stop, offer.go.stop);
              assert.match(offer.menu.find(action => action.id === "now").title, /stop.*send now/i);
            }
          }
          assert.equal(idles(await transcript(second, route)).length, 1);
          assert.equal((await bar(second)).commands[0].id, command.id);
          assert.ok(heldCodex(home, initial.child));
          if (idle === "natural exit") write(path.join(base.HOME, "server-ended"), "");
          else if (idle === "Send Now") {
            const offered = items[0].actions.idle.go.stop;
            const send = await request(second, "POST", queue + "/msg_whileBusy/now?stop=" + encodeURIComponent(offered), undefined, headers);
            assert.equal(send.status, 200, send.text);
          } else {
            const stop = await request(second, "POST", `kuvo/shell/${encodeURIComponent(command.id)}/stop`, {}, headers);
            assert.equal(stop.status, 200, stop.text);
          }
          await until(async () => !(await bar(second)).commands?.length, "The adopted terminal should end.", 45000, 500);
          const rows = await until(async () => {
            const rows = await transcript(second, route);
            return idles(rows).length === 3 && rows;
          }, "Both messages should go without another request.", 15000);
          assert.deepEqual(idles(rows).map(row => row.outcome), ["succeeded", "succeeded", "succeeded"]);
          assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_codex_kept", "msg_whileBusy", "msg_second"]);
          await until(async () => (await waiting())?.length === 0, "The queue kept an already delivered message.");
          const heard = fs.readFileSync(path.join(base.HOME, "codex-heard.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
          const starts = heard.filter(line => line.message?.method === "turn/start");
          assert.equal(starts.length, 3);
          assert.notEqual(starts[0].pid, starts[1].pid);
          assert.equal(starts[1].pid, starts[2].pid);
          assert.equal(heard.filter(line => line.message?.method === "thread/backgroundTerminals/terminate").length, idle === "natural exit" ? 0 : 1);
          await until(() => !heldCodex(home, initial.child), "The outdated server stayed after the background command ended.", 15000);
          return;
        }
        const asked = await until(async () => {
          const answer = await request(first, "GET", route + "/permission", undefined, headers);
          return answer.json?.data?.[0];
        }, "Codex never asked.");
        const askedAt = async listener => {
          const response = await request(listener, "GET", "kuvo/sessions/list", undefined, headers);
          assert.equal(response.status, 200, response.text);
          // The cached list can describe the previous resident; wait for the current inventory.
          return !response.json.pending?.includes("bridge") && response.json.sessions[session]?.asked;
        };
        const beforeAskTime = await until(() => askedAt(first), "The list never saw what the agent asked.");
        const beforeRows = await until(async () => {
          const rows = await transcript(first, route);
          return texts(rows).includes("Before the switch.") && toolCalls(rows).some(tool => tool.state.status === "completed") && toolCalls(rows).some(tool => tool.state.status === "running") && rows;
        }, "The first words and completed tool must be saved before switching.");
        const beforeText = steps(beforeRows).flatMap(row => row.content).find(part => part.type === "text");
        const beforeTool = toolCalls(beforeRows).find(tool => tool.state.status === "completed");
        const waitingTool = toolCalls(beforeRows).find(tool => tool.state.status === "running");
        const initial = heldCodex(home);
        assert.ok(initial, "Codex's holder was never recorded.");
        assert.equal(Object.values(initial.meta.turns)[0]?.turn, "msg_codex_kept");
        await control(["select", next]);
        const second = await keptListener(home, keeper, first.pid);
        residents.push(second.pid);
        await until(() => !fs.existsSync(path.join(home, "run", "previous")) &&
          fs.readFileSync(path.join(home, "active-release"), "utf8").trim() === next,
          "The keeper must confirm this release with the older holder still running.");
        assert.equal(fs.existsSync(path.join(home, "run", "update-cannot")), false);
        const again = await until(async () => {
          const answer = await request(second, "GET", route + "/permission", undefined, headers);
          return answer.json?.data?.[0];
        }, () => "The ask didn't come again. " + keeper.log().slice(-4000));
        assert.equal(again.id, asked.id);
        const afterAskTime = await until(() => askedAt(second), "The replacement did not list the ask.");
        // Older releases did not expose/preserve the ask's own timestamp (the
        // list used a separately sampled time). On those releases prove the
        // same ask survives; on releases with the timestamp also prove its age.
        assert.equal(again.time?.created, afterAskTime);
        if (asked.time?.created !== undefined || !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN) {
          assert.equal(afterAskTime, beforeAskTime, "The session list keeps when the agent first asked, even through a resident switch.");
          assert.equal(asked.time?.created, beforeAskTime);
        }
        assertSameHolder(home, initial);
        const replied = await request(second, "POST", `${route}/permission/${again.id}/reply`, { decision: "once" }, headers);
        assert.ok(replied.status < 300, replied.text);
        let last;
        const rows = await until(async () => {
          last = await transcript(second, route);
          return last.at(-1)?.outcome === "succeeded" && last;
        }, () => ["The replacement resident never finished the held turn.", JSON.stringify(last?.slice(-3)), keeper.log().slice(-6000)].join("\n"), 30000);
        assert.deepEqual(texts(rows), ["Before the switch.", "After the switch."]);
        const replayedText = steps(rows).flatMap(row => row.content).find(part => part.type === "text");
        const replayedTool = toolCalls(rows).find(tool => tool.id === beforeTool.id);
        assert.deepEqual(replayedText.time, beforeText.time, "Replaying saved words must not make them look newly written.");
        assert.deepEqual(replayedTool?.time, beforeTool.time, "A completed tool keeps when it was called and ran.");
        const answeredTool = toolCalls(rows).find(tool => tool.id === waitingTool.id);
        assert.deepEqual({ created: answeredTool?.time.created, ran: answeredTool?.time.ran }, waitingTool.time,
          "An asking tool keeps when it was called and ran, even when answered after the switch.");
        assert.equal(answeredTool.state.status, "completed");
        assert.ok(answeredTool.time.completed >= waitingTool.time.ran);
        const heard = fs.readFileSync(path.join(base.HOME, "codex-heard.jsonl"), "utf8").split("\n").slice(0, -1).map((line) => JSON.parse(line));
        // One app-server all along, initialized once, and the ask answered once.
        assert.equal(heard.filter((line) => line.argv).length, 1);
        assert.equal(heard.filter((line) => line.message?.method === "initialize").length, 1);
        assert.equal(heard.filter((line) => line.message?.id === "ask-1" && line.message.method === undefined).length, 1);
        await assertHolderAfterTurn(home, initial, base.HOME);
      } finally {
        await control(["off"]);
      }
    } finally {
      await keeper?.stop();
      await stopPids(residents);
      await stopFixtureHolders(home);
      await relay.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    }
  });

test("a running Codex child and its parent keep the same native turns through a resident replacement", {timeout:120000},async t=>{
  const binary=boxBinary();
  const root=scratch(),home=path.join(root,"box"),relay=await localRelay();
  const parent="ses_childKept",native="native-kept-child",route="kuvo/agents/api/session/"+parent;
  let keeper;const residents=[];
  try{
    privateHome(home);const base=isolatedEnv(root),bin=hookCapableCodex(base.HOME);
    const system=process.platform==="win32"?[path.join(base.SystemRoot,"System32"),path.dirname(binary.file)]:["/usr/bin:/bin"];
    const env={...base,KUVO_TEST_PATH_ONLY:"1",KUVO_SANDBOX:"off",KUVO_CODEX_ROOT:base.HOME,PATH:[bin,...system].join(path.delimiter)};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');seedCodexSession(home,parent,{permissions:askFirst});
    const call={type:"collabAgentToolCall",id:"spawn-kept",tool:"spawnAgent",prompt:"Check the parser.",receiverThreadIds:[native],status:"inProgress"};
    write(path.join(base.HOME,"codex-script.json"),JSON.stringify({"Delegate over update":[
      ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:"child-kept-turn"}}],
      ["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-before",text:"Before update."}}],
      ["item/completed",{item:{...call,status:"completed"}}],
      {background:[["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-after",text:"After update."}}],["turn/completed",{threadId:native,turn:{id:"child-kept-turn",status:"completed"}}]],afterFile:"child-after-update"},
      {until:"parent-after-update"},["item/completed",{item:{type:"agentMessage",id:"parent-after",text:"Parent finished."}}]
    ]}));
    const {old,next,control}=twoReleases(binary,home,env,relay);
    try{
      await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);
      const first=await keptListener(home,keeper);residents.push(first.pid);
      const started=await request(first,"POST",route+"/prompt",{id:"msg_keptChild",text:"Delegate over update"},headers);
      assert.equal(started.status,200,started.text);
      const child=await until(async()=>toolCalls(await transcript(first,route)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>keeper.log(),30000);
      const childRoute="kuvo/agents/api/session/"+child;
      await until(async()=>texts(await transcript(first,childRoute)).includes("Before update."),()=>keeper.log(),30000);
      const initial=await until(()=>heldCodex(home),()=>keeper.log());
      await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
      let active, observed;
      await until(async()=>{
        active=await request(second,"GET","kuvo/agents/api/session/active",undefined,headers);
        observed=await transcript(second,childRoute);
        return active.json?.data?.[parent]&&active.json?.data?.[child];
      },()=>["The replacement did not adopt both native turns.",JSON.stringify(active?.json),JSON.stringify(observed),keeper.log()].join("\n"),30000);
      assert.equal((await transcript(second,childRoute)).filter(row=>row.type==="idle").length,0,"The old resident must not end the child during its handoff.");
      assertSameHolder(home, initial);
      write(path.join(base.HOME,"child-after-update"),"");
      const final=await until(async()=>{const rows=await transcript(second,childRoute);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.deepEqual(texts(final),["Before update.","After update."]);
      assert.equal(final.filter(row=>row.type==="user").length,1);
      assert.equal(final.filter(row=>row.type==="idle").length,1);
      write(path.join(base.HOME,"parent-after-update"),"");
      const parentRows=await until(async()=>{const rows=await transcript(second,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.deepEqual(texts(parentRows),["Parent finished."]);
      await assertHolderAfterTurn(home, initial, base.HOME);
      const heard=fs.readFileSync(path.join(base.HOME,"codex-heard.jsonl"),"utf8").trim().split("\n").map(JSON.parse);
      assert.equal(heard.filter(row=>row.message?.method==="turn/start").length,1);
    }finally{await control(["off"]);}
  }finally{
    await keeper?.stop();await stopPids(residents);await stopFixtureHolders(home);await relay.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:5});
  }
});

test("a Codex child outliving its parent keeps running through a resident replacement", {timeout:120000},async t=>{
  const binary=boxBinary();
  const root=scratch(),home=path.join(root,"box"),relay=await localRelay();
  const parent="ses_idleChildKept",native="native-idle-kept-child",route="kuvo/agents/api/session/"+parent;
  let keeper;const residents=[];
  try{
    privateHome(home);const base=isolatedEnv(root),bin=hookCapableCodex(base.HOME);
    const system=process.platform==="win32"?[path.join(base.SystemRoot,"System32"),path.dirname(binary.file)]:["/usr/bin:/bin"];
    const env={...base,KUVO_TEST_PATH_ONLY:"1",KUVO_SANDBOX:"off",KUVO_TEST_AGENT_IDLE_MS:"5000",KUVO_CODEX_ROOT:base.HOME,PATH:[bin,...system].join(path.delimiter)};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');seedCodexSession(home,parent,{permissions:askFirst});
    const call={type:"collabAgentToolCall",id:"spawn-kept",tool:"spawnAgent",prompt:"Check the parser.",receiverThreadIds:[native],status:"inProgress"};
    write(path.join(base.HOME,"codex-script.json"),JSON.stringify({"Delegate over update":[
      ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:"child-kept-turn"}}],
      ["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-before",text:"Before update."}}],
      ["item/completed",{item:{...call,status:"completed"}}],
      {background:[["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-after",text:"After update."}}],["turn/completed",{threadId:native,turn:{id:"child-kept-turn",status:"completed"}}]],afterFile:"child-after-update"},
      ["item/completed",{item:{type:"agentMessage",id:"parent-after",text:"Parent finished."}}]
    ]}));
    const {old,next,control,sameProgram}=twoReleases(binary,home,env,relay);
    try{
      await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);
      const first=await keptListener(home,keeper);residents.push(first.pid);
      const started=await request(first,"POST",route+"/prompt",{id:"msg_idleKeptChild",text:"Delegate over update"},headers);
      assert.equal(started.status,200,started.text);
      const child=await until(async()=>toolCalls(await transcript(first,route)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>keeper.log(),30000);
      const childRoute="kuvo/agents/api/session/"+child;
      await until(async()=>texts(await transcript(first,childRoute)).includes("Before update."),()=>keeper.log(),30000);
      const parentRows=await until(async()=>{const rows=await transcript(first,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      const initial=await until(()=>heldCodex(home),()=>keeper.log());
      await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
      let active, observed;
      await until(async()=>{
        active=await request(second,"GET","kuvo/agents/api/session/active",undefined,headers);
        observed=await transcript(second,childRoute);
        return !active.json?.data?.[parent]&&active.json?.data?.[child];
      },()=>["The replacement did not adopt the background child.",JSON.stringify(active?.json),JSON.stringify(observed),keeper.log()].join("\n"),30000);
      assert.equal((await transcript(second,childRoute)).filter(row=>row.type==="idle").length,0,"The old resident must not end the child during its handoff.");
      assertSameHolder(home, initial);
      // The successor's conversation deadline must not release a restored working child.
      await new Promise(resolve=>setTimeout(resolve,5500));
      assert.equal(heldCodex(home)?.pid,initial.pid,"The idle parent closed its working child.");
      write(path.join(base.HOME,"child-after-update"),"");
      const final=await until(async()=>{const rows=await transcript(second,childRoute);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.deepEqual(texts(final),["Before update.","After update."]);
      assert.equal(final.filter(row=>row.type==="user").length,1);
      assert.equal(final.filter(row=>row.type==="idle").length,1);
      assertPreservedParentTranscript(await transcript(second,route),parentRows,sameProgram);
      assert.deepEqual(texts(parentRows),["Parent finished."]);
      await assertHolderAfterTurn(home, initial, base.HOME);
      const heard=fs.readFileSync(path.join(base.HOME,"codex-heard.jsonl"),"utf8").trim().split("\n").map(JSON.parse);
      assert.equal(heard.filter(row=>row.message?.method==="turn/start").length,1);
    }finally{await control(["off"]);}
  }finally{
    await keeper?.stop();await stopPids(residents);await stopFixtureHolders(home);await relay.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:5});
  }
});
test("a Codex background child keeps its pending ask and remembered permission through a resident replacement", {timeout:120000},async t=>{
  const binary=boxBinary();
  const root=scratch(),home=path.join(root,"box"),relay=await localRelay();
  const parent="ses_idleChildAskKept",native="native-idle-kept-child",route="kuvo/agents/api/session/"+parent;
  let keeper;const residents=[];
  try{
    privateHome(home);const base=isolatedEnv(root),bin=hookCapableCodex(base.HOME);
    const system=process.platform==="win32"?[path.join(base.SystemRoot,"System32"),path.dirname(binary.file)]:["/usr/bin:/bin"];
    const env={...base,KUVO_TEST_PATH_ONLY:"1",KUVO_SANDBOX:"off",KUVO_CODEX_ROOT:base.HOME,PATH:[bin,...system].join(path.delimiter)};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');seedCodexSession(home,parent,{permissions:askFirst});
    const call={type:"collabAgentToolCall",id:"spawn-kept",tool:"spawnAgent",prompt:"Check the parser.",receiverThreadIds:[native],status:"inProgress"};
    write(path.join(base.HOME,"codex-script.json"),JSON.stringify({"Delegate over update":[
      ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:"child-kept-turn"}}],
      ["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-before",text:"Before update."}}],
      ["item/completed",{item:{...call,status:"completed"}}],
      ...[["remember","printf kept"],["open","echo other"],["again","printf kept"]].map(([key,command])=>({backgroundAsk:["item/commandExecution/requestApproval",{threadId:native,turnId:"child-kept-turn",itemId:key,command}],afterFile:"child-ask-"+key,then:[]})),
      {background:[["item/completed",{threadId:native,turnId:"child-kept-turn",item:{type:"agentMessage",id:"child-after",text:"After update."}}],["turn/completed",{threadId:native,turn:{id:"child-kept-turn",status:"completed"}}]],afterFile:"child-after-update"},
      ["item/completed",{item:{type:"agentMessage",id:"parent-after",text:"Parent finished."}}]
    ]}));
    const {old,next,control,sameProgram}=twoReleases(binary,home,env,relay);
    try{
      await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);
      const first=await keptListener(home,keeper);residents.push(first.pid);
      const started=await request(first,"POST",route+"/prompt",{id:"msg_idleKeptAsk",text:"Delegate over update"},headers);
      assert.equal(started.status,200,started.text);
      const child=await until(async()=>toolCalls(await transcript(first,route)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>keeper.log(),30000);
      const childRoute="kuvo/agents/api/session/"+child;
      await until(async()=>texts(await transcript(first,childRoute)).includes("Before update."),()=>keeper.log(),30000);
      const parentRows=await until(async()=>{const rows=await transcript(first,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      const heard=()=>fs.readFileSync(path.join(base.HOME,"codex-heard.jsonl"),"utf8").split("\n").slice(0, -1).map(JSON.parse);
      const answer=key=>{const id=heard().find(row=>row.asked?.params.itemId===key)?.asked.id;return id&&heard().find(row=>row.message?.id===id&&row.message.method===undefined)?.message;};
      const card=async (listener,command)=>(await sessionAsks(listener,parent)).find(each=>each.resources?.[0]===command);
      write(path.join(base.HOME,"child-ask-remember"),"");const remember=await until(()=>card(first,"printf kept"),()=>keeper.log(),15000);
      await answerSessionAsk(first,parent,remember.id,{answer:"always"});await until(()=>answer("remember"),()=>keeper.log());
      write(path.join(base.HOME,"child-ask-open"),"");const opened=await until(()=>card(first,"echo other"),()=>keeper.log(),15000);
      const initial=await until(()=>heldCodex(home),()=>keeper.log());
      await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
      let active, observed;
      await until(async()=>{
        active=await request(second,"GET","kuvo/agents/api/session/active",undefined,headers);
        observed=await transcript(second,childRoute);
        return !active.json?.data?.[parent]&&active.json?.data?.[child];
      },()=>["The replacement did not adopt the background child.",JSON.stringify(active?.json),JSON.stringify(observed),keeper.log()].join("\n"),30000);
      assert.equal((await transcript(second,childRoute)).filter(row=>row.type==="idle").length,0,"The old resident must not end the child during its handoff.");
      assertSameHolder(home, initial);
      const restored=await until(()=>card(second,"echo other"),()=>keeper.log(),15000);
      assert.equal(restored.id,opened.id);await answerSessionAsk(second,parent,restored.id,{answer:"once"});await until(()=>answer("open"),()=>keeper.log());
      write(path.join(base.HOME,"child-ask-again"),"");const again=await until(()=>answer("again"),()=>["The child forgot its prior Always.",JSON.stringify((heard()).slice(-6)),keeper.log()].join("\n"),15000);
      assert.equal(again.result?.decision,"accept");assert.deepEqual(await sessionAsks(second,parent),[]);
      write(path.join(base.HOME,"child-after-update"),"");
      const final=await until(async()=>{const rows=await transcript(second,childRoute);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.deepEqual(texts(final),["Before update.","After update."]);
      assert.equal(final.filter(row=>row.type==="user").length,1);
      assert.equal(final.filter(row=>row.type==="idle").length,1);
      assertPreservedParentTranscript(await transcript(second,route),parentRows,sameProgram);
      assert.deepEqual(texts(parentRows),["Parent finished."]);
      await assertHolderAfterTurn(home, initial, base.HOME);
      assert.equal(heard().filter(row=>row.message?.method==="turn/start").length,1);
    }finally{await control(["off"]);}
  }finally{
    await keeper?.stop();await stopPids(residents);await stopFixtureHolders(home);await relay.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:5});
  }
});

// Corrupt data must not be replaced with a new conversation and an empty queue.
test("a prompt cannot overwrite an unreadable coding-agent record", {
  timeout: 60000,
}, async () => {
  const id = "ses_unreadable_agent";
  const corrupt = '{"threads":{"codex-cli":{"state":{"codexThread":"thr_old"}}}';
  const file = codex => path.join(codex.home, "agents/sessions", id, "agent.json");
  await withCodex({}, async codex => {
    const answer = await request(codex.listener, "POST", codex.route(id) + "/prompt",
      { id: "msg_corrupt_record", text: "Do not lose the prior native ID." }, headers);
    assert.ok(answer.status >= 400, answer.text);
    assert.match(answer.text, /agent\.json/);
    assert.equal(fs.readFileSync(file(codex), "utf8"), corrupt);
    assert.equal(codex.sent("turn/start").length, 0);
  }, codex => {
    codex.seed(id);
    write(file(codex), corrupt);
  });
});

test("a restored unreadable queue still settles its uncertain handoff", {
  timeout: 60000,
}, async () => {
  const id = "ses_unreadable_receipt";
  const message = "msg_uncertain_receipt";
  const native = "thr_uncertain";
  const turn = "turn_uncertain";
  const file = codex => path.join(codex.home, "agents/sessions", id, "agent.json");
  await withCodex({}, async codex => {
    // A queue edit is answered only after the resident completes its startup read.
    const bad = await request(codex.listener, "DELETE", `kuvo/sessions/${id}/queue/${message}`, undefined, headers);
    assert.ok(bad.status >= 400, bad.text);
    write(file(codex), JSON.stringify({ threads: { [provider]: { state: { codexThread: native } } },
      inbox: [{ id: message, text: "Already taken.", delivery: "steer",
        steerReceipt: { provider, receipt: { thread: native, turn, message } } }] }));
    const rows = await until(async () => {
      const rows = await codex.rows(id);
      return rows.some(row => row.id === message) && savedLine(codex.home, id).length === 0 && rows;
    }, "the restored uncertain handoff was not settled", 8000);
    assert.equal(rows.filter(row => row.id === message).length, 1);
    assert.equal(rows.find(row => row.id === message).text, "Already taken.");
    assert.equal(codex.sent("turn/start").length, 0, "the message was sent again");
    assert.equal(codex.sent("turn/steer").length, 0);
  }, codex => {
    codex.seed(id, { state: { codexThread: native } });
    write(file(codex), JSON.stringify({ threads: { [provider]: { state: { codexThread: native } } }, inbox: [{}] }));
    write(path.join(codex.root, `codex-steered-${native}.json`), JSON.stringify({
      id: turn, status: "completed", items: [{ type: "userMessage", id: "native-message", clientId: message, content: [{ type: "text", text: "Already taken." }] }],
    }));
  });
});

for (const [field, record] of [
  ["threads", { threads: [] }],
  ["provider slot", { threads: { [provider]: "not a slot" } }],
  ["native state", { threads: { [provider]: { state: ["lost native ID"] } } }],
  ["inbox", { inbox: { lost: "waiting message" } }],
]) {
  test(`a prompt refuses parseable corruption in the saved agent's ${field}`, {
    timeout: 60000,
  }, async () => {
    const id = "ses_malformed_state";
    const corrupt = JSON.stringify(record);
    const file = codex => path.join(codex.home, "agents/sessions", id, "agent.json");
    await withCodex({}, async codex => {
      const answer = await request(codex.listener, "POST", codex.route(id) + "/prompt",
        { id: "msg_malformed_state", text: "Keep the existing record." }, headers);
      assert.ok(answer.status >= 400, answer.text);
      assert.match(answer.text, /agent\.json/);
      assert.equal(fs.readFileSync(file(codex), "utf8"), corrupt);
      assert.equal(codex.sent("turn/start").length, 0);
    }, codex => {
      codex.seed(id);
      write(file(codex), corrupt);
    });
  });
}

test("a prompt refuses an agent record whose symlink target cannot be read", {
  timeout: 60000,
  skip: process.platform === "win32" ? "Creating a Unix symlink requires no special permissions." : false,
}, async () => {
  const id = "ses_dangling_agent";
  const file = codex => path.join(codex.home, "agents/sessions", id, "agent.json");
  await withCodex({}, async codex => {
    const answer = await request(codex.listener, "POST", codex.route(id) + "/prompt",
      { id: "msg_dangling_agent", text: "Keep the unreadable file." }, headers);
    assert.ok(answer.status >= 400, answer.text);
    assert.match(answer.text, /agent\.json/);
    assert.equal(fs.readlinkSync(file(codex)), "missing-agent.json");
    assert.equal(codex.sent("turn/start").length, 0);
  }, codex => {
    codex.seed(id);
    fs.symlinkSync("missing-agent.json", file(codex));
  });
});

// Codex 0.172 uses absolute thread/revert; the older app-server uses thread/rollback.
// The maker's stand-in records its actual retained context at the next turn, not just calls.
for (const [mode, action] of [["paginated", "edit"], ["legacy", "undo"], ["unsupported", "edit"], ["legacy", "crash"], ["paginated", "mixed"]]) {
  test(`Codex ${mode}: ${action} keeps only the context before the cut`, { timeout: 120000 }, async () => {
    const codex = await scriptedCodex();
    const id = "ses_nativeRewind";
    try {
      const directory = path.join(codex.home, "projects", id);
      write(path.join(directory, "notes.txt"), "before\n");
      const { execFileSync } = await import("node:child_process");
      if (process.platform === "win32") codex.env.PATH += path.delimiter + path.dirname(execFileSync("where.exe", ["git"], { encoding: "utf8" }).trim().split(/\r?\n/)[0]);
      execFileSync("git", ["-C", directory, "init", "-q"], { env: codex.env });
      write(path.join(codex.root, "codex-rewind-mode"), mode);
      codex.seed(id, { directory });
      const mixed = action === "mixed";
      let agy;
      if (mixed) {
        const { agentsOn } = await import("./acp.mjs");
        agy = agentsOn(codex.home, codex.env);
        Object.assign(codex.env, { ...agy.env, PATH: codex.env.PATH });
        agy.script("Keep the other maker's words", [{update: {sessionUpdate: "agent_message_chunk", content: {type: "text", text: "Other maker's reply"}}}]);
      }
      await codex.start();
      let count = 0;
      for (const [num, [message, text]] of [["msg_nativeKept", "Remember exact details"], ["msg_nativeCut", "Remove this"], ["msg_nativeLater", "Remove later too"]].entries()) {
        codex.script(text, [["item/completed", {item: {
          type: "commandExecution", id: message + "_command", command: "cat notes.txt",
          cwd: directory, status: "completed", aggregatedOutput: "native-output-" + num, exitCode: 0,
        }}]]);
        await codex.prompt(id, text, { id: message });
        await codex.idles(id, ++count);
        if (mixed && num === 0) {
          const choose = async model => {
            const r = await request(codex.listener, "POST", codex.route(id) + "/model", {model}, headers);
            assert.equal(r.status, 200, r.text);
          };
          await choose({providerID: "antigravity", id: "acp-test"});
          await codex.prompt(id, "Keep the other maker's words", {id: "msg_nativeMixed"});
          await codex.idles(id, ++count);
          await choose({providerID: provider, id: "gpt-test"});
        }
      }
      const record = path.join(codex.home, "agents/sessions", id, "agent.json");
      await until(() => {
        return undoNoted(path.dirname(record), "msg_nativeLater");
      }, "Snapshot did not finish.");
      const old = codex.sent("turn/start")[0].params.threadId;
      const ask = (method, suffix, body) => request(codex.listener, method, codex.route(id) + suffix, body, headers, 45000);
      const replacement = {id: "msg_nativeReplacement", text: "Start here again"};
      if (action === "crash") codex.go("codex-rewind-hold-ack");
      if (action === "undo") {
        const staged = await ask("POST", "/revert/stage", { messageID: "msg_nativeCut" });
        assert.equal(staged.status, 200, staged.text);
        await codex.prompt(id, replacement.text, { id: replacement.id });
      } else {
        const edited = await ask("POST", "/edit-resend", { messageID: "msg_nativeCut", ...replacement });
        assert.equal(edited.status, 200, edited.text);
      }
      if (action === "crash") {
        // Lose the answer to a native rollback that already reached durable history.
        // After reboot the next message must neither repeat the cut nor replay stale turns.
        await until(() => codex.heard().some(line => line.rewound === old), () => codex.log(), 30000);
        await codex.crash();
        codex.go("codex-rewind-release-ack");
        await codex.start();
        await codex.prompt(id, "After restart", { id: "msg_nativeAfterRestart" });
        const continued = await until(() => codex.heard().find(line => line.incoming === "msg_nativeAfterRestart"), () => codex.log(), 30000);
        const first = codex.heard().find(line => [replacement.id, "msg_nativeAfterRestart"].includes(line.incoming));
        assert.equal(first.threadId, old);
        assert.deepEqual(first.context, ["msg_nativeKept"]);
        assert.deepEqual(first.outputs, ["native-output-0"]);
        assert.equal(continued.threadId, old);
        assert.equal(codex.sent("thread/rollback").length, 1, "A retry rolled the thread back a second time");
        return;
      }
      const incoming = await until(() => codex.heard().find(line => line.incoming === replacement.id), () => codex.log(), 30000);
      const next = codex.sent("turn/start").find(line => line.params.clientUserMessageId === replacement.id);
      if (mode === "unsupported") {
        assert.notEqual(incoming.threadId, old);
        assert.deepEqual(incoming.context, []);
        assert.deepEqual(incoming.outputs, []);
        assert.match(JSON.stringify(next.params.input), /Remember exact details/);
      } else {
        assert.equal(incoming.threadId, old);
        assert.deepEqual(incoming.context, ["msg_nativeKept"]);
        assert.deepEqual(incoming.outputs, ["native-output-0"]);
        assert.doesNotMatch(JSON.stringify(next.params.input), /Remember exact details/);
        if (mixed) {
          assert.match(JSON.stringify(next.params.input), /Keep the other maker's words/);
          assert.match(JSON.stringify(next.params.input), /Other maker's reply/);
        }
        const request = codex.sent(mode === "paginated" ? "thread/revert" : "thread/rollback");
        assert.equal(request.length, 1);
        assert.deepEqual(request[0].params, mode === "paginated"
          ? { threadId: old, beforeTurnId: codex.heard().find(line => line.incoming === "msg_nativeCut").turnId }
          : { threadId: old, numTurns: 2 });
        assert.deepEqual(codex.heard().find(line => line.rewound === old).context, ["msg_nativeKept"]);
      }
      assert.doesNotMatch(JSON.stringify(next.params.input), /Remove this|Remove later too/);
      const final = await codex.idles(id, mixed ? 3 : 2);
      assert.deepEqual(final.filter(row => row.type === "user").map(row => row.id), ["msg_nativeKept", ...(mixed ? ["msg_nativeMixed"] : []), replacement.id]);
    } finally { await codex.close(); }
  });
}

// A bot's folder and a chat's aren't Git repositories, so no files are kept there: Edit takes the
// conversation (and Codex's own thread) back to the message, and the files stay as they are.
for (const place of ["bot", "chat"]) {
  test(`Codex: Edit in a ${place}'s conversation goes back to the message, its files staying as they are`, { timeout: 120000 }, async () => {
    const codex = await scriptedCodex();
    const id = `ses_codex_${place}_edit`;
    try {
      const directory = place === "bot" ? path.join(codex.home, "bots", "bot_mira") : path.join(codex.home, "chats", id);
      write(path.join(directory, "notes.txt"), "before\n");
      if (place === "bot") write(path.join(directory, "session"), id);
      write(path.join(codex.root, "codex-rewind-mode"), "paginated");
      codex.seed(id, { directory, ...(place === "bot" && { metadata: { kuvo: { bot: "bot_mira" } } }) });
      await codex.start();
      let count = 0;
      for (const [num, [message, text]] of [["msg_kept", "Remember exact details"], ["msg_cut", "Remove this"], ["msg_later", "Remove later too"]].entries()) {
        codex.script(text, [["item/completed", {item: {
          type: "commandExecution", id: message + "_command", command: "cat notes.txt",
          cwd: directory, status: "completed", aggregatedOutput: "native-output-" + num, exitCode: 0,
        }}]]);
        await codex.prompt(id, text, { id: message });
        await codex.idles(id, ++count);
        // (What the agent did, as the turn went.)
        if (message === "msg_cut") write(path.join(directory, "notes.txt"), "after\n");
      }
      const users = rows => rows.filter(row => row.type === "user");
      assert.deepEqual(users(await codex.rows(id)).map(row => [row.id, row.canEdit]), [["msg_kept", true], ["msg_cut", true], ["msg_later", true]]);
      const old = codex.sent("turn/start")[0].params.threadId;
      const replacement = {id: "msg_replacement", text: "Start here again"};
      const edited = await request(codex.listener, "POST", codex.route(id) + "/edit-resend", { messageID: "msg_cut", ...replacement }, headers, 45000);
      assert.equal(edited.status, 200, edited.text);
      const incoming = await until(() => codex.heard().find(line => line.incoming === replacement.id), () => codex.log(), 30000);
      const next = codex.sent("turn/start").find(line => line.params.clientUserMessageId === replacement.id);
      assert.equal(incoming.threadId, old, "Codex's own thread was not taken back");
      assert.deepEqual(incoming.context, ["msg_kept"]);
      assert.deepEqual(incoming.outputs, ["native-output-0"]);
      assert.doesNotMatch(JSON.stringify(next.params.input), /Remove this|Remove later too/);
      const final = await codex.idles(id, 2);
      assert.deepEqual(users(final).map(row => row.id), ["msg_kept", replacement.id]);
      assert.equal(fs.readFileSync(path.join(directory, "notes.txt"), "utf8"), "after\n", "the files stay as they are");
      assert.equal(fs.existsSync(path.join(directory, ".git")), false);
    } finally { await codex.close(); }
  });
}

// The scripted app-server sees only Kuvo's enabled skills; the account's own
// configuration is retained, and a switch takes effect on the next turn.
test("Codex receives Kuvo skills, with a switch taking effect without a new app-server", {timeout:60000}, async () => {
  const id = "ses_codex_skills";
  await withCodex({}, async codex => {
    const turn = async (words, count) => {
      await codex.prompt(id, words);
      await codex.idles(id, count);
    };
    const roots = () => codex.sent("skills/extraRoots/set").at(-1)?.params.extraRoots;
    const enable = async (name, on) => {
      const result = await request(codex.listener, "POST", `kuvo/marketplace/skills/${name}/enabled`, {on}, headers);
      assert.equal(result.status, 200, result.text);
    };
    await turn("First skill turn.", 1);
    assert.equal(roots()?.length, 1, "No Kuvo extra root");
    assert.deepEqual(fs.readdirSync(roots()[0]).sort(), ["enabled-fixture"]);
    const first = codex.sent("thread/start").at(-1);
    assert.ok(first.params.config["skills.config"].some(rule => rule.path.endsWith(path.join("disabled-fixture", "SKILL.md")) && rule.enabled === false));
    assert.ok(first.params.config["skills.config"].some(rule => rule.path === "own-skill" && rule.enabled === true));
    const sharedRoot = roots()[0];
    const other = "ses_codex_skill_denied";
    await codex.prompt(other, "A scoped skill turn.");
    await codex.idles(other);
    assert.deepEqual(roots(), [sharedRoot], "A second conversation replaced the account's global skill root");
    const scoped = codex.sent("thread/start").at(-1).params.config["skills.config"];
    assert.ok(scoped.some(rule => rule.path === path.join(sharedRoot, "enabled-fixture", "SKILL.md") && !rule.enabled));
    await enable("enabled-fixture", false);
    await enable("disabled-fixture", true);
    await turn("Second skill turn.", 2);
    assert.deepEqual(fs.readdirSync(roots()[0]).sort(), ["disabled-fixture"]);
    assert.equal(codex.heard().filter(line => line.argv).length, 1);
    const resumed = codex.sent("thread/resume").at(-1);
    assert.ok(resumed.params.config["skills.config"].some(rule => rule.path.endsWith(path.join("enabled-fixture", "SKILL.md")) && rule.enabled === false));
    await enable("disabled-fixture", false);
    await turn("Third skill turn.", 3);
    assert.deepEqual(roots(), []);
  }, codex => {
    for (const name of ["enabled-fixture", "disabled-fixture"])
      write(path.join(codex.home, "config/opencode/skills", name, "SKILL.md"), `---\nname: ${name}\ndescription: A test skill.\n---\nSkill instructions.\n`);
    write(path.join(codex.home, "box/opencode.json"), JSON.stringify({permissions:[{action:"skill", resource:"disabled-fixture", effect:"deny"}]}));
    write(path.join(codex.root, "codex-skill-settings.json"), JSON.stringify([{path:"own-skill", enabled:true}]));
    codex.seed(id, {directory:codex.root});
    codex.seed("ses_codex_skill_denied", {directory:codex.root, permissions:[{action:"skill", resource:"enabled-fixture", effect:"deny"}]});
    for (const words of ["First skill turn.", "Second skill turn.", "Third skill turn.", "A scoped skill turn."])
      codex.script(words, [["item/completed", {item:{type:"agentMessage", id:words, text:"Done."}}]]);
  });
});

/** `kept`: Codex keeps its threads' history on disk, as a next process reads it. */
async function childQuestion(check, asynchronous = false, kept = false, env = {}, direct = false) {
  const codex = await scriptedCodex();
  Object.assign(codex.env, env);
  if (kept) write(path.join(codex.root, "codex-rewind-mode"), "unsupported");
  const parent = "ses_childAsk", native = "native-child-ask", childTurn = "child-ask-turn";
  const call = {
    type: "collabAgentToolCall", id: "spawn-ask", tool: "spawnAgent", prompt: "Check the notes",
    receiverThreadIds: [native], status: "inProgress"
  };
  const lane = { threadId: native, turnId: childTurn };
  const command = { type: "commandExecution", id: "child-cmd", command: "printf notes" };
  try {
    codex.seed(parent, { permissions: askFirst });
    const finished = [
      ["item/completed", { ...lane, item: { ...command, status: "completed", exitCode: 0, aggregatedOutput: "notes" } }],
      ["turn/completed", { threadId: native, turn: { id: childTurn, status: "completed" } }]
    ];
    const question = asynchronous ? {
      background: [
        ["item/completed", { ...lane, item: {
          type: "agentMessage", id: "question-child", delivery: "async",
          questions: [{ title: "Child database?", options: ["SQLite", "Postgres"] }]
        } }],
        ...finished
      ]
    } : {
      backgroundAsk: ["item/tool/requestUserInput", {
        ...lane, itemId: command.id, questions: [{ id: "db", header: "Database", question: "Child database?" }]
      }],
      then: finished
    };
    codex.script("Delegate with approval", [
      ["item/started", { item: call }],
      { spawn: native, direct },
      ["turn/started", { threadId: native, turn: { id: childTurn } }],
      ["item/started", { ...lane, item: command }],
      { ...question, afterFile: "ask-child" },
      ["item/completed", { item: { ...call, status: "completed" } }],
      ["item/completed", { item: { type: "agentMessage", id: "parent-finished", text: "Reader started." } }]
    ]);
    await codex.start();
    await codex.prompt(parent, "Delegate with approval");
    const parentRows = await codex.idles(parent);
    const child = toolCalls(parentRows).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
    assert.ok(child);
    codex.go("ask-child");
    await codex.idles(child);
    const forms = await codex.forms(parent);
    assert.equal(forms.length, 1);
    const starts = () => codex.sent("turn/start").filter(
      line => line.params.clientUserMessageId?.startsWith("msg_ask_")
    );
    await check({ codex, parent, child, native, form: forms[0], starts });
  } finally {
    await codex.close();
  }
}

for (const asynchronous of [false, true]) {
  test(`a posted child question starts the next turn on the asking thread (async=${asynchronous})`,
    { timeout: 90000 }, () => childQuestion(async ({ codex, parent, native, form, starts }) => {
      const answer = asynchronous ? { q0: "SQLite" } : { db: "SQLite" };
      const reads = () => codex.sent("thread/read").filter(line => line.params.threadId === native).length;
      const read = reads();
      assert.equal((await codex.replyForm(parent, form.id, answer)).status, 200);
      const sent = await until(() => starts()[0], "The answer never started a turn.");
      assert.equal(sent.params.threadId, native);
      // A first answer goes straight: nothing to look up.
      assert.equal(reads(), read);
    }, asynchronous));
}

test("a direct message reminds just the child of its posted question", { timeout: 90000 }, () =>
  childQuestion(async ({ codex, child, native }) => {
    const text = "I picked the database already.";
    codex.script(text, [["item/completed", { item: { type: "agentMessage", id: "noted", text: "OK." } }]]);
    await codex.prompt(child, text, { id: "msg_childChoice" });
    const turn = await until(() => codex.sent("turn/start").find(line =>
      line.params.threadId === native && line.params.input[0].text.includes(text)), "No child prompt.");
    assert.match(turn.params.input[0].text, /Still open: question.*my_asks/);
    await codex.idles(child, 2);
    assert.equal((await codex.rows(child)).find(row => row.id === "msg_childChoice").text, text);
  }, true, false, {}, true));

test("a refused child answer stays retryable across restart", { timeout: 90000 }, () =>
  childQuestion(async ({ codex, parent, child, native, form, starts }) => {
    // The existing child thread uses its own model, so turn/start omits model.
    const gate = path.join(codex.root, "codex-turn-refusals.json");
    write(gate, JSON.stringify({ undefined: "temporary failure" }));
    const reply = () => codex.replyForm(parent, form.id, { db: "SQLite" });
    const failed = await reply();
    await until(() => starts().length === 2, "Expected start and retry after thread/resume.");
    assert.ok(failed.status >= 400);
    assert.deepEqual((await codex.forms(parent)).map(card => card.id), [form.id]);
    await codex.stop();
    write(gate, "{}");
    await codex.start();
    assert.deepEqual((await codex.forms(parent)).map(card => card.id), [form.id]);
    assert.equal((await reply()).status, 200);
    await codex.idles(child, 2);
    assert.deepEqual(starts().map(line => line.params.threadId), [native, native, native]);
    assert.equal(new Set(starts().map(line => line.params.clientUserMessageId)).size, 1);
    assert.deepEqual(await codex.forms(parent), []);
  }));

// An answer sent while Codex was slow to take it, or as the box stopped, is looked up before it's
// sent again: the child hears it once, and its transcript says what it heard.
for (const [how, replaced] of [["Codex takes too long", false], ["the box stops", false], ["the box stops and its holder goes", true]]) {
  test(`a child answer in doubt is sent once and kept as it was heard: ${how}`, { timeout: 120000 }, () =>
    childQuestion(async ({ codex, parent, child, native, form, starts }) => {
      codex.script("SQLite", [{ ackAfterFile: "ack-child" }, ["item/completed", { item: { type: "agentMessage", id: "done", text: "Done" } }]]);
      const first = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
      const sent = await until(() => starts()[0], "The answer never reached the child.");
      assert.equal(sent.params.threadId, native);
      const message = sent.params.clientUserMessageId;
      if (how === "Codex takes too long") {
        assert.ok((await first).status >= 400, "Codex hadn't said it took it");
        // While neither Codex's history nor its holder can tell, another answer waits.
        const withheld = path.join(codex.root, "codex-withhold-history");
        write(withheld, "");
        const waits = await codex.replyForm(parent, form.id, { db: "Postgres" });
        assert.equal(waits.status, 503, waits.text);
        assert.match(waits.text, /couldn't tell yet/);
        fs.rmSync(withheld);
      } else {
        const cut = first.catch(() => null);
        await codex.crash();
        await cut;
      }
      codex.go("ack-child");
      // Codex took it: its holder notes so.
      const hold = path.join(codex.home, "run/agents/hold");
      await until(() => fs.readdirSync(hold).filter(name => name.endsWith(".json")).some(name => {
        try { return JSON.parse(fs.readFileSync(path.join(hold, name), "utf8")).meta?.askAnswerReceipts?.[message] === "accepted"; } catch { return false; }
      }), "Codex never took the answer.");
      if (replaced) await stopFixtureHolders(codex.home);
      if (how !== "Codex takes too long") await codex.start();
      assert.deepEqual((await codex.forms(parent)).map(card => card.id), [form.id]);
      // Another answer, given while the first is in doubt, doesn't replace it.
      const again = await codex.replyForm(parent, form.id, { db: "Postgres" });
      assert.equal(again.status, 404, again.text);
      assert.match(again.text, /answered already/);
      assert.deepEqual(await codex.forms(parent), []);
      const rows = (await codex.rows(child)).filter(row => row.id === message);
      assert.deepEqual(rows.map(row => row.text), ["Child database?\nSQLite"]);
      assert.equal(starts().filter(line => line.params.clientUserMessageId === message).length, 1);
    }, false, true));
}

// With the box stopped mid-answer and Codex's thread unreadable, a different answer waits, and the
// same one goes again as it went: its holder sends it once.
test("a child answer in doubt can be given again in the same words, and only those", { timeout: 120000 }, () =>
  childQuestion(async ({ codex, parent, child, native, form, starts }) => {
    codex.script("SQLite", [{ ackAfterFile: "ack-child" }, ["item/completed", { item: { type: "agentMessage", id: "done", text: "Done" } }]]);
    const first = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
    const message = (await until(() => starts()[0], "The answer never reached the child.")).params.clientUserMessageId;
    const cut = first.catch(() => null);
    await codex.crash();
    await cut;
    await codex.start();
    write(path.join(codex.root, "codex-withhold-history"), "");
    const other = await codex.replyForm(parent, form.id, { db: "Postgres" });
    assert.equal(other.status, 503, other.text);
    assert.match(other.text, /couldn't tell yet/);
    const again = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
    codex.go("ack-child");
    assert.equal((await again).status, 200);
    assert.deepEqual(await codex.forms(parent), []);
    const rows = (await codex.rows(child)).filter(row => row.id === message);
    assert.deepEqual(rows.map(row => row.text), ["Child database?\nSQLite"]);
    assert.deepEqual(starts().map(line => line.params.clientUserMessageId), [message]);
  }, false, true));

test("a child answer in doubt is refused while its holder is new and Codex's thread can't be read", { timeout: 120000 }, () =>
  childQuestion(async ({ codex, parent, form, starts }) => {
    codex.script("SQLite", [{ ackAfterFile: "ack-child" }, ["item/completed", { item: { type: "agentMessage", id: "done", text: "Done" } }]]);
    const first = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
    const message = (await until(() => starts()[0], "The answer never reached the child.")).params.clientUserMessageId;
    const cut = first.catch(() => null);
    await codex.crash();
    await cut;
    codex.go("ack-child");
    const hold = path.join(codex.home, "run/agents/hold");
    await until(() => fs.readdirSync(hold).filter(name => name.endsWith(".json")).some(name => {
      try { return JSON.parse(fs.readFileSync(path.join(hold, name), "utf8")).meta?.askAnswerReceipts?.[message] === "accepted"; } catch { return false; }
    }), "Codex never took the answer.");
    await stopFixtureHolders(codex.home);
    write(path.join(codex.root, "codex-withhold-history"), "");
    await codex.start();
    const other = await codex.replyForm(parent, form.id, { db: "Postgres" });
    assert.equal(other.status, 503, other.text);
    assert.match(other.text, /couldn't tell yet/);
    assert.deepEqual((await codex.forms(parent)).map(card => card.id), [form.id]);
    assert.deepEqual(starts().map(line => line.params.clientUserMessageId), [message]);
  }, false, true));

test("a child answer Codex fails to start with is sent again, not refused for good", { timeout: 120000 }, () =>
  childQuestion(async ({ codex, parent, child, form, starts }) => {
    write(path.join(codex.root, "codex-fails-next-start"), "");
    const failed = await codex.replyForm(parent, form.id, { db: "SQLite" });
    assert.equal(failed.status, 503, failed.text);
    const message = starts()[0].params.clientUserMessageId;
    assert.deepEqual((await codex.forms(parent)).map(card => card.id), [form.id]);
    const again = await codex.replyForm(parent, form.id, { db: "Postgres" });
    assert.equal(again.status, 200, again.text);
    assert.deepEqual(await codex.forms(parent), []);
    // (Its holder keeps Codex's failure for the first ID: the answer goes with the next.)
    assert.deepEqual(starts().map(line => line.params.clientUserMessageId), [message, message + "-1"]);
    await until(async () => (await codex.rows(child)).some(row => row.id === message), "The answer never reached the transcript.");
    const rows = (await codex.rows(child)).filter(row => row.id === message);
    assert.deepEqual(rows.map(row => row.text), ["Child database?\nPostgres"]);
  }, false, true));

// However long its holder keeps the first send's outcome (Codex's failure, or no reply at all),
// the same answer goes again under an ID of its own once it's been in doubt long enough.
const doubtFor = { KUVO_TEST_ANSWER_DOUBT_MS: "1500" };

test("a child answer Codex failed and can't be read back goes again in the same words, in time", { timeout: 120000 }, () =>
  childQuestion(async ({ codex, parent, child, form, starts }) => {
    write(path.join(codex.root, "codex-fails-next-start"), "");
    const failed = await codex.replyForm(parent, form.id, { db: "SQLite" });
    assert.equal(failed.status, 503, failed.text);
    const message = starts()[0].params.clientUserMessageId;
    write(path.join(codex.root, "codex-withhold-history"), "");
    // (Its holder tells it Codex's failure again.)
    const soon = await codex.replyForm(parent, form.id, { db: "SQLite" });
    assert.equal(soon.status, 503, soon.text);
    // Retry only after the 1500 ms doubt period. An earlier probe is itself another answer.
    await new Promise((resolve) => setTimeout(resolve, 1600));
    const later = await codex.replyForm(parent, form.id, { db: "SQLite" });
    assert.equal(later.status, 200, later.text);
    assert.deepEqual(starts().map(line => line.params.clientUserMessageId), [message, message + "-1"]);
    const rows = (await codex.rows(child)).filter(row => row.id === message);
    assert.deepEqual(rows.map(row => row.text), ["Child database?\nSQLite"]);
  }, false, true, doubtFor));

test("a child answer Codex never replied to goes again in the same words, in time", { timeout: 120000 }, () =>
  childQuestion(async ({ codex, parent, child, form, starts }) => {
    codex.script("SQLite", [{ ackAfterFile: "ack-child" }, ["item/completed", { item: { type: "agentMessage", id: "done", text: "Done" } }]]);
    const first = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
    const message = (await until(() => starts()[0], "The answer never reached the child.")).params.clientUserMessageId;
    const cut = first.catch(() => null);
    await codex.crash();
    await cut;
    await codex.start();
    write(path.join(codex.root, "codex-withhold-history"), "");
    // The unanswered send must age past the same 1500 ms period across the restart.
    await new Promise((resolve) => setTimeout(resolve, 1600));
    const later = codex.replyForm(parent, form.id, { db: "SQLite" }, 60000);
    await until(() => starts().length === 2, "The answer never went again.");
    codex.go("ack-child");
    assert.equal((await later).status, 200);
    assert.deepEqual(starts().map(line => line.params.clientUserMessageId), [message, message + "-1"]);
    const rows = (await codex.rows(child)).filter(row => row.id === message);
    assert.deepEqual(rows.map(row => row.text), ["Child database?\nSQLite"]);
  }, false, true, doubtFor));

test("dismissing an idle child's question leaves it idle", { timeout: 90000 }, () =>
  childQuestion(async ({ codex, parent, form, starts }) => {
    assert.equal((await codex.dismissForm(parent, form.id)).status, 200);
    assert.deepEqual(await codex.forms(parent), []);
    await codex.stop();
    assert.deepEqual(starts(), []);
  }));

// Exercise an update while the thread is running and while it is still
// loaded between turns, as well as ordinary restarts of this build.
const toolRestarts = ["this build"];
if (process.env.KUVO_LEAD_BIN) toolRestarts.push("the previous build", "the previous build between turns");
for (const from of toolRestarts) {
  test("Codex keeps calling the Work Queue during a turn across a restart from " + from, { timeout: 120000 }, async t => {
    const codex = await scriptedCodex();
    t.after(() => codex.close());
    const id = "ses_ongoingTools";
    codex.go("keep-tools");
    codex.seed(id, { permissions: [], metadata: { kuvo: { applied: "fullAccess" } } });
    const step = { type: "mcpToolCall", id: "call_queue", server: "kuvo", tool: "queue_list", arguments: {}, status: "inProgress" };
    const started = item("item/started", step);
    const done = item("item/completed", { ...step, status: "completed", result: { content: [] } });
    codex.script("First", [started, { queue: "before" }, { until: "resume-first" }, { queue: "first" }, done]);
    codex.script("Second", [started, { checkpoint: "running" }, { until: "resume-second" },
      { queue: "after", checkRelease: true }, done]);

    async function start(binary) {
      await codex.start(binary);
      await queueReady((method, route) => request(codex.listener, method, route, undefined, headers));
    }
    async function call(label) {
      const answer = await until(() => codex.heard().find(line => line.queue === label),
        () => "No tool answer at " + label, 30000);
      assert.equal(answer.ok, label !== "closed", label + ": " + answer.status);
      return answer;
    }
    const initial = from === "this build" ? codex.binary : boxBinary(process.env.KUVO_LEAD_BIN);
    await start(initial);
    await codex.prompt(id, "First");
    const before = await call("before");
    await codex.crash();
    await start(from === "the previous build between turns" ? initial : codex.binary);
    codex.go("resume-first");
    const first = await call("first");
    assert.equal(first.pid, before.pid);
    assert.equal(first.tools, before.tools);
    await codex.idles(id);

    await until(() => {
      const holder = heldCodex(codex.home);
      return holder && !Object.keys(holder.meta.turns ?? {}).length;
    }, "The holder did not finish the first turn");
    // An idle thread can still be loaded in the same shared app-server. Its
    // previous key is retired. A new turn must get the new configuration.
    await codex.crash();
    await start();
    await codex.prompt(id, "Second");
    const running = await until(() => codex.heard().find(line => line.checkpoint === "running"), "No second turn");
    assert.equal(running.pid, first.pid);
    await codex.crash();
    await start();
    codex.go("resume-second");
    const after = await call("after");
    assert.equal(after.pid, running.pid);
    assert.equal(after.tools, running.tools);
    assert.equal(codex.sent("turn/start").length, 2);
    await codex.idles(id, 2);

    const removed = await request(codex.listener, "DELETE", `kuvo/sessions/${id}`, {}, headers);
    assert.equal(removed.status, 200);
    codex.go("deleted");
    assert.equal((await call("closed")).status, "HTTP 401");
  });
}

test("Codex loses its tools when a restart finds the conversation gone", { timeout: 60000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  const id = "ses_toolsGone";
  codex.go("keep-tools");
  codex.seed(id, { permissions: [], metadata: { kuvo: { applied: "fullAccess" } } });
  codex.script("Wait here", [
    item("item/started", { type: "mcpToolCall", id: "queue", server: "kuvo", tool: "queue_list",
      arguments: {}, status: "inProgress" }), { queue: "open", checkRelease: true }, "stop",
  ]);
  await codex.start();
  await queueReady((method, route) => request(codex.listener, method, route, undefined, headers));
  await codex.prompt(id, "Wait here");
  const reply = await until(() => codex.heard().find(line => line.queue === "open"), "No initial call");
  assert.equal(reply.ok, true);
  await codex.crash();
  fs.renameSync(path.join(codex.home, "agents/sessions", id), path.join(codex.root, "gone"));
  await codex.start();
  await until(() => codex.sent("turn/interrupt").length, "The abandoned turn was never stopped");
  codex.go("deleted");
  const last = await until(() => codex.heard().find(line => line.queue === "closed"), "No final call");
  assert.equal(last.tools, reply.tools);
  assert.equal(last.status, "HTTP 401");
});
