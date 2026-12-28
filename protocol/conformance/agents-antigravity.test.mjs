// Antigravity through each resident, on a scripted `agy acp` (acp.test.ts, antigravity-agy.test.ts):
// its account and models from its home, signing in with Google's code, its modes, its reads
// through Kuvo, its plan's limit, an account on Google's earlier agent at the update, Kuvo's tools from two conversations
// at once, and a command it leaves running. Its record (`brain/…/transcript.jsonl`) is written
// here as `agy` 1.5.20 writes it.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { boxBinary, boxCommand, isolatedEnv, localRelay, privateHome, request, scratch, toldHeader, until, write, yourInstructions } from "./adapter.mjs";
import { answerSessionAsk, askFirst, assertCommandCard, assertMatch, headers, idles, sessionAsks, texts, toolCalls, keptListener, stopFixtureHolders, stopPids, transcript, twoReleases } from "./claude.mjs";
import { providers, scriptedAcp, standInAcp, seedAgyAuth, seedAcpSession } from "./acp.mjs";
import { saveSettings } from "./settings-store.mjs";

const provider = providers.agy;
const oauth = `kuvo/agents/api/integration/${provider}/connect/oauth`;
const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });

const offered = async (listener) => {
  const answer = await request(listener, "GET", "kuvo/models/offered", undefined, headers, 45000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.models.filter((model) => model.providerID === provider);
};
const account = async (listener) => {
  const answer = await request(listener, "GET", "kuvo/agents/api/integration", undefined, headers);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.data.find((row) => row.id === provider);
};

/** A resident of its own for one case. */
async function withAgy(options, check, prepare = () => {}) {
  const acp = await scriptedAcp({ ...options });
  try {
    prepare(acp);
    await acp.start();
    await check(acp);
  } catch (error) {
    throw new Error([error.message, acp.log()].join("\n"), { cause: error });
  } finally {
    await acp.close();
  }
}

describe("Antigravity's account", () => {
  test("its account and models come from its home, without starting agy", { timeout: 60000 }, async () => {
    await withAgy({}, async (acp) => {
      const row = await account(acp.listener);
      assert.ok(row, "No Antigravity row.");
      const models = await offered(acp.listener);
      assert.deepEqual(models.map((model) => model.id).sort(), ["acp-claude", "acp-test"]);
      assert.ok(models.some((model) => model.name === "Claude Fixture (Antigravity)"), JSON.stringify(models.map((model) => model.name)));
      assert.equal(acp.started("agy").length, 0, "Listing started agy");
    });
  });

  test("signing in: Google's page, its code pasted back; then agy is asked to use it and list its models", { timeout: 90000 }, async () => {
    await withAgy({ agy: false }, async (acp) => {
      const started = await request(acp.listener, "POST", oauth, { methodID: "oauth-personal" }, headers, 20000);
      assert.equal(started.status, 200, started.text);
      const { attemptID, url } = started.json.data;
      assert.equal(url, "https://accounts.example.test/o/oauth2?client=agy");
      const pasted = await request(acp.listener, "POST", `${oauth}/${attemptID}/complete`, { code: "good-code" }, headers, 20000);
      assert.ok(pasted.status < 300, pasted.text);
      await until(async () => {
        const checked = await request(acp.listener, "GET", `${oauth}/${attemptID}`, undefined, headers);
        return checked.json?.data?.status === "complete";
      }, "The sign-in never finished.");
      assert.ok(acp.sent("authenticate").length >= 1, "agy wasn't asked to use its sign-in.");
      assert.ok((await offered(acp.listener)).some((model) => model.id === "acp-test"));
    });
  });

  test("signing in where agy isn't installed says so, with what to do", { timeout: 60000 }, async () => {
    await withAgy({ names: [], agy: false }, async (acp) => {
      const started = await request(acp.listener, "POST", oauth, { methodID: "oauth-personal" }, headers, 20000);
      assert.ok(started.status >= 400, started.text);
      assert.match(started.json?.message ?? started.text, /install/i);
      // The same from the sign-in the app starts: its reason, not "couldn't be started".
      const app = await request(acp.listener, "POST", `kuvo/sign-in/start?integration=${encodeURIComponent(provider)}&agents=1`, { methodID: "oauth-personal" }, headers, 20000);
      assert.ok(app.status >= 400, app.text);
      assert.equal(app.json?.message, started.json?.message, app.text);
    });
  });

});

describe("Antigravity's earlier agent, at the update", () => {
  const id = "ses_agy_earlier";
  const earlierQuestion = "Which branch did we settle on before the update?";
  /** What a box that ran Google's earlier agent kept: its install, an account signed in on it, a conversation on it. */
  const earlier = (acp) => {
    const root = path.join(acp.home, "agents", "antigravity");
    for (const name of [".complete", "agy_acp_server.par", "localharness_external"]) write(path.join(root, "1.3.0", name), "");
    write(path.join(root, "profile", "antigravity-acp", "acp_token.json"), JSON.stringify({ token: { refresh_token: "earlier-refresh" } }));
    // (Its models, kept under its refresh token's fingerprint.)
    const credential = createHash("sha256").update("earlier-refresh").digest("hex").slice(0, 16);
    write(path.join(root, "profile", "kuvo-models.json"), JSON.stringify({ credential, current: "acp-test", models: [{ value: "acp-test", name: "ACP Test" }] }));
    acp.seed(id, provider, { directory: acp.home, messages: [
      { type: "user", text: earlierQuestion },
      { type: "assistant", content: [{ type: "text", id: "prt_earlier", text: "The release branch." }] },
      { type: "idle", outcome: "succeeded" },
    ] });
    const ids = JSON.parse(fs.readFileSync(path.join(acp.home, "agents/sessions", id, "messages.json"), "utf8")).map((row) => row.id);
    write(path.join(acp.home, "agents/sessions", id, "agent.json"), JSON.stringify({ threads: { [provider]: { state: { acpSession: "earlier-native" }, seen: ids.at(-1) } } }));
    write(path.join(acp.root, "own-sessions-only"), "");
  };

  test("an account on it is signed out, its install goes, and its conversation goes on with agy once agy is installed and signed in", { timeout: 120000 }, async () => {
    await withAgy({ names: [], agy: false, env: () => ({ KUVO_TEST_ANTIGRAVITY_LIMITS: "1" }) }, async (acp) => {
      const root = path.join(acp.home, "agents", "antigravity");
      const profile = path.join(root, "profile");
      // Kuvo's copy of its sign-in and what was kept under it are gone; its install too (as the
      // resident takes up its agents, which may be just after it answers).
      // Retirement removes the old install last, after clearing the account.
      await until(() => !fs.existsSync(path.join(root, "1.3.0")), "Its install is still there.");
      assert.equal(fs.existsSync(path.join(profile, "antigravity-acp", "acp_token.json")), false, "Its token file is still there.");
      assert.equal(fs.existsSync(path.join(profile, "kuvo-models.json")), false, "The models kept under its sign-in are still there.");
      assert.ok(fs.existsSync(profile), "The account's home went.");
      // Signed out, with what to do: install agy here.
      const row = await account(acp.listener);
      assert.deepEqual(row.connections ?? [], [], JSON.stringify(row));
      assert.match(row.metadata.message, /install/i);
      // Usage has nothing of it to show: no reading, no 0.
      assert.equal((await request(acp.listener, "POST", "kuvo/agents/api/kuvo/limits/refresh", {}, headers)).status, 200);
      const limits = await until(async () => {
        const view = await request(acp.listener, "GET", "kuvo/agents/api/kuvo/limits", undefined, headers);
        return !view.json.data.refreshPending && view.json.data;
      }, "Usage never settled.");
      assert.ok(!limits.accounts.some((each) => each.provider === provider), JSON.stringify(limits.accounts));
      assert.ok(!limits.rows.some((each) => each.provider === provider), JSON.stringify(limits.rows));
      // With no program there's no turn, just the original message waiting for installation.
      const queue = async () => {
        const line = await request(acp.listener, "GET", `kuvo/sessions/${id}/queue?items=1`, undefined, headers);
        assert.equal(line.status, 200, line.text);
        return line.json;
      };
      const waiting = "Still there?";
      acp.script(waiting, [words("Yes, still here.")]);
      await acp.prompt(id, waiting);
      const held = await until(async () => {
        const line = await queue();
        return line.needs && line.items != null && line;
      }, "The message never appeared in the queue.");
      assertMatch(held.needs, { first: "install", side: "agents", account: { id: provider } });
      assert.deepEqual(held.items.map(item => [item.words, item.shownIn, item.deliveryLine]), [
        [waiting, "conversation", "Waits for a sign-in to Antigravity."],
      ]);
      assert.equal(idles(await acp.rows(id)).length, 1);
      assert.equal(acp.sent("session/prompt").length, 0);
      assert.equal(held.needs.words, "Your message is waiting. Sign In installs Antigravity on {computer} first.");
      // agy installed and signed in (Google's page), the conversation goes on there.
      standInAcp(acp.root, ["agy"]);
      const started = await request(acp.listener, "POST", oauth, { methodID: "oauth-personal" }, headers, 20000);
      assert.equal(started.status, 200, started.text);
      const { attemptID } = started.json.data;
      await until(async () => (await request(acp.listener, "GET", `${oauth}/${attemptID}`, undefined, headers)).json?.data?.url, "Google's page never came.");
      const pasted = await request(acp.listener, "POST", `${oauth}/${attemptID}/complete`, { code: "good-code" }, headers, 20000);
      assert.ok(pasted.status < 300, pasted.text);
      await until(async () => (await request(acp.listener, "GET", `${oauth}/${attemptID}`, undefined, headers)).json?.data?.status === "complete", "The sign-in never finished.");
      // The sign-in sends the old message by itself in agy's own conversation, with the earlier history.
      const first = await acp.idles(id, 2);
      assert.equal(idles(first).at(-1).outcome, "succeeded", JSON.stringify(first.slice(-3)));
      assert.ok(texts(first).includes("Yes, still here."), JSON.stringify(first.slice(-3)));
      const [delivered] = acp.sent("session/prompt");
      const prompt = delivered.params.prompt.map(part => part.text ?? "").join("\n");
      assert.ok(prompt.includes(earlierQuestion) && prompt.includes(waiting), prompt);
      assert.ok(acp.sent("session/new").length >= 2, "agy never opened a conversation of its own for it.");
      assert.equal((await queue()).needs, undefined);
      acp.script("go on", [words("Back on agy.")]);
      await acp.prompt(id, "go on");
      const rows = await acp.idles(id, 3);
      assert.deepEqual(idles(rows).map(row => row.outcome), ["succeeded", "succeeded", "succeeded"]);
      assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.text), [earlierQuestion, waiting, "go on"]);
      assert.ok(texts(rows).join("").includes("Back on agy."), JSON.stringify(rows.slice(-3)));
      assert.equal(acp.sent("session/prompt").length, 2);
    }, earlier);
  });
});

