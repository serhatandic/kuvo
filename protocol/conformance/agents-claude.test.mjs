// Both resident binaries read a private Claude account and speak to the same stand-in CLI.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { seedClaudeAuth } from "./stand-ins/claude-stand-in.mjs";
import {
  assertPreservedParentTranscript, claudeEnvironment, headers, heldClaude, keptListener, provider, result, seedSession,
  stopFixtureHolders, stopPids, streams, texts, toolCalls, toolResult, transcript, twoReleases,
} from "./claude.mjs";
import {
  boxBinary, boxCommand, isolatedEnv, localRelay, openLine, privateHome, readJSON, request, scratch,
  startBox, until, write,
} from "./adapter.mjs";

const picker = "kuvo/models/offered?refresh=1";
const warmSession = "ses_claude_catalog";
async function warmCatalog(listener) {
  const route = `kuvo/agents/api/session/${warmSession}`;
  const sent = await request(listener,"POST",route+"/prompt",{id:"msg_catalog",text:"Hello."},headers,45000);
  assert.equal(sent.status,200,sent.text);
  await until(async () => (await transcript(listener, route)).some(row=>row.type==="idle"), "The catalog turn never ended.");
  // Discovery starts after delivery. Wait for its result through a passive read,
  // without starting a new probe by opening the picker.
  await until(async () => {
    const answer = await request(listener, "GET", "kuvo/models/offered", undefined, headers);
    // The default aliases are already visible while this account is in listing.
    return answer.json?.models?.some(model => model.providerID === provider && !model.provisional)
      && !answer.json.listing?.includes(provider);
  }, "The first turn never warmed the Claude catalog.");
}
const seedWarm = home => seedSession(home,warmSession);

test("account and model reads ask Claude only once for the login end without starting a session", {timeout:60000}, async t => {
  await withClaude(t, {}, async (listener,_home,env) => {
    const pickerAnswer = await request(listener,"GET","kuvo/models/offered",undefined,headers);
    assert.equal(pickerAnswer.status,200,pickerAnswer.text);
    assert.ok(pickerAnswer.json.models.some(model=>model.providerID===provider&&model.id==="opus"));
    const accounts=await request(listener,"GET","kuvo/agents/api/integration",undefined,headers);
    assert.equal(accounts.status,200,accounts.text);
    const launched=path.join(env.HOME,"claude-processes.jsonl");
    const processes=fs.existsSync(launched)?fs.readFileSync(launched,"utf8").trim().split("\n").map(JSON.parse):[];
    const commands = processes.filter(process => process.args[0] !== "--version");
    assert.equal(commands.length, 1);
    assert.deepEqual(commands[0].args, ["auth","status","--json"]);
    await request(listener,"GET","kuvo/agents/api/integration?fresh=1",undefined,headers);
    await request(listener,"GET","kuvo/agents/api/integration?passive=1",undefined,headers);
    const after = fs.readFileSync(launched,"utf8").trim().split("\n").map(JSON.parse);
    assert.equal(after.filter(line => line.args[0] !== "--version").length, 1);
  });
});

// The fixture supplies its own profile shell and never reads the user's real shell files.
for (const restart of [false, true]) test(
  restart ? "a restarted box finds an agent added to the login shell PATH" : "refreshing accounts finds an agent added to the login shell PATH",
  { timeout: 60000, skip: process.platform === "win32" },
  async t => {
    await withClaude(t, {}, async (listener, _home, env, startAgain) => {
      const installed = async (box, fresh = false) => {
        const answer = await request(box, "GET", "kuvo/agents/api/integration" + (fresh ? "?fresh=1" : ""), undefined, headers);
        assert.equal(answer.status, 200, answer.text);
        const row = answer.json.data.find(each => each.id === provider);
        assert.ok(row, answer.text);
        return row.metadata.installed;
      };
      assert.equal(await installed(listener), false);
      write(path.join(env.HOME, "profile-path"), fs.readFileSync(path.join(env.HOME, "fixture-path"), "utf8"));
      assert.equal(await installed(restart ? await startAgain() : listener, !restart), true);
    }, (_home, env) => {
      const fixtureBin = env.PATH.split(path.delimiter)[0];
      const profileBin = path.join(env.HOME, "profile-bin");
      fs.renameSync(fixtureBin, profileBin);
      write(path.join(env.HOME, "fixture-path"), profileBin + ":/usr/bin:/bin");
      env.PATH = "/usr/bin:/bin";
      write(path.join(env.HOME, "profile-path"), env.PATH);
      env.SHELL = path.join(env.HOME, "profile-shell");
      write(env.SHELL, '#!/bin/sh\nexport PATH="$(/bin/cat "$HOME/profile-path")"\nexec /bin/sh -c "$2"\n');
      fs.chmodSync(env.SHELL, 0o755);
    });
  }
);

for (const restart of [false, true]) test(
  restart ? "a restarted box forgets an agent removed from the login shell PATH" : "refreshing accounts forgets an agent removed from the login shell PATH",
  { timeout: 60000, skip: process.platform === "win32" },
  async t => {
    await withClaude(t, {}, async (listener, _home, env, startAgain) => {
      const installed = async (box, fresh = false) => {
        const answer = await request(box, "GET", "kuvo/agents/api/integration" + (fresh ? "?fresh=1" : ""), undefined, headers);
        assert.equal(answer.status, 200, answer.text);
        const row = answer.json.data.find(each => each.id === provider);
        assert.ok(row, answer.text);
        return row.metadata.installed;
      };
      assert.equal(await installed(listener), true);
      // Removing a profile's PATH addition leaves the shell inheriting its starting PATH.
      write(path.join(env.HOME, "profile-path"), "");
      assert.equal(await installed(restart ? await startAgain() : listener, !restart), false);
    }, (_home, env) => {
      const fixtureBin = env.PATH.split(path.delimiter)[0];
      const profileBin = path.join(env.HOME, "profile-bin");
      fs.renameSync(fixtureBin, profileBin);
      env.PATH = profileBin + ":/usr/bin:/bin";
      write(path.join(env.HOME, "profile-path"), profileBin);
      env.SHELL = path.join(env.HOME, "profile-shell");
      write(env.SHELL, '#!/bin/sh\nadded="$(/bin/cat "$HOME/profile-path")"\n[ -z "$added" ] || export PATH="$added:$PATH"\nexec /bin/sh -c "$2"\n');
      fs.chmodSync(env.SHELL, 0o755);
    });
  }
);

test("Claude's definitive model and window catalog is kept through a restart", {timeout:60000}, async t => {
  await withClaude(t, {turns:true}, async (listener,home,env,restart) => {
    await warmCatalog(listener);
    await until(() => fs.existsSync(path.join(home, "run/agents/claude/catalogs/default.json")), "The model and window catalog was never saved.");
    // A completed turn also asks Claude for its plan usage. Count that process
    // before the restart, not as a new catalog probe after it.
    const heard=path.join(env.HOME,"claude-heard.jsonl");
    await until(()=>fs.readFileSync(heard,"utf8").split("\n").slice(0, -1).map(JSON.parse)
      .some(row=>row.request?.subtype==="get_usage"),"The completed turn did not request its plan usage.");
    const models=async box=>(await request(box,"GET",picker,undefined,headers)).json.models.filter(model=>model.providerID===provider);
    const before=await models(listener);
    assert.ok(before.length&&before.every(model=>!model.provisional));
    const launched=path.join(env.HOME,"claude-processes.jsonl");
    const reads=()=>fs.readFileSync(launched,"utf8").split("\n").slice(0, -1).map(JSON.parse).filter(process=>process.args[0]!=="--version" && process.args.join(" ")!=="auth status --json").length;
    const count=reads();
    assert.deepEqual(await models(await restart()),before);
    assert.equal(reads(),count);
  },seedWarm);
});

