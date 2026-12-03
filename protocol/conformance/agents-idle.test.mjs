// Conversation lifetime through a real resident and scripted agent CLIs. The Rust fixture
// shortens only the conversation deadline; the shared-process release grace stays real.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { heldClaude, holderRecords, scriptedClaude, result, streams, toolResult, texts, toolCalls } from "./claude.mjs";
import { scriptedCodex, provider as codexProvider } from "./codex.mjs";
import { scriptedAcp, providers } from "./acp.mjs";

const skip = boxBinary().typescript && "The frozen reference has no short idle setting on its binary boundary.";
const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
const shortIdle = fixture => { fixture.env.KUVO_TEST_AGENT_IDLE_MS = "2500"; };
const quiet = [result(["$UUID"])];
const session = "ses_idle_first";
const secondSession = "ses_idle_second";

async function withClaude(check) {
  const claude = await scriptedClaude();
  try {
    shortIdle(claude);
    for (const id of [session, secondSession]) claude.seed(id);
    await claude.start();
    await check(claude);
  } catch (error) {
    throw new Error([error.message, claude.log()].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
}

test("a quiet Claude conversation releases its process, and its next message resumes its history", { skip, timeout: 60000 }, async () => {
  await withClaude(async claude => {
    claude.script("first message", [...streams("$UUID", [{ type: "text", text: "First answer." }]), ...quiet]);
    await claude.prompt(session, "first message");
    const held = await until(() => heldClaude(claude.home, session), "No Claude holder.");
    await claude.idles(session);
    // On native Windows the holder's immediate child may be a command shim;
    // identify the actual stand-in by the prompt it read, not the shim's PID.
    const first = await until(() => {
      const heard = claude.heard();
      const user = heard.find(line => line.type === "user" && line.message?.content?.some(part => part.text?.startsWith("first message")));
      return heard.find(line => line.argv && line.pid === user?.pid);
    }, () => `Claude's launch was not recorded: ${JSON.stringify(claude.heard().slice(-6))}`);
    const native = first.argv[first.argv.indexOf("--session-id") + 1];
    assert.ok(native);
    await until(() => !alive(held.child) && !alive(first.pid) && !heldClaude(claude.home, session), "An idle Claude remained running.", 12000);
    claude.script("second message", [...streams("$UUID", [{ type: "text", text: "Second answer." }]), ...quiet]);
    await claude.prompt(session, "second message");
    const rows = await claude.idles(session, 2);
    const resumed = claude.heard().find(line => line.argv?.includes("--resume"));
    assert.notEqual(resumed?.pid, first.pid);
    assert.equal(resumed.argv[resumed.argv.indexOf("--resume") + 1], native);
    assert.equal(texts(rows).join(""), "First answer.Second answer.");
  });
});

for (const child of [false, true]) {
  test(`a quiet Claude conversation keeps its ${child ? "unfinished subagent" : "running shell"} until it ends`, { skip, timeout: 60000 }, async () => {
    await withClaude(async claude => {
      const call = "tool_background", task = "task_background", kind = child ? "local_agent" : "local_bash";
      const system = { type: "system", session_id: "$SESSION", task_id: task, tool_use_id: call };
      claude.script("start background", [
        ...streams("$UUID", [{ type: "tool_use", id: call, name: child ? "Agent" : "Bash", input: child
          ? { description: "Review", prompt: "Review the diff", subagent_type: "reviewer", run_in_background: true }
          : { command: "npm run watch", run_in_background: true } }]),
        { ...system, subtype: "task_started", task_type: kind, description: "Background", is_backgrounded: true },
        ...(child ? [toolResult(call, "Async agent launched successfully.")] : [
          { type: "system", subtype: "background_tasks_changed", tasks: [{ task_id: task, task_type: kind }], session_id: "$SESSION" },
        ]),
        ...quiet,
        { background: [
          ...(child ? streams("$UUID", [{ type: "text", text: "Reviewed." }]).map(frame => ({ ...frame, parent_tool_use_id: call })) : []),
          { ...system, subtype: "task_notification", status: "completed", summary: "Done." },
          ...(!child ? [{ type: "system", subtype: "background_tasks_changed", tasks: [], session_id: "$SESSION" }] : []),
        ], afterFile: "background-end" },
      ]);
      await claude.prompt(session, "start background");
      const rows = await claude.idles(session);
      const active = await until(async () => (await claude.work()).sessions[session], "No background work listed.");
      assert.equal(child ? active.subagents : active.commands, 1);
      const held = heldClaude(claude.home, session);
      // A later-started quiet conversation expires first. This proves that the
      // earlier conversation has crossed its deadline, without a fixed sleep.
      claude.script("quiet other", quiet);
      await claude.prompt(secondSession, "quiet other");
      const other = await until(() => heldClaude(claude.home, secondSession), "No quiet sibling holder.");
      await claude.idles(secondSession);
      await until(() => !alive(other.child), "The other quiet process did not stop.", 12000);
      assert.ok(alive(held.child), "Closing an idle conversation stopped its background work.");
      claude.go("background-end");
      if (child) {
        const id = toolCalls(rows).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
        assert.ok(id);
        assert.match(texts(await claude.idles(id)).join(""), /Reviewed/);
      }
      await until(async () => !(await claude.work()).sessions[session], "Background work did not end.");
      await until(() => !alive(held.child), "The process stayed on after its background work ended.", 12000);
    });
  });
}

for (const acp of [false, true]) {
  test(`${acp ? "Grok" : "Codex"} shares a process until its last conversation releases it, including a switch within the grace`, { skip, timeout: 60000 }, async () => {
    const fixture = acp ? await scriptedAcp({ names: ["grok"], agy: false }) : await scriptedCodex();
    try {
      shortIdle(fixture);
      const provider = acp ? providers.grok : codexProvider;
      if (acp) write(path.join(fixture.root, "acp-capabilities.json"), JSON.stringify({ sessionCapabilities: { resume: {}, close: {} } }));
      for (const id of [session, secondSession]) {
        if (acp) fixture.seed(id, provider);
        else fixture.seed(id);
      }
      await fixture.start();
      const holder = () => holderRecords(fixture.home).find(record => record.meta?.provider === provider);
      const closed = () => fixture.sent(acp ? "session/close" : "thread/unsubscribe").length;
      await fixture.prompt(session, "first message");
      const first = await until(holder, "The shared process did not start.");
      await fixture.idles(session);
      fixture.script("second message", [{ until: "finish-second" }]);
      await fixture.prompt(secondSession, "second message");
      await until(() => closed() === 1, "The first quiet thread was never closed.", 12000);
      // Cross the release grace whilst the second conversation still uses the server.
      const pastGrace = Date.now() + 5500;
      await until(() => Date.now() >= pastGrace || !alive(first.child), "The release grace did not pass.", 8000);
      assert.ok(alive(first.child), "The first release stopped a process still in use.");
      fixture.go("finish-second");
      await fixture.idles(secondSession);
      assert.equal(holder()?.child, first.child);
      await until(() => closed() === 2, "The second quiet thread was never closed.", 12000);
      assert.ok(alive(first.child), "The shared process stopped without a grace period.");
      // No long idle timeout on the shared process; it is reused in the grace.
      await fixture.prompt(session, "third message");
      await fixture.idles(session, 2);
      assert.equal(holder()?.child, first.child);
      await until(() => closed() === 3, "The re-opened quiet thread was never closed.", 12000);
      await until(() => !alive(first.child) && !holder(), "The shared process stayed running after its last thread closed.", 15000);
    } catch (error) {
      throw new Error([error.message, fixture.log()].join("\n"), { cause: error });
    } finally {
      await fixture.close();
    }
  });
}

test("a quiet Codex conversation is unloaded by Codex, which lets go of its files and its tool processes", { skip, timeout: 60000 }, async () => {
  const codex = await scriptedCodex();
  try {
    shortIdle(codex);
    codex.seed(session);
    await codex.start();
    await codex.prompt(session, "first message");
    await codex.idles(session);
    await until(() => codex.sent("thread/unsubscribe").length === 1, "The quiet thread was never closed.", 12000);
    const launched = codex.heard().find(line => line.argv)?.argv ?? [];
    assert.ok(launched.includes("thread_unload_delay_secs=0"), `Codex's own unload delay was left alone: ${launched.join(" ")}`);
    // Closing is only a request: Codex keeps the thread loaded, with its rollout file and its
    // MCP children, for its own delay (the stand-in does too). Unloaded now means they are gone.
    const unloaded = await until(() => codex.heard().find(line => line.unloaded)?.unloaded, "Codex kept the closed thread loaded.", 12000);
    assert.equal(unloaded, codex.sent("thread/unsubscribe")[0].params.threadId);
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
});

test("a message that arrives while Codex is still closing the quiet thread continues the same conversation", { skip, timeout: 60000 }, async () => {
  const codex = await scriptedCodex();
  try {
    shortIdle(codex);
    codex.seed(session);
    await codex.start();
    await codex.prompt(session, "first message");
    await codex.idles(session);
    await until(() => codex.sent("thread/unsubscribe").length === 1, "The quiet thread was never closed.", 12000);
    // (Codex is closing it now, and refuses to resume it until it is closed.)
    await codex.prompt(session, "second message");
    await codex.idles(session, 2);
    const native = codex.sent("thread/unsubscribe")[0].params.threadId;
    assert.equal(codex.sent("thread/start").length, 1, "The conversation lost its Codex thread and started another.");
    assert.ok(codex.sent("thread/resume").some(message => message.params.threadId === native), "The conversation was not resumed.");
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
});

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
test("OpenCode's shared server releases only after the last conversation, and is reused in the grace", {
  skip: skip || (!pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode."),
  timeout: 120000,
}, async () => {
  const { default: fs } = await import("node:fs");
  const { scratch, privateHome, isolatedEnv, startBox, localRelay, readJSON, request } = await import("./adapter.mjs");
  const { STAND_IN, standInModel, standInSettings, keptOpenCode } = await import("./opencode-model.mjs");
  const { headers, stopFixtureHolders } = await import("./claude.mjs");
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  const script = [], model = await standInModel(script), relay = await localRelay();
  let box, events;
  try {
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    write(path.join(home, "box", "opencode.json"), "{}\n");
    write(path.join(home, "config", "opencode", "opencode.json"), JSON.stringify(standInSettings(model.url)));
    const program = path.join(home, "engine", "2.2.6", process.platform === "win32" ? "opencode.exe" : "opencode");
    fs.mkdirSync(path.dirname(program), { recursive: true });
    if (process.platform === "win32") fs.copyFileSync(fs.realpathSync(pinned), program);
    else fs.symlinkSync(fs.realpathSync(pinned), program);
    const env = { ...isolatedEnv(root), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_AGENT_IDLE_MS: "1500" };
    box = startBox({ binary: boxBinary(), home, env, relay });
    const listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const begin = async () => {
      const answer = await call("POST", "kuvo/sessions", { folder: work, model: STAND_IN });
      assert.equal(answer.status, 200, answer.text);
      return answer.json.info?.id ?? answer.json.id;
    };
    const prompt = async (id, n) => {
      const answer = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_openidle${n}`, words: "Continue.", delivery: "steer" });
      assert.equal(answer.status, 200, answer.text);
    };
    const done = async (id, n) => {
      await until(async () => {
        const answer = await call("GET", `kuvo/agents/api/session/${id}/message?order=asc`);
        return answer.status === 200 && answer.json.data?.filter(row => row.type === "idle" && row.outcome === "succeeded").length === n;
      }, "The OpenCode turn never ended.", 30000);
    };
    const record = path.join(home, "run", "agents", "opencode", "server.json");
    const running = () => { try { return readJSON(record); } catch (e) { if (e.code === "ENOENT") return undefined; throw e; } };
    // Ordinary client reads must not start OpenCode, or keep it alive after a turn.
    const normalReads = async () => {
      for (const route of ["kuvo/info", "kuvo/sessions/list", "kuvo/models/offered",
        "kuvo/settings/agents", "kuvo/settings/mcp", "kuvo/setup/ready",
        "kuvo/sign-in/accounts?agents=1", "kuvo/accounts/catalog?agents=1", "kuvo/agents/api/kuvo/limits",
        "kuvo/agents/api/kuvo/usage?zone=UTC", "kuvo/marketplace", "api/session/active"]) {
        const answer = await call("GET", route);
        assert.equal(answer.status, 200, `${route}: ${answer.text}`);
      }
    };
    await normalReads();
    assert.equal(running(), undefined, "Ordinary reads started OpenCode.");
    const first = await begin(), second = await begin();
    script.push({ text: "First answer." }, { text: "Second answer.", wait: "finish-second" });
    await prompt(first, 1);
    await done(first, 1);
    const initial = await until(running, "OpenCode's server was never recorded.");
    if (process.platform !== "win32") {
      const { execFileSync } = await import("node:child_process");
      console.log("OpenCode while used (PID, RSS KiB, CPU %): " +
        execFileSync("ps", ["-p", String(initial.pid), "-o", "pid=,rss=,%cpu="], { encoding: "utf8" }).trim());
    }
    // A formerly released client's open event stream must not pin the server either.
    events = new AbortController();
    const feed = await fetch(`http://127.0.0.1:${listener.port}/api/event`, {
      headers: { ...headers, authorization: "Basic " + Buffer.from(`opencode:${listener.password}`).toString("base64"), "x-kuvo-route-version": "1" },
      signal: events.signal,
    });
    assert.equal(feed.status, 200);
    await prompt(second, 2);
    await until(() => model.requests.filter(each => each.tools?.length).length >= 2, "OpenCode did not start the second turn.");
    const pastGrace = Date.now() + 7500;
    await until(() => Date.now() >= pastGrace || !alive(initial.pid), "The release grace did not pass.", 10000);
    assert.equal(running()?.pid, initial.pid, "An active conversation lost its process.");
    model.open("finish-second");
    await done(second, 1);
    // First conversation is released; the second has time to release too but the process
    // is still in its grace. A fresh turn starts on the same process.
    const pastIdle = Date.now() + 2500;
    await until(() => Date.now() >= pastIdle, "The idle deadline did not pass.", 4000);
    assert.ok(alive(initial.pid), "The shared process stopped without a grace.");
    script.push({ text: "Third answer." });
    await prompt(first, 3);
    await done(first, 2);
    assert.equal(running()?.pid, initial.pid);
    await until(async () => { await call("GET", "api/session/active"); await call("GET", "kuvo/models/offered"); return !alive(initial.pid) && !running(); }, "OpenCode stayed running after the last thread released it despite only passive reads.", 20000, 100);
    await normalReads();
    assert.equal(running(), undefined, "Ordinary reads restarted the parked server.");

    // A released Mac can still send a raw OpenCode turn with no Rust thread
    // holding the server. Its active work, not an open event feed, keeps it alive.
    const mac = { "x-kuvo-from": "mac", "x-opencode-directory": encodeURIComponent(work) };
    const made = await request(listener, "POST", "api/session",
      { title: "Legacy", location: { directory: work }, agent: "build", model: STAND_IN }, mac, 30000);
    assert.equal(made.status, 200, made.text);
    const native = (made.json.data ?? made.json).id;
    const count = model.requests.filter(each => each.tools?.length).length;
    script.push({ text: "Legacy answer.", wait: "finish-legacy" });
    const sent = await request(listener, "POST", `api/session/${native}/prompt`,
      { id: "msg_legacyIdle", text: "Continue.", delivery: "steer" }, mac, 30000);
    assert.equal(sent.status, 200, sent.text);
    await until(() => model.requests.filter(each => each.tools?.length).length > count, "Legacy turn never started.");
    const legacy = await until(running, "Legacy turn did not start OpenCode.");
    const pastLegacyGrace = Date.now() + 7500;
    await until(() => Date.now() >= pastLegacyGrace || !alive(legacy.pid), "The legacy release grace did not pass.", 10000);
    assert.ok(alive(legacy.pid), "The server parked during a released Mac's active turn.");
    model.open("finish-legacy");
    await until(() => !alive(legacy.pid) && !running(), "The legacy turn kept OpenCode running after it ended.", 20000);

    if (process.platform === "win32") {
      // An outright resident kill must leave the recoverable server running.
      script.push({ text: "Before the resident crashes." });
      await prompt(first, 4);
      await done(first, 3);
      const before = await until(running, "The next OpenCode server was not started.");
      assert.notEqual(before.pid, initial.pid);
      await box.stop();
      assert.ok(alive(before.pid), "The resident crash killed OpenCode instead of leaving it for recovery.");
      assert.equal(running()?.pid, before.pid);
      // No new turn, model refresh, or sign-in: startup itself takes up the
      // leftover server and releases it after the normal last-user grace.
      box = await keptOpenCode({ binary: boxBinary(), home, env, relay });
      await box.ready();
      assert.equal(running()?.pid, before.pid, "The successor replaced OpenCode rather than taking it up.");
      await until(() => !alive(before.pid) && !running(), "The adopted OpenCode server did not release with no users.", 20000);
    }
  } catch (error) {
    throw new Error([error.message, box?.log()].join("\n"), { cause: error });
  } finally {
    events?.abort();
    model.open("finish-second");
    model.open("finish-legacy");
    await box?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    await model.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

test("Codex keeps a sign-in alive until its catalog is ready", { skip, timeout: 60000 }, async () => {
  const { request } = await import("./adapter.mjs");
  const { headers } = await import("./claude.mjs");
  const codex = await scriptedCodex({ signedIn: false });
  try {
    await codex.start();
    const holder = () => holderRecords(codex.home).find(record => record.meta?.provider === codexProvider);
    const oauth = `kuvo/agents/api/integration/${codexProvider}/connect/oauth`;
    const started = await request(codex.listener, "POST", oauth, { methodID: "chatgpt" }, headers);
    assert.equal(started.status, 200, started.text);
    const initial = await until(holder, "No Codex app-server for the sign-in.");
    const pastGrace = Date.now() + 5500;
    await until(() => Date.now() >= pastGrace || !alive(initial.child), "The release grace did not pass.", 8000);
    assert.ok(alive(initial.child), "A pending sign-in lost its app-server.");
    codex.go("codex-login-complete");
    await until(async () => (await request(codex.listener, "GET", `${oauth}/${started.json.data.attemptID}`, undefined, headers)).json?.data?.status === "complete", "Codex never finished signing in.");
    const picker = await request(codex.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers);
    assert.equal(picker.status, 200, picker.text);
    assert.ok(picker.json.models.some(model => model.providerID === codexProvider && model.id === "gpt-test"));
    await until(() => !alive(initial.child) && !holder(), "An app-server with no conversations stayed running.", 15000);
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
});

test("a fresh Codex model list starts and releases its own server", { skip, timeout: 60000 }, async () => {
  const { request } = await import("./adapter.mjs");
  const { headers } = await import("./claude.mjs");
  const codex = await scriptedCodex();
  try {
    await codex.start();
    let picked;
    await until(async () => {
      picked = await request(codex.listener, "GET", "kuvo/models/offered?refresh=1", undefined, headers, 45000);
      return picked.status === 200 && picked.json.models.some(model => model.providerID === codexProvider && model.id === "gpt-test");
    }, () => `The model list never arrived: ${picked?.text}\n${codex.log()}`, 20000);
    const holder = () => holderRecords(codex.home).find(record => record.meta?.provider === codexProvider);
    const initial = await until(holder, "Listing did not start the server.");
    await until(() => !alive(initial.child) && !holder(), "A model-list-only server stayed running.", 15000);
  } finally {
    await codex.close();
  }
});

test("a quiet Cursor conversation releases and resumes its own worker", { skip, timeout: 60000 }, async () => {
  const { scriptedCursor, CURSOR_PROVIDER } = await import("./cursor.mjs");
  const cursor = await scriptedCursor();
  try {
    shortIdle(cursor);
    cursor.seed(session);
    cursor.script("first message", [{ type: "text-delta", text: "First answer." }]);
    cursor.script("second message", [{ type: "text-delta", text: "Second answer." }]);
    await cursor.start();
    const holder = () => holderRecords(cursor.home).find(record => record.meta?.provider === CURSOR_PROVIDER);
    await cursor.prompt(session, "first message");
    const first = await until(holder, "The Cursor worker did not start.");
    await cursor.idles(session);
    const created = cursor.heard().find(entry => entry.op === "create");
    await until(() => !alive(first.child) && !holder(), "The quiet Cursor worker stayed running.", 12000);
    await cursor.prompt(session, "second message");
    const second = await until(holder, "Cursor did not resume its worker.");
    const rows = await cursor.idles(session, 2);
    assert.notEqual(first.child, second.child);
    assert.equal(cursor.heard().find(entry => entry.op === "resume")?.agentId, created.agentId);
    assert.equal(texts(rows).join(""), "First answer.Second answer.");
  } catch (error) {
    throw new Error([error.message, cursor.log()].join("\n"), { cause: error });
  } finally {
    await cursor.close();
  }
});