describe("Antigravity's sign-in as it runs", () => {
  const id = "ses_agy_sign_in";
  const seeded = (acp) => acp.seed(id, provider, { directory: acp.home });
  const goesOn = async (acp, steps) => {
    acp.script("go on", [...steps, { wait: 1500 }, words("Still here.")]);
    await acp.prompt(id, "go on");
    const rows = await acp.idles(id);
    assert.ok(texts(rows).join("").includes("Still here."), JSON.stringify(idles(rows).at(-1)));
    assert.notEqual(idles(rows).at(-1).outcome, "failed", JSON.stringify(idles(rows).at(-1)));
    assert.equal(acp.started("agy").length, 1, "agy was started again");
    const row = await account(acp.listener);
    assert.equal(row.metadata.signInEnded, false, JSON.stringify(row.metadata));
  };

  test("a command it runs that opens a page (through $BROWSER, or writing $TMPDIR/url) doesn't sign you out: the turn goes on", { timeout: 60000 }, async () => {
    await withAgy({}, async (acp) => {
      await goesOn(acp, [{ opens: "https://accounts.google.com/o/oauth2/v2/auth?client_id=fixture" }]);
      assert.ok(acp.heard().some((line) => line.opened), "The command never ran.");
    }, seeded);
  });

  test("its sign-in words in what it shows (a command's output, a file it edits, its answer) aren't it asking: the turn goes on", { timeout: 60000 }, async () => {
    const said = 'const SIGN_IN_LINE: &str = "Open the following link to authenticate the ACP server:";';
    await withAgy({}, async (acp) => {
      await goesOn(acp, [
        { update: { sessionUpdate: "tool_call", toolCallId: "g1", kind: "search", title: "grep SIGN_IN_LINE", status: "pending" } },
        { update: { sessionUpdate: "tool_call_update", toolCallId: "g1", status: "completed", content: [{ type: "content", content: { type: "text", text: `48: ${said}` } }] } },
        { update: { sessionUpdate: "tool_call", toolCallId: "e1", kind: "edit", title: "edit_file", status: "completed", content: [{ type: "diff", path: path.join(acp.home, "antigravity.rs"), oldText: `${said}\nconst A: u8 = 1;`, newText: `${said}\nconst A: u8 = 2;` }] } },
        words(`It says "${said.slice(28, -2)}" when it wants you to sign in.`),
      ]);
    }, seeded);
  });

  test("agy's own words asking for a sign-in as it starts end the turn, saying to sign in again", { timeout: 60000 }, async () => {
    await withAgy({}, async (acp) => {
      acp.script("go on", [{ say: "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?client_id=fixture" }, "hang"]);
      await acp.prompt(id, "go on");
      const rows = await acp.idles(id);
      const last = idles(rows).at(-1);
      assert.equal(last.outcome, "failed", JSON.stringify(last));
      assert.match(JSON.stringify(last), /sign in again/i);
      await until(async () => (await account(acp.listener)).metadata.signInEnded === true, "The account never said its sign-in ended.");
    }, seeded);
  });
});

describe("Antigravity's thinking levels", () => {
  test("each model's levels, as agy lists them, are offered and kept with its models; the one picked is set as the conversation starts, and again only once another is picked", { timeout: 90000 }, async () => {
    const id = "ses_agy_levels";
    await withAgy({}, async (acp) => {
      for (const turn of ["first", "second"]) {
        acp.script(turn, [words(`The ${turn}.`)]);
        await acp.prompt(id, turn);
        await acp.idles(id, turn === "first" ? 1 : 2);
      }
      const levels = () => acp.sent("session/set_config_option").filter((message) => message.params.configId === "thought_level").map((message) => message.params.value);
      assert.deepEqual(levels(), ["xhigh"], JSON.stringify(acp.sent("session/set_config_option")));
      // (Another level picked partway never reached agy, though Kuvo showed it.)
      const picked = await request(acp.listener, "POST", acp.route(id) + "/model", { model: { providerID: provider, id: "acp-test", variant: "low" } }, headers);
      assert.equal(picked.status, 200, picked.text);
      for (const [turn, count] of [["third", 3], ["fourth", 4]]) {
        acp.script(turn, [words(`The ${turn}.`)]);
        await acp.prompt(id, turn);
        await acp.idles(id, count);
      }
      assert.deepEqual(levels(), ["xhigh", "low"], JSON.stringify(acp.sent("session/set_config_option")));
      const models = await offered(acp.listener);
      assert.deepEqual(models.find((model) => model.id === "acp-test")?.efforts, ["low", "high", "xhigh"], JSON.stringify(models));
      assert.deepEqual(models.find((model) => model.id === "acp-fast")?.efforts ?? [], [], JSON.stringify(models));
      const kept = JSON.parse(fs.readFileSync(path.join(acp.home, "agents", "antigravity", "profile", "kuvo-models.json"), "utf8"));
      assert.deepEqual(kept.models.find((model) => model.value === "acp-test").efforts, ["low", "high", "xhigh"]);
      assert.equal("efforts" in kept.models.find((model) => model.value === "acp-fast"), false, "An empty list was written");
    }, (acp) => acp.seed(id, provider, { directory: acp.home, variant: "xhigh" }));
  });
});