const opus = { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5" };
const haiku = { value: "haiku", resolvedModel: "claude-haiku-5-5", displayName: "Haiku 5.5" };
const defaultFor = model => ({ ...model, value: "default", displayName: "Default (recommended)" });

test("opening the picker refreshes an old Claude list for the same sign-in", { timeout: 60000 }, async t => {
  await withClaude(t, { turns: true, catalog: [opus] }, async (listener, home, env, restart) => {
    await warmCatalog(listener);
    // The turn also launches a usage read. Let it initialize before changing the CLI's list.
    const heard = path.join(env.HOME, "claude-heard.jsonl");
    await until(() => fs.readFileSync(heard, "utf8").split("\n").slice(0, -1).map(JSON.parse)
      .some(row => row.request?.subtype === "get_usage"), "The completed turn did not request its plan usage.");
    const saved = path.join(home, "run/agents/claude/catalogs/default.json");
    await until(() => fs.existsSync(saved), "The model and window catalog was never saved.");
    const yesterday = new Date(Date.now() - 86_400_000);
    fs.utimesSync(saved, yesterday, yesterday);
    const models = [opus, { value: "fable", displayName: "Fable 5.2" }];
    write(path.join(env.HOME, "claude-catalog.json"), JSON.stringify({ models, until: "list-goes" }));
    const box = await restart();
    const names = async route => {
      const answer = await request(box, "GET", route, undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.models.filter(row => row.providerID === provider).map(row => row.name).sort();
    };
    try {
      assert.deepEqual(await names(picker), ["Opus 5.5"]);
      await until(() => fs.existsSync(path.join(env.HOME, "claude-catalog-waiting")), "The picker reused an old list without checking Claude.", 5000);
    } finally {
      write(path.join(env.HOME, "list-goes"), "");
    }
    const updated = await until(async () => {
      const list = await names("kuvo/models/offered");
      return list.includes("Fable 5.2") && list;
    }, "The refreshed list never appeared.");
    assert.deepEqual(updated, ["Fable 5.2", "Opus 5.5"]);
  }, seedWarm);
});

test("opening the picker discovers the default Claude account's versioned models before its first turn", { timeout: 60000 }, async t => {
  await withClaude(t, {}, async (listener, _home, env) => {
    const file = name => path.join(env.HOME, name);
    const fable = { value: "fable", resolvedModel: "claude-fable-5-2", displayName: "Fable 5.2" };
    const older = { value: "claude-fable-5-1", displayName: "Fable 5.1", overflow: true };
    write(file("claude-catalog.json"), JSON.stringify({ models: [defaultFor(opus), opus, fable, haiku, older], until: "list-goes" }));
    const offered = async route => {
      const answer = await request(listener, "GET", route, undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    };
    const rows = answer => answer.models.filter(row => row.providerID === provider);
    try {
      const opening = await offered(picker);
      assert.deepEqual(rows(opening).map(row => row.name).sort(), ["Haiku", "Opus", "Sonnet"]);
      assert.equal(opening.unavailable?.find(row => row.id === provider)?.state, "reading");
      await until(() => fs.existsSync(file("claude-catalog-waiting")), "The picker never asked Claude for its models.");
    } finally {
      write(file("list-goes"), "");
    }
    const ready = await until(async () => {
      const answer = await offered("kuvo/models/offered");
      return rows(answer).some(row => row.id === "fable") && answer;
    }, "The open picker never received the account's models.");
    assert.deepEqual(rows(ready).map(row => [row.id, row.name]).sort(), [
      ["claude-fable-5-1", "Fable 5.1"], ["fable", "Fable 5.2"], ["haiku", "Haiku 5.5"], ["opus", "Opus 5.5"],
    ]);
    assert.ok(!ready.unavailable?.some(row => row.id === provider));
    assert.ok(!ready.listing?.includes(provider));
  });
});

const scenarios = [
  ["a plain Claude alias takes its version from the resolved model", {
    catalog: [defaultFor(opus), { ...opus, displayName: "Opus" },
      { value: "fable", displayName: "Fable", resolvedModel: "claude-fable-5-2" }],
  }, [
    ["fable", "Fable 5.2", []], ["opus", "Opus 5.5", ["default"]],
  ]],
  ["account default is an alias of the model Claude names", { stands: "sonnet" }, [
    ["opus", "Opus 5.5", []], ["sonnet", "Sonnet 5.5", ["default"]],
  ]],
  ["an otherwise unlisted default has its concrete name and ID", {
    catalog: [defaultFor(haiku), opus],
  }, [
    ["claude-haiku-5-5", "Haiku 5.5", ["default"]], ["opus", "Opus 5.5", []],
  ]],
  ["a signed-out Claude Code does not offer models", { signedIn: false }, []],
];

for (const [name, fixture, expected] of scenarios) {
  test(name, { timeout: 60000 }, async t => {
    await withClaude(t, { ...fixture, turns:true }, async listener => {
      if (fixture.signedIn !== false) await warmCatalog(listener);
      const answer = await request(listener, "GET", picker, undefined, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.known.agents, true, answer.text);
      assert.ok(!answer.json.listing?.includes(provider), answer.text);
      const models = answer.json.models.filter(model => model.providerID === provider)
        .sort((a, b) => a.id.localeCompare(b.id));
      assert.deepEqual(models.map(model => [model.id, model.name, model.aliases ?? []]), expected);
      assert.ok(models.every(model => !model.provisional));
    }, seedWarm);
  });
}

const oauth = "kuvo/agents/api/integration/claude-code/connect/oauth";

test("Claude accepts a pasted sign-in code, then offers that account's models", { timeout: 60000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, _home, env) => {
    const started = await request(listener, "POST", oauth, { methodID: "console", remote: true }, headers, 20000);
    assert.equal(started.status, 200, started.text);
    const { attemptID, url, mode, acceptsCode } = started.json.data;
    assert.ok(attemptID);
    assert.equal(url, "https://claude.example.test/sign-in");
    assert.equal(mode, "code");
    assert.equal(acceptsCode, true);
    const bad = await request(listener, "POST", `${oauth}/${attemptID}/complete`, { code: "wrong" }, headers);
    assert.ok(bad.status >= 400, bad.text);
    const done = await request(listener, "POST", `${oauth}/${attemptID}/complete`, { code: "fixture-code" }, headers);
    assert.equal(done.status, 200, done.text);
    await until(async () => {
      const checked = await request(listener, "GET", `${oauth}/${attemptID}`, undefined, headers);
      return checked.json?.data?.status === "complete";
    }, "The Claude sign-in did not finish.");
    assert.equal(fs.readFileSync(path.join(env.HOME, "fixture-signed-in"), "utf8"), "--console");
    const offered = await request(listener, "GET", picker, undefined, headers, 45000);
    assert.equal(offered.status, 200, offered.text);
    assert.ok(offered.json.models.some(model => model.providerID === provider && model.id === "opus"));
  });
});

test("the app's sign-in action reaches a coding agent's account: a pasted code finishes Claude's sign-in, and Cancel ends another", { timeout: 60000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, _home, env) => {
    const action = (body) => request(listener, "POST", "kuvo/sign-in/action?integration=claude-code&agents=1", body, headers, 20000);
    const start = async () => {
      const started = await request(listener, "POST", oauth, { methodID: "console", remote: true }, headers, 20000);
      assert.equal(started.status, 200, started.text);
      return started.json.data.attemptID;
    };
    const first = await start();
    const bad = await action({ action: "complete", attempt: first, code: "wrong" });
    assert.ok(bad.status >= 400 && bad.status !== 404, bad.status + " " + bad.text);
    const done = await action({ action: "complete", attempt: first, code: "fixture-code" });
    assert.equal(done.status, 200, done.text);
    // (Followed as the app follows it.)
    await until(async () => (await request(listener, "GET", `kuvo/sign-in/status?integration=claude-code&agents=1&attempt=${first}`, undefined, headers)).json?.status === "complete",
      "The Claude sign-in was never said to be finished.");
    assert.equal(fs.readFileSync(path.join(env.HOME, "fixture-signed-in"), "utf8"), "--console");
    const second = await start();
    const cancelled = await action({ action: "cancel", attempt: second });
    assert.equal(cancelled.status, 200, cancelled.text);
    const vague = await action({ action: "complete", attempt: second });
    assert.deepEqual([vague.status, vague.json?.message], [400, "Name the sign-in action and what it needs."]);
  });
});

