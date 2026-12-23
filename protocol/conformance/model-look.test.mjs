// Looking for new models because a person asked (`kuvo/models/look`), and the check for a newer
// version alone (`kuvo/agents/check-updates`), through each agent's own way to list its models.
// Real: the box, its adapters, their kept lists and the programs' updates. Stand-ins: the agents'
// CLIs, Cursor's SDK and npm's registry. What the line says is read by its tone, its action and
// what it counts from, not by its words.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import zlib from "node:zlib";
import { openLine, request, until, write } from "./adapter.mjs";
import { providers as acpProviders, scriptedAcp } from "./acp.mjs";
import { headers, provider as claude, scriptedClaude } from "./claude.mjs";
import { provider as codexProvider, scriptedCodex } from "./codex.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { registry } from "./stand-ins/npm-registry.mjs";

const timeout = 90000;
const cursor = "cursor";
const offline = "http://127.0.0.1:1";

/** What a client does with a running box's lines. */
function client(listener, log) {
  const ask = async (method, route, body) => {
    const answer = await request(listener, method, route, body, headers, 60000);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const box = {
    ask,
    look: () => ask("GET", "kuvo/models/look"),
    line: async provider => (await box.look()).agents[provider],
    /** The news once nothing is under way. */
    async settled(provider) {
      let line;
      return until(async () => {
        line = await box.line(provider);
        return line?.news && line.news.tone !== "busy" && line.news;
      }, () => `The look never ended: ${JSON.stringify(line)}\n${log()}`, 60000);
    },
    async press(provider) {
      const started = await ask("POST", "kuvo/models/look", { provider });
      assert.equal(started.agents[provider]?.news?.tone, "busy", JSON.stringify(started) + log());
      return box.settled(provider);
    },
    async offered(provider) {
      const { models } = await ask("GET", "kuvo/models/offered");
      return models.filter(row => row.providerID === provider).map(row => row.id).sort();
    },
    /** The models marked new, by ID. */
    fresh: async provider => (await box.look()).new.filter(row => row.providerID === provider).map(row => row.id).sort(),
    /** Settings' Accounts, open: `until(is)` is `provider`'s card once `is` says so, nothing asked again. */
    async accounts(provider) {
      const page = await openLine(listener, "", "kuvo/settings/tabs/accounts/events", headers, 20000);
      const frames = page.frames();
      return {
        close: page.close,
        async until(is) {
          let seen;
          for (;;) {
            const { value, done } = await frames.next().catch(() => ({ done: true }));
            assert.ok(!done, `Accounts never said so: ${JSON.stringify(seen)}`);
            const rows = (value.sections ?? []).flatMap(section => section.groups).flatMap(group => group.rows);
            const card = rows.find(row => row.id === `program-${provider}`);
            if (!card) continue;
            seen = { busy: !!card.busy, current: card.standing?.icon === "check", failed: card.notice?.tone === "warning", updates: card.actions.some(action => action.id === "update") };
            if (is(seen, card)) return seen;
          }
        },
      };
    },
    async row(provider) {
      const { data } = await ask("GET", "kuvo/agents/api/integration");
      return data.find(row => row.id === provider).metadata;
    },
  };
  return box;
}

const opus = { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5" };

test("Claude Code is asked again however lately it listed its models, and never with a turn", { timeout }, async () => {
  const npm = await registry("2.1.3", "@anthropic-ai/claude-code");
  const agent = await scriptedClaude({ nativeInstall: true, env: { KUVO_TEST_NPM_REGISTRY: npm.url } });
  const file = name => path.join(agent.env.HOME, name);
  const lists = models => write(file("claude-catalog.json"), JSON.stringify({ models }));
  try {
    write(file("claude-version"), "2.1.3");
    lists([opus]);
    const box = client(await agent.start(), agent.log);
    // Listed just now, as a picker does: the list is fresh, and its first has nothing new in it.
    await box.ask("GET", "kuvo/models/offered?refresh=1");
    await until(async () => JSON.stringify(await box.offered(claude)) === '["opus"]', "Claude Code never listed its models.");
    const quiet = await box.press(claude);
    assert.equal(quiet.tone, "quiet", JSON.stringify(quiet));
    assert.deepEqual(await box.fresh(claude), []);

    lists([{ ...opus, resolvedModel: "claude-opus-5-6", displayName: "Opus 5.6" }, { value: "fable", resolvedModel: "claude-fable-5-2", displayName: "Fable 5.2" }]);
    const found = await box.press(claude);
    assert.equal(found.tone, "plain");
    assert.equal(found.action, undefined);
    assert.deepEqual(await box.offered(claude), ["fable", "opus"]);
    assert.deepEqual(await box.fresh(claude), ["fable", "opus"]);

    // Its version couldn't be checked: no longer "nothing new", though no model is.
    npm.said.fails = true;
    const partly = await box.press(claude);
    assert.equal(partly.tone, "plain", JSON.stringify(partly));

    const heard = fs.readFileSync(file("claude-heard.jsonl"), "utf8").trim().split("\n").map(line => JSON.parse(line));
    assert.deepEqual(heard.filter(line => line.type === "user"), [], "A look started a turn.");
  } finally {
    await agent.close();
    await npm.close();
  }
});

const listing = (...slugs) => JSON.stringify({ models: slugs.map(slug => ({ slug, display_name: slug, visibility: "list" })) });

test("Codex asks OpenAI again while a turn runs on, and an unanswered look keeps its list and its time", { timeout }, async () => {
  const agent = await scriptedCodex();
  agent.env.KUVO_TEST_NPM_REGISTRY = offline;
  const home = agent.env.CODEX_HOME;
  const said = path.join(home, "fixture-catalog.json");
  const kept = path.join(home, "models_cache.json");
  try {
    write(said, listing("gpt-old"));
    write(kept, listing("gpt-old"));
    agent.script("hold", [{ until: "go-on" }, ["item/completed", { item: { type: "agentMessage", id: "a1", text: "Done." } }]]);
    agent.seed("ses_held", { model: "gpt-old" });
    const box = client(await agent.start(), agent.log);
    await agent.prompt("ses_held", "hold");
    await until(() => agent.sent("turn/start").length === 1, "The turn never started.");
    await until(async () => (await box.offered(codexProvider)).length === 1, "Codex never listed its models.");

    write(said, listing("gpt-old", "gpt-new"));
    const found = await box.press(codexProvider);
    assert.notEqual(found.tone, "warning", JSON.stringify(found));
    assert.deepEqual(await box.offered(codexProvider), ["gpt-new", "gpt-old"]);
    assert.deepEqual(await box.fresh(codexProvider), ["gpt-new"]);
    assert.equal(agent.sent("turn/start").length, 1, "A look started a turn.");
    agent.go("go-on");
    const ended = await agent.idles("ses_held");
    assert.equal(ended.find(row => row.type === "idle").outcome, "succeeded");

    // OpenAI doesn't answer: Codex still names what it kept, from hours ago.
    fs.rmSync(said);
    const before = new Date(Date.now() - 3 * 3600_000);
    fs.utimesSync(kept, before, before);
    const own = path.join(agent.home, "run", "agents", "codex", "catalogs");
    for (const name of fs.readdirSync(own)) {
      fs.utimesSync(path.join(own, name), before, before);
    }
    const silent = await box.press(codexProvider);
    assert.equal(silent.tone, "warning", JSON.stringify(silent));
    assert.deepEqual(await box.offered(codexProvider), ["gpt-new", "gpt-old"]);
    const { rest } = await box.line(codexProvider);
    assert.ok(Date.now() - rest.since > 3600_000, "An unanswered look counted as a check.");
  } finally {
    agent.go("go-on");
    await agent.close();
  }
});

test("Grok's list counts as an answer only when xAI gave it", { timeout }, async () => {
  const agent = await scriptedAcp();
  agent.env.KUVO_TEST_NPM_REGISTRY = offline;
  try {
    const box = client(await agent.start(), agent.log);
    // Nobody answers: it names the models built into it.
    const silent = await box.press(acpProviders.grok);
    assert.equal(silent.tone, "warning", JSON.stringify(silent));

    write(path.join(agent.root, "acp-published.json"), JSON.stringify({ "grok-old": "Grok Old" }));
    assert.notEqual((await box.press(acpProviders.grok)).tone, "warning");
    assert.deepEqual(await box.offered(acpProviders.grok), ["grok-old"]);
    write(path.join(agent.root, "acp-published.json"), JSON.stringify({ "grok-old": "Grok Old", "grok-new": "Grok New" }));
    assert.equal((await box.press(acpProviders.grok)).tone, "plain");
    assert.deepEqual(await box.offered(acpProviders.grok), ["grok-new", "grok-old"]);
    assert.deepEqual(await box.fresh(acpProviders.grok), ["grok-new"]);
    assert.deepEqual(agent.sent("session/prompt"), [], "A look started a turn.");
  } finally {
    await agent.close();
  }
});

test("Antigravity lists its models in a conversation that's sent nothing", { timeout }, async () => {
  const agent = await scriptedAcp();
  agent.env.KUVO_TEST_NPM_REGISTRY = offline;
  const lists = (...ids) => {
    const models = JSON.stringify(ids.map(id => ({ modelId: id, name: id })));
    write(path.join(agent.root, "agy-models.json"), models);
    write(path.join(agent.root, "acp-models.json"), models);
  };
  try {
    lists("Fixture One");
    const box = client(await agent.start(), agent.log);
    assert.notEqual((await box.press(acpProviders.agy)).tone, "warning", agent.log());
    const before = await box.offered(acpProviders.agy);
    const known = await box.fresh(acpProviders.agy);
    lists("Fixture One", "Fixture Two");
    assert.equal((await box.press(acpProviders.agy)).tone, "plain");
    assert.equal((await box.offered(acpProviders.agy)).length, before.length + 1);
    assert.deepEqual((await box.fresh(acpProviders.agy)).filter(id => !known.includes(id)), ["Fixture Two"]);
    assert.deepEqual(agent.sent("session/prompt"), [], "A look started a turn.");
  } finally {
    await agent.close();
  }
});

test("Cursor's list stays, as old as it is, when its service doesn't answer", { timeout }, async () => {
  const agent = await scriptedCursor();
  const unavailable = path.join(agent.control, "models-unavailable");
  try {
    const box = client(await agent.start(), agent.log);
    assert.notEqual((await box.press(cursor)).tone, "warning");
    const listed = await box.offered(cursor);
    assert.ok(listed.length > 0);
    const { rest } = await box.line(cursor);

    write(unavailable, "");
    const silent = await box.press(cursor);
    assert.equal(silent.tone, "warning", JSON.stringify(silent));
    assert.deepEqual(await box.offered(cursor), listed);
    assert.equal((await box.line(cursor)).rest.since, rest.since);

    fs.rmSync(unavailable);
    write(path.join(agent.control, "models.json"), JSON.stringify([...listed.map(id => ({ id, displayName: id })), { id: "composer-3", displayName: "Composer 3" }]));
    await box.press(cursor);
    assert.deepEqual(await box.fresh(cursor), ["composer-3"]);
    assert.deepEqual(agent.sent(), [], "A look started a turn.");
  } finally {
    await agent.close();
  }
});

test("an agent's newer version is updated from the line, which then says what it brought or why it failed", { timeout }, async () => {
  const npm = await registry("2.0.0");
  const agent = await scriptedCodex();
  agent.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const said = path.join(agent.env.CODEX_HOME, "fixture-catalog.json");
  try {
    write(path.join(agent.root, "codex-version"), "1.0.0");
    write(said, listing("gpt-old"));
    write(path.join(agent.env.CODEX_HOME, "models_cache.json"), listing("gpt-old"));
    const box = client(await agent.start(), agent.log);
    const out = await box.press(codexProvider);
    assert.deepEqual([out.tone, out.action?.id, out.action?.providers], ["plain", "update", [codexProvider]], JSON.stringify(out));

    const update = async () => {
      await box.ask("POST", `kuvo/agents/api/kuvo/updates/${codexProvider}`, {});
      assert.equal((await box.line(codexProvider)).news.tone, "busy");
      return box.settled(codexProvider);
    };
    agent.go("codex-update-fails");
    const failed = await update();
    assert.deepEqual([failed.tone, failed.action?.id], ["warning", "update"], JSON.stringify(failed));

    fs.rmSync(path.join(agent.root, "codex-update-fails"));
    write(path.join(agent.root, "codex-update-to"), "2.0.0");
    write(said, listing("gpt-old", "gpt-new"));
    const done = await update();
    assert.deepEqual([done.tone, done.action], ["plain", undefined], JSON.stringify(done));
    assert.deepEqual(await box.fresh(codexProvider), ["gpt-new"]);
    assert.equal((await box.row(codexProvider)).version, "2.0.0");
  } finally {
    await agent.close();
    await npm.close();
  }
});

test("a check for updates says a version is the newest only when npm said so", { timeout }, async () => {
  const npm = await registry("1.0.0");
  const agent = await scriptedCodex();
  agent.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  let accounts;
  try {
    write(path.join(agent.root, "codex-version"), "1.0.0");
    const box = client(await agent.start(), agent.log);
    const check = async () => {
      await box.ask("POST", "kuvo/agents/check-updates", {});
      const under = (await box.row(codexProvider)).updateCheck;
      assert.ok(under, "The check doesn't show while it runs.");
      return until(async () => {
        const row = await box.row(codexProvider);
        return row.updateCheck?.state !== "checking" && row;
      }, "The check never ended.");
    };
    accounts = await box.accounts(codexProvider);
    await accounts.until(card => !card.busy && !card.current);
    assert.equal((await check()).updateCheck.state, "checked");
    assert.deepEqual(await accounts.until(card => card.current), { busy: false, current: true, failed: false, updates: false });
    npm.said.fails = true;
    const failed = await check();
    assert.equal(failed.updateCheck.state, "failed");
    // What was known stays, as it was.
    assert.equal(failed.latestVersion, "1.0.0");
    assert.deepEqual(await accounts.until(card => card.failed), { busy: false, current: false, failed: true, updates: false });
    npm.said.fails = false;
    npm.said.latest = "2.0.0";
    const out = await check();
    assert.deepEqual([out.updateCheck.state, out.outdated, out.updateAll], ["checked", true, true]);
    assert.deepEqual(await accounts.until(card => card.updates), { busy: false, current: false, failed: false, updates: true });
  } finally {
    accounts?.close();
    await agent.close();
    await npm.close();
  }
});

test("a version changed outside Kuvo is news at once, with nobody asking", { timeout }, async () => {
  const npm = await registry("1.0.0");
  const agent = await scriptedCodex();
  agent.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  try {
    write(path.join(agent.root, "codex-version"), "1.0.0");
    const listener = await agent.start();
    const box = client(listener, agent.log);
    const versions = () => agent.heard().filter(row => row.version).length;
    await until(() => versions() === 1, "Its version was never read.");
    await until(async () => (await box.row(codexProvider)).version === "1.0.0", "Its version never came.");
    // As its installer does in Terminal.
    write(path.join(agent.root, "codex-version"), "1.1.0");
    const name = process.platform === "win32" ? "codex.cmd" : "codex";
    fs.appendFileSync(path.join(agent.root, ".local", "bin", name), process.platform === "win32" ? "\r\n" : "\n");
    // (Read by itself: no request is made until then.)
    await until(() => versions() === 2, "The new version was never read.", 20000);
    await until(async () => (await box.row(codexProvider)).version === "1.1.0", "The new version isn't said.");
  } finally {
    await agent.close();
    await npm.close();
  }
});

/** The stand-in `program` as a release of its own: it says it's `version`, and each run of it is a line in `ran`
 * (`fixed`: started so that it can't update itself, by each agent's own switch). */
function release(program, version, ran) {
  const [shebang, ...rest] = program.split("\n");
  return [
    shebang,
    `require("node:fs").appendFileSync(${JSON.stringify(ran)}, JSON.stringify({ version: ${JSON.stringify(version)}, args: process.argv.slice(2), fixed: process.env.DISABLE_AUTOUPDATER === "1" || process.env.GROK_DISABLE_AUTOUPDATER === "1" || process.argv.includes("check_for_update_on_startup=false") }) + "\\n");`,
    `if (process.argv[2] === "--version") { console.log(${JSON.stringify(version)}); process.exit(0); }`,
    ...rest,
  ].join("\n");
}

const nodePlatform = `${process.platform}-${process.arch}`;
const codexTriple = `${process.arch === "arm64" ? "aarch64" : "x86_64"}-${process.platform === "darwin" ? "apple-darwin" : "unknown-linux-musl"}`;
const musl = process.platform === "linux" && !process.report.getReport().header.glibcVersionRuntime ? "-musl" : "";

/** Each agent with early versions: where it's found, how it's released, and the tag they're on. */
const early = [
  {
    provider: claude, npm: "@anthropic-ai/claude-code", tag: "next", versions: ["1.1.0", "1.2.0"],
    start: env => scriptedClaude({ env }),
    installed: agent => path.join(agent.env.HOME, ".local", "bin", "claude"),
    packed: version => [`@anthropic-ai/claude-code-${nodePlatform}${musl}`, version, "package/claude"],
    seed: (agent, id) => agent.seed(id, { model: "opus" }),
  },
  {
    provider: codexProvider, npm: "@openai/codex", tag: "alpha", versions: ["1.1.0-alpha.9", "1.1.0-alpha.10"],
    start: async env => {
      const agent = await scriptedCodex();
      Object.assign(agent.env, env);
      write(path.join(agent.env.CODEX_HOME, "fixture-catalog.json"), listing("gpt-old"));
      write(path.join(agent.env.CODEX_HOME, "models_cache.json"), listing("gpt-old"));
      return agent;
    },
    installed: agent => path.join(agent.root, ".local", "bin", "codex"),
    packed: version => ["@openai/codex", `${version}-${nodePlatform}`, `package/vendor/${codexTriple}/bin/codex`],
    seed: (agent, id) => agent.seed(id, { model: "gpt-old" }),
  },
  {
    provider: acpProviders.grok, npm: "@xai-official/grok", tag: "alpha", versions: ["1.1.0-alpha.9", "1.1.0-alpha.10"],
    start: async env => {
      const agent = await scriptedAcp({ names: ["grok"], agy: false, env: () => env });
      write(path.join(agent.root, "acp-published.json"), JSON.stringify({ "grok-old": "Grok Old" }));
      return agent;
    },
    installed: agent => path.join(agent.root, ".local", "bin", "grok"),
    packed: version => [`@xai-official/grok-${nodePlatform}`, version, "package/bin/grok.br"],
    seed: (agent, id) => agent.seed(id, acpProviders.grok),
  },
];

for (const kind of early) {
  test(`an early version of ${kind.npm} is Kuvo's own copy, used for everything until it's left`, { timeout, skip: process.platform === "win32" && "a stand-in program isn't an .exe" }, async () => {
    const npm = await registry("1.0.0", kind.npm);
    const [first, second] = kind.versions;
    npm.said[kind.tag] = first;
    const agent = await kind.start({ KUVO_TEST_NPM_REGISTRY: npm.url });
    const ran = path.join(agent.env.HOME, "ran.jsonl");
    const installed = kind.installed(agent);
    const program = fs.readFileSync(installed, "utf8");
    fs.writeFileSync(installed, release(program, "1.0.0", ran));
    const before = fs.readFileSync(installed);
    for (const version of kind.versions) {
      const [name, named, file] = kind.packed(version);
      const text = release(program, version, ran);
      npm.publish(name, named, { [file]: file.endsWith(".br") ? zlib.brotliCompressSync(text) : text }, agent.env.HOME);
    }
    // What ran since, but for being asked its version (which the installed one still is).
    const runs = () => {
      const lines = fs.readFileSync(ran, "utf8").trim().split("\n").filter(Boolean).map(line => JSON.parse(line));
      fs.writeFileSync(ran, "");
      return lines.filter(line => line.args[0] !== "--version");
    };
    try {
      // Agents may update themselves here: Kuvo's own copy keeps its version all the same.
      write(path.join(agent.home, "box", "agents-update-themselves.json"), "true");
      const box = client(await agent.start(), agent.log);
      const choose = what => box.ask("POST", "kuvo/agents/early-versions", { provider: kind.provider, do: what });
      const now = version => until(async () => {
        const row = await box.row(kind.provider);
        return row.version === version && row.programUpdate?.state !== "updating" && row;
      }, () => `It never came to ${version}.\n${agent.log()}`, 30000);
      const turn = async id => {
        kind.seed(agent, id);
        await agent.prompt(id, "hello");
        const rows = await agent.idles(id);
        assert.equal(rows.find(row => row.type === "idle").outcome, "succeeded", agent.log());
      };

      // Its card in Settings, as a person sees it.
      const shown = async is => {
        const page = await box.accounts(kind.provider);
        try {
          await page.until((_, card) => is(card.value.chip, card.actions.map(action => action.id)));
        } finally {
          page.close();
        }
      };

      const row = await now("1.0.0");
      await shown((chip, offers) => !chip && !offers.includes("goBack"));
      assert.deepEqual([row.earlyVersions, row.early, row.goBack], [false, undefined, undefined]);
      const offered = await box.press(kind.provider);
      assert.deepEqual([offered.action?.id, offered.action?.providers], ["getEarly", [kind.provider]], JSON.stringify(offered));
      assert.ok(!npm.asked.some(url => url.endsWith(".tgz")), "One was downloaded before anyone asked for it.");

      await choose("get");
      const taken = await now(first);
      assert.deepEqual([taken.earlyVersions, taken.early, taken.goBack], [false, true, "1.0.0"]);
      await shown((chip, offers) => chip && offers.includes("goBack"));
      runs();
      await turn("ses_early");
      await box.press(kind.provider);
      const used = runs();
      assert.ok(used.length > 0, "Nothing ran.");
      assert.deepEqual([...new Set(used.map(line => line.version))], [first], JSON.stringify(used));
      const conversations = used.filter(line => ["stream-json", "app-server", "stdio"].some(arg => line.args.includes(arg)));
      assert.ok(conversations.length > 0 && conversations.every(line => line.fixed), JSON.stringify(used));
      assert.deepEqual(fs.readFileSync(installed), before, "The installed program was changed.");

      // A restart keeps it. Chosen for the agents in Settings, the next one comes by itself.
      await agent.stop();
      const again = client(await agent.start(), agent.log);
      Object.assign(box, again);
      await now(first);
      npm.said[kind.tag] = second;
      const page = async (method, body) => {
        const said = await box.ask(method, "kuvo/settings/updates", body);
        return said.groups.flatMap(group => group.rows).find(row => row.id === "agent-versions");
      };
      const choice = await page("GET");
      assert.equal(choice.value, "itself");
      assert.equal((await page("PATCH", { row: choice.id, was: choice.revision, value: "early" })).value, "early");
      assert.equal((await now(second)).earlyVersions, true);

      // Back to the installed one, which needs nothing from npm.
      npm.asked.length = 0;
      npm.said.fails = true;
      await choose("back");
      const normal = await now("1.0.0");
      assert.deepEqual([normal.earlyVersions, normal.early, normal.goBack], [false, undefined, undefined]);
      await shown((chip, offers) => !chip && !offers.includes("goBack"));
      assert.equal((await page("GET")).value, "early", "The others still get theirs.");
      assert.ok(!npm.asked.some(url => url.endsWith(".tgz")), JSON.stringify(npm.asked));
      runs();
      await turn("ses_normal");
      assert.deepEqual([...new Set(runs().map(line => line.version))], ["1.0.0"]);
      assert.deepEqual(fs.readFileSync(installed), before, "The installed program was changed.");
    } finally {
      await agent.close();
      await npm.close();
    }
  });
}

test("an agent with no early versions has none to take", { timeout }, async () => {
  const agent = await scriptedAcp({ names: ["agy"], grok: false });
  agent.env.KUVO_TEST_NPM_REGISTRY = offline;
  try {
    const answer = await request(await agent.start(), "POST", "kuvo/agents/early-versions", { provider: acpProviders.agy, do: "get" }, headers);
    assert.equal(answer.status, 404, answer.text);
  } finally {
    await agent.close();
  }
});