describe("Antigravity's turns", () => {
  let acp;
  const pool = { plain: [], ask: [] };
  before(async () => {
    acp = await scriptedAcp();
    for (const [kind, permissions] of [["plain"], ["ask", askFirst]]) {
      for (let index = 1; index <= 7; index++) {
        const id = `ses_agy_${kind}_${index}`;
        const directory = path.join(acp.home, "projects", id);
        write(path.join(directory, "notes.txt"), "line one\nline two\n");
        acp.seed(id, provider, { directory, permissions });
        pool[kind].push({ id, directory });
      }
    }
    await acp.start();
  });
  after(async () => acp?.close());

  async function begin(steps, { ask = false } = {}) {
    const session = pool[ask ? "ask" : "plain"].shift();
    assert.ok(session, "Seed more sessions.");
    acp.script(`go ${session.id}`, steps);
    await acp.prompt(session.id, `go ${session.id}`);
    return session;
  }

  test("your instructions for every session go with a new conversation's first message", { timeout: 60000 }, async () => {
    const remove = yourInstructions(acp.home, "Answer in Turkish, always.");
    try {
      const id = (await begin([words("Done.")])).id;
      await acp.idles(id);
      const told = acp.sent("session/prompt").map((message) => message.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")).find((text) => text.includes(`go ${id}`));
      assert.ok(told?.includes(`${toldHeader}\nAnswer in Turkish, always.`), told);
    } finally {
      remove();
    }
  });

  test("instructions that no longer hold are named", { timeout: 60000 }, async () => {
    const said = (words) => acp.sent("session/prompt").map((message) => message.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n")).find((text) => text.endsWith(words));
    let remove = yourInstructions(acp.home, "Never push.\n\nAnswer in Turkish.");
    let id;
    try {
      id = (await begin([words("Done.")])).id;
      await acp.idles(id);
    } finally {
      remove();
    }
    remove = yourInstructions(acp.home, "Answer in Turkish.");
    try {
      acp.script(`less ${id}`, [words("Done.")]);
      await acp.prompt(id, `less ${id}`);
      await acp.idles(id, 2);
    } finally {
      remove();
    }
    const told = said(`less ${id}`);
    assert.match(told, /no longer hold at all, each named by how it starts: [^\n]*“Never push\.”/);
    assert.ok(told.includes("Answer in Turkish."), told);
  });

  test("Approve All puts it in its yolo mode, and its words show", { timeout: 60000 }, async () => {
    const { id } = await begin([words("Hello from Antigravity.")]);
    const rows = await acp.idles(id);
    assert.ok(texts(rows).join("").includes("Hello from Antigravity."));
    assert.ok(acp.sent("session/set_config_option").some((message) => message.params.configId === "mode" && message.params.value === "yolo"), JSON.stringify(acp.sent("session/set_config_option")));
  });

  test("the app's card: its command is the conversation's ask, and Allow Once given there reaches it", { timeout: 60000 }, async () => {
    const permissions = () => acp.heard().filter((line) => line.asked?.method === "session/request_permission").length;
    const before = permissions();
    const { id } = await begin([
      { update: { sessionUpdate: "tool_call", toolCallId: "t7", kind: "execute", title: "Run `make`", status: "pending", rawInput: { command: "make" } } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: "t7" }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "always", kind: "allow_always", name: "Always" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
      words("Done."),
    ], { ask: true });
    const card = await until(async () => (await sessionAsks(acp.listener, id)).find((ask) => ask.kind === "permission"), "No card for the command.");
    assertCommandCard(card, "make");
    await answerSessionAsk(acp.listener, id, card.id, { answer: "once" });
    assert.deepEqual((await acp.answered("session/request_permission", before)).result, { outcome: { outcome: "selected", optionId: "yes" } });
    await acp.idles(id);
    assert.deepEqual(await sessionAsks(acp.listener, id), []);
  });

  test("an interaction question outlives the turn without choosing an option", { timeout: 60000 }, async () => {
    const { id } = await begin([
      { ask: ["session/request_permission", { toolCall: { toolCallId: "interaction_size", title: "Which size?" },
        options: [{ optionId: "size_l", kind: "allow_once", name: "Large" }] }] },
      words("Done."),
    ], { ask: true });
    const card = await until(async () => (await sessionAsks(acp.listener, id)).find(ask => ask.kind === "question"), "No question.");
    await acp.idles(id);
    await answerSessionAsk(acp.listener, id, card.id, { answers: { answer: "size_l" } });
    await until(() => acp.sent("session/prompt").some(message => message.params.prompt.some(({ text = "" }) =>
      text.includes("Which size?") && text.includes("Large"))), "No answer.");
  });

  test("a file it has Kuvo read comes back to it", { timeout: 60000 }, async () => {
    const notes = path.join(pool.plain[0].directory, "notes.txt");
    const reads = () => acp.heard().filter((line) => line.asked?.method === "fs/read_text_file").length;
    const before = reads();
    const { id } = await begin([
      { update: { sessionUpdate: "tool_call", toolCallId: "r1", kind: "read", title: "client_view_file", status: "pending", locations: [{ path: notes }] } },
      { ask: ["fs/read_text_file", { path: notes, line: 2, limit: 1 }] },
      words("Read it."),
    ]);
    const answer = await acp.answered("fs/read_text_file", before);
    assert.deepEqual(answer.result, { content: "line two" });
    const rows = await acp.idles(id);
    assertMatch(toolCalls(rows).find((tool) => (tool.tool ?? tool.name) === "read"), { state: { status: "completed" } });
  });

  // (#5237: with no turn under way, a file it wrote through Kuvo was written unchecked, so in Ask
  // First a write between turns was never asked. Between turns it goes by the last turn's rules,
  // with no one to ask: what they'd ask about is refused, what they let go goes.)
  for (const ask of [true, false]) test(`a file it writes through Kuvo between turns goes by the last turn's rules: ${ask ? "Ask First refuses it" : "Approve All writes it"}`, { timeout: 60000 }, async () => {
    const gate = `between-write-${ask}`;
    const session = pool[ask ? "ask" : "plain"][0];
    const file = path.join(session.directory, "between.txt");
    const { id } = await begin([words("Done."), { own: { until: gate, steps: [{ ask: ["fs/write_text_file", { path: file, content: "written between turns" }] }] } }], { ask });
    await acp.idles(id);
    const writes = () => acp.heard().filter((line) => line.asked?.method === "fs/write_text_file").length;
    const before = writes();
    acp.go(gate);
    await until(() => writes() > before, "It never wrote between turns.");
    const answer = await acp.answered("fs/write_text_file", before);
    if (ask) {
      assert.match(answer.error?.message ?? "", /settings don't allow this/, JSON.stringify(answer));
      assert.equal(fs.existsSync(file), false, "It was written.");
    } else {
      assert.deepEqual(answer.result, {}, JSON.stringify(answer));
      assert.equal(fs.readFileSync(file, "utf8"), "written between turns");
    }
  });

  // (The same for a file it has Kuvo read between turns: one outside its project was read whatever
  // your rules said, which ask about it even in Approve All. One in its project is still read.)
  for (const ask of [true, false]) test(`a file it reads through Kuvo between turns goes by the last turn's rules: ${ask ? "Ask First refuses one outside its project" : "Approve All reads one in its project"}`, { timeout: 60000 }, async () => {
    const gate = `between-read-${ask}`;
    const session = pool[ask ? "ask" : "plain"][0];
    // (Beside Kuvo's own folder, not in it: that one's never read, whatever your settings.)
    const file = ask ? path.join(path.dirname(acp.home), "outside.txt") : path.join(session.directory, "notes.txt");
    if (ask) write(file, "not the project's\n");
    const { id } = await begin([words("Done."), { own: { until: gate, steps: [{ ask: ["fs/read_text_file", { path: file }] }] } }], { ask });
    await acp.idles(id);
    const reads = () => acp.heard().filter((line) => line.asked?.method === "fs/read_text_file").length;
    const before = reads();
    acp.go(gate);
    await until(() => reads() > before, "It never read between turns.");
    const answer = await acp.answered("fs/read_text_file", before);
    if (ask) assert.match(answer.error?.message ?? "", /settings don't allow this/, JSON.stringify(answer));
    else assert.deepEqual(answer.result, { content: "line one\nline two\n" }, JSON.stringify(answer));
  });

  test("its whole answer saying its plan's limit is reached ends the turn on that model's limit", { timeout: 60000 }, async () => {
    const { id } = await begin([words("Usage Limit Reached. You have reached your current quota for this period. Your limit will reset in 6 days, 19 hours.")]);
    const rows = await acp.idles(id);
    assertMatch(idles(rows).at(-1), { outcome: "failed" });
    const reason = idles(rows).at(-1).error ?? idles(rows).at(-1).reason;
    assertMatch(reason, { type: "limit", limit: { scope: "model" } });
  });

  test("a session made only to check the sign-in leaves nothing in its home", { timeout: 20000 }, async () => {
    const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
    assert.equal(fs.existsSync(brain) ? fs.readdirSync(brain).length : 0, 0);
  });
});

describe("Antigravity and Kuvo's tools", () => {
  // (#5681: `agy` adds its own `toolSummary` to a call's arguments, which the tool never gets, and
  // names Kuvo's tools `mcp_kuvo_…`: the box found no call of the conversation's like the one it
  // served, and said "Only a conversation's own tool call can use Work Queue tools".)
  test("two conversations at once each add, read and note Work Queue items and list their Vault items, as themselves", { timeout: 90000 }, async () => {
    const sessions = [["ses_agyToolsOne", "Agy One"], ["ses_agyToolsTwo", "Agy Two"]];
    await withAgy({}, async (acp) => {
      // (agy calls a tool by its name, `mcp_kuvo_…`, or through its `call_mcp_tool`.)
      // Both run in one agy, which renames the second one's `kuvo` (as agy 1.6.2 does).
      const server = (session) => session === "ses_agyToolsTwo" ? "kuvo_e012729c" : "kuvo";
      const kuvo = (session, call, name, args, summary, wrapped = false) => [
        { update: { sessionUpdate: "tool_call", toolCallId: `${session}-${call}`, status: "in_progress", ...(wrapped
          ? { name: "call_mcp_tool", kind: "execute", title: `MCP Tool ${name}`, rawInput: { Arguments: args, ServerName: server(session), ToolName: name } }
          : { name: `mcp_${server(session)}_${name}`, kind: "other", title: `Run mcp_${server(session)}_${name}`, rawInput: { ...args, toolSummary: summary } }) } },
        { mcp: { name, arguments: args } },
        { update: { sessionUpdate: "tool_call_update", toolCallId: `${session}-${call}`, status: "completed", content: [{ type: "content", content: { type: "text", text: "(said)" } }] } },
      ];
      for (const [id, title] of sessions) {
        acp.script(`go ${id}`, [
          ...kuvo(id, "add", "queue_add", { title: `Made by ${title}` }, "Add an item"),
          // (Both conversations are at their calls together.)
          { until: "both-going" },
          ...kuvo(id, "list", "queue_list", {}, "Read my queue"),
          ...kuvo(id, "vault", "vault_items", {}, "List my vault items", true),
          words("Done."),
        ]);
      }
      await Promise.all(sessions.map(([id]) => acp.prompt(id, `go ${id}`)));
      const answers = () => acp.heard().filter((line) => line.mcp);
      await until(() => answers().length >= 2, () => ["Neither added its item.", JSON.stringify(answers()), acp.log()].join("\n"), 30000);
      acp.go("both-going");
      for (const [id] of sessions) await acp.idles(id);
      assert.equal(new Set(acp.heard().filter((line) => line.message?.method === "session/new").map((line) => line.pid)).size, 1, "both in one agy");
      const natives = Object.fromEntries(sessions.map(([id]) => [id, acp.sent("session/prompt").find((message) => message.params.prompt.some((part) => part.text?.includes(`go ${id}`))).params.sessionId]));
      const said = (id) => Object.fromEntries(answers().filter((line) => line.mcp.session === natives[id]).map((line) => [line.mcp.name, line.mcp]));
      const numbers = {};
      for (const [id, title] of sessions) {
        for (const name of ["queue_add", "queue_list", "vault_items"]) {
          assert.equal(said(id)[name]?.isError, false, `${title}'s ${name}: ${JSON.stringify(said(id)[name])}`);
        }
        numbers[id] = said(id).queue_add.text.match(new RegExp(`^Added #(\\d+) "Made by ${title}"`))?.[1];
        assert.ok(numbers[id], said(id).queue_add.text);
        assert.match(said(id).queue_list.text, new RegExp(`#${numbers[id]}\\b.*Made by ${title}`));
        // (Each call shows as Kuvo's tool, with the arguments it was given.)
        const shown = toolCalls(await acp.rows(id)).find((tool) => tool.name === "kuvo_queue_add");
        assert.deepEqual(shown?.state?.input, { title: `Made by ${title}` }, JSON.stringify(toolCalls(await acp.rows(id))));
      }
      // Each notes its own item, both at once.
      for (const [id, title] of sessions) {
        acp.script(`note ${id}`, [{ until: "both-noting" }, ...kuvo(id, "note", "queue_update", { item: `#${numbers[id]}`, note: `Checked by ${title}` }, "Note my item", true), words("Noted.")]);
      }
      await Promise.all(sessions.map(([id]) => acp.prompt(id, `note ${id}`)));
      acp.go("both-noting");
      for (const [id] of sessions) await acp.idles(id, 2);
      for (const [id, title] of sessions) {
        assert.equal(said(id).queue_update?.isError, false, `${title}'s queue_update: ${JSON.stringify(said(id).queue_update)}`);
        assert.deepEqual(toolCalls(await acp.rows(id)).find((tool) => tool.name === "kuvo_queue_update")?.state?.input, { item: `#${numbers[id]}`, note: `Checked by ${title}` });
        const item = await request(acp.listener, "GET", `kuvo/work-queue/items/${numbers[id]}`, undefined, headers);
        assert.equal(item.status, 200, item.text);
        assert.deepEqual(item.json.item.created.by, { session: id, name: title });
        assert.deepEqual(item.json.item.notes.map((note) => [note.text, note.by]), [[`Checked by ${title}`, { session: id, name: title }]]);
      }
    }, (acp) => {
      for (const [id, title] of sessions) acp.seed(id, provider, { directory: acp.home, title });
    });
  });
});

describe("An Antigravity subagent and Kuvo's tools", () => {
  // (A subagent's calls come only from its record, which names a tool `mcp_kuvo_…` or wraps it in
  // `call_mcp_tool`, with `agy`'s notes among the arguments: the box didn't find the call it
  // served among the subagent's, and refused its Work Queue tools. And another server's tool of the
  // same name and arguments was taken as Kuvo's, the conversation's own and the subagent's.)
  test("its queue_show and vault_items go through as its record has them, and neither another server's queue_show nor a call it isn't making does", { timeout: 180000 }, async () => {
    const id = "ses_agySubagentTools";
    await withAgy({}, async (acp) => {
      const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
      const record = (native, steps) => write(path.join(brain, native, ".system_generated", "logs", "transcript.jsonl"), steps.map((step, index) => JSON.stringify({ step_index: index, status: "DONE", ...step })).join("\n") + "\n");
      const answers = () => acp.heard().filter((line) => line.mcp).map((line) => line.mcp);
      const refused = async (count) => {
        const said = await answered(count);
        assert.equal(said.isError, true, said.text);
        assert.match(said.text, /Only a conversation's own tool call can use Work Queue tools/);
      };
      const answered = (count) => until(() => answers().length >= count && answers()[count - 1], () => [`Call ${count} was never answered.`, JSON.stringify(answers()), acp.log()].join("\n"), 30000);
      acp.script("Ask a subagent", [
        { update: { sessionUpdate: "tool_call", toolCallId: "add", status: "in_progress", name: "mcp_kuvo_queue_add", kind: "other", title: "Run mcp_kuvo_queue_add", rawInput: { title: "Read by a subagent", toolSummary: "Add an item" } } },
        { mcp: { name: "queue_add", arguments: { title: "Read by a subagent" } } },
        { update: { sessionUpdate: "tool_call_update", toolCallId: "add", status: "completed" } },
        // Its own call, of another server's queue_show and then of Kuvo's.
        ...["other", "kuvo"].flatMap((server) => [
          { update: { sessionUpdate: "tool_call", toolCallId: `show-${server}`, status: "in_progress", name: "call_mcp_tool", kind: "execute", title: "MCP Tool queue_show", rawInput: { Arguments: { item: "#1" }, ServerName: server, ToolName: "queue_show" } } },
          { mcp: { name: "queue_show", arguments: { item: "#1" } } },
          { update: { sessionUpdate: "tool_call_update", toolCallId: `show-${server}`, status: "completed" } },
        ]),
        words("Waiting for the subagent."),
        // (The subagent's calls, which come over its conversation's own connection.)
        { until: "child-other" },
        { mcp: { name: "queue_show", arguments: { item: "#1" } } },
        { until: "child-shows" },
        { mcp: { name: "queue_show", arguments: { item: "#987654" } } },
        { mcp: { name: "queue_show", arguments: { item: "#1" } } },
        { until: "child-lists" },
        { mcp: { name: "vault_items", arguments: {} } },
        { until: "child-done" },
        words("The subagent is done."),
      ]);
      await acp.prompt(id, "Ask a subagent");
      const added = await answered(1);
      assert.equal(added.isError, false, added.text);
      assert.match(added.text, /^Added #1 /);
      await refused(2);
      const own = await answered(3);
      assert.equal(own.isError, false, own.text);
      assert.match(own.text, /Read by a subagent/);
      const native = acp.sent("session/prompt")[0].params.sessionId, child = "fixture-child-tools";
      const steps = [{ type: "SYSTEM_MESSAGE", content: "Read the item." }, { type: "PLANNER_RESPONSE", tool_calls: [{ name: "call_mcp_tool", args: { Arguments: '{"item":"#1"}', ServerName: '"other"', ToolName: '"queue_show"' } }] }];
      record(child, steps);
      record(native, [
        { type: "USER_INPUT", created_at: new Date().toISOString(), content: "Ask a subagent" },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "invoke_subagent", args: { Subagents: JSON.stringify([{ Role: "Reader", TypeName: "self", Prompt: "Read the item." }]) } }] },
        { type: "INVOKE_SUBAGENT", content: `Created the following subagents: [{"conversationId":"${child}"}]` },
      ]);
      const session = await until(async () => toolCalls(await acp.rows(id)).find((tool) => tool.name === "subagent")?.state?.metadata?.sessionID, () => "The subagent never appeared.\n" + acp.log(), 30000);
      const running = (count) => until(async () => { const calls = toolCalls(await acp.rows(session)); return calls.length === count && calls.at(-1).state.status === "running" && calls.at(-1); }, () => `The subagent's call ${count} never ran.\n` + acp.log(), 30000);

      // Another server's queue_show of the same item: not Kuvo's.
      await running(1);
      acp.go("child-other");
      await refused(4);

      steps.push({ type: "GENERIC", content: "Created At: x\nCompleted At: y\nAnother's item." },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "mcp_kuvo_queue_show", args: { item: '"#1"', toolSummary: '"Read the item"', toolAction: '"Reading"' } }] });
      record(child, steps);
      const show = await running(2);
      acp.go("child-shows");
      // Another item than the one its call names: not its call.
      await refused(5);
      const shown = await answered(6);
      assert.equal(shown.isError, false, shown.text);
      assert.match(shown.text, /Read by a subagent/);
      assert.deepEqual([show.name, show.state.input], ["kuvo_queue_show", { item: "#1" }]);

      steps.push({ type: "GENERIC", content: "Created At: x\nCompleted At: y\nThe item." },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "call_mcp_tool", args: { Arguments: "{}", ServerName: '"kuvo"', ToolName: '"vault_items"', toolSummary: '"List vault items"' } }] });
      record(child, steps);
      const list = await running(3);
      assert.deepEqual([list.name, list.state.input], ["kuvo_vault_items", {}]);
      acp.go("child-lists");
      const listed = await answered(7);
      assert.equal(listed.isError, false, listed.text);

      steps.push({ type: "GENERIC", content: "Created At: x\nCompleted At: y\nNothing." }, { type: "PLANNER_RESPONSE", content: "Read it." });
      record(child, steps);
      assertMatch(idles(await acp.idles(session)).at(-1), { outcome: "succeeded" });
      acp.go("child-done");
      await acp.idles(id);
    }, (acp) => acp.seed(id, provider, { directory: acp.home }));
  });
});