test("cancel a Claude account's sign-in before removing it, and its process ends", { timeout: 60000 }, async t => {
  const added = "claude-code@work";
  const route = `kuvo/agents/api/integration/${encodeURIComponent(added)}/connect/oauth`;
  await withClaude(t, { signedIn: false }, async (listener, _home, env) => {
    let pid;
    const alive = () => {
      try { process.kill(pid, 0); return true; } catch { return false; }
    };
    try {
      const started = await request(listener, "POST", route, { methodID: "console", remote: true }, headers, 20000);
      assert.equal(started.status, 200, started.text);
      const launched = fs.readFileSync(path.join(env.HOME, "claude-processes.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
      pid = launched.find(line => line.args?.[0] === "auth" && line.args?.[1] === "login")?.pid;
      assert.ok(pid && alive(), "The sign-in process was not started.");
      const remove = () => request(listener, "DELETE", `kuvo/agents/api/kuvo/accounts/${encodeURIComponent(added)}`, undefined, headers);
      // A saved account can't be erased under a live credential writer.
      const refused = await remove();
      assert.deepEqual([refused.status, refused.json.message], [400, "Finish or cancel the sign-in for this account first."]);
      const cancelled = await request(listener, "DELETE", `${route}/${started.json.data.attemptID}`, undefined, headers);
      assert.equal(cancelled.status, 200, cancelled.text);
      assert.ok(!alive(), "Cancel returned while the sign-in process was still running.");
      const removed = await remove();
      assert.equal(removed.status, 200, removed.text);
      const accounts = await request(listener, "GET", "kuvo/agents/api/integration", undefined, headers);
      assert.equal(accounts.status, 200, accounts.text);
      assert.ok(!accounts.json.data.some(row => row.id === added), "The account was not removed.");
    } finally {
      if (pid && alive()) await stopPids([pid]); // Only this fixture's own child.
    }
  }, home => {
    write(path.join(home, "agents/accounts.json"), JSON.stringify([{formatVersion: 1}, {kind:"claude",id:"work",label:"Work"}]));
    fs.mkdirSync(path.join(home, "agents/claude/accounts/work"), {recursive:true});
  });
});

// Claude Code's models as an account lists them: its default (Opus), Opus, Haiku, and Opus with a
// million tokens.
const listedModels = [
  { value: "default", resolvedModel: "claude-opus-5-5", displayName: "Default (recommended)", description: "Opus 5.5 · Most capable" },
  { value: "opus", resolvedModel: "claude-opus-5-5", displayName: "Opus 5.5", description: "Opus 5.5 · Most capable" },
  { value: "claude-haiku-4-5", displayName: "Haiku 4.5", description: "Haiku 4.5 · Fast" },
  { value: "opus[1m]", resolvedModel: "claude-opus-5-5[1m]", displayName: "Opus 5.5 (1M)", description: "Opus 5.5 with 1M context" },
];

/** How much each conversation's model holds, as its Claude Code is started with "never summarize"
 * (only a model of 900,000 tokens or more goes without), once Claude Code has listed its models. */
async function heldBy(listener, env, sessions) {
  await warmCatalog(listener);
  await until(async () => {
    const answer = await request(listener, "GET", picker, undefined, headers, 45000);
    return answer.json?.models?.some(model => model.providerID === provider && model.id === "claude-haiku-4-5" && !model.provisional);
  }, "Claude Code never listed its models.", 45000);
  const heard = () => fs.readFileSync(path.join(env.HOME, "claude-heard.jsonl"), "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line));
  const held = {};
  for (const [session, model] of Object.entries(sessions)) {
    const route = `kuvo/agents/api/session/${session}`;
    const sent = await request(listener, "POST", route + "/prompt", { id: `msg_${session.slice(4)}`, text: `go ${session}` }, headers, 45000);
    assert.equal(sent.status, 200, sent.text);
    await until(async () => (await transcript(listener, route)).some(row => row.type === "idle"), `${model}'s turn never ended.`);
    const pid = heard().find(line => line.type === "user" && line.message?.content?.some(part => part.text?.startsWith(`go ${session}`)))?.pid;
    const launched = heard().find(line => line.argv && line.pid === pid);
    held[model] = launched.env.DISABLE_AUTO_COMPACT === "1" ? "never" : launched.env.CLAUDE_CODE_AUTO_COMPACT_WINDOW;
  }
  return held;
}

const windowSessions = { ses_window_opus: "opus", ses_window_haiku: "claude-haiku-4-5", ses_window_million: "opus[1m]" };
const seedWindows = (catalog) => (home, env) => {
  seedWarm(home);
  for (const [session, model] of Object.entries(windowSessions)) seedSession(home, session, { model });
  write(path.join(home, "box", "conversation-compaction.json"), JSON.stringify("never"));
  write(path.join(env.HOME, "claude-catalog.json"), JSON.stringify(catalog));
};

test("each model holds what Claude Code says it does on your plan, which its list doesn't say", { timeout: 90000 }, async t => {
  await withClaude(t, { turns: true }, async (listener, _home, env) => {
    assert.deepEqual(await heldBy(listener, env, windowSessions), { opus: "never", "claude-haiku-4-5": "433000", "opus[1m]": "never" });
  }, seedWindows({ models: listedModels, windows: { default: 1_000_000, "claude-haiku-4-5": 200_000, "opus[1m]": 1_000_000 } }));
});

test("what Claude Code said a model holds as a turn ended counts for the next conversation on it", { timeout: 90000 }, async t => {
  await withClaude(t, { turns: true }, async (listener, home, env) => {
    await warmCatalog(listener);
    await until(async () => {
      const answer = await request(listener, "GET", picker, undefined, headers, 45000);
      return answer.json?.models?.some(model => model.providerID === provider && model.id === "claude-haiku-4-5" && !model.provisional);
    }, "Claude Code never listed its models.", 45000);
    // The first turn's end says how much Haiku holds; the second's says nothing of it.
    const reply = more => [
      ...streams("$UUID", [{ type: "text", text: "Hi." }], { input: 100, read: 9_000, write: 0, output: 5 }),
      result(["$UUID"], "success", more),
    ];
    write(path.join(env.HOME, "claude-script.json"), JSON.stringify({
      "go ses_window_haiku": reply({ modelUsage: { "claude-haiku-4-5": { contextWindow: 444_000 } } }),
      "go ses_window_haiku_two": reply(),
    }));
    const kept = async session => {
      const route = `kuvo/agents/api/session/${session}`;
      const sent = await request(listener, "POST", route + "/prompt", { id: `msg_${session.slice(4)}`, text: `go ${session}` }, headers, 45000);
      assert.equal(sent.status, 200, sent.text);
      await until(async () => (await transcript(listener, route)).some(row => row.type === "idle"), "The turn never ended.");
      return until(() => {
        const saved = readJSON(path.join(home, "agents/sessions", session, "session.json"));
        return saved.context?.used && saved.context;
      }, "The turn's context was never kept.");
    };
    assert.equal((await kept("ses_window_haiku")).window, 444_000);
    assert.equal((await kept("ses_window_haiku_two")).window, 444_000);
  }, (home, env) => {
    seedWindows({ models: listedModels })(home, env);
    seedSession(home, "ses_window_haiku_two", { model: "claude-haiku-4-5" });
  });
});

test("an older Claude Code that doesn't say how much each holds: as its list says", { timeout: 90000 }, async t => {
  await withClaude(t, { turns: true }, async (listener, _home, env) => {
    assert.deepEqual(await heldBy(listener, env, windowSessions), { opus: "433000", "claude-haiku-4-5": "433000", "opus[1m]": "never" });
  }, seedWindows({ models: listedModels }));
});

test("before Claude Code has listed its models, the usual ones still answer to its default", { timeout: 90000 }, async t => {
  await withClaude(t, {}, async (listener, _home, env) => {
    try {
      const offered = await until(async () => {
        const answer = await request(listener, "GET", "kuvo/models/offered", undefined, headers, 20000);
        const models = answer.json?.models?.filter(model => model.providerID === provider) ?? [];
        return models.length && models;
      }, "Claude Code's usual models were never offered.");
      assert.deepEqual(offered.filter(model => model.aliases?.includes("default")).map(model => model.id), ["opus"]);
      assert.ok(!offered.some(model => model.id === "default" || /default/i.test(model.name)), JSON.stringify(offered));
    } finally {
      write(path.join(env.HOME, "list-goes"), "");
    }
  }, (_home, env) => write(path.join(env.HOME, "claude-catalog.json"), JSON.stringify({ models: listedModels, until: "list-goes" })));
});

test("a session already on its default goes on: Claude Code's own default is what it runs", { timeout: 90000 }, async t => {
  const session = "ses_claude_default";
  const route = `kuvo/agents/api/session/${session}`;
  await withClaude(t, { turns: true }, async (listener, _home, env) => {
    const sent = await request(listener, "POST", route + "/prompt", { id: "msg_on_default", text: "go" }, headers, 45000);
    assert.equal(sent.status, 200, sent.text);
    const rows = await until(async () => {
      const rows = await transcript(listener, route);
      return rows.some(row => row.type === "idle") && rows;
    }, "The turn never ended.");
    assert.equal(rows.find(row => row.type === "idle").outcome, "succeeded");
    const heard = fs.readFileSync(path.join(env.HOME, "claude-heard.jsonl"), "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line));
    const pid = heard.find(line => line.type === "user")?.pid;
    // Never told which model: Claude Code runs its own default.
    assert.ok(!heard.some(line => line.pid === pid && (line.request?.subtype === "set_model" && line.request.model
      || line.argv?.some(arg => arg.startsWith("--model")))), JSON.stringify(heard.filter(line => line.pid === pid)));
    assert.equal(readJSON(path.join(_home, "agents/sessions", session, "session.json")).model.id, "default");
  }, home => seedSession(home, session, { model: "default" }));
});

/** Signs Claude Code in with a pasted code, as you would on a computer you reach remotely. */
async function signInClaude(listener, route = oauth) {
  const started = await request(listener, "POST", route, { methodID: "claudeai", remote: true }, headers, 20000);
  assert.equal(started.status, 200, started.text);
  const { attemptID } = started.json.data;
  const done = await request(listener, "POST", `${route}/${attemptID}/complete`, { code: "fixture-code" }, headers);
  assert.equal(done.status, 200, done.text);
  await until(async () => (await request(listener, "GET", `${route}/${attemptID}`, undefined, headers)).json?.data?.status === "complete",
    "The Claude sign-in did not finish.");
}

test("the picker receives Claude's list before its context checks finish", { timeout: 60000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, _home, env) => {
    const catalog = path.join(env.HOME, "claude-catalog.json");
    write(catalog, JSON.stringify({ models: [opus], holdWindows: true }));
    await signInClaude(listener);
    await until(() => fs.existsSync(catalog + ".checking"), "Claude never began measuring context.");
    const answer = await request(listener, "GET", picker, undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json.models.filter(row => row.providerID === provider).map(row => row.name), ["Opus 5.5"]);
  });
});

for (const interrupted of [false, true]) test(
  interrupted ? "a second Claude account resumes interrupted discovery after restart"
    : "a second Claude account shows plain aliases with a state until its own list arrives",
  { timeout: 60000 }, async t => {
    await withClaude(t, {}, async (listener, _home, env, restart) => {
      // The CLI fixture serves one list at a time. Finish the default account's
      // discovery before switching the fixture to Work's different catalog.
      await request(listener, "GET", picker, undefined, headers);
      await until(() => fs.existsSync(path.join(_home, "run/agents/claude/catalogs/default.json")),
        "The default account never saved its list.");
      const add = await request(listener, "POST", "kuvo/agents/api/kuvo/accounts", { provider, label: "Work" }, headers);
      assert.equal(add.status, 200, add.text);
      const work = add.json.data.providerID;
      const file = name => path.join(env.HOME, name);
      const offered = async (fresh = false) => {
        const route = `kuvo/models/offered?session=${warmSession}${fresh ? "&refresh=1" : ""}`;
        const response = await request(listener, "GET", route, undefined, headers);
        assert.equal(response.status, 200, response.text);
        return response.json;
      };
      const rows = answer => answer.models.filter(row => row.providerID === work);
      write(file("claude-catalog.json"), JSON.stringify({
        models: [{ value: "fable", displayName: "Fable 5.2" }], until: "list-goes",
      }));
      let line;
      try {
        await signInClaude(listener, `kuvo/agents/api/integration/${encodeURIComponent(work)}/connect/oauth`);
        await until(() => fs.existsSync(file("claude-catalog-waiting")), "Sign-in never asked for Work's models.");
        if (interrupted) {
          listener = await restart();
          await offered(true);
        } else {
          const pending = await offered(true);
          assert.deepEqual(rows(pending).map(row => row.id).sort(), ["haiku", "opus", "sonnet"]);
          assert.ok(rows(pending).every(row => !/fallback/i.test(row.name)), JSON.stringify(rows(pending)));
          assert.equal(pending.unavailable?.find(row => row.id === work)?.state, "reading", JSON.stringify(pending.unavailable));
          assert.ok(pending.unavailable?.some(row => row.id === work), "an open picker must retry even if it misses the event");
          // A second client has the picker open. Its event stream must tell it to
          // re-read without switching accounts, closing the picker or signing in again.
          const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
          line = await openLine(listener, "?watch=" + watch);
          const frames = line.frames();
          const next = async type => {
            for (;;) {
              const { value, done } = await frames.next();
              assert.equal(done, false, `The line ended before ${type}`);
              if (value?.t === "agents" && value.d?.type === type) return;
            }
          };
          await next("server.connected");
          write(file("list-goes"), "");
          await next("model.updated");
          assert.deepEqual(rows(await offered()).map(row => row.id), ["fable"]);
        }
      } finally {
        line?.close();
        write(file("list-goes"), "");
      }
      const ready = await until(async () => {
        const answer = await offered();
        return rows(answer).some(row => row.id === "fable") && answer;
      }, "The session picker never received the second account's list.");
      assert.deepEqual(rows(ready).map(row => row.name), ["Fable 5.2"]);
      assert.ok(!ready.unavailable?.some(row => row.id === work));
      assert.ok(!ready.listing?.includes(work));
      assert.deepEqual(ready.models.filter(row => row.providerID === provider).map(row => row.name).sort(), ["Opus 5.5", "Sonnet 5.5"]);
      assert.deepEqual(rows(await offered(true)), rows(ready));
    }, seedWarm);
  }
);

test("signed out, the Claude Code a conversation has open goes: its next message starts another", { timeout: 90000 }, async t => {
  const session = "ses_claude_signed_out";
  const route = `kuvo/agents/api/session/${session}`;
  await withClaude(t, { signedIn: false, turns: true }, async (listener, _home, env) => {
    const heard = () => fs.readFileSync(path.join(env.HOME, "claude-heard.jsonl"), "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line));
    const took = text => heard().find(line => line.type === "user" && line.message?.content?.some(part => part.text?.startsWith(text)))?.pid;
    const answered = async (id, text, turns) => {
      const sent = await request(listener, "POST", route + "/prompt", { id, text }, headers, 45000);
      assert.equal(sent.status, 200, sent.text);
      await until(async () => (await transcript(listener, route)).filter(row => row.type === "idle").length === turns,
        "The Claude fixture did not finish its turn.");
    };
    await signInClaude(listener);
    await answered("msg_signed_out_first", "first", 1);
    const out = await request(listener, "POST", "kuvo/agents/api/integration/claude-code/disconnect", {}, headers, 20000);
    assert.equal(out.status, 200, out.text);
    await signInClaude(listener);
    await answered("msg_signed_out_again", "again", 2);
    assert.ok(took("first") && took("again"));
    assert.notEqual(took("again"), took("first"));
    const rows = await transcript(listener, route);
    assert.equal(rows.filter(row => row.type === "idle").at(-1).outcome, "succeeded");
  }, home => seedSession(home, session));
});

test("a new Claude account starts a new probe, and an old probe can't change its models", { timeout: 90000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, _home, env) => {
    const offered = async (query = "?refresh=1") => {
      const answer = await request(listener, "GET", `kuvo/models/offered${query}`, undefined, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.models.filter(model => model.providerID === provider).map(model => model.id).sort();
    };
    const signIn = () => signInClaude(listener);
    const catalog = value => write(path.join(env.HOME, "claude-catalog.json"), JSON.stringify(value));
    const marked = name => fs.existsSync(path.join(env.HOME, name));
    const model = (value, displayName) => ({ value, resolvedModel: `claude-${value}`, displayName });
    try {
      // The first account's models are asked for, and Claude Code takes its time to say.
      // Sign-in, not a picker read, starts discovery.
      catalog({ models: [model("old-model", "Old model")], until: "old-goes" });
      const old = signIn();
      await until(() => marked("claude-catalog-waiting"), "The first account's probe never started.");
      const probe = Number(fs.readFileSync(path.join(env.HOME, "claude-catalog-waiting"), "utf8"));
      const alive = () => { try { process.kill(probe, 0); return true; } catch { return false; } };
      // A read-only catalog probe must not hold the credential writer gate.
      await old;
      assert.ok(alive(), "The probe wasn't still waiting when sign-in completed.");
      // Meanwhile it signs out, and in as another account, with models of its own.
      const out = await request(listener, "POST", "kuvo/agents/api/integration/claude-code/disconnect", {}, headers, 20000);
      assert.equal(out.status, 200, out.text);
      assert.ok(!alive(), "Sign-out left the old catalog probe alive.");
      catalog({ models: [model("new-model", "New model")] });
      await signIn();
      await until(async () => JSON.stringify(await offered()) === JSON.stringify(["new-model"]),
        "The new account never listed its own models while the old probe was waiting.");
      // The old probe answers at last, or was stopped: what it says isn't this account's.
      write(path.join(env.HOME, "old-goes"), "");
      await until(() => marked("claude-catalog-answered") || !alive(), "The first account's probe neither answered nor stopped.");
      await old;
      await until(() => !alive(), "The old probe did not finish.");
      assert.deepEqual(await offered(""), ["new-model"]);
    } finally {
      write(path.join(env.HOME, "old-goes"), "");
    }
  });
});

test("the saved Claude Console account keeps its own directory and model access", { timeout: 60000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, home) => {
    const offered = await request(listener, "GET", picker, undefined, headers, 45000);
    assert.equal(offered.status, 200, offered.text);
    const rows = readJSON(path.join(home, "agents", "accounts.json")).filter(row => row.kind === "claude");
    assert.equal(rows.length, 1);
    const [row] = rows;
    assert.equal(row.folder, "claude/console");
    assert.equal(row.label, "Anthropic Console");
    const claude = offered.json.models.filter(model => model.providerID.startsWith(provider));
    assert.ok(claude.length > 0);
    assert.ok(claude.every(model => model.providerID === `${provider}@${row.id}`));
    const name = "Claude Code · Anthropic API key · Anthropic Console";
    assert.deepEqual(offered.json.providers.find(entry => entry.id === `${provider}@${row.id}`), {
      id: `${provider}@${row.id}`, label: "Anthropic Console", name,
      account: { agent: "claude", id: row.id, agentName: "Claude Code", name, shortName: "Anthropic API key · Anthropic Console" },
    });
    assert.equal(fs.readFileSync(path.join(home, "agents/claude/console/projects/kept"), "utf8"), "fixture transcript");
  }, home => {
    write(path.join(home, "agents/claude/console/projects/kept"), "fixture transcript");
    write(path.join(home, "agents/claude/console/fixture-signed-in"), "--console");
    seedClaudeAuth(home, path.join(home, "agents/claude/console"), "console_api_key");
    // macOS adopts an unindexed folder left by the old Console sign-in.
    if (process.platform !== "darwin") {
      write(path.join(home, "agents/accounts.json"), JSON.stringify([
        { kind: "claude", id: "console", folder: "claude/console", label: "Anthropic Console" },
      ]));
    }
  });
});