describe("A command Antigravity leaves running", () => {
  // (#5666: once its record had its last words, the box took its prompt as answered, though `agy`
  // answers it only once what it left running ends, and stopped `agy` as outdated: the command, a
  // child of agy's, ended with it, and the session said it was finished.)
  test("keeps running with the turn still under way, also when a second conversation starts and ends meanwhile, and its result comes back", { timeout: 120000 }, async () => {
    const [first, second] = ["ses_agy_left_running", "ses_agy_meanwhile"];
    await withAgy({}, async (acp) => {
      const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
      const record = (native, steps) => write(path.join(brain, native, ".system_generated", "logs", "transcript.jsonl"), steps.map((step, index) => JSON.stringify({ step_index: index, status: "DONE", ...step })).join("\n") + "\n");
      const native = (text) => until(() => acp.sent("session/prompt").find((message) => message.params.prompt.some((part) => part.text?.includes(text)))?.params.sessionId, `It never had "${text}".`);
      const call = { toolCallId: "build", name: "run_command", kind: "execute", title: "cargo build", rawInput: { CommandLine: "cargo build", WaitMsBeforeAsync: 500, toolSummary: "Build it" } };
      acp.script("Build it and wait", [
        { update: { sessionUpdate: "tool_call", ...call, status: "in_progress" } },
        { spawn: "build-ends" },
        { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Started the build; waiting for it." } } },
        // (`agy` answers the prompt only once the command ends, and says so first.)
        { until: "build-ends-ran" },
        { update: { sessionUpdate: "tool_call_update", ...call, status: "completed", rawOutput: { output: "Command exited with code 0.\n\nCommand output:\nFinished build\n", exit_code: 0 }, content: [{ type: "content", content: { type: "text", text: "Finished build" } }] } },
        words("The build finished."),
      ]);
      await acp.prompt(first, "Build it and wait");
      const firstNative = await native("Build it and wait");
      // (As agy keeps it: once it has the prompt.)
      const at = new Date().toISOString();
      let seen = [];
      await until(async () => texts(seen = await acp.rows(first)).join("").includes("Started the build"), () => ["It never said it started.", JSON.stringify(seen.slice(-3)), JSON.stringify(acp.heard().slice(-4)), acp.log()].join("\n"));
      const started = [
        { type: "USER_INPUT", created_at: at, content: "Build it and wait" },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "run_command", args: { CommandLine: '"cargo build"', WaitMsBeforeAsync: "500", toolSummary: '"Build it"' } }] },
        { type: "GENERIC", status: "RUNNING", content: `Created At: ${at}\nTool is running as a background task with task id: ${firstNative}/task-2\nTask Description: cargo build` },
        { type: "PLANNER_RESPONSE", content: "Started the build; waiting for it." },
      ];
      record(firstNative, started);
      const agy = acp.started("agy")[0].pid;
      const alive = () => { try { process.kill(agy, 0); return true; } catch { return false; } };
      const going = async (why) => {
        const rows = await acp.rows(first);
        assert.equal(idles(rows).length, 0, `${why}: the turn ended. ${JSON.stringify(rows.slice(-3))}`);
        const active = await request(acp.listener, "GET", "kuvo/agents/api/session/active", undefined, headers);
        assert.ok(active.json?.data?.[first], `${why}: the session isn't working. ${JSON.stringify(active.json)}`);
        assert.ok(alive(), `${why}: agy was stopped. ${acp.log()}`);
      };
      // (The box looks at its record every second: not without pause, its CPU busy all the while.)
      const cpu = () => process.platform === "win32" ? 0 : execFileSync("ps", ["-o", "time=", "-p", String(acp.listener.pid)], { encoding: "utf8" })
        .trim().split(":").reduce((total, part) => total * 60 + Number(part), 0);
      const before = cpu();
      // Measure CPU use over five seconds with the command running.
      await new Promise((done) => setTimeout(done, 5000));
      await going("With the command running");
      assert.ok(cpu() - before < 2.5, `The box was busy ${(cpu() - before).toFixed(1)} s of the 5 s it waited.`);

      // A second conversation, in the same agy, whose prompt its record answers before agy does.
      acp.script("Something else", [words("Something else done."), { until: "second-answers" }]);
      await acp.prompt(second, "Something else");
      const secondNative = await native("Something else");
      const secondAt = new Date().toISOString();
      await until(async () => texts(await acp.rows(second)).join("").includes("Something else done."), "The second never said it was done.");
      record(secondNative, [{ type: "USER_INPUT", created_at: secondAt, content: "Something else" }, { type: "PLANNER_RESPONSE", content: "Something else done." }]);
      await acp.idles(second);
      // Give a late cleanup from the second conversation time to affect the first.
      await new Promise((done) => setTimeout(done, 3000));
      await going("After a second conversation");
      assert.equal(acp.started("agy").length, 1, "agy was started again");

      // The command ends: agy says so, its answer comes, and the turn ends with it.
      acp.go("build-ends");
      await until(() => fs.existsSync(path.join(acp.root, "build-ends-ran")), "The command was stopped before it ended.");
      record(firstNative, [...started,
        { type: "SYSTEM_MESSAGE", content: `[Message] sender=${firstNative}/task-2 content=Task id "${firstNative}/task-2" finished with result:\nFinished build` },
        { type: "PLANNER_RESPONSE", content: "The build finished." }]);
      const rows = await acp.idles(first);
      assertMatch(idles(rows).at(-1), { outcome: "succeeded" });
      assert.match(texts(rows).join(""), /Started the build; waiting for it\..*The build finished\./s);
      assertMatch(toolCalls(rows).find((tool) => tool.name === "shell"), { state: { status: "completed" } });
      acp.go("second-answers");
    }, (acp) => {
      acp.seed(first, provider, { directory: acp.home });
      acp.seed(second, provider, { directory: acp.home });
    });
  });

  // (Its record's last words, "Waiting for the reviewer…", were taken as its answer while a
  // subagent it started was still at work, and agy was stopped: the subagent was cancelled and the
  // session reported only that it was waiting.)
  test("a subagent it started keeps the turn going until it reports back, and agy isn't stopped meanwhile", { timeout: 90000 }, async () => {
    const id = "ses_agy_subagent_waits";
    await withAgy({}, async (acp) => {
      const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
      const record = (native, steps) => write(path.join(brain, native, ".system_generated", "logs", "transcript.jsonl"), steps.map((step, index) => JSON.stringify({ step_index: index, status: "DONE", ...step })).join("\n") + "\n");
      acp.script("Check it with a reviewer", [words("Waiting for the reviewer."), { until: "reviewer-done" }, words("The reviewer found nothing.")]);
      await acp.prompt(id, "Check it with a reviewer");
      const native = await until(() => acp.sent("session/prompt")[0]?.params.sessionId, "It never had the prompt.");
      const at = new Date().toISOString();
      await until(async () => texts(await acp.rows(id)).join("").includes("Waiting for the reviewer."), "It never said it waits.");
      const child = "0b9e5c2e-1d2a-4f6b-9c3e-7a1b2c3d4e5f";
      const steps = [
        { type: "USER_INPUT", created_at: at, content: "Check it with a reviewer" },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "invoke_subagent", args: { Role: '"Reviewer"' } }] },
        { type: "GENERIC", content: `Created At: ${at}\nCreated the following subagent: {\n  "conversationId":  "${child}",\n  "role":  "Reviewer"\n}` },
        { type: "PLANNER_RESPONSE", content: "Waiting for the reviewer." },
      ];
      record(native, steps);
      record(child, [
        { type: "USER_INPUT", created_at: at, content: "Check it with a reviewer" },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "run_command", args: { CommandLine: '"echo reviewed"' } }] },
      ]);
      // A GENERIC subagent start is followed like an INVOKE_SUBAGENT one: its transcript links.
      const session = await until(async () => toolCalls(await acp.rows(id)).find((tool) => tool.name === "subagent")?.state?.metadata?.sessionID, "The subagent was never linked.", 20000);
      const reviewed = await until(async () => toolCalls(await acp.rows(session)).find((tool) => tool.name === "shell"), "The subagent's transcript was never followed.", 20000);
      assert.equal(reviewed.state.input.command, "echo reviewed");
      const agy = acp.started("agy")[0].pid;
      // The parent must stay active while its subagent is working.
      await new Promise((done) => setTimeout(done, 4000));
      assert.equal(idles(await acp.rows(id)).length, 0, "The turn ended with the subagent at work.");
      assert.ok((() => { try { process.kill(agy, 0); return true; } catch { return false; } })(), "agy was stopped.");
      acp.go("reviewer-done");
      record(native, [...steps,
        { type: "SYSTEM_MESSAGE", content: `[Message] sender=${child} priority=MESSAGE_PRIORITY_HIGH content=Nothing found.` },
        { type: "PLANNER_RESPONSE", content: "The reviewer found nothing." }]);
      const rows = await acp.idles(id);
      assertMatch(idles(rows).at(-1), { outcome: "succeeded" });
      assert.match(texts(rows).join(""), /Waiting for the reviewer\..*The reviewer found nothing\./s);
    }, (acp) => acp.seed(id, provider, { directory: acp.home }));
  });

  // (#5776: a message sent meanwhile waited for the command's end, as ACP turns took none partway;
  // `agy` takes another prompt then, answering the one before at once, and goes on with the command.)
  test("a message sent while it waits on the command, is answered at once, twice over; the command goes on and its end comes after", { timeout: 120000 }, async () => {
    const id = "ses_agy_steered_meanwhile";
    await withAgy({}, async (acp) => {
      const brain = path.join(acp.home, "agents", "antigravity", "profile", "antigravity-acp", "brain");
      const record = (native, steps) => write(path.join(brain, native, ".system_generated", "logs", "transcript.jsonl"), steps.map((step, index) => JSON.stringify({ step_index: index, status: "DONE", ...step })).join("\n") + "\n");
      const prompts = (text) => acp.sent("session/prompt").filter((message) => message.params.prompt.some((part) => part.text?.includes(text)));
      const send = (msg, words, delivery) => request(acp.listener, "POST", `kuvo/sessions/${id}/send`, { id: msg, words, delivery }, headers);
      const call = { toolCallId: "build", name: "run_command", kind: "execute", title: "cargo build", rawInput: { CommandLine: "cargo build", WaitMsBeforeAsync: 500, toolSummary: "Build it" } };
      acp.script("Build it and wait", [
        { update: { sessionUpdate: "tool_call", ...call, status: "in_progress" } },
        { spawn: "build-ends" },
        words("Started the build; waiting for it."),
        { left: "build-ends" },
        { update: { sessionUpdate: "tool_call_update", ...call, status: "completed", rawOutput: { output: "Command exited with code 0.\n\nCommand output:\nFinished build\n", exit_code: 0 }, content: [{ type: "content", content: { type: "text", text: "Finished build" } }] } },
        words("The build finished."),
      ]);
      acp.script("What's 2+2", [words("4")]);
      acp.script("And 3+3", [words("6")]);
      await acp.prompt(id, "Build it and wait");
      const native = await until(() => prompts("Build it and wait")[0]?.params.sessionId, "It never had the prompt.");
      const at = new Date().toISOString();
      await until(async () => texts(await acp.rows(id)).join("").includes("Started the build"), "It never said it started.");
      const steps = [
        { type: "USER_INPUT", created_at: at, content: "Build it and wait" },
        { type: "PLANNER_RESPONSE", tool_calls: [{ name: "run_command", args: { CommandLine: '"cargo build"', WaitMsBeforeAsync: "500", toolSummary: '"Build it"' } }] },
        { type: "GENERIC", status: "RUNNING", content: `Created At: ${at}\nTool is running as a background task with task id: ${native}/task-2\nTask Description: cargo build` },
        { type: "PLANNER_RESPONSE", content: "Started the build; waiting for it." },
      ];
      record(native, steps);
      const agy = acp.started("agy")[0].pid;
      const going = async (why) => {
        const rows = await acp.rows(id);
        assert.equal(idles(rows).length, 0, `${why}: the turn ended. ${JSON.stringify(rows.slice(-4))} ${JSON.stringify(acp.heard().slice(-8))}`);
        assert.ok((() => { try { process.kill(agy, 0); return true; } catch { return false; } })(), `${why}: agy was stopped.`);
        assert.ok(!fs.existsSync(path.join(acp.root, "build-ends-ran")), `${why}: the command ended.`);
      };
      // (Its record is looked at once a second: by then the turn waits only on the command.)
      await new Promise((done) => setTimeout(done, 2500));

      // Return in the composer: it reaches agy as a prompt now, and its answer shows.
      const steered = await send("msg_agySteered", "What's 2+2", "steer");
      assert.equal(steered.status, 200, steered.text);
      await until(() => prompts("What's 2+2").length === 1, () => `The message didn't reach agy: ${JSON.stringify(acp.sent("session/prompt").map((message) => message.params.prompt.map((part) => part.text)))}`, 8000);
      await until(async () => texts(await acp.rows(id)).join("").includes("4"), "Its answer never showed.", 8000);
      assert.ok(acp.heard().some((line) => line.answeredEarly !== undefined), "agy wasn't asked mid-wait");
      const stepsAfter = [...steps, { type: "USER_INPUT", created_at: new Date().toISOString(), content: "What's 2+2" }, { type: "PLANNER_RESPONSE", content: "4" }];
      record(native, stepsAfter);
      // Allow another scan of the saved turn to catch a premature end.
      await new Promise((done) => setTimeout(done, 2500));
      await going("After the message");

      // Another, while it waits again: the same, with nothing stopped.
      const now = await send("msg_agySecond", "And 3+3", "steer");
      assert.equal(now.status, 200, now.text);
      await until(() => prompts("And 3+3").length === 1, "The second didn't reach agy.", 8000);
      await until(async () => texts(await acp.rows(id)).join("").includes("6"), "Its answer to the second never showed.", 8000);
      assert.equal(acp.sent("session/cancel").length, 0, "It was stopped");
      const stepsLater = [...stepsAfter, { type: "USER_INPUT", created_at: new Date().toISOString(), content: "And 3+3" }, { type: "PLANNER_RESPONSE", content: "6" }];
      record(native, stepsLater);
      // Keep the command active across another scan after the second message.
      await new Promise((done) => setTimeout(done, 2500));
      await going("After the second");
      // Each answer in a row of its own, after its message.
      const all = await acp.rows(id);
      const index = (match) => all.findIndex(match);
      const answer = (text) => index((row) => row.type === "assistant" && texts([row]).join("") === text);
      assert.ok(index((row) => row.type === "user" && row.text?.includes("What's 2+2")) < answer("4") && answer("4") >= 0, JSON.stringify(all.map((row) => [row.type, row.text ?? texts([row]).join("")])));
      assert.ok(index((row) => row.type === "user" && row.text?.includes("And 3+3")) < answer("6") && answer("6") >= 0, JSON.stringify(all.map((row) => [row.type, row.text ?? texts([row]).join("")])));
      const users = all.filter((row) => row.type === "user").map((row) => row.text);
      assert.deepEqual(users.map((text) => ["Build it and wait", "What's 2+2", "And 3+3"].find((words) => text?.includes(words))), ["Build it and wait", "What's 2+2", "And 3+3"], JSON.stringify(users));

      // The command ends: within the newest prompt, whose answer ends the turn.
      acp.go("build-ends");
      await until(() => fs.existsSync(path.join(acp.root, "build-ends-ran")), "The command was stopped before it ended.");
      record(native, [...stepsLater,
        { type: "SYSTEM_MESSAGE", content: `[Message] sender=${native}/task-2 content=Task id "${native}/task-2" finished with result:\nFinished build` },
        { type: "PLANNER_RESPONSE", content: "The build finished." }]);
      const rows = await acp.idles(id);
      assert.equal(idles(rows).length, 1, JSON.stringify(rows.slice(-4)));
      assertMatch(idles(rows).at(-1), { outcome: "succeeded" });
      assert.match(texts(rows).join(""), /Started the build; waiting for it\..*4.*6.*The build finished\./s);
      assertMatch(toolCalls(rows).find((tool) => tool.name === "shell"), { state: { status: "completed" } });
      assert.equal(acp.started("agy").length, 1, "agy was started again");
      // (Kuvo's instructions went with the first prompt only.)
      assert.deepEqual(acp.sent("session/prompt").map((message) => message.params.prompt[0].text.includes("Work Queue")), [true, false, false]);
    }, (acp) => acp.seed(id, provider, { directory: acp.home }));
  });
});

describe("A bot on Antigravity", () => {
  // (Bots and the sessions they start were only ever run on Claude Code, Codex and OpenCode.)
  test("starts a session through Kuvo's tools, lists and reads it, and is woken with its report", { timeout: 120000 }, async () => {
    await withAgy({}, async (acp) => {
      const kuvo = (call, name, args) => [
        { update: { sessionUpdate: "tool_call", toolCallId: call, status: "in_progress", name: `mcp_kuvo_${name}`, kind: "other", title: `Run mcp_kuvo_${name}`, rawInput: { ...args, toolSummary: name } } },
        { mcp: { name, arguments: args } },
        { update: { sessionUpdate: "tool_call_update", toolCallId: call, status: "completed", content: [{ type: "content", content: { type: "text", text: "(said)" } }] } },
      ];
      const made = await request(acp.listener, "POST", "kuvo/bots", { name: "Lead", model: { providerID: provider, id: "acp-test" }, request: "agy-lead-request" }, headers, 45000);
      assert.equal(made.status, 201, made.text);
      const bot = made.json.bot;
      await acp.idles(bot.session, 1, "The bot never greeted you.");
      acp.script("Write the parser", [words("Report: parser done.")]);
      acp.script("go lead", [
        ...kuvo("start", "start_session", { task: "Write the parser", title: "Parser", chat: true, wake: "both", model: { providerID: provider, id: "acp-test" } }),
        ...kuvo("list", "list_sessions", {}),
        ...kuvo("read", "read_conversation", { of: "Parser" }),
        words("Started it."),
      ]);
      await acp.prompt(bot.session, "go lead");
      await acp.idles(bot.session, 2);
      const said = (name) => acp.heard().find((line) => line.mcp?.name === name)?.mcp;
      const started = said("start_session");
      assert.equal(started?.isError, false, JSON.stringify(started));
      const child = /\(address (ses_\w+)\)/.exec(started.text)?.[1];
      assert.ok(child, started.text);
      assert.equal(said("list_sessions")?.isError, false, JSON.stringify(said("list_sessions")));
      assert.match(said("list_sessions").text, /Parser/);
      assert.equal(said("read_conversation")?.isError, false, JSON.stringify(said("read_conversation")));
      // Its report reaches the bot, which agy is prompted with.
      const native = acp.sent("session/prompt").find((message) => message.params.prompt[0].text.includes("go lead")).params.sessionId;
      await until(() => acp.sent("session/prompt").some((message) => message.params.sessionId === native
        && message.params.prompt[0].text.includes("[Session finished]") && message.params.prompt[0].text.includes(`(address ${child})`)
        && message.params.prompt[0].text.includes("Report: parser done.")),
      () => `The bot never heard the report: ${JSON.stringify(acp.sent("session/prompt").map((message) => [message.params.sessionId, message.params.prompt[0].text.slice(-300)]))}`, 30000);
    }, (acp) => {
      write(path.join(acp.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
      write(path.join(acp.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    });
  });
});

describe("What an Antigravity turn used", () => {
  // (Each step was saved as having read the whole conversation anew, at full price: agy's own
  // account, in each prompt's answer, splits what was cached from what was read, and adds output.)
  test("is what agy's answer says: input, cached, output and thinking apart, once for the turn, not each step's reading of the conversation", { timeout: 90000 }, async () => {
    const id = "ses_agy_used";
    await withAgy({}, async (acp) => {
      const usage = (used) => ({ update: { sessionUpdate: "usage_update", used, size: 1000000 } });
      acp.script("Count it", [
        usage(14268),
        { update: { sessionUpdate: "tool_call", toolCallId: "ls", kind: "read", title: "ls", status: "completed", rawInput: { CommandLine: "ls" } } },
        usage(14304), words("DONE"),
        { usage: { inputTokens: 5904, outputTokens: 118, cachedReadTokens: 22550, cachedWriteTokens: 0, thoughtTokens: 40, totalTokens: 28612 } },
      ]);
      await acp.prompt(id, "Count it");
      await acp.idles(id);
      // The idle row becomes visible before the turn's end is written to the session header.
      const header = await until(async () => {
        const answer = await request(acp.listener, "GET", `kuvo/agents/api/session/${id}`, undefined, headers);
        return answer.json?.data?.tokens?.input === 5904 && answer;
      }, "The turn's usage never reached the session header.", 10000);
      assertMatch(header.json?.data?.tokens, { input: 5904, output: 118, reasoning: 40, cache: { read: 22550, write: 0 } });
      // (The ring still reads what the conversation fills.)
      assert.equal(header.json?.data?.context?.used, 14304, header.text);
    }, (acp) => acp.seed(id, provider, { directory: acp.home }));
  });
});

describe("Summarizing an Antigravity conversation", () => {
  // (agy lists `/compact`, and Kuvo refused to summarize Antigravity: "can't summarize on request".
  // It takes no "Summarize long conversations at" of its own, so it went on past it, every step
  // paying for the whole conversation.)
  const usage = (used) => ({ update: { sessionUpdate: "usage_update", used, size: 1000000 } });
  test("on request, and by itself once a turn ends past the limit: agy is sent /compact, the summary shows, and the conversation goes on in the same session", { timeout: 120000 }, async () => {
    const id = "ses_agy_summarized";
    await withAgy({}, async (acp) => {
      const prompts = () => acp.sent("session/prompt").map((message) => [message.params.sessionId, message.params.prompt[0].text.split("\n\n").at(-1)]);
      acp.script("First words", [usage(20000), words("Noted.")]);
      acp.script("/compact", [usage(9000)]);
      await acp.prompt(id, "First words");
      await acp.idles(id);
      const header = await request(acp.listener, "GET", `kuvo/agents/api/session/${id}`, undefined, headers);
      // Inherited settings leave the editable thousands field blank (a031c393e2).
      assert.deepEqual(header.json?.data?.summarize, { kind: "text", value: "", label: "Summarize at", suffix: "k", placeholder: "400k", line: "Summarizes at 400k", source: "Sessions and chats", can: true, canFollow: false, followTitle: "Follow Settings", effective: 400000, maxTokens: 850000 }, header.text);
      assert.equal(header.json?.data?.context?.summarizeAt, 400000, header.text);
      assert.equal(header.json?.data?.context?.window, 1000000, header.text);

      // You ask.
      const asked = await request(acp.listener, "POST", `${acp.route(id)}/compact`, {}, headers, 20000);
      assert.equal(asked.status, 200, asked.text);
      let rows = await acp.idles(id, 2);
      assertMatch(rows.filter((row) => row.type === "compaction").at(-1), { status: "completed" });
      assert.equal(idles(rows).at(-1).outcome, "succeeded");
      // (How full it is after isn't known until the next message: not the size before.)
      const after = await request(acp.listener, "GET", `kuvo/agents/api/session/${id}`, undefined, headers);
      assert.equal(after.json?.data?.context?.used, undefined, after.text);

      // A turn that ends past 400k: summarized before the next message, which goes on after it.
      acp.script("A long one", [usage(450000), words("Long done.")]);
      await acp.prompt(id, "A long one");
      rows = await acp.idles(id, 4);
      assert.equal(rows.filter((row) => row.type === "compaction" && row.status === "completed").length, 2, JSON.stringify(rows.slice(-4)));
      acp.script("After the summary", [usage(12000), words("Still here.")]);
      await acp.prompt(id, "After the summary");
      rows = await acp.idles(id, 5);
      assert.match(texts(rows).join(""), /Still here\./);
      const native = prompts()[0][0];
      assert.deepEqual(prompts(), [[native, "First words"], [native, "/compact"], [native, "A long one"], [native, "/compact"], [native, "After the summary"]]);
      assert.equal(acp.sent("session/new").length, 1);
      // (One under the limit isn't summarized.)
      await new Promise((done) => setTimeout(done, 1500));
      assert.equal(prompts().length, 5);
    }, (acp) => acp.seed(id, provider, { directory: acp.home }));
  });
});

test("Antigravity's record children and parent finish once through a resident replacement", {timeout:120000}, async t => {
  const binary=boxBinary();
  const root=scratch(), home=path.join(root,"box"), relay=await localRelay();
  const parent="ses_agyRecordKept",childNative="fixture-kept-child",route="kuvo/agents/api/session/"+parent;
  let keeper;const residents=[];
  try {
    privateHome(home);const base=isolatedEnv(root),bin=standInAcp(base.HOME,["agy"]);
    const system=process.platform==="win32"?[path.join(base.SystemRoot,"System32"),path.dirname(binary.file)]:["/usr/bin:/bin"];
    const env={...base,KUVO_TEST_PATH_ONLY:"1",KUVO_SANDBOX:"off",KUVO_ACP_ROOT:base.HOME,PATH:[bin,...system].join(path.delimiter)};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');
    saveSettings(home, {});
    seedAgyAuth(home);seedAcpSession(home,parent,providers.agy);
    const chunk=text=>({update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}});
    write(path.join(base.HOME,"acp-script.json"),JSON.stringify({"Keep a worker":[chunk("Worker starting."),{until:"agy-after-tool"},chunk("Parent continuing."),{until:"agy-finish-parent"},chunk("Parent done.")]}));
    const brain=path.join(home,"agents","antigravity","profile","antigravity-acp","brain");
    const record=(id,steps)=>write(path.join(brain,id,".system_generated","logs","transcript.jsonl"),steps.map((step,index)=>JSON.stringify({step_index:index,status:"DONE",...step})).join("\n")+"\n");
    const {old,next,control}=twoReleases(binary,home,env,relay);
    const heard=()=>{try{return fs.readFileSync(path.join(base.HOME,"acp-heard.jsonl"),"utf8").split("\n").slice(0, -1).map(JSON.parse);}catch{return[];}};
    try{
      await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);
      const first=await keptListener(home,keeper);residents.push(first.pid);
      const prompt=await request(first,"POST",route+"/prompt",{id:"msg_agyKeepWorker",text:"Keep a worker"},headers);assert.equal(prompt.status,200,prompt.text);
      const native=await until(()=>heard().find(row=>row.message?.method==="session/prompt")?.message?.params?.sessionId,()=>keeper.log(),30000);
      await until(async()=>texts(await transcript(first,route)).join("").includes("Worker starting."),()=>keeper.log(),30000);
      const childSteps=[{type:"SYSTEM_MESSAGE",content:"Check the notes."},{type:"PLANNER_RESPONSE",content:"Before update."},{type:"PLANNER_RESPONSE",tool_calls:[{name:"run_command",args:{CommandLine:'"ls"'}}]},{type:"GENERIC",status:"RUNNING",content:"Running…"}];
      record(childNative,childSteps);
      record(native,[{type:"USER_INPUT",content:"Keep a worker"},{type:"PLANNER_RESPONSE",tool_calls:[{name:"invoke_subagent",args:{Subagents:[{Role:"Reader",TypeName:"self",Prompt:"Check the notes."}]}}]},{type:"INVOKE_SUBAGENT",content:'Created the following subagents: [{"conversationId":"fixture-kept-child"}]'}]);
      const child=await until(async()=>toolCalls(await transcript(first,route)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>keeper.log(),30000);
      const childRoute="kuvo/agents/api/session/"+child;
      await until(async()=>toolCalls(await transcript(first,childRoute)).some(tool=>tool.name==="shell"),()=>keeper.log(),30000);
      write(path.join(base.HOME,"agy-after-tool"),"");
      await until(async()=>texts(await transcript(first,route)).join("").includes("Parent continuing."),()=>keeper.log(),30000);
      await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
      let active, observed;
      await until(async()=>{active=await request(second,"GET","kuvo/agents/api/session/active",undefined,headers);observed=await transcript(second,childRoute);return active.json?.data?.[parent]&&active.json?.data?.[child];},()=>["The replacement did not adopt the record child.",JSON.stringify(active?.json),JSON.stringify(observed),keeper.log()].join("\n"),30000);
      assert.equal((await transcript(second,childRoute)).filter(row=>row.type==="idle").length,0);
      record(childNative,[...childSteps.slice(0,-1),{type:"GENERIC",content:"Completed At: y\nOne file."},{type:"PLANNER_RESPONSE",content:"After update."}]);
      const childRows=await until(async()=>{const rows=await transcript(second,childRoute);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.deepEqual(texts(childRows),["Before update.","After update."]);
      assert.equal(childRows.filter(row=>row.type==="user").length,1);
      assert.equal(childRows.filter(row=>row.type==="idle").length,1);
      assert.equal(toolCalls(childRows).filter(tool=>tool.name==="shell").length,1);
      write(path.join(base.HOME,"agy-finish-parent"),"");
      const final=await until(async()=>{const rows=await transcript(second,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.match(texts(final).join(""),/Worker starting\..*Parent continuing\..*Parent done\./s);
      const links=toolCalls(final).filter(tool=>tool.name==="subagent");assert.equal(links.length,1);assert.equal(links[0].state.metadata.sessionID,child);
      assert.equal(heard().filter(row=>row.message?.method==="session/prompt").length,1);
    }finally{await control(["off"]);}
  }finally{await keeper?.stop();await stopPids(residents);await stopFixtureHolders(home);await relay.close();fs.rmSync(root,{recursive:true,force:true,maxRetries:5});}
});

test("a session info update names the conversation, ignoring previews of the prompt", async () => {
  const id = "ses_agyTitle";
  const prompt = "Why did this build stop?";
  await withAgy({}, async acp => {
    const sent = await request(acp.listener, "POST", `kuvo/sessions/${id}/send`,
      { id: "msg_buildTitle", words: prompt, delivery: "steer" }, headers);
    assert.equal(sent.status, 200, sent.text);
    await acp.idles(id);
    assert.equal(acp.saved(id).title, "Missing compiler module");
    assert.equal(acp.saved(id).firstMessageTitleHash, undefined);
    assert.equal(acp.sent("session/list").length, 0);
  }, acp => {
    acp.seed(id, provider, { title: "" });
    const title = title => ({ update: { sessionUpdate: "session_info_update", title } });
    acp.script(prompt, [title("New session"), title(prompt), words("The compiler couldn't find the module."),
      title("Missing compiler module"), title("Why did this…")]);
  });
});