test("a saved setup token is replaced only when Claude reports its own sign-in", { timeout: 60000 }, async t => {
  await withClaude(t, { signedIn: false }, async (listener, home, env, restart) => {
    const token = path.join(home, "agents/claude/tokens/default.json");
    const before = await request(listener, "GET", picker, undefined, headers, 45000);
    assert.equal(before.status, 200, before.text);
    assert.ok(before.json.models.some(model => model.providerID === provider));
    assert.ok(fs.existsSync(token));
    write(path.join(env.HOME, "fixture-signed-in"), "--claudeai");
    seedClaudeAuth(env.HOME);
    const after = await request(await restart(), "GET", picker, undefined, headers, 45000);
    assert.equal(after.status, 200, after.text);
    assert.ok(after.json.models.some(model => model.providerID === provider));
    assert.equal(fs.existsSync(token), false);
  }, home => {
    write(path.join(home, "agents/claude/tokens/default.json"), '{"token":"sk-ant-oat01-fixture","made":1}');
  });
});

test("a saved Claude session receives a prompt through the resident", { timeout: 60000 }, async t => {
  const session = "ses_claude_fixture";
  const route = `kuvo/agents/api/session/${session}`;
  await withClaude(t, { turns: true }, async (listener, home) => {
    const started = await request(listener, "POST", route + "/prompt", {
      id: "msg_fixture_first", text: "hello",
    }, headers, 45000);
    assert.equal(started.status, 200, started.text);
    const rows = await until(async () => {
      const answer = await request(listener, "GET", route + "/message?order=asc", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      const rows = answer.json.data;
      return rows.at(-1)?.type === "idle" && rows;
    }, "The Claude fixture did not finish its turn.");
    assert.deepEqual(rows.map(row => row.type), ["user", "assistant", "idle"]);
    assert.equal(rows[1].content[0].text, "Claude fixture received hello");
    assert.equal(rows[2].outcome, "succeeded");
    const saved = readJSON(path.join(home, "agents/sessions", session, "agent.json"));
    assert.match((saved.threads?.[provider]?.state ?? saved).claudeSession, /^[a-f0-9-]{36}$/i);
  }, home => seedSession(home, session));
});

test("a Claude turn runs in a home the TypeScript beta left with its sandbox's marks", { timeout: 60000 }, async t => {
  const session = "ses_claude_beta_fence";
  const route = `kuvo/agents/api/session/${session}`;
  await withClaude(t, { turns: true }, async listener => {
    const started = await request(listener, "POST", route + "/prompt", { id: "msg_beta_fence", text: "hello" }, headers, 45000);
    assert.equal(started.status, 200, started.text);
    const rows = await until(async () => {
      const answer = await request(listener, "GET", route + "/message?order=asc", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data.at(-1)?.type === "idle" && answer.json.data;
    }, "The Claude fixture did not finish its turn.");
    assert.deepEqual(rows.at(-1).outcome, "succeeded", JSON.stringify(rows.at(-1)));
  }, (home, env) => {
    seedSession(home, session);
    // (As a computer has it: no switch turning the sandbox off.)
    delete env.KUVO_SANDBOX;
    // As the beta left them on its last run: its sandbox on and ready, by a process that's gone.
    write(path.join(home, "run", "fence", "on"), JSON.stringify({ pid: 2 ** 22 - 1, on: "beta" }));
    write(path.join(home, "run", "fence", "ready"), "");
  });
});

test("a saved Claude session in each agent's slot resumes its own conversation", { timeout: 60000 }, async t => {
  const session = "ses_claude_slots";
  const native = "6f1c2a4e-8b3d-4c5a-9e7f-0a1b2c3d4e5f";
  const route = `kuvo/agents/api/session/${session}`;
  const instruction = "Fixture-only instruction: use the seashell vocabulary.";
  const codex = { state: { codexThread: "thread-kept" } };
  await withClaude(t, { turns: true, nativeHistory: true }, async (listener, home, env) => {
    const started = await request(listener, "POST", route + "/prompt", {
      id: "msg_fixture_resumed", text: "hello again",
    }, headers, 45000);
    assert.equal(started.status, 200, started.text);
    const rows = await until(async () => {
      const rows = await transcript(listener, route);
      return rows.at(-1)?.type === "idle" && rows;
    }, "The Claude fixture did not finish its turn.");
    // The native log must retain the reminder sent to Claude; Kuvo displays its separately
    // saved user row instead. The stand-in writes the real-shaped JSONL prompt as received.
    const projects = path.join(env.HOME, ".claude", "projects");
    const nativeFiles = fs.readdirSync(projects).map(folder => path.join(projects, folder, native + ".jsonl")).filter(file => fs.existsSync(file));
    assert.equal(nativeFiles.length, 1);
    const entries = fs.readFileSync(nativeFiles[0], "utf8").trim().split("\n").map(JSON.parse);
    const nativePrompt = entries[0];
    assert.equal(nativePrompt.type, "user");
    assert.equal(nativePrompt.sessionId, native);
    const nativeText = nativePrompt.message.content.find(block => block.type === "text").text;
    assert.ok(nativeText.startsWith("<system-reminder>"), nativeText);
    assert.ok(nativeText.includes(instruction), nativeText);
    assert.ok(nativeText.endsWith("</system-reminder>\n\nhello again"), nativeText);

    assert.deepEqual(rows.filter(row => row.type === "user").map(row => [row.id, row.text]),
      [["msg_fixture_resumed", "hello again"]]);
    assert.equal(rows.find(row => row.type === "assistant")?.content[0].text,
      `Claude fixture received hello again in ${native}`);
    // A saved title stays the same; the search preview is the original user's words, not
    // the instructions. A search for the fixture-only instruction must find nothing.
    const listing = await until(async () => {
      const answer = await request(listener, "GET", "kuvo/sessions/list", undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.sessions?.[session];
    }, "The resumed session was not listed.");
    assert.equal(listing.title, "Claude fixture");
    const search = async text => {
      const answer = await request(listener, "GET", "kuvo/search?q=" + encodeURIComponent(text), undefined, headers);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.results;
    };
    const found = await search("hello again");
    assert.deepEqual(found.map(row => [row.session, row.info.title, row.snippet]),
      [[session, "Claude fixture", "hello again"]]);
    assert.deepEqual(await search("seashell vocabulary"), []);
    const saved = readJSON(path.join(home, "agents/sessions", session, "agent.json"));
    assert.equal(saved.threads[provider].state.claudeSession, native);
    assert.equal(saved.threads[provider].state.claudeStarted, true);
    assert.deepEqual(saved.threads.codex, codex);
  }, home => {
    seedSession(home, session);
    write(path.join(home, "agents/sessions", session, "agent.json"), JSON.stringify({
      threads: { [provider]: { state: { claudeSession: native, claudeStarted: true } }, codex },
      kuvoInstructions: { "kuvo.worktree": instruction },
    }));
  });
});

for (const idle of [false, true]) test(idle ? "the Rust keeper adopts idle Claude background commands" : "the Rust keeper keeps an actual Claude adapter turn across a release switch",
  { timeout: 90000 }, async t => {
    const binary = boxBinary();
    const root = scratch();
    const home = path.join(root, "box");
    const relay = await localRelay();
    const session = "ses_claude_kept";
    const route = `kuvo/agents/api/session/${session}`;
    let keeper, kept;
    const residents = [];
    try {
      privateHome(home);
      const env = { ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" };
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      seedSession(home, session);
      if (!idle) {
        env.KUVO_TEST_AGENT_IDLE_MS = "3000";
        seedSession(home, "ses_claude_quiet_sibling");
      }
      if (idle) {
        write(path.join(env.HOME, "claude-task-output.json"), JSON.stringify({ t_watch: "Listening\n" }));
        write(path.join(env.HOME, "claude-script.json"), JSON.stringify({ "wait for update": [
          { type: "assistant", message: { id: "m_bash", role: "assistant", model: "opus", content: [{ type: "tool_use", id: "tool_watch", name: "Bash", input: { command: "npm run watch", run_in_background: true } }] }, parent_tool_use_id: null, session_id: "$SESSION" },
          { type: "system", subtype: "task_started", task_id: "t_watch", task_type: "local_bash", description: "In the background", tool_use_id: "tool_watch", is_backgrounded: true, session_id: "$SESSION" },
          { type: "system", subtype: "background_tasks_changed", tasks: [{ task_id: "t_watch", task_type: "local_bash", description: "In the background" }], session_id: "$SESSION" }, result(["$UUID"]),
        ] }));
      }
      const { old, next, control } = twoReleases(binary, home, env, relay);
      try {
        await control(["select", old]);
        keeper = boxCommand(binary, home, env, relay, ["keep"]);
        const first = await keptListener(home, keeper);
        residents.push(first.pid);
        const started = await request(first, "POST", route + "/prompt", {
          id: "msg_fixture_kept", text: "wait for update",
        }, headers);
        assert.equal(started.status, 200, started.text);
        if (idle) {
          const bar = async record => (await request(record, "GET", `kuvo/work/background/${session}`, undefined, headers)).json;
          await until(async () => (await transcript(first, route)).at(-1)?.outcome === "succeeded", "the first turn should finish");
          const [command] = (await until(async () => { const value = await bar(first); return value?.commands?.length && value; }, "command should be listed")).commands;
          const initial = await until(() => { const record = heldClaude(home, session); return record && Object.keys(record.meta.turns ?? {}).length === 0 && record; }, "holder should have no active turn");
          await control(["select", next]);
          const second = await keptListener(home, keeper, first.pid);
          residents.push(second.pid);
          const [restored] = (await until(async () => { const value = await bar(second); return value?.commands?.length && value; }, "idle command should be adopted", 10000)).commands;
          assert.deepEqual([restored.id, restored.started, restored.command], [command.id, command.started, command.command]);
          const output = await request(second, "GET", `kuvo/work/background/${session}/commands/${restored.id}/output`, undefined, headers);
          assert.equal(output.json.output, "Listening");
          const after = heldClaude(home, session);
          assert.deepEqual([after.pid, after.child, after.generation], [initial.pid, initial.child, initial.generation + 1]);
          assert.equal((await request(second, "DELETE", route + "/background", undefined, headers)).status, 200);
          await until(async () => !(await bar(second)).commands?.length, "Stop must reach the adopted command");
          const heard = fs.readFileSync(path.join(env.HOME, "claude-heard.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
          assert.equal(heard.filter(line => line.type === "user").length, 1);
          assert.equal(heard.filter(line => line.request?.subtype === "stop_task" && line.request.task_id === "t_watch").length, 1);
          kept = after.pid;
          return;
        }
        await until(async () => (await transcript(first, route)).some(row =>
          row.content?.[0]?.text === "Before the switch."
        ), "The fixture never began its turn.");
        const initial = await until(() => heldClaude(home, session), "Claude's holder was never recorded.");
        assert.equal(initial.meta.turns.main.turn, "msg_fixture_kept");
        const quiet = "ses_claude_quiet_sibling";
        const sent = await request(first, "POST", `kuvo/agents/api/session/${quiet}/prompt`, {
          id: "msg_quiet_sibling", text: "Finish this quiet conversation.",
        }, headers);
        assert.equal(sent.status, 200, sent.text);
        await until(() => heldClaude(home, quiet), "The quiet sibling's holder was never recorded.");
        await until(() => !heldClaude(home, quiet), "The quiet sibling's deadline never released it.", 12000);
        assert.equal(heldClaude(home, session)?.child, initial.child);
        await control(["select", next]);
        const second = await keptListener(home, keeper, first.pid);
        residents.push(second.pid);
        let last;
        const rows = await until(async () => {
          last = await transcript(second, route);
          return last.at(-1)?.outcome === "succeeded" && last;
        }, () => {
          const heard = path.join(env.HOME, "claude-heard.jsonl");
          return ["The replacement resident never finished the held turn.", JSON.stringify(last?.slice(-3)),
            fs.existsSync(heard) ? fs.readFileSync(heard, "utf8").slice(-3000) : "", keeper.log().slice(-6000)].join("\n");
        }, 30000);
        if (initial.journalPolicy === 1) {
          const after = heldClaude(home, session);
          assert.ok(after);
          assert.deepEqual([after.pid, after.child, after.generation], [initial.pid, initial.child, initial.generation + 1]);
        } else {
          // A predecessor that can stall on a full journal is not reused after its turn.
          const lifecycle = path.join(home, "run", "agents", "hold", "lifecycle.log");
          await until(() => fs.existsSync(lifecycle) && fs.readFileSync(lifecycle, "utf8").split("\n").slice(0, -1).map(JSON.parse)
            .some(row => row.event === "controller attached" && row.holder === initial.pid && row.child === initial.child && row.generation === initial.generation + 1),
            "The same legacy holder must finish its turn.");
          await until(() => heldClaude(home, session)?.pid !== initial.pid, "The legacy holder stayed after its turn.", 15000);
        }
        assert.deepEqual(rows.filter(row => row.type === "assistant").flatMap(row => row.content.map(part => part.text)),
          ["Before the switch.", "After the switch."]);
        kept = initial.pid;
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
    assert.ok(kept);
  });

test("a box stopping for good stops the Claude Code it holds, at work or not", { timeout: 90000 }, async t => {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  const session = "ses_claude_stopped";
  const route = `kuvo/agents/api/session/${session}`;
  let keeper, held;
  const residents = [];
  const alive = pid => {
    try { process.kill(pid, 0); return true; }
    catch (error) { return error.code === "EPERM"; }
  };
  try {
    privateHome(home);
    const env = { ...claudeEnvironment(binary, home, isolatedEnv(root), { turns: true }), KUVO_SANDBOX: "off" };
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    seedSession(home, session);
    // The box as a computer runs it, under its keeper (stopped for good: turned off).
    const releases = twoReleases(binary, home, env, relay);
    await releases.control(["select", releases.old]);
    keeper = boxCommand(binary, home, env, relay, ["keep"]);
    let listener = await keptListener(home, keeper);
    residents.push(listener.pid);
    // A turn at work as the box stops: it says something, then waits (for a file that never comes).
    write(path.join(env.HOME, "claude-script.json"), JSON.stringify({
      [`go ${session}`]: [...streams("$UUID", [{ type: "text", text: "Working." }]), { until: "never" }],
    }));
    const started = await request(listener, "POST", route + "/prompt", { id: "msg_fixture_stopped", text: `go ${session}` }, headers);
    assert.equal(started.status, 200, started.text);
    await until(async () => (await transcript(listener, route)).some(row => row.content?.[0]?.text === "Working."),
      "The fixture never began its turn.");
    held = await until(() => heldClaude(home, session), "Claude's holder was never recorded.");
    assert.ok(alive(held.child));
    await releases.control(["off"]);
    await until(() => !alive(held.child) && !alive(held.pid) && !heldClaude(home, session),
      () => `Claude Code (${held.child}) or its holder (${held.pid}) went on after the box stopped.`, 25000);
    // Started again, the turn the stop cut off has ended.
    fs.rmSync(path.join(home, "run", "off"), { force: true });
    await keeper.stop();
    keeper = boxCommand(binary, home, env, relay, ["keep"]);
    listener = await keptListener(home, keeper, listener.pid);
    residents.push(listener.pid);
    let rows;
    await until(async () => (rows = await transcript(listener, route)).at(-1)?.type === "idle",
      () => "The cut-off turn never ended: " + JSON.stringify(rows?.slice(-2)), 25000);
    assert.equal(rows.at(-1).outcome, "interrupted", JSON.stringify(rows.at(-1)));
  } finally {
    await keeper?.stop();
    await stopPids(residents);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

async function withClaude(t, fixture, check, prepare = () => {}) {
  const binary = boxBinary();
  const root = scratch();
  const home = path.join(root, "box");
  const relay = await localRelay();
  let resident;
  try {
    privateHome(home);
    const env = { ...claudeEnvironment(binary, home, isolatedEnv(root), fixture), KUVO_SANDBOX: "off" };
    prepare(home, env);
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const start = async () => {
      resident = startBox({ binary, home, env, relay });
      return resident.ready();
    };
    const restart = async () => {
      await resident?.stop();
      return start();
    };
    await check(await start(), home, env, restart);
  } catch (error) {
    throw new Error([error.message, resident?.log()].filter(Boolean).join("\n"), { cause: error });
  } finally {
    await resident?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

for (const idle of [false,true]) test(idle?"a Claude child outliving its parent keeps running through a resident replacement":"a running Claude child and parent keep their native turns through a resident replacement",{timeout:120000},async t=>{
  const binary=boxBinary();
  const root=scratch(),home=path.join(root,"box"),relay=await localRelay();
  const parent="ses_claudeChildKept"+(idle?"Idle":"Active"),call="toolu_keep_child",native="agKeep",route="kuvo/agents/api/session/"+parent;
  let keeper;const residents=[];
  try{
    privateHome(home);const env={...claudeEnvironment(binary,home,isolatedEnv(root),{turns:true}),KUVO_SANDBOX:"off",KUVO_TEST_AGENT_IDLE_MS:"5000"};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');seedSession(home,parent);
    const childText=text=>streams("$UUID",[{type:"text",text}]).map(frame=>({...frame,parent_tool_use_id:call}));
    write(path.join(env.HOME,"claude-script.json"),JSON.stringify({"Delegate over update":[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Review it",prompt:"Review the diff",subagent_type:"reviewer",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Review it",tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),...childText("Before update."),
      {background:[...childText("After update."),{type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."}],afterFile:"claude-child-after-update"},
      ...(idle?[]:[{until:"claude-parent-after-update"}]),...streams("$UUID",[{type:"text",text:"Parent finished."}]),result(["$UUID"])
    ]}));
    const {old,next,control,sameProgram}=twoReleases(binary,home,env,relay);
    try{
      await control(["select",old]);keeper=boxCommand(binary,home,env,relay,["keep"]);
      const first=await keptListener(home,keeper);residents.push(first.pid);
      const accepted=await request(first,"POST",route+"/prompt",{id:"msg_claudeKeptChild",text:"Delegate over update"},headers);assert.equal(accepted.status,200,accepted.text);
      const child=await until(async()=>toolCalls(await transcript(first,route)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>keeper.log(),30000);
      const childRoute="kuvo/agents/api/session/"+child;
      await until(async()=>texts(await transcript(first,childRoute)).join("").includes("Before update."),()=>keeper.log(),30000);
      const saved=idle?await until(async()=>{const rows=await transcript(first,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000):undefined;
      const initial=await until(()=>heldClaude(home,parent),()=>keeper.log(),30000);
      await control(["select",next]);const second=await keptListener(home,keeper,first.pid);residents.push(second.pid);
      let active,observed;
      await until(async()=>{active=await request(second,"GET","kuvo/agents/api/session/active",undefined,headers);observed=await transcript(second,childRoute);return Boolean(active.json?.data?.[parent])===!idle&&active.json?.data?.[child];},()=>["The resident did not adopt the child.",JSON.stringify(active?.json),JSON.stringify(observed),keeper.log()].join("\n"),30000);
      assert.equal((await transcript(second,childRoute)).filter(row=>row.type==="idle").length,0);
      if(idle){
        // The successor's conversation deadline must not release a restored working child.
        await new Promise(resolve=>setTimeout(resolve,5500));
        assert.equal(heldClaude(home,parent)?.pid,initial.pid,"The idle parent closed its working child.");
      }
      write(path.join(env.HOME,"claude-child-after-update"),"");
      const final=await until(async()=>{const rows=await transcript(second,childRoute);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      assert.match(texts(final).join(""),/Before update\..*After update\./s);
      assert.equal(texts(final).join("").match(/Before update\./g).length,1);
      assert.equal(final.filter(row=>row.type==="idle").length,1);assert.equal(final.filter(row=>row.type==="user").length,1);
      write(path.join(env.HOME,"claude-parent-after-update"),"");
      const parentRows=await until(async()=>{const rows=await transcript(second,route);return rows.at(-1)?.outcome==="succeeded"&&rows;},()=>keeper.log(),30000);
      if(saved)assertPreservedParentTranscript(parentRows,saved,sameProgram);
      assert.equal(toolCalls(parentRows).filter(tool=>tool.name==="subagent").length,1);
      const after=heldClaude(home,parent);assert.deepEqual([after.pid,after.child],[initial.pid,initial.child]);assert.ok(after.generation>initial.generation);
    }finally{await control(["off"]);}
  }finally{
    await keeper?.stop();await stopPids(residents);await stopFixtureHolders(home);await relay.close();fs.rmSync(root,{recursive:true,force:true,maxRetries:5});
  }
});
